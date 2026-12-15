//! Approval broker: one pending hook response per request id (DESIGN §6a, UI-V2 §7).
//!
//! A blocking agent hook (Claude Code `PermissionRequest`, `AskUserQuestion`'s questions included)
//! opens a request here and waits on the returned channel. Devices see it as an `attention` with
//! the agent's own choices (`opts`, `grant_mask`, `qs`); their `approve` / `deny` / `reply` commands
//! land in [`Broker::answer`], `answer` in [`Broker::answer_questions`]. **First answer wins**:
//! the request is removed the moment it is decided, cancelled or expired, so a late command
//! gets `stale`, and a hook whose channel closes without a decision reports *no* decision,
//! never an approval.

use crate::registry::{now_unix, Registry, Update};
use crate::review::Review;
use crate::standing::Standing;
use crate::text::{fit, Field, TextProfile};
use agentlink_proto::{
    limits, Action, AskOpt, AskQ, AttKind, Attention, Clear, ClearWhy, Envelope, Message, QKind,
    ResultErr, ReviewKind, RuleScope,
};
use serde::Serialize;
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

/// Longest full text a device can fetch with `detail` (ANSWER-WINDOW.md §4): 4 KiB, about twenty
/// pages of the watch's reader. A longer request stays "Too long to approve here".
pub const DETAIL_CAP: usize = 4096;
/// Bytes of text per `detail` chunk: one chunk is a fraction of the watch's 4096-byte message limit.
pub const DETAIL_CHUNK: usize = 1024;
/// Bytes an attention with questions may take encoded (LAST-MESSAGE.md §3.2): descriptions are
/// shortened, then dropped, to stay well inside the watch's 4096-byte message limit.
const QS_BUDGET: usize = 3000;
/// Bytes of a question's descriptions once shortened for the watch (`ask_opt.d`, half of
/// [`limits::ASK_DESC`]); the other parts are the `limits::ASK_*` (`text::Field`).
const QS_DESC_SHORT: usize = 60;
/// Bytes of a question's default text as the device pre-loads it (`ask_q.dt`, proto 0.32).
const QS_DEFAULT: usize = 48;
/// Most questions, and options per question, the wire carries (`ask_q.o`, proto 0.32).
const QS_MAX: usize = 8;

/// What the device answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Approve,
    Deny,
    /// Index into the request's `opts`.
    Reply(usize),
    /// Approve, and save the request's standing rule (STANDING-RULES.md): the hash of the rule the
    /// device showed, which must be the hash of the request's own.
    Grant(u32),
}

/// What one of the request's options means to the agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Meaning {
    Allow,
    Deny,
    /// A question's answer: the option's full label.
    Answer(String),
}

/// A standing rule the device granted, for the audit log (never sent to hooks).
#[derive(Debug, Clone, PartialEq)]
pub struct Saved {
    pub rule: String,
    pub scope: RuleScope,
    pub wide: bool,
    /// Source session key (`agent:session_id`).
    pub key: String,
}

/// What the hook is told; it turns this into the agent's own hook-output JSON.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Outcome {
    /// `allow` | `deny` | `none` (no decision: let the agent prompt as usual).
    pub decision: &'static str,
    /// With `allow`: permission update entries to apply, each one of the request's own
    /// `permission_suggestions` verbatim (STANDING-RULES.md). The hook passes them back as
    /// `updatedPermissions` only if each is one it received.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Vec<Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    /// With `allow` on a question request (AskUserQuestion): `{question text: answer}` for every
    /// question, which the hook passes on as `updatedInput.answers` (LAST-MESSAGE.md §3.2).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answers: Option<Map<String, Value>>,
    /// Index of the option the decision stands for (Approve: the first allow, Deny: the first
    /// deny), so a typed answer knows which key to press. Not sent to hooks.
    #[serde(skip)]
    pub choice: Option<usize>,
    /// The standing rule this answer saves, for the audit log. Not sent to hooks.
    #[serde(skip)]
    pub saved: Option<Saved>,
}

impl Outcome {
    pub const NONE: Outcome = Outcome {
        decision: "none",
        permissions: None,
        answer: None,
        answers: None,
        choice: None,
        saved: None,
    };

    fn of(decision: &'static str, answer: Option<String>, choice: Option<usize>) -> Self {
        Outcome {
            decision,
            permissions: None,
            answer,
            answers: None,
            choice,
            saved: None,
        }
    }

    /// `allow` with answers to a question request.
    fn answers(answers: Map<String, Value>, choice: Option<usize>) -> Self {
        Outcome {
            answers: Some(answers),
            ..Outcome::of("allow", None, choice)
        }
    }
}

/// One question of an `AskUserQuestion` request as the agent asked it. Nothing here is clipped: the
/// answers are keyed by the exact question text and carry the exact labels.
#[derive(Debug, Clone, PartialEq)]
pub struct Question {
    pub header: String,
    pub question: String,
    /// Label and description, in the agent's order.
    pub options: Vec<(String, Option<String>)>,
    /// Multi-select: any number of options, at least one.
    pub multi: bool,
    /// What kind of answer it takes (proto 0.32): text and number questions have no options.
    pub kind: QKind,
    /// The options picked by default, as a bit mask.
    pub default_picks: u64,
    /// The text a typed answer starts from.
    pub default_text: Option<String>,
    /// A typed answer is allowed besides the options ("Other").
    pub other: bool,
    /// How the answer goes back to the agent.
    pub value: Shape,
}

/// How a question's answer is handed to the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// The label (several joined with `", "`), or the typed text: Claude Code, and Copilot strings.
    Text,
    /// Copilot `boolean`: `true` for the first option (Yes).
    Bool,
    /// Copilot `array`: the labels picked, with `minItems` / `maxItems`.
    List { min: u64, max: u64 },
    /// Copilot `number` / `integer`: the typed text must be a JSON number.
    Number { integer: bool },
}

impl Question {
    /// A multiple-choice question as Claude Code's `AskUserQuestion` asks it ("Other" is offered).
    fn choice(
        header: String,
        question: String,
        options: Vec<(String, Option<String>)>,
        multi: bool,
    ) -> Self {
        Question {
            header,
            question,
            options,
            multi,
            kind: QKind::Choice,
            default_picks: 0,
            default_text: None,
            other: true,
            value: Shape::Text,
        }
    }

    fn typed(&self) -> bool {
        matches!(self.kind, QKind::Text | QKind::Number)
    }

    /// The value of the options in `pick` (already checked).
    fn picked(&self, pick: u64) -> Value {
        let labels = self
            .options
            .iter()
            .enumerate()
            .filter(|(i, _)| pick & (1 << i) != 0)
            .map(|(_, (label, _))| label.as_str());
        match self.value {
            Shape::Bool => Value::Bool(pick & 1 != 0),
            Shape::List { .. } => {
                Value::Array(labels.map(|l| Value::String(l.to_owned())).collect())
            }
            Shape::Text | Shape::Number { .. } => {
                Value::String(labels.collect::<Vec<_>>().join(", "))
            }
        }
    }

    /// The value of a typed answer: a JSON number for a number question, else the text.
    fn typed_value(&self, text: &str) -> Result<Value, &'static str> {
        match self.value {
            Shape::Number { integer } if self.kind == QKind::Number => {
                let n = serde_json::from_str::<serde_json::Number>(text.trim())
                    .map_err(|_| "not a number")?;
                if integer && !(n.is_i64() || n.is_u64()) {
                    return Err("not a number");
                }
                Ok(Value::Number(n))
            }
            _ => Ok(Value::String(text.to_owned())),
        }
    }
}

/// What one linked device can show of a request's questions (`caps.ql`, proto 0.32).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shows {
    /// Most questions per request.
    pub qn: usize,
    /// Most options per question.
    pub qo: usize,
    /// It takes question kinds, defaults and "Other" (proto 0.32).
    pub kinds: bool,
}

impl Shows {
    /// A device below proto 0.32: four questions of four options, choices only.
    pub const OLD: Shows = Shows {
        qn: 4,
        qo: 4,
        kinds: false,
    };

    /// A device that says `ql` in its hello (absent = four by four).
    pub fn of(kinds: bool, ql: Option<[u64; 2]>) -> Self {
        if !kinds {
            return Shows::OLD;
        }
        let [qn, qo] = ql
            .unwrap_or([4, 4])
            .map(|n| n.clamp(1, QS_MAX as u64) as usize);
        Shows { qn, qo, kinds }
    }

    /// Whether these questions can be shown as `qs`. A device without kinds shows a typed question
    /// only as a lone dictated one (`dictate`), and then without `qs`.
    pub fn fits(&self, qs: &[AskQ], dictate: bool) -> Fit {
        let typed = qs
            .iter()
            .any(|q| matches!(q.qk, Some(QKind::Text | QKind::Number)));
        if !self.kinds && typed {
            return if dictate { Fit::Plain } else { Fit::No };
        }
        if qs.len() > self.qn || qs.iter().any(|q| q.o.len() > self.qo) {
            return Fit::No;
        }
        Fit::Yes
    }
}

/// [`Shows::fits`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    Yes,
    /// Shown without its questions (answered by dictation).
    Plain,
    No,
}

/// A refused answer: the error, why, and the question it is about (`result.qi`, proto 0.32).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub err: ResultErr,
    pub why: Cow<'static, str>,
    pub qi: Option<usize>,
}

impl Refusal {
    fn of(err: ResultErr, why: &'static str) -> Self {
        Refusal {
            err,
            why: Cow::Borrowed(why),
            qi: None,
        }
    }

    fn at(qi: usize, why: impl Into<Cow<'static, str>>) -> Self {
        Refusal {
            err: ResultErr::Denied,
            why: why.into(),
            qi: Some(qi),
        }
    }
}

/// A request as the hook describes it, before it has a `rid`.
#[derive(Debug, Clone)]
pub struct Request {
    pub sid: u64,
    /// Source session key (`agent:session_id`), for cancelling by session.
    pub key: String,
    pub tool: Option<String>,
    pub kind: AttKind,
    pub title: Option<String>,
    pub text: Option<String>,
    /// `opts` and their meanings, same length; empty = the device synthesises Approve / Deny.
    pub opts: Vec<(String, Meaning)>,
    /// The answer window (window.rs); a notice's is how long it may stay up.
    pub ttl: Duration,
    /// Nothing can answer it but the terminal: the device only offers Focus.
    pub focus_only: bool,
    /// Takes a dictated answer (`answer_text`): the device offers Dictate.
    pub dictate: bool,
    /// Shown only: the hook is released at once (the terminal shows the prompt now) and the card
    /// stays until the session moves on, e.g. a question the wheel cannot answer.
    pub notice: bool,
    /// The standing rule the device may grant with an approve (STANDING-RULES.md).
    pub standing: Option<Standing>,
    /// An agent's questions, answered all at once with `cmd answer` (proto 0.18); empty = none.
    pub questions: Vec<Question>,
    /// What a device may read before it answers (proto 0.30, REVIEW.md): `review::of`.
    pub review: Option<Review>,
    /// The agent's own one-line description of the call (`review::note_of`).
    pub note: Option<String>,
}

struct Pending {
    att: Attention,
    key: String,
    tool: Option<String>,
    meanings: Vec<Meaning>,
    tx: oneshot::Sender<Outcome>,
    /// The full text as the watch's reader shows it (`detail_text`); `None` past [`DETAIL_CAP`].
    full: Option<String>,
    /// When the answer window ends; `None` for a notice (no countdown).
    deadline: Option<Instant>,
    /// The standing rule a grant saves; `att.rule` is its text.
    standing: Option<Standing>,
    /// The questions `att.qs` shows, unclipped.
    questions: Vec<Question>,
    /// The review body `att.rv` / `att.rl` announce (proto 0.30), served by [`Broker::review`].
    review: Option<Review>,
    /// Typed answers composed on a device so far, by question (proto 0.32). Never logged.
    drafts: HashMap<usize, String>,
    /// The title, text and options tidied but not cut, for a device that sizes them (proto 0.33).
    raw: Raw,
}

/// An attention's text before it is fit to a device ([`Broker::refit`]).
struct Raw {
    title: Option<String>,
    text: Option<String>,
    opts: Vec<String>,
    /// The agent's note on the call (`review::note_of`), uncut.
    note: Option<String>,
    /// Bytes of the full text as the reader shows it (`att.len` when the preview is not all of it).
    full_len: Option<u64>,
}

#[derive(Default)]
struct Inner {
    next_rid: u64,
    pending: HashMap<u64, Pending>,
}

pub struct Broker {
    inner: Mutex<Inner>,
    registry: Arc<Registry>,
    /// Devices linked right now and what each shows (device.rs holds a [`Linked`] per handshaken link).
    linked: Arc<Mutex<Links>>,
}

#[derive(Default)]
struct Links {
    next: u64,
    shows: HashMap<u64, Shows>,
}

/// Counts one linked device while it lives.
pub struct Linked(Arc<Mutex<Links>>, u64);

impl Linked {
    /// What the device shows changed (a new hello on the same link).
    pub fn set(&self, shows: Shows) {
        let mut l = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        l.shows.insert(self.1, shows);
    }
}

impl Drop for Linked {
    fn drop(&mut self) {
        let mut l = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        l.shows.remove(&self.1);
    }
}

/// Text that is safe to show on a watch *in full* (the `detail` reader): every character the watch
/// cannot draw is spelled out instead of vanishing (ANSWER-WINDOW.md §4). Line breaks stay; other
/// control characters become caret notation (`^[` for Esc, `^I` for a tab); characters outside the
/// watch's glyph set, and the invisible or look-alike ones inside it (no-break space, soft hyphen),
/// become `\u{…}`. Nothing is collapsed or dropped, except trailing line breaks and spaces (which show
/// nothing either way).
pub fn detail_text(s: &str) -> String {
    let s = s.replace("\r\n", "\n");
    let s = s.trim_end_matches([' ', '\n', '\r']);
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\n' => out.push('\n'),
            '\r' => out.push('\n'),
            c if (c as u32) < 0x20 => {
                out.push('^');
                out.push(char::from(b'@' + c as u8));
            }
            '\u{7f}' => out.push_str("^?"),
            '\u{20}'..='\u{7e}' | '\u{a1}'..='\u{ac}' | '\u{ae}'..='\u{ff}' => out.push(c),
            '\u{2013}' | '\u{2014}' | '\u{2018}' | '\u{2019}' | '\u{201c}' | '\u{201d}'
            | '\u{2022}' | '\u{2026}' => out.push(c),
            c => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
        }
    }
    out
}

/// Text that is safe to show on a watch: control characters stripped, whitespace collapsed.
pub fn tidy(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut space = false;
    for c in s.chars() {
        if c.is_control() && !c.is_whitespace() {
            continue; /* dropped outright: a bell or escape is not a word break */
        }
        if c.is_whitespace() {
            if !space && !out.is_empty() {
                out.push(' ');
            }
            space = true;
        } else {
            out.push(c);
            space = false;
        }
    }
    out.trim_end().to_owned()
}

/// First request id of this daemon run. Random, not 1: a watch can still show a card from an
/// earlier run, and its answer names only the rid, so a reused rid could approve a different
/// request (issue 20261109-1173). Kept below 2^31 so a run has room before the device's
/// 32-bit rid limit.
pub(crate) fn first_rid() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let r = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish();
    1 + (r % (1 << 31))
}

impl Broker {
    pub fn new(registry: Arc<Registry>) -> Self {
        Broker {
            inner: Mutex::new(Inner {
                next_rid: first_rid(),
                ..Default::default()
            }),
            registry,
            linked: Arc::default(),
        }
    }

    /// A device finished its handshake; it counts as linked until the guard drops.
    #[cfg(test)]
    pub fn link(&self) -> Linked {
        self.link_as(Shows::OLD)
    }

    /// [`Self::link`] for a device that shows `shows` of a request's questions.
    pub fn link_as(&self, shows: Shows) -> Linked {
        let mut l = self
            .linked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        l.next += 1;
        let id = l.next;
        l.shows.insert(id, shows);
        Linked(self.linked.clone(), id)
    }

    /// Devices linked right now: with none, nobody can answer (window.rs).
    pub fn devices(&self) -> usize {
        let l = self
            .linked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        l.shows.len()
    }

    /// Whether a linked device can show `req`: one with no questions, any; one with questions, a
    /// device whose limits they fit (proto 0.32). Otherwise the hook is not held: the agent asks.
    pub fn shows(&self, req: &Request) -> bool {
        if req.questions.is_empty() {
            return true;
        }
        let qs = ask_qs(&req.questions, 0, &TextProfile::DEFAULT);
        let l = self
            .linked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        l.shows.values().any(|s| match s.fits(&qs, req.dictate) {
            Fit::Yes => !s.kinds || qs_fit(req, &qs),
            Fit::Plain => true,
            Fit::No => false,
        })
    }

    /// Registers the request, tells every device, and returns the channel the hook waits on.
    /// The channel yields `Err` when the request ends without a device decision.
    #[cfg(test)]
    pub fn open(&self, req: Request) -> (u64, oneshot::Receiver<Outcome>) {
        self.open_with(req, false)
    }

    /// [`Self::open`], with `hush`: tell the devices not to buzz for it (presence.rs). The card is
    /// shown all the same and can be answered as ever.
    pub fn open_with(&self, req: Request, hush: bool) -> (u64, oneshot::Receiver<Outcome>) {
        let (tx, rx) = oneshot::channel();
        let mut acts = match req.kind {
            AttKind::Approval if !req.focus_only => {
                vec![Action::Approve, Action::Deny, Action::Focus]
            }
            _ => vec![Action::Focus],
        };
        if !req.opts.is_empty() && !req.focus_only {
            acts.push(Action::Reply);
        }
        if req.dictate {
            acts.push(Action::Dictate);
        }
        let grant_mask = req
            .opts
            .iter()
            .enumerate()
            .filter(|(_, (_, m))| matches!(m, Meaning::Allow))
            .fold(0u64, |mask, (i, _)| mask | (1 << i));
        let mut g = self.inner.lock().unwrap();
        let rid = g.next_rid;
        g.next_rid = if rid >= u64::from(u32::MAX) {
            1
        } else {
            rid + 1
        };
        let raw = Raw {
            title: req.title.as_deref().map(tidy),
            text: req.text.as_deref().map(tidy),
            opts: req.opts.iter().map(|(o, _)| tidy(o)).collect(),
            note: req.note.clone(),
            full_len: None,
        };
        let text = raw.text.as_deref().map(|t| fit(t, limits::TEXT));
        let full = req.text.as_deref().map(detail_text);
        // `len` says the preview is not the whole text (cut, or tidied): the device fetches it
        let len = full
            .as_ref()
            .filter(|f| text.as_ref() != Some(*f))
            .map(|f| f.len() as u64);
        let win_ms = (!req.notice).then_some(req.ttl.as_millis() as u64);
        // a standing rule goes only with a request the device can approve
        let standing = req
            .standing
            .filter(|_| req.kind == AttKind::Approval && !req.focus_only && !req.notice);
        // line counts go only with a diff (REVIEW.md)
        let diff = req.review.as_ref().filter(|r| r.kind == ReviewKind::Diff);
        let mut att = Attention {
            rid,
            sid: req.sid,
            kind: req.kind,
            title: raw.title.as_deref().map(|t| fit(t, limits::TITLE)),
            text,
            opts: (!req.opts.is_empty() && !req.focus_only)
                .then(|| raw.opts.iter().map(|o| fit(o, limits::OPTION)).collect()),
            acts,
            exp: Some(now_unix() + req.ttl.as_secs().max(1)),
            grant_mask: (!req.opts.is_empty() && !req.focus_only).then_some(grant_mask),
            left: win_ms,
            win: win_ms,
            len,
            hush: hush.then_some(true),
            rule: standing.as_ref().map(|s| s.text.clone()),
            scope: standing.as_ref().map(|s| s.scope),
            wide: standing.as_ref().map(|s| s.wide),
            qs: None,
            rv: req.review.as_ref().map(|r| u64::from(r.kind)),
            rl: req.review.as_ref().map(|r| r.body.len() as u64),
            note: req
                .note
                .as_deref()
                .map(|n| fit_note(n, &TextProfile::DEFAULT)),
            la: diff.map(|r| r.added),
            lr: diff.map(|r| r.removed),
        };
        if !req.questions.is_empty() {
            fit_qs(&mut att, &req.questions, &TextProfile::DEFAULT, QS_BUDGET);
        }
        let raw = Raw {
            full_len: full.as_ref().map(|f| f.len() as u64),
            ..raw
        };
        g.pending.insert(
            rid,
            Pending {
                att: att.clone(),
                key: req.key,
                tool: req.tool,
                meanings: req.opts.into_iter().map(|(_, m)| m).collect(),
                tx,
                full: full.filter(|f| f.len() <= DETAIL_CAP),
                deadline: (!req.notice).then(|| Instant::now() + req.ttl),
                standing,
                questions: req.questions,
                review: req.review,
                drafts: HashMap::new(),
                raw,
            },
        );
        drop(g);
        self.registry.publish(Update::Attention(att));
        (rid, rx)
    }

    /// A device's answer. Unknown or already-settled `rid` → `stale`; a reply index outside
    /// the options → `denied`. On success the hook is released and devices get a `clear`.
    pub fn answer(
        &self,
        rid: u64,
        decision: Decision,
    ) -> Result<Outcome, (ResultErr, &'static str)> {
        let g = self.inner.lock().unwrap();
        let Some(p) = g.pending.get(&rid) else {
            return Err((ResultErr::Stale, "no pending request for rid"));
        };
        if p.att.acts == [Action::Focus] {
            return Err((ResultErr::Denied, "answer it in the terminal"));
        }
        let first = |want: fn(&Meaning) -> bool| p.meanings.iter().position(want);
        let outcome = match decision {
            Decision::Approve if p.att.kind == AttKind::Approval => {
                Outcome::of("allow", None, first(|m| matches!(m, Meaning::Allow)))
            }
            Decision::Grant(h) if p.att.kind == AttKind::Approval => match &p.standing {
                // the rule the device showed is the rule this request offers: hand back that entry only
                Some(s) if s.hash == h => Outcome {
                    permissions: Some(vec![s.entry.clone()]),
                    saved: Some(Saved {
                        rule: s.text.clone(),
                        scope: s.scope,
                        wide: s.wide,
                        key: p.key.clone(),
                    }),
                    ..Outcome::of("allow", None, first(|m| matches!(m, Meaning::Allow)))
                },
                Some(_) => return Err((ResultErr::Denied, "not the rule this request offers")),
                None => return Err((ResultErr::Denied, "no rule to save for this request")),
            },
            Decision::Deny if p.att.kind == AttKind::Approval => {
                Outcome::of("deny", None, first(|m| matches!(m, Meaning::Deny)))
            }
            Decision::Reply(i) => match p.meanings.get(i) {
                Some(Meaning::Allow) => Outcome::of("allow", None, Some(i)),
                Some(Meaning::Deny) => Outcome::of("deny", None, Some(i)),
                // AskUserQuestion's one question, from a device that knows no `qs`
                Some(Meaning::Answer(a)) => match p.questions.first() {
                    Some(q) => Outcome::answers(answer_of(q, q.picked(1 << i)), Some(i)),
                    None => Outcome::of("allow", Some(a.clone()), Some(i)),
                },
                None => return Err((ResultErr::Denied, "no such option")),
            },
            _ => return Err((ResultErr::Denied, "not a permission request")),
        };
        self.settle(g, rid, outcome)
    }

    /// Whether `rid` is open and takes a dictated answer.
    pub fn takes_dictation(&self, rid: u64) -> bool {
        let g = self.inner.lock().unwrap();
        g.pending
            .get(&rid)
            .is_some_and(|p| p.att.acts.contains(&Action::Dictate))
    }

    /// A device's dictated answer to a card that takes one (`Action::Dictate`).
    pub fn answer_text(
        &self,
        rid: u64,
        text: String,
    ) -> Result<Outcome, (ResultErr, &'static str)> {
        let g = self.inner.lock().unwrap();
        let Some(p) = g.pending.get(&rid) else {
            return Err((ResultErr::Stale, "no pending request for rid"));
        };
        if !p.att.acts.contains(&Action::Dictate) {
            return Err((ResultErr::Denied, "this card takes no dictation"));
        }
        let outcome = match p.questions.first() {
            // a lone text field is answered as it was before proto 0.32
            Some(q) if !q.typed() => Outcome::answers(answer_of(q, Value::String(text)), None),
            _ => Outcome::of("allow", Some(text), None),
        };
        self.settle(g, rid, outcome)
    }

    /// A device's answers to request `rid`'s questions (`cmd answer`, LAST-MESSAGE.md §3.2): per
    /// question, the options picked as a bit mask, a free answer's text (a transcript), or (bit `i`
    /// of `tx`, proto 0.32) the draft typed for it. Refused, with the request left open, unless there
    /// is one entry per question and each is exactly one of those: a pick of only its own options
    /// (one on a single choice, within `minItems` / `maxItems` on a list), or a non-blank text where a
    /// typed answer is allowed (a number where a number is asked). A refusal about one question
    /// names it (`qi`).
    pub fn answer_questions(
        &self,
        rid: u64,
        picks: &[u64],
        texts: &[Option<String>],
        tx: u64,
    ) -> Result<Outcome, Refusal> {
        let g = self.inner.lock().unwrap();
        let Some(p) = g.pending.get(&rid) else {
            return Err(Refusal::of(ResultErr::Stale, "no pending request for rid"));
        };
        if p.questions.is_empty() {
            return Err(Refusal::of(ResultErr::Denied, "no questions to answer"));
        }
        if picks.len() != p.questions.len() || texts.len() != picks.len() {
            return Err(Refusal::of(ResultErr::Denied, "one entry per question"));
        }
        if tx >> p.questions.len() != 0 {
            return Err(Refusal::of(ResultErr::Denied, "no such question"));
        }
        let mut answers = Map::new();
        for (i, ((q, &pick), text)) in p.questions.iter().zip(picks).zip(texts).enumerate() {
            let typed = tx & (1 << i) != 0;
            let value = if typed {
                if pick != 0 || text.is_some() {
                    return Err(Refusal::at(i, "a pick and a typed answer"));
                }
                if !q.typed() && !q.other {
                    return Err(Refusal::at(i, "no typed answer here"));
                }
                match p.drafts.get(&i).map(|d| d.trim()).filter(|d| !d.is_empty()) {
                    Some(d) => q.typed_value(d).map_err(|why| Refusal::at(i, why))?,
                    None => return Err(Refusal::at(i, "no typed answer")),
                }
            } else {
                match text.as_deref().map(str::trim) {
                    Some(_) if pick != 0 => return Err(Refusal::at(i, "a pick and a recording")),
                    Some("") => return Err(Refusal::at(i, "an empty answer")),
                    Some(t) => q.typed_value(t).map_err(|why| Refusal::at(i, why))?,
                    None if q.typed() => return Err(Refusal::at(i, "no typed answer")),
                    None if pick == 0 => return Err(Refusal::at(i, "nothing picked")),
                    None if pick >> q.options.len() != 0 => {
                        return Err(Refusal::at(i, "no such option"))
                    }
                    None if !q.multi && pick.count_ones() != 1 => {
                        return Err(Refusal::at(i, "one option on this question"))
                    }
                    None => match q.value {
                        Shape::List { min, max }
                            if !(min..=max).contains(&u64::from(pick.count_ones())) =>
                        {
                            return Err(Refusal::at(i, format!("pick {min} to {max}")))
                        }
                        _ => q.picked(pick),
                    },
                }
            };
            answers.insert(q.question.clone(), value);
        }
        self.settle(g, rid, Outcome::answers(answers, None))
            .map_err(|(err, why)| Refusal::of(err, why))
    }

    /// The text an answer keyboard for question `qi` of request `rid` starts from (proto 0.32): its
    /// draft so far, else its default, else nothing. `stale` when the request is not open (or is
    /// another session's), `denied` when the question takes no typed answer.
    pub fn draft_of(
        &self,
        rid: u64,
        qi: u64,
        sid: u64,
    ) -> Result<String, (ResultErr, &'static str)> {
        let g = self.inner.lock().unwrap();
        let Some(p) = g.pending.get(&rid).filter(|p| p.att.sid == sid) else {
            return Err((ResultErr::Stale, "no pending request for rid"));
        };
        let i = usize::try_from(qi).unwrap_or(usize::MAX);
        let Some(q) = p.questions.get(i) else {
            return Err((ResultErr::Denied, "no such question"));
        };
        if !q.typed() && !q.other {
            return Err((ResultErr::Denied, "no typed answer here"));
        }
        Ok(p.drafts
            .get(&i)
            .or(q.default_text.as_ref())
            .cloned()
            .unwrap_or_default())
    }

    /// Keeps `text` as the typed answer to question `qi` of request `rid` (empty: none). Nothing when
    /// the request has ended: its drafts went with it.
    pub fn set_draft(&self, rid: u64, qi: u64, text: String) {
        let mut g = self.inner.lock().unwrap();
        let Some(p) = g.pending.get_mut(&rid) else {
            return;
        };
        let Some(i) = usize::try_from(qi).ok().filter(|i| *i < p.questions.len()) else {
            return;
        };
        if text.trim().is_empty() {
            p.drafts.remove(&i);
        } else {
            p.drafts.insert(i, text);
        }
    }

    fn settle(
        &self,
        mut g: std::sync::MutexGuard<'_, Inner>,
        rid: u64,
        outcome: Outcome,
    ) -> Result<Outcome, (ResultErr, &'static str)> {
        let p = g.pending.remove(&rid).unwrap();
        let last = !g.pending.values().any(|q| q.att.sid == p.att.sid);
        drop(g);
        let (sid, held) = (p.att.sid, p.deadline.is_some());
        // The hook may already be gone; the clear still goes out, but the device is told.
        let delivered = p.tx.send(outcome.clone()).is_ok();
        self.registry.publish(Update::Clear(Clear {
            rid,
            why: ClearWhy::AnsweredDev,
        }));
        self.ended(sid, held && last, ClearWhy::AnsweredDev);
        if delivered {
            Ok(outcome)
        } else {
            Err((ResultErr::Stale, "hook gone"))
        }
    }

    /// Ends a request without a device decision (timeout, terminal answer, hook gone).
    /// True when `decision` on `rid` would grant permission (Approve, or a reply whose option
    /// means allow): the caller must then insist on a full hold, whichever op carried it.
    pub fn grants(&self, rid: u64, decision: &Decision) -> bool {
        let g = self.inner.lock().unwrap();
        let Some(p) = g.pending.get(&rid) else {
            return false;
        };
        match decision {
            Decision::Approve | Decision::Grant(_) => p.att.kind == AttKind::Approval,
            Decision::Deny => false,
            Decision::Reply(i) => matches!(p.meanings.get(*i), Some(Meaning::Allow)),
        }
    }

    pub fn cancel(&self, rid: u64, why: ClearWhy) -> bool {
        let (removed, last) = {
            let mut g = self.inner.lock().unwrap();
            let removed = g.pending.remove(&rid);
            let last = removed
                .as_ref()
                .is_some_and(|p| !g.pending.values().any(|q| q.att.sid == p.att.sid));
            (removed, last)
        };
        let Some(p) = removed else {
            return false;
        };
        self.registry.publish(Update::Clear(Clear { rid, why }));
        self.ended(p.att.sid, p.deadline.is_some() && last, why);
        true
    }

    /// After a request's clear: when it was session `sid`'s `last` open request (and not a notice,
    /// whose prompt the terminal holds), the session leaves `input` (Registry::leave_input),
    /// unless it was handed back to the PC (Open on PC), where the terminal shows it now.
    fn ended(&self, sid: u64, last: bool, why: ClearWhy) {
        if last && why != ClearWhy::HandedBack {
            self.registry.leave_input(sid);
        }
    }

    /// The terminal moved on (a later event from the same session, optionally for the same
    /// tool): whatever was pending there was answered on the PC. A tool's end also answers
    /// cards that name no tool (a prompt read off the screen), but not another tool's card.
    pub fn cancel_session(&self, key: &str, tool: Option<&str>) {
        let rids: Vec<u64> = self
            .inner
            .lock()
            .unwrap()
            .pending
            .iter()
            .filter(|(_, p)| {
                p.key == key && tool.is_none_or(|t| p.tool.as_deref().is_none_or(|pt| pt == t))
            })
            .map(|(rid, _)| *rid)
            .collect();
        for rid in rids {
            self.cancel(rid, ClearWhy::AnsweredPc);
        }
    }

    /// The session of open request `rid`.
    pub fn sid_of(&self, rid: u64) -> Option<u64> {
        self.inner
            .lock()
            .unwrap()
            .pending
            .get(&rid)
            .map(|p| p.att.sid)
    }

    /// Whether `sid` has a request waiting for an answer (typing into it is refused then).
    pub fn open_for(&self, sid: u64) -> bool {
        let g = self.inner.lock().unwrap();
        g.pending.values().any(|p| p.att.sid == sid)
    }

    /// `att` as a device with text profile `p` shows it (proto 0.33 `caps.tc`): its title, text,
    /// options and questions fit again from the uncut text, and the questions' budget raised to
    /// three quarters of the device's `max_msg`. Unchanged for a default profile or a request no
    /// longer pending.
    pub fn refit(&self, mut att: Attention, p: &TextProfile, max_msg: u64) -> Attention {
        if p.is_default() {
            return att;
        }
        let g = self.inner.lock().unwrap();
        let Some(pe) = g.pending.get(&att.rid) else {
            return att;
        };
        let raw = &pe.raw;
        att.title = raw.title.as_deref().map(|t| p.fit(t, Field::Title));
        att.text = raw.text.as_deref().map(|t| p.fit(t, Field::Text));
        if att.opts.is_some() {
            att.opts = Some(raw.opts.iter().map(|o| p.fit(o, Field::Opt)).collect());
        }
        if att.note.is_some() {
            att.note = raw.note.as_deref().map(|n| fit_note(n, p));
        }
        // `len`: the reader's text is not all in the preview
        if att.len.is_some() || raw.full_len.is_some() {
            let whole = match (&pe.full, &att.text) {
                (Some(f), Some(t)) => f == t,
                _ => false,
            };
            att.len = raw.full_len.filter(|_| !whole);
        }
        if att.qs.is_some() && !pe.questions.is_empty() {
            let budget = QS_BUDGET.max(usize::try_from(max_msg / 4 * 3).unwrap_or(usize::MAX));
            fit_qs(&mut att, &pe.questions, p, budget);
        }
        att
    }

    /// Open requests, for a device that connects while they are pending: `left` is what remains of
    /// each window now, so a watch that reconnects mid-window counts down from the right place.
    pub fn pending(&self) -> Vec<Attention> {
        let g = self.inner.lock().unwrap();
        let now = Instant::now();
        let mut v: Vec<Attention> = g
            .pending
            .values()
            .map(|p| {
                let mut a = p.att.clone();
                if let Some(d) = p.deadline {
                    a.left = Some(d.saturating_duration_since(now).as_millis() as u64);
                }
                a
            })
            .collect();
        v.sort_by_key(|a| a.rid);
        v
    }

    /// The full text of open request `rid`, for a device's `detail` (ANSWER-WINDOW.md §4): `stale`
    /// when it is no longer open, `denied` past [`DETAIL_CAP`] or when it has no text.
    pub fn detail(&self, rid: u64) -> Result<(u64, String), (ResultErr, &'static str)> {
        let g = self.inner.lock().unwrap();
        let Some(p) = g.pending.get(&rid) else {
            return Err((ResultErr::Stale, "no pending request for rid"));
        };
        match (&p.full, p.att.len) {
            (Some(f), _) => Ok((p.att.sid, f.clone())),
            (None, Some(_)) => Err((ResultErr::Denied, "too long for the watch")),
            (None, None) => Err((ResultErr::Denied, "no text")),
        }
    }

    /// The review body of open request `rid`, for a device's `cmd review` (proto 0.30, REVIEW.md):
    /// its session, kind and body. `stale` when it is no longer open, `denied` when it has none.
    pub fn review(&self, rid: u64) -> Result<(u64, ReviewKind, String), (ResultErr, &'static str)> {
        let g = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(p) = g.pending.get(&rid) else {
            return Err((ResultErr::Stale, "no pending request for rid"));
        };
        match &p.review {
            Some(r) => Ok((p.att.sid, r.kind, r.body.clone())),
            None => Err((ResultErr::Denied, "no review")),
        }
    }

    /// The device's Open on PC on request `rid` (proto 0.11): the hook is released with no decision at
    /// once, so the terminal shows its own prompt now instead of at the end of the window. Never an
    /// answer: the same as the window running out. False when `rid` is not open.
    pub fn hand_back(&self, rid: u64, sid: Option<u64>) -> bool {
        let mine = {
            let g = self.inner.lock().unwrap();
            g.pending
                .get(&rid)
                .is_some_and(|p| sid.is_none_or(|s| s == p.att.sid))
        };
        mine && self.cancel(rid, ClearWhy::HandedBack)
    }
}

/// How long a notice card (a question only the terminal can answer) may stay up if the session
/// never moves on; normally the next hook event clears it.
pub const NOTICE_TTL: Duration = Duration::from_secs(600);

/// Builds the request a blocking hook line describes, or `None` when the watch cannot answer
/// it (then the hook gets `none` at once and the agent prompts as usual).
pub fn request_of(
    sid: u64,
    key: String,
    agent: &str,
    event: &str,
    payload: &Value,
    ttl: Duration,
) -> Option<Request> {
    if agent == "copilot" {
        // held only for a session with no terminal (copilot_desktop.rs); Approve / Deny, no standing
        // rule: Copilot's hook has no field for one
        if event == crate::window::COPILOT_PRE_TOOL {
            return match payload["toolName"].as_str() {
                Some("ask_user") => copilot_question_request(sid, key, &payload["toolArgs"], ttl),
                _ => None,
            };
        }
        if event != crate::window::COPILOT_PERMISSION {
            return None;
        }
        let tool = payload["toolName"].as_str().map(str::to_owned);
        let input = crate::copilot_desktop::tool_input(payload);
        let tool_name = tool.as_deref().unwrap_or("tool");
        let (title, text) = describe_copilot_tool(tool_name, &input);
        let review = crate::review::of(tool_name, &input);
        let note = crate::review::note_of(tool_name, &input);
        return Some(Request {
            sid,
            key,
            tool,
            kind: AttKind::Approval,
            title: Some(title),
            text,
            opts: Vec::new(),
            ttl,
            focus_only: false,
            dictate: false,
            notice: false,
            standing: None,
            questions: Vec::new(),
            review,
            note,
        });
    }
    if agent != "claude" {
        return None;
    }
    let tool = payload["tool_name"].as_str().map(str::to_owned);
    let input = &payload["tool_input"];
    match event.to_ascii_lowercase().as_str() {
        // Claude Code asks AskUserQuestion's questions through PermissionRequest; the answers go back
        // in `updatedInput` (LAST-MESSAGE.md §3). Its PreToolUse holds nothing (an older hook that still
        // waits on it gets no decision at once), so a question is never held twice.
        "permissionrequest" if tool.as_deref() == Some("AskUserQuestion") => {
            question_request(sid, key, tool, input, ttl)
        }
        "permissionrequest" => {
            let tool_name = tool.as_deref().unwrap_or("Tool");
            let review = crate::review::of(tool_name, input);
            // a plan to review is shown as its text, not as the tool call's JSON (REVIEW.md)
            let (title, text) = match &review {
                Some(r) if r.kind == ReviewKind::Plan => {
                    ("Review plan".to_owned(), Some(r.body.clone()))
                }
                _ => describe_tool(tool_name, input),
            };
            let note = crate::review::note_of(tool_name, input);
            // Approve / Deny, and "Always allow" when Claude Code suggests a rule the watch can show in
            // full (standing.rs). Before 0.13 this was a "Yes, don't ask again" option that applied every
            // suggestion unseen, a permission mode change included.
            Some(Request {
                sid,
                key,
                tool,
                kind: AttKind::Approval,
                title: Some(title),
                text,
                opts: Vec::new(),
                ttl,
                focus_only: false,
                dictate: false,
                notice: false,
                standing: crate::standing::pick(payload),
                questions: Vec::new(),
                review,
                note,
            })
        }
        _ => None,
    }
}

/// AskUserQuestion's request: every question for a device that answers them (`qs`), and for an older
/// one the options of a lone single-choice question (`opts`, as the old PreToolUse path offered) or
/// Open on PC only. A malformed question (no options, more than four of anything, two alike) is a
/// notice: shown with Open on PC while the terminal asks at once.
fn question_request(
    sid: u64,
    key: String,
    tool: Option<String>,
    input: &Value,
    ttl: Duration,
) -> Option<Request> {
    let qs = input["questions"].as_array().filter(|a| !a.is_empty())?;
    let header = |q: &Value| {
        q["header"]
            .as_str()
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .unwrap_or("Question")
            .to_owned()
    };
    let title = if qs.len() > 1 {
        format!("{} questions", qs.len())
    } else {
        header(&qs[0])
    };
    let parse = |q: &Value| {
        let question = q["question"].as_str().filter(|t| !t.trim().is_empty())?;
        let options = q["options"]
            .as_array()
            .filter(|o| (1..=4).contains(&o.len()))?
            .iter()
            .map(|o| {
                let label = o["label"].as_str().filter(|l| !l.trim().is_empty())?;
                Some((
                    label.to_owned(),
                    o["description"].as_str().map(str::to_owned),
                ))
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Question::choice(
            header(q),
            question.to_owned(),
            options,
            q["multiSelect"].as_bool() == Some(true),
        ))
    };
    let questions = (qs.len() <= 4)
        .then(|| qs.iter().map(parse).collect::<Option<Vec<_>>>())
        .flatten()
        // answers are keyed by the question's text: two alike could not both be answered
        .filter(|v| {
            v.iter()
                .enumerate()
                .all(|(i, q)| v[..i].iter().all(|o| o.question != q.question))
        });
    let Some(questions) = questions else {
        let first = &qs[0];
        let multi = first["multiSelect"].as_bool() == Some(true);
        return Some(Request {
            sid,
            key,
            tool,
            kind: AttKind::Question,
            title: Some(title),
            text: first["question"].as_str().map(|t| {
                let how = if multi { "pick" } else { "answer" };
                format!("{t} ({how} on the PC)")
            }),
            opts: Vec::new(),
            ttl: NOTICE_TTL,
            focus_only: true,
            dictate: false,
            notice: true,
            standing: None,
            questions: Vec::new(),
            review: None,
            note: None,
        });
    };
    let single = match questions.as_slice() {
        [q] if !q.multi => Some(q),
        _ => None,
    };
    let opts = single
        .map(|q| {
            q.options
                .iter()
                .map(|(l, _)| (l.clone(), Meaning::Answer(l.clone())))
                .collect()
        })
        .unwrap_or_default();
    Some(Request {
        sid,
        key,
        tool,
        kind: AttKind::Question,
        title: Some(title),
        text: Some(questions[0].question.clone()),
        opts,
        ttl,
        focus_only: single.is_none(),
        dictate: single.is_some(),
        notice: false,
        standing: None,
        questions,
        review: None,
        note: None,
    })
}

/// Copilot's `ask_user` (`toolArgs`: `message` + `requestedSchema`) held for a session with no
/// terminal: its answers go back in the `preToolUse` deny reason (agentlink-hook). One question per
/// field, in schema order (proto 0.32): choices (`enum` / `oneOf`), yes or no (`boolean`), several
/// choices (`array` of `enum` / `anyOf`), text (`string`) or a number; at most eight fields of eight
/// choices, keyed by field title, else key (a lone field by the message). A lone text or number field
/// is also dictated, as before proto 0.32. Any other field is `None`: the app asks. Whether a linked
/// device can show the form is [`Broker::shows`].
fn copilot_question_request(
    sid: u64,
    key: String,
    tool_args: &Value,
    ttl: Duration,
) -> Option<Request> {
    let parsed;
    let args = match tool_args.as_str() {
        Some(s) => {
            parsed = serde_json::from_str::<Value>(s).ok()?;
            &parsed
        }
        None => tool_args,
    };
    let message = args["message"].as_str().map_or("", str::trim);
    let props = args["requestedSchema"]["properties"]
        .as_object()
        .filter(|p| (1..=QS_MAX).contains(&p.len()))?;
    let name = |k: &str, f: &Value| {
        f["title"]
            .as_str()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .unwrap_or(k)
            .to_owned()
    };
    let questions = props
        .iter()
        .map(|(k, f)| {
            let n = name(k, f);
            let question = if props.len() == 1 && !message.is_empty() {
                message.to_owned()
            } else {
                n.clone()
            };
            copilot_field(n, question, f)
        })
        .collect::<Option<Vec<_>>>()?;
    // answers are keyed by the question's text: two alike could not both be answered
    if (1..questions.len()).any(|i| {
        questions[..i]
            .iter()
            .any(|o| o.question == questions[i].question)
    }) {
        return None;
    }
    let title = match questions.as_slice() {
        [q] => q.header.clone(),
        v => format!("{} questions", v.len()),
    };
    let text = if message.is_empty() {
        questions[0].question.clone()
    } else {
        message.to_owned()
    };
    let single = match questions.as_slice() {
        [q] if !q.multi && !q.typed() => Some(q),
        _ => None,
    };
    let opts = single
        .map(|q| {
            q.options
                .iter()
                .map(|(l, _)| (l.clone(), Meaning::Answer(l.clone())))
                .collect()
        })
        .unwrap_or_default();
    let lone_text = matches!(questions.as_slice(), [q] if q.typed());
    Some(Request {
        sid,
        key,
        tool: Some("ask_user".into()),
        kind: AttKind::Question,
        title: Some(title),
        text: Some(text),
        opts,
        ttl,
        focus_only: single.is_none() && !lone_text,
        dictate: single.is_some() || lone_text,
        notice: false,
        standing: None,
        questions,
        review: None,
        note: None,
    })
}

/// One field of a Copilot `ask_user` form as a question, or `None` for a kind no device shows.
fn copilot_field(header: String, question: String, f: &Value) -> Option<Question> {
    let mut q = Question {
        header,
        question,
        options: Vec::new(),
        multi: false,
        kind: QKind::Choice,
        default_picks: 0,
        default_text: None,
        // Copilot's app offers "Other" under every choice
        other: true,
        value: Shape::Text,
    };
    let default = &f["default"];
    let labels = |v: &Value| -> Option<Vec<(String, String)>> {
        // (label, value): title else const for `oneOf` / `anyOf`
        let l: Vec<(String, String)> = if let Some(e) = v["enum"].as_array() {
            e.iter()
                .map(|x| x.as_str().map(|s| (s.to_owned(), s.to_owned())))
                .collect::<Option<_>>()?
        } else if let Some(o) = v["oneOf"].as_array().or(v["anyOf"].as_array()) {
            o.iter()
                .map(|x| {
                    let c = x["const"].as_str();
                    let t = x["title"].as_str().or(c)?;
                    Some((t.to_owned(), c.unwrap_or(t).to_owned()))
                })
                .collect::<Option<_>>()?
        } else {
            return Some(Vec::new());
        };
        Some(l)
    };
    let bit_of = |opts: &[(String, String)], d: &Value| {
        d.as_str()
            .and_then(|d| opts.iter().position(|(l, v)| v == d || l == d))
            .map_or(0, |i| 1u64 << i)
    };
    let ty = f["type"].as_str();
    match ty {
        Some("boolean") => {
            q.kind = QKind::Bool;
            q.options = vec![("Yes".into(), None), ("No".into(), None)];
            q.value = Shape::Bool;
            q.default_picks = default.as_bool().map_or(0, |b| if b { 1 } else { 2 });
        }
        Some("array") => {
            let opts = labels(&f["items"])?;
            if opts.is_empty() {
                return None;
            }
            q.multi = true;
            q.default_picks = default
                .as_array()
                .map_or(0, |a| a.iter().fold(0, |m, d| m | bit_of(&opts, d)));
            q.options = opts.into_iter().map(|(l, _)| (l, None)).collect();
            let n = q.options.len() as u64;
            let min = f["minItems"].as_u64().unwrap_or(1).max(1);
            let max = f["maxItems"].as_u64().unwrap_or(n).min(n);
            if min > max {
                return None;
            }
            q.value = Shape::List { min, max };
        }
        None | Some("string") => {
            let opts = labels(f)?;
            if opts.is_empty() {
                q.kind = QKind::Text;
                q.other = false;
                q.default_text = default
                    .as_str()
                    .map(str::to_owned)
                    .filter(|d| !d.is_empty());
            } else {
                q.default_picks = bit_of(&opts, default);
                q.options = opts.into_iter().map(|(l, _)| (l, None)).collect();
            }
        }
        Some(t @ ("number" | "integer")) => {
            q.kind = QKind::Number;
            q.other = false;
            q.value = Shape::Number {
                integer: t == "integer",
            };
            q.default_text = default.as_number().map(ToString::to_string);
        }
        _ => return None,
    }
    if q.options.len() > QS_MAX || q.options.iter().any(|(l, _)| l.trim().is_empty()) {
        return None;
    }
    Some(q)
}

/// `{question: answer}` for a request's one question.
fn answer_of(q: &Question, answer: Value) -> Map<String, Value> {
    Map::from_iter([(q.question.clone(), answer)])
}

/// `qs` as the watch shows it: each part tidied and clipped to its byte limit, descriptions at most
/// `desc` bytes (0 = none).
fn ask_qs(questions: &[Question], desc: usize, p: &TextProfile) -> Vec<AskQ> {
    let fit = |s: &str, f: Field| p.fit(&tidy(s), f);
    questions
        .iter()
        .map(|q| AskQ {
            h: fit(&q.header, Field::AskHeader),
            q: fit(&q.question, Field::AskQuestion),
            o: q.options
                .iter()
                .map(|(l, d)| AskOpt {
                    l: fit(l, Field::AskLabel),
                    d: d.as_deref()
                        .filter(|_| desc > 0)
                        .map(|d| match p.unicode() {
                            true => limits::cut(&tidy(d), desc),
                            false => crate::text::fit(&tidy(d), desc),
                        })
                        .filter(|d| !d.is_empty()),
                })
                .collect(),
            m: q.multi.then_some(true),
            qk: (q.kind != QKind::Choice).then_some(q.kind),
            df: (q.default_picks != 0).then_some(q.default_picks),
            dt: q
                .default_text
                .as_deref()
                .map(|t| clip(t, QS_DEFAULT))
                .filter(|t| !t.is_empty()),
            ot: (q.other && !q.typed()).then_some(true),
        })
        .collect()
}

/// The agent's note `n` (`review::note_of`) as a device with profile `p` shows it: [`NOTE_MAX`]
/// bytes, drawable for latin1, only tidied for unicode. Its length is not in `caps.tc`.
///
/// [`NOTE_MAX`]: crate::review::NOTE_MAX
fn fit_note(n: &str, p: &TextProfile) -> String {
    use crate::review::NOTE_MAX;
    if p.unicode() {
        limits::cut(&tidy(n), NOTE_MAX)
    } else {
        fit(n, NOTE_MAX)
    }
}

/// `s` cut to at most `max` bytes on a character boundary.
fn clip(s: &str, max: usize) -> String {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

/// Whether `req`'s questions, without descriptions, fit the [`QS_BUDGET`] of an attention.
fn qs_fit(req: &Request, qs: &[AskQ]) -> bool {
    let att = Attention {
        rid: u64::from(u32::MAX),
        sid: req.sid,
        kind: req.kind,
        title: req.title.as_deref().map(|t| fit(&tidy(t), limits::TITLE)),
        text: req.text.as_deref().map(|t| fit(&tidy(t), limits::TEXT)),
        opts: None,
        acts: vec![Action::Focus, Action::Reply, Action::Dictate],
        exp: Some(u64::from(u32::MAX)),
        grant_mask: None,
        left: Some(u64::from(u32::MAX)),
        win: Some(u64::from(u32::MAX)),
        len: Some(u64::from(u32::MAX)),
        hush: None,
        rule: None,
        scope: None,
        wide: None,
        qs: Some(qs.to_vec()),
        rv: None,
        rl: None,
        note: req
            .note
            .as_deref()
            .map(|n| fit_note(n, &TextProfile::DEFAULT)),
        la: None,
        lr: None,
    };
    Envelope::new(u64::from(u32::MAX), Message::Attention(att))
        .to_bytes()
        .is_ok_and(|b| b.len() <= QS_BUDGET)
}

/// Sets `att.qs` as a device with profile `p` shows it, shortening and then dropping the
/// descriptions until the encoded attention fits `budget` ([`QS_BUDGET`] for the watch).
fn fit_qs(att: &mut Attention, questions: &[Question], p: &TextProfile, budget: usize) {
    let desc = p.limit(Field::AskDesc);
    // the watch's steps: 120, 60, none
    let short = if p.is_default() {
        QS_DESC_SHORT
    } else {
        desc / 2
    };
    for desc in [desc, short, 0] {
        att.qs = Some(ask_qs(questions, desc, p));
        let len = Envelope::new(u64::from(u32::MAX), Message::Attention(att.clone()))
            .to_bytes()
            .map_or(usize::MAX, |b| b.len());
        if len <= budget {
            return;
        }
    }
}

/// A watch-sized description of a tool call: what kind of thing, and the one detail that matters.
fn describe_tool(tool: &str, input: &Value) -> (String, Option<String>) {
    let s = |k: &str| input[k].as_str().map(str::to_owned);
    match tool {
        "Bash" => ("Run shell command".into(), s("command")),
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => ("Edit file".into(), s("file_path")),
        "Read" => ("Read file".into(), s("file_path")),
        "WebFetch" => ("Fetch URL".into(), s("url")),
        "WebSearch" => ("Search the web".into(), s("query")),
        "Glob" | "Grep" => ("Search files".into(), s("pattern")),
        t => (
            t.to_owned(),
            input
                .as_object()
                .filter(|m| !m.is_empty())
                .map(|_| input.to_string()),
        ),
    }
}

/// Card title and text for a Copilot tool (its tool names are lower-case: `bash`, `edit`, `view`, ..).
fn describe_copilot_tool(tool: &str, input: &Value) -> (String, Option<String>) {
    let s = |k: &str| input[k].as_str().map(str::to_owned);
    match tool {
        "bash" | "powershell" | "shell" => ("Run shell command".into(), s("command")),
        "edit" | "create" | "write" | "str_replace_editor" | "apply_patch" => {
            ("Edit file".into(), s("path").or_else(|| s("file_path")))
        }
        "view" | "read" => ("Read file".into(), s("path").or_else(|| s("file_path"))),
        "web_fetch" | "fetch" => ("Fetch URL".into(), s("url")),
        t => describe_tool(t, input),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trace::Trace;
    use serde_json::json;

    fn broker() -> (Arc<Broker>, tokio::sync::broadcast::Receiver<Update>) {
        let reg = Arc::new(Registry::new(Trace::null()));
        let (_, rx) = reg.subscribe();
        (Arc::new(Broker::new(reg)), rx)
    }

    static SUGGESTION: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
        json!({"type": "addRules", "rules": [{"toolName": "Bash", "ruleContent": "npm test:*"}],
               "behavior": "allow", "destination": "localSettings"})
    });

    fn claude_req(tool: &str, input: &Value) -> Request {
        let payload = json!({"tool_name": tool, "tool_input": input});
        request_of(
            2,
            "claude:s".into(),
            "claude",
            "PermissionRequest",
            &payload,
            Duration::from_mins(1),
        )
        .unwrap()
    }

    #[test]
    fn a_plan_is_reviewed_as_its_text_and_an_edit_as_a_diff() {
        let (b, _rx) = broker();
        let plan = "# Retry\n\n1. Add a **step** counter\n2. Test it";
        let req = claude_req("ExitPlanMode", &json!({"plan": plan}));
        assert_eq!(req.title.as_deref(), Some("Review plan"));
        assert!(req.text.as_deref().unwrap().starts_with("Retry"));
        let (rid, _w) = b.open(req);
        let a = b.pending().pop().unwrap();
        assert_eq!(
            (a.rv, a.la, a.lr),
            (Some(2), None, None),
            "no line counts for a plan"
        );
        let (sid, kind, body) = b.review(rid).unwrap();
        assert_eq!((sid, kind), (2, ReviewKind::Plan));
        assert_eq!(a.rl, Some(body.len() as u64));
        // a plan that is not a string: today's card, no review
        let req = claude_req("ExitPlanMode", &json!({"plan": {"x": 1}}));
        assert_eq!(
            (req.title.as_deref(), req.review.is_none()),
            (Some("ExitPlanMode"), true)
        );
        // an edit: the path as text, a diff with counts
        let (rid, _w) = b.open(claude_req(
            "Edit",
            &json!({"file_path": "a.rs", "old_string": "a", "new_string": "b\nc"}),
        ));
        let a = b.pending().into_iter().find(|a| a.rid == rid).unwrap();
        assert_eq!(a.text.as_deref(), Some("a.rs"));
        assert_eq!(
            (a.rv, a.la, a.lr, a.note),
            (Some(1), Some(2), Some(1), None)
        );
        assert_eq!(b.review(rid).unwrap().2, "a.rs\n@\n-a\n+b\n+c\n");
        // a shell command: a note, no review
        let (rid, _w) = b.open(claude_req(
            "Bash",
            &json!({"command": "npm test", "description": "Run the tests"}),
        ));
        let a = b.pending().into_iter().find(|a| a.rid == rid).unwrap();
        assert_eq!((a.rv, a.note.as_deref()), (None, Some("Run the tests")));
        assert_eq!(b.review(rid).unwrap_err().0, ResultErr::Denied);
        assert_eq!(b.review(rid + 1000).unwrap_err().0, ResultErr::Stale);
    }

    fn perm(suggest: bool) -> Request {
        let payload = json!({"tool_name": "Bash", "tool_input": {"command": "npm test"},
                             "permission_suggestions": if suggest { json!([SUGGESTION.clone()]) } else { json!([]) }});
        request_of(
            2,
            "claude:s".into(),
            "claude",
            "PermissionRequest",
            &payload,
            Duration::from_secs(15),
        )
        .unwrap()
    }

    #[test]
    fn a_hushed_request_is_still_a_whole_card_and_stays_hushed_when_re_sent() {
        let (b, mut rx) = broker();
        let (rid, _w) = b.open_with(perm(true), true);
        let Update::Attention(a) = next_update(&mut rx) else {
            panic!("an attention")
        };
        assert_eq!(a.hush, Some(true));
        // nothing else about the card changes: same actions, options and window as an unhushed one
        let (_, _w2) = b.open(perm(true));
        let Update::Attention(plain) = next_update(&mut rx) else {
            panic!("an attention")
        };
        assert_eq!(plain.hush, None, "never sent as false");
        assert_eq!(
            (&a.acts, &a.opts, a.grant_mask),
            (&plain.acts, &plain.opts, plain.grant_mask)
        );
        assert_eq!(a.win, plain.win);
        // a device that connects later still gets the hush (and the answer is still possible)
        let again = b.pending().into_iter().find(|p| p.rid == rid).unwrap();
        assert_eq!(again.hush, Some(true));
    }

    fn next_update(rx: &mut tokio::sync::broadcast::Receiver<Update>) -> Update {
        rx.try_recv().expect("an update")
    }

    #[tokio::test]
    async fn a_new_daemon_run_does_not_reuse_old_rids() {
        // Issue 20261109-1173: the watch may still hold a card from the previous run, and its
        // answer names only the rid.
        let (old, _rx1) = broker();
        let (old_rid, _w1) = old.open(perm(false));
        let (new, _rx2) = broker();
        let (new_rid, _w2) = new.open(perm(false));
        assert_ne!(old_rid, new_rid);
        assert!(
            new_rid > 0 && new_rid <= u64::from(u32::MAX),
            "fits the device's u32 rid"
        );
        assert!(matches!(
            new.answer(old_rid, Decision::Approve),
            Err((ResultErr::Stale, _))
        ));
        assert_eq!(new.pending().len(), 1, "the new request is untouched");
    }

    fn ask(questions: Value) -> Option<Request> {
        request_of(
            1,
            "claude:s".into(),
            "claude",
            "PermissionRequest",
            &json!({"tool_name": "AskUserQuestion", "tool_input": {"questions": questions}}),
            Duration::from_secs(15),
        )
    }

    fn two_questions() -> Value {
        json!([
            {"question": "Which framework?", "header": "Framework", "multiSelect": false,
             "options": [{"label": "React", "description": "Component model"}, {"label": "Vue"}]},
            {"question": "Which parts?", "header": "Parts", "multiSelect": true,
             "options": [{"label": "Router"}, {"label": "Store"}, {"label": "Tests"}]}])
    }

    #[test]
    fn showing_a_question_is_not_an_approval() {
        let r = ask(
            json!([{"question": "Which?", "header": "Pick", "multiSelect": false,
            "options": [{"label": "A"}, {"label": "B"}]}]),
        )
        .unwrap();
        assert_eq!(r.kind, AttKind::Question, "never an approval card");
        assert!(r.standing.is_none());
        // its PreToolUse holds nothing: the PermissionRequest is the one request
        let payload = json!({"tool_name": "AskUserQuestion", "tool_input": {"questions": [
            {"question": "Which?", "options": [{"label": "A"}]}]}});
        assert!(request_of(
            2,
            "claude:s".into(),
            "claude",
            "PreToolUse",
            &payload,
            Duration::from_secs(15)
        )
        .is_none());
    }

    #[tokio::test]
    async fn approve_releases_hook_and_clears_device() {
        let (b, mut rx) = broker();
        let (rid, wait) = b.open(perm(false));
        let Update::Attention(att) = next_update(&mut rx) else {
            panic!()
        };
        assert_eq!((att.rid, att.sid, att.kind), (rid, 2, AttKind::Approval));
        assert_eq!(att.title.as_deref(), Some("Run shell command"));
        assert_eq!(att.text.as_deref(), Some("npm test"));
        assert!(att.opts.is_none() && att.grant_mask.is_none());
        assert_eq!(att.acts, vec![Action::Approve, Action::Deny, Action::Focus]);

        let out = b.answer(rid, Decision::Approve).unwrap();
        assert_eq!(out.decision, "allow");
        assert_eq!(wait.await.unwrap(), out, "the hook gets the same outcome");
        let Update::Clear(c) = next_update(&mut rx) else {
            panic!()
        };
        assert_eq!((c.rid, c.why), (rid, ClearWhy::AnsweredDev));
        assert!(b.pending().is_empty());
    }

    #[tokio::test]
    async fn deny_and_reply_map_to_the_agents_choices() {
        let (b, mut rx) = broker();
        let mut r = perm(false);
        r.opts = vec![("Yes".into(), Meaning::Allow), ("No".into(), Meaning::Deny)];
        let (rid, wait) = b.open(r.clone());
        let Update::Attention(att) = next_update(&mut rx) else {
            panic!()
        };
        assert_eq!(
            att.opts.as_deref(),
            Some(&["Yes".to_owned(), "No".into()][..])
        );
        assert_eq!(att.grant_mask, Some(0b01));
        assert!(att.acts.contains(&Action::Reply));
        let out = b.answer(rid, Decision::Reply(0)).unwrap();
        assert_eq!((out.decision, &out.permissions), ("allow", &None));
        assert_eq!(wait.await.unwrap(), out);

        let (rid, wait) = b.open(r.clone());
        assert_eq!(b.answer(rid, Decision::Reply(1)).unwrap().decision, "deny");
        assert_eq!(wait.await.unwrap().decision, "deny");

        let (rid, wait) = b.open(perm(false));
        assert_eq!(b.answer(rid, Decision::Deny).unwrap().decision, "deny");
        assert_eq!(wait.await.unwrap().decision, "deny");

        let (rid, _wait) = b.open(r);
        assert_eq!(
            b.answer(rid, Decision::Reply(7)).unwrap_err().0,
            ResultErr::Denied
        );
        assert_eq!(b.pending().len(), 1, "a bad index leaves the request open");
    }

    #[tokio::test]
    async fn a_standing_rule_is_offered_and_granted_verbatim() {
        let (b, mut rx) = broker();
        let (rid, wait) = b.open(perm(true));
        let Update::Attention(att) = next_update(&mut rx) else {
            panic!()
        };
        // no options: Approve / Deny, and the rule with its scope and breadth
        assert!(att.opts.is_none() && att.grant_mask.is_none());
        assert_eq!(att.acts, vec![Action::Approve, Action::Deny, Action::Focus]);
        assert_eq!(att.rule.as_deref(), Some("Bash(npm test:*)"));
        assert_eq!(
            (att.scope, att.wide),
            (Some(RuleScope::Project), Some(true))
        );
        let h = crate::standing::hash("Bash(npm test:*)", RuleScope::Project, true);
        assert!(
            b.grants(rid, &Decision::Grant(h)),
            "a grant needs the full hold"
        );
        let out = b.answer(rid, Decision::Grant(h)).unwrap();
        assert_eq!(out.decision, "allow");
        assert_eq!(out.permissions, Some(vec![SUGGESTION.clone()]));
        let saved = out.saved.clone().unwrap();
        assert_eq!(
            (saved.rule.as_str(), saved.scope, saved.key.as_str()),
            ("Bash(npm test:*)", RuleScope::Project, "claude:s")
        );
        let to_hook = wait.await.unwrap();
        assert_eq!(to_hook, out);
        // what the hook reads: allow plus the one entry; the audit record is not in it
        let line = serde_json::to_value(&to_hook).unwrap();
        assert_eq!(
            line,
            json!({"decision": "allow", "permissions": [SUGGESTION.clone()]})
        );
        // answered: a second grant is stale
        assert_eq!(
            b.answer(rid, Decision::Grant(h)).unwrap_err().0,
            ResultErr::Stale
        );
    }

    #[tokio::test]
    async fn a_plain_approve_on_a_rule_request_saves_nothing() {
        let (b, _rx) = broker();
        let (rid, wait) = b.open(perm(true));
        let out = b.answer(rid, Decision::Approve).unwrap();
        assert_eq!((out.permissions, out.saved), (None, None));
        assert_eq!(
            serde_json::to_value(wait.await.unwrap()).unwrap(),
            json!({"decision": "allow"})
        );
    }

    #[tokio::test]
    async fn a_grant_must_name_the_rule_this_request_offers() {
        let (b, _rx) = broker();
        let (a, _wa) = b.open(perm(true));
        let mut other = perm(false);
        other.standing = crate::standing::pick(&json!({"permission_suggestions": [
            {"type": "addRules", "rules": [{"toolName": "Bash", "ruleContent": "rm -rf build"}],
             "behavior": "allow", "destination": "session"}]}));
        let (o, wo) = b.open(other);
        let ha = crate::standing::hash("Bash(npm test:*)", RuleScope::Project, true);
        let ho = crate::standing::hash("Bash(rm -rf build)", RuleScope::Session, false);
        // the rule swapped between what was shown and what is held: denied, both still open
        assert_eq!(
            b.answer(o, Decision::Grant(ha)).unwrap_err().0,
            ResultErr::Denied
        );
        assert_eq!(
            b.answer(a, Decision::Grant(ho)).unwrap_err().0,
            ResultErr::Denied
        );
        // the same text with another scope or breadth is another rule
        let wrong_scope = crate::standing::hash("Bash(npm test:*)", RuleScope::Session, true);
        assert_eq!(
            b.answer(a, Decision::Grant(wrong_scope)).unwrap_err().0,
            ResultErr::Denied
        );
        assert_eq!(b.pending().len(), 2);
        // its own hash grants its own entry
        assert_eq!(
            b.answer(o, Decision::Grant(ho))
                .unwrap()
                .permissions
                .unwrap()[0]["rules"][0]["ruleContent"],
            "rm -rf build"
        );
        assert_eq!(wo.await.unwrap().decision, "allow");
        // a request with no rule cannot be granted one
        let (plain, _wp) = b.open(perm(false));
        assert_eq!(
            b.answer(plain, Decision::Grant(ha)).unwrap_err().0,
            ResultErr::Denied
        );
        // an unknown rid is stale
        assert_eq!(
            b.answer(u64::from(u32::MAX), Decision::Grant(ha))
                .unwrap_err()
                .0,
            ResultErr::Stale
        );
    }

    #[tokio::test]
    async fn a_grant_after_the_window_or_the_hand_back_is_stale() {
        let (b, _rx) = broker();
        let h = crate::standing::hash("Bash(npm test:*)", RuleScope::Project, true);
        let (rid, wait) = b.open(perm(true));
        assert!(b.cancel(rid, ClearWhy::Expired));
        assert_eq!(
            b.answer(rid, Decision::Grant(h)).unwrap_err().0,
            ResultErr::Stale
        );
        assert!(!b.grants(rid, &Decision::Grant(h)));
        assert!(wait.await.is_err(), "no decision reaches the hook");
        let (rid, wait) = b.open(perm(true));
        assert!(b.hand_back(rid, Some(2)));
        assert_eq!(
            b.answer(rid, Decision::Grant(h)).unwrap_err().0,
            ResultErr::Stale
        );
        assert!(wait.await.is_err());
        // the terminal answered (a later event from the session)
        let (rid, _wait) = b.open(perm(true));
        b.cancel_session("claude:s", None);
        assert_eq!(
            b.answer(rid, Decision::Grant(h)).unwrap_err().0,
            ResultErr::Stale
        );
    }

    #[test]
    fn only_a_request_the_device_can_approve_carries_a_rule() {
        let (b, _rx) = broker();
        let mut r = perm(true);
        r.focus_only = true;
        let (_, _w) = b.open(r);
        let mut q = perm(true);
        q.kind = AttKind::Question;
        let (_, _w2) = b.open(q);
        assert!(b
            .pending()
            .iter()
            .all(|a| a.rule.is_none() && a.scope.is_none() && a.wide.is_none()));
        // and the old "Yes, don't ask again" option is gone
        let r = perm(true);
        assert!(r.opts.is_empty() && r.standing.is_some());
    }

    #[tokio::test]
    async fn an_older_device_answers_a_lone_question_by_index_or_dictation() {
        let (b, mut rx) = broker();
        let one = json!([{"question": "Which framework?", "header": "Framework",
             "options": [{"label": "React"}, {"label": "Vue"}, {"label": "Keep vanilla"}]}]);
        let (rid, wait) = b.open(ask(one.clone()).unwrap());
        let Update::Attention(att) = next_update(&mut rx) else {
            panic!()
        };
        assert_eq!((att.kind, att.grant_mask), (AttKind::Question, Some(0)));
        assert_eq!(
            att.acts,
            vec![Action::Focus, Action::Reply, Action::Dictate]
        );
        assert_eq!(att.title.as_deref(), Some("Framework"));
        assert_eq!(att.text.as_deref(), Some("Which framework?"));
        assert_eq!(
            att.qs.as_ref().map(Vec::len),
            Some(1),
            "and the question for 0.18"
        );
        assert!(
            !b.grants(rid, &Decision::Reply(1)),
            "an answer is not a grant"
        );
        let out = b.answer(rid, Decision::Reply(1)).unwrap();
        assert_eq!((out.decision, out.answer.as_deref()), ("allow", None));
        let line = serde_json::to_value(wait.await.unwrap()).unwrap();
        assert_eq!(
            line,
            json!({"decision": "allow", "answers": {"Which framework?": "Vue"}})
        );
        // approve is not an answer to a question
        let (rid, wait) = b.open(ask(one).unwrap());
        assert_eq!(
            b.answer(rid, Decision::Approve).unwrap_err().0,
            ResultErr::Denied
        );
        // a dictated answer (dictate with the rid) is the question's free answer
        assert!(b.takes_dictation(rid));
        b.answer_text(rid, "Svelte, please".into()).unwrap();
        assert_eq!(
            wait.await.unwrap().answers.unwrap()["Which framework?"],
            "Svelte, please"
        );
    }

    #[tokio::test]
    async fn several_questions_are_answered_at_once_and_only_whole() {
        let (b, mut rx) = broker();
        let (rid, wait) = b.open(ask(two_questions()).unwrap());
        let Update::Attention(att) = next_update(&mut rx) else {
            panic!()
        };
        // an older device: Open on PC only
        assert_eq!(att.acts, vec![Action::Focus]);
        assert_eq!((att.opts.as_ref(), att.grant_mask), (None, None));
        assert_eq!(att.title.as_deref(), Some("2 questions"));
        assert_eq!(att.text.as_deref(), Some("Which framework?"));
        assert_eq!(att.win, Some(15_000), "held with the answer window");
        let qs = att.qs.unwrap();
        assert_eq!(qs[0].h, "Framework");
        assert_eq!(qs[0].o[0].d.as_deref(), Some("Component model"));
        assert_eq!((qs[0].m, qs[1].m), (None, Some(true)));
        assert_eq!(
            qs[1].o.iter().map(|o| o.l.as_str()).collect::<Vec<_>>(),
            ["Router", "Store", "Tests"]
        );
        assert_eq!(
            b.answer(rid, Decision::Reply(0)).unwrap_err().0,
            ResultErr::Denied
        );
        let none = [None, None];
        for (picks, texts, why) in [
            (&[1u64][..], &none[..1], "one entry per question"),
            (
                &[1, 1, 1],
                &[None, None, None][..],
                "one entry per question",
            ),
            (&[0, 1], &none[..], "nothing picked"),
            (&[3, 1], &none[..], "one option on this question"),
            (&[1, 0b1000], &none[..], "no such option"),
            (&[4, 1], &none[..], "no such option"),
            (
                &[1, 1],
                &[None, Some("both".to_owned())][..],
                "a pick and a recording",
            ),
            (
                &[1, 0],
                &[None, Some("  ".to_owned())][..],
                "an empty answer",
            ),
        ] {
            assert_eq!(
                b.answer_questions(rid, picks, texts, 0)
                    .map_err(|e| (e.err, e.why))
                    .unwrap_err(),
                (ResultErr::Denied, why.into())
            );
        }
        assert_eq!(b.pending().len(), 1, "a refused answer leaves it open");
        let out = b.answer_questions(rid, &[1, 0b101], &none, 0).unwrap();
        let line = serde_json::to_value(&out).unwrap();
        assert_eq!(
            line,
            json!({"decision": "allow", "answers": {"Which framework?": "React", "Which parts?": "Router, Tests"}})
        );
        assert_eq!(wait.await.unwrap(), out);
        let Update::Clear(c) = next_update(&mut rx) else {
            panic!()
        };
        assert_eq!((c.rid, c.why), (rid, ClearWhy::AnsweredDev));
        assert_eq!(
            b.answer_questions(rid, &[1, 1], &none, 0).unwrap_err().err,
            ResultErr::Stale
        );
        // a free answer, and a request without questions
        let (rid, wait) = b.open(ask(two_questions()).unwrap());
        b.answer_questions(rid, &[0, 2], &[Some(" Svelte ".into()), None], 0)
            .unwrap();
        let a = wait.await.unwrap().answers.unwrap();
        assert_eq!(
            (&a["Which framework?"], &a["Which parts?"]),
            (&json!("Svelte"), &json!("Store"))
        );
        let (rid, _w) = b.open(perm(false));
        assert_eq!(
            b.answer_questions(rid, &[1], &[None], 0).unwrap_err().err,
            ResultErr::Denied
        );
    }

    /// A device that declares `caps.tc` (proto 0.33) gets the questions unfolded, as long as it
    /// says and within three quarters of its `max_msg`; the watch's copy is unchanged.
    #[test]
    fn refit_fits_questions_to_the_device_text_caps() {
        use agentlink_proto::{Charset, TextCaps};
        let (b, _rx) = broker();
        let q = format!("Какой {}?", "вариант ".repeat(30));
        let qs: Vec<Value> = (0..4)
            .map(|i| json!({"question": format!("{i} {q}"), "header": "Выбор",
                "options": (0..4).map(|j| json!({"label": format!("{j} Вариант"), "description": "описание ".repeat(20)}))
                    .collect::<Vec<_>>()}))
            .collect();
        b.open(ask(json!(qs)).unwrap());
        let watch = b.pending().pop().unwrap();
        let tc = TextCaps {
            cs: Charset::Unicode,
            title: None,
            text: None,
            opt: None,
            ah: None,
            aq: Some(640),
            al: None,
            ad: Some(240),
            repo: None,
            br: None,
            sum: None,
            sq: None,
        };
        let p = TextProfile::of(&tc);
        assert_eq!(b.refit(watch.clone(), &TextProfile::DEFAULT, 8192), watch);
        let big = b.refit(watch.clone(), &p, 8192);
        let shown = big.qs.clone().unwrap();
        assert_eq!(shown[0].q, format!("0 {}", tidy(&q)));
        assert_eq!(shown[0].h, "Выбор");
        assert!(shown[0].o[0]
            .d
            .as_deref()
            .is_some_and(|d| d.len() > QS_DESC_SHORT));
        let bytes = Envelope::new(1, Message::Attention(big))
            .to_bytes()
            .unwrap();
        assert!(
            bytes.len() > QS_BUDGET && bytes.len() <= 8192 / 4 * 3,
            "{}",
            bytes.len()
        );
        assert_ne!(
            watch.qs.unwrap()[0].h,
            "Выбор",
            "the watch's copy is folded"
        );
    }

    #[test]
    fn refit_sends_a_unicode_device_the_note_unfolded() {
        use agentlink_proto::{Charset, TextCaps};
        let (b, _rx) = broker();
        let desc = format!("Проверка длинного заголовка: {}", "очень ".repeat(30));
        b.open(claude_req(
            "Bash",
            &json!({"command": "echo hi", "description": desc}),
        ));
        let watch = b.pending().pop().unwrap();
        let note = watch.note.clone().unwrap();
        assert!(
            note.len() <= crate::review::NOTE_MAX && !note.contains("Пров"),
            "{note}"
        );
        assert_eq!(b.refit(watch.clone(), &TextProfile::DEFAULT, 8192), watch);
        let tc = TextCaps {
            cs: Charset::Unicode,
            title: None,
            text: None,
            opt: None,
            ah: None,
            aq: None,
            al: None,
            ad: None,
            repo: None,
            br: None,
            sum: None,
            sq: None,
        };
        let n = b.refit(watch, &TextProfile::of(&tc), 8192).note.unwrap();
        assert!(n.starts_with("Проверка длинного заголовка: очень"), "{n}");
        assert!(
            n.len() <= crate::review::NOTE_MAX && n.ends_with('…'),
            "{n}"
        );
        assert!(!n.contains('\u{fffd}'), "{n}");
    }

    #[test]
    fn long_questions_are_clipped_for_the_watch_and_kept_whole_for_the_agent() {
        let (b, _rx) = broker();
        let long = |n: usize| "é".repeat(n);
        let qs: Vec<Value> = (0..4)
            .map(|i| json!({"question": format!("{i}{}", long(200)), "header": long(30),
                "options": (0..4).map(|j| json!({"label": format!("{j}{}", long(60)), "description": long(200)}))
                    .collect::<Vec<_>>()}))
            .collect();
        let (rid, _w) = b.open(ask(json!(qs)).unwrap());
        let att = b.pending().pop().unwrap();
        let shown = att.qs.clone().unwrap();
        assert_eq!(shown.len(), 4);
        for q in &shown {
            assert!(q.h.len() <= limits::ASK_HEADER && q.h.ends_with('…'));
            assert!(q.q.len() <= limits::ASK_QUESTION && q.q.ends_with('…'));
            for o in &q.o {
                assert!(o.l.len() <= limits::ASK_LABEL && o.l.ends_with('…'));
            }
        }
        let bytes = Envelope::new(1, Message::Attention(att))
            .to_bytes()
            .unwrap();
        assert!(bytes.len() <= QS_BUDGET, "{} bytes", bytes.len());
        assert!(
            shown
                .iter()
                .flat_map(|q| &q.o)
                .all(|o| o.d.as_deref().is_none_or(|d| d.len() <= QS_DESC_SHORT)),
            "descriptions shortened or dropped to fit"
        );
        // the answer uses the whole label, keyed by the whole question
        let out = b
            .answer_questions(rid, &[2, 1, 1, 8], &[None, None, None, None], 0)
            .unwrap();
        let a = out.answers.unwrap();
        assert_eq!(a[&format!("0{}", long(200))], format!("1{}", long(60)));
        assert_eq!(a[&format!("3{}", long(200))], format!("3{}", long(60)));
    }

    #[test]
    fn malformed_questions_become_notices() {
        for bad in [
            json!([{"question": "a", "options": []}]),
            json!([{"question": "a"}]),
            json!([{"question": "a", "options": [{"label": "x"}, {"description": "no label"}]}]),
            json!([{"question": "a", "options": [{"label": "1"}, {"label": "2"}, {"label": "3"},
                {"label": "4"}, {"label": "5"}]}]),
            json!([{"question": "", "options": [{"label": "x"}]}]),
            json!([{"question": "a", "options": [{"label": "x"}]}, {"question": "a", "options": [{"label": "y"}]}]),
            json!((0..5)
                .map(|i| json!({"question": format!("q{i}"), "options": [{"label": "x"}]}))
                .collect::<Vec<_>>()),
        ] {
            let r = ask(bad.clone()).expect("a notice");
            assert!(r.notice && r.focus_only && r.opts.is_empty(), "{bad}");
            assert!(r.questions.is_empty(), "{bad}: no qs");
            assert_eq!(r.ttl, NOTICE_TTL);
        }
        let multi = json!([{"question": "Which parts?", "header": "Parts", "multiSelect": true,
            "options": [{"label": "x"}, {}]}]);
        let r = ask(multi).unwrap();
        assert_eq!(r.title.as_deref(), Some("Parts"));
        assert_eq!(r.text.as_deref(), Some("Which parts? (pick on the PC)"));
        // no questions at all: nothing to show
        assert!(ask(json!([])).is_none());
        assert!(ask(json!(null)).is_none());
        // nothing for other tools' PreToolUse, or for agents without a decision path
        let other_tool = json!({"tool_name": "Bash", "tool_input": {}});
        assert!(request_of(
            1,
            "k".into(),
            "claude",
            "PreToolUse",
            &other_tool,
            Duration::from_secs(1)
        )
        .is_none());
        assert!(request_of(
            1,
            "k".into(),
            "copilot",
            "PermissionRequest",
            &other_tool,
            Duration::from_secs(1)
        )
        .is_none());
    }

    #[tokio::test]
    async fn answer_with_the_hook_gone_is_stale_but_still_clears() {
        let (b, mut rx) = broker();
        let (rid, wait) = b.open(perm(false));
        let _ = next_update(&mut rx);
        drop(wait);
        assert_eq!(
            b.answer(rid, Decision::Approve).unwrap_err(),
            (ResultErr::Stale, "hook gone")
        );
        assert!(b.pending().is_empty());
        let Update::Clear(c) = next_update(&mut rx) else {
            panic!()
        };
        assert_eq!((c.rid, c.why), (rid, ClearWhy::AnsweredDev));
    }

    /// Issue 20261211-c3f2: a session's last open request ending takes it out of `input` at once
    /// (the bench kept "needs you" 14 minutes, until the next hook event), with the delta right
    /// after the clear; another request still open, a notice, Open on PC, or a session that moved
    /// on already, keep their state.
    #[tokio::test]
    async fn the_last_request_ending_takes_its_session_out_of_input() {
        use crate::registry::{HostCtx, SessionEvent, SessionPatch, Via};
        use agentlink_proto::{Agent, InputSub, SessState};
        let (b, mut rx) = broker();
        let set = |key: &str, st: SessState| {
            let mut p = SessionPatch::new(Agent::Claude);
            p.state = Some(st);
            p.sub = (st == SessState::Input).then_some(InputSub::Approval);
            b.registry.apply(SessionEvent::Update {
                key: key.into(),
                via: Via::Local,
                patch: p,
                ctx: HostCtx::default(),
            });
        };
        let req = |sid| Request { sid, ..perm(false) };
        set("claude:s", SessState::Input); // sid 1
        set("claude:t", SessState::Input); // sid 2
        let st = |sid| {
            b.registry
                .snapshot()
                .into_iter()
                .find(|s| s.sid == sid)
                .unwrap()
                .st
        };
        let (one, _w1) = b.open(req(1));
        let (two, _w2) = b.open(req(1));
        let (other, _w3) = b.open(req(2));
        while rx.try_recv().is_ok() {}

        // answered on the reader, another request of the session still open: still input
        b.answer(one, Decision::Approve).unwrap();
        assert!(matches!(next_update(&mut rx), Update::Clear(c) if c.rid == one));
        assert!(rx.try_recv().is_err(), "the session waits on {two}");
        // its last one expires: the clear, then work at once
        assert!(b.cancel(two, ClearWhy::Expired));
        assert!(matches!(next_update(&mut rx), Update::Clear(c) if c.rid == two));
        let Update::Upsert(d) = next_update(&mut rx) else {
            panic!("a session delta")
        };
        assert_eq!((d.sid, d.st), (1, Some(SessState::Work)));
        assert!(d.tst.is_some());
        assert_eq!(
            st(2),
            Some(SessState::Input),
            "another session's request is open"
        );

        // Open on PC: the terminal shows the prompt now, the session still needs the user there
        assert!(b.hand_back(other, Some(2)));
        let _ = next_update(&mut rx);
        assert!(rx.try_recv().is_err());
        assert_eq!(st(2), Some(SessState::Input));

        // answered on the PC, or on the reader: work again, whichever device or op
        for why in [None, Some(ClearWhy::AnsweredPc), Some(ClearWhy::Cancelled)] {
            set("claude:t", SessState::Input);
            let (rid, _w) = b.open(req(2));
            while rx.try_recv().is_ok() {}
            match why {
                None => drop(b.answer(rid, Decision::Deny).unwrap()),
                Some(why) => assert!(b.cancel(rid, why)),
            }
            let _ = next_update(&mut rx);
            assert!(
                matches!(next_update(&mut rx), Update::Upsert(d) if d.st == Some(SessState::Work)),
                "{why:?}"
            );
        }

        // a session that moved on before its request ended keeps its state
        let (rid, _w) = b.open(req(2));
        set("claude:t", SessState::Done);
        while rx.try_recv().is_ok() {}
        assert!(b.cancel(rid, ClearWhy::AnsweredPc));
        let _ = next_update(&mut rx);
        assert!(rx.try_recv().is_err());
        assert_eq!(st(2), Some(SessState::Done));

        // a notice: the terminal asks, the card only shows it
        set("claude:t", SessState::Input);
        let (rid, _w) = b.open(Request {
            notice: true,
            ..req(2)
        });
        while rx.try_recv().is_ok() {}
        assert!(b.cancel(rid, ClearWhy::AnsweredPc));
        let _ = next_update(&mut rx);
        assert!(rx.try_recv().is_err());
        assert_eq!(st(2), Some(SessState::Input));
    }

    #[tokio::test]
    async fn stale_rid_and_timeout_give_no_decision() {
        let (b, mut rx) = broker();
        assert_eq!(
            b.answer(99, Decision::Approve).unwrap_err().0,
            ResultErr::Stale
        );

        let (rid, wait) = b.open(perm(false));
        let _ = next_update(&mut rx);
        // the hook's wait runs out: cancel as expired, the hook sees no decision at all
        assert!(b.cancel(rid, ClearWhy::Expired));
        assert!(
            wait.await.is_err(),
            "a closed channel is 'no decision', never approve"
        );
        let Update::Clear(c) = next_update(&mut rx) else {
            panic!()
        };
        assert_eq!(c.why, ClearWhy::Expired);
        assert_eq!(
            b.answer(rid, Decision::Approve).unwrap_err().0,
            ResultErr::Stale
        );
        assert!(!b.cancel(rid, ClearWhy::Expired));
    }

    #[tokio::test]
    async fn first_answer_wins() {
        let (b, mut rx) = broker();
        // device first: the second device command is stale
        let (rid, wait) = b.open(perm(false));
        b.answer(rid, Decision::Deny).unwrap();
        assert_eq!(
            b.answer(rid, Decision::Approve).unwrap_err().0,
            ResultErr::Stale
        );
        assert_eq!(wait.await.unwrap().decision, "deny");
        // terminal first: a later event from the session cancels, then the device is stale
        let (rid, wait) = b.open(perm(false));
        let (other, _w2) = b.open(
            request_of(
                3,
                "claude:t".into(),
                "claude",
                "PermissionRequest",
                &json!({"tool_name": "Edit", "tool_input": {"file_path": "/x"}}),
                Duration::from_secs(5),
            )
            .unwrap(),
        );
        b.cancel_session("claude:s", Some("Bash"));
        assert!(wait.await.is_err());
        assert_eq!(
            b.answer(rid, Decision::Approve).unwrap_err().0,
            ResultErr::Stale
        );
        assert_eq!(
            b.pending().iter().map(|a| a.rid).collect::<Vec<_>>(),
            vec![other],
            "other sessions untouched"
        );
        while rx.try_recv().is_ok() {}
        b.cancel_session("claude:t", None);
        let Update::Clear(c) = next_update(&mut rx) else {
            panic!()
        };
        assert_eq!((c.rid, c.why), (other, ClearWhy::AnsweredPc));
    }

    fn bash(cmd: &str, ttl: Duration) -> Request {
        let payload = json!({"tool_name": "Bash", "tool_input": {"command": cmd}});
        request_of(
            2,
            "claude:s".into(),
            "claude",
            "PermissionRequest",
            &payload,
            ttl,
        )
        .unwrap()
    }

    fn copilot_ask(args: &Value) -> Option<Request> {
        request_of(
            4,
            "copilot:s".into(),
            "copilot",
            "preToolUse",
            &json!({"toolName": "ask_user", "toolArgs": args}),
            Duration::from_secs(5),
        )
    }

    #[tokio::test]
    async fn copilot_ask_user_is_answered_on_the_watch() {
        let (b, _rx) = broker();
        // one field with choices: picked, keyed by the message
        let color = json!({"message": "Which color?", "requestedSchema": {"properties": {
            "color": {"type": "string", "title": "Color", "enum": ["Red", "Green", "Blue"]}}}});
        let req = copilot_ask(&color).unwrap();
        assert_eq!(req.title.as_deref(), Some("Color"));
        assert_eq!(req.opts.len(), 3);
        assert!(!req.focus_only);
        let (rid, wait) = b.open(req);
        b.answer(rid, Decision::Reply(2)).unwrap();
        let out = wait.await.unwrap();
        assert_eq!(out.decision, "allow");
        assert_eq!(out.answers.unwrap()["Which color?"], "Blue");
        // the arguments may arrive as a JSON string
        assert!(copilot_ask(&Value::String(color.to_string())).is_some());
        // several fields: each keyed by its title (else its key), the message as the card's text
        let form = json!({"message": "Setup", "requestedSchema": {"properties": {
            "lang": {"type": "string", "title": "Language", "enum": ["Rust", "Go"]},
            "ok": {"type": "boolean"}}}});
        let req = copilot_ask(&form).unwrap();
        assert_eq!(req.questions.len(), 2);
        assert_eq!(req.text.as_deref(), Some("Setup"));
        let (rid, wait) = b.open(req);
        let none = [None, None];
        b.answer_questions(rid, &[0b10, 0b01], &none, 0).unwrap();
        let answers = wait.await.unwrap().answers.unwrap();
        assert_eq!(answers["Language"], "Go");
        assert_eq!(answers["ok"], true, "a boolean field is answered as one");
        // a lone free-text field: dictated, as before proto 0.32
        let name = json!({"message": "Project name?", "requestedSchema": {"properties": {
            "name": {"type": "string"}}}});
        let req = copilot_ask(&name).unwrap();
        assert!(req.dictate && req.questions[0].kind == QKind::Text);
        let (rid, wait) = b.open(req);
        b.answer_text(rid, "atlas".into()).unwrap();
        assert_eq!(wait.await.unwrap().answer.as_deref(), Some("atlas"));
        // what no device can answer is left to the app
        let nine: Vec<String> = (1..=9).map(|i| i.to_string()).collect();
        for args in [
            json!({"message": "x"}),
            json!({"message": "x", "requestedSchema": {"properties": {
                "a": {"type": "object"}}}}),
            json!({"message": "x", "requestedSchema": {"properties": {
                "a": {"type": "array", "items": {"type": "string"}}}}}),
            json!({"message": "x", "requestedSchema": {"properties": {
                "a": {"type": "string", "enum": nine}}}}),
            json!({"message": "x", "requestedSchema": {"properties": {
                "a": {"type": "array", "items": {"enum": ["1"]}, "minItems": 2}}}}),
        ] {
            assert!(copilot_ask(&args).is_none(), "{args}");
        }
        let other = json!({"toolName": "bash", "toolArgs": {"command": "ls"}});
        assert!(request_of(
            4,
            "copilot:s".into(),
            "copilot",
            "preToolUse",
            &other,
            Duration::from_secs(5)
        )
        .is_none());
    }

    fn mixed_form() -> Value {
        json!({"message": "Release", "requestedSchema": {"properties": {
            "env": {"type": "string", "title": "Env", "enum": ["dev", "prod"], "default": "prod"},
            "go": {"type": "boolean", "title": "Go", "default": false},
            "parts": {"type": "array", "title": "Parts", "minItems": 1, "maxItems": 2,
                "items": {"anyOf": [{"const": "ui", "title": "UI"}, {"const": "db", "title": "DB"},
                    {"const": "api", "title": "API"}]}, "default": ["db"]},
            "note": {"type": "string", "title": "Note", "default": "ship it"},
            "count": {"type": "integer", "title": "Count", "default": 3}}}})
    }

    #[tokio::test]
    async fn a_copilot_form_maps_to_question_kinds_with_defaults() {
        let (b, mut rx) = broker();
        let (_rid, _w) = b.open(copilot_ask(&mixed_form()).unwrap());
        let Update::Attention(att) = next_update(&mut rx) else {
            panic!()
        };
        let qs = att.qs.unwrap();
        let kinds: Vec<_> = qs
            .iter()
            .map(|q| (q.h.as_str(), q.qk, q.m, q.df, q.dt.as_deref(), q.ot))
            .collect();
        assert_eq!(
            kinds,
            [
                ("Env", None, None, Some(0b10), None, Some(true)),
                ("Go", Some(QKind::Bool), None, Some(0b10), None, Some(true)),
                ("Parts", None, Some(true), Some(0b10), None, Some(true)),
                ("Note", Some(QKind::Text), None, None, Some("ship it"), None),
                ("Count", Some(QKind::Number), None, None, Some("3"), None),
            ]
        );
        assert!(qs[3].o.is_empty() && qs[4].o.is_empty());
        assert_eq!(
            qs[2].o.iter().map(|o| o.l.as_str()).collect::<Vec<_>>(),
            ["UI", "DB", "API"]
        );
    }

    #[tokio::test]
    async fn typed_answers_are_drafted_checked_and_converted() {
        let (b, _rx) = broker();
        let (rid, wait) = b.open(copilot_ask(&mixed_form()).unwrap());
        // the keyboard starts from the default, then from the draft
        assert_eq!(b.draft_of(rid, 3, 4).unwrap(), "ship it");
        assert_eq!(
            b.draft_of(rid, 3, 5).unwrap_err().0,
            ResultErr::Stale,
            "another session"
        );
        assert_eq!(b.draft_of(rid, 9, 4).unwrap_err().0, ResultErr::Denied);
        assert_eq!(b.draft_of(rid, 0, 4).unwrap(), "", "Other on a choice");
        b.set_draft(rid, 3, "wait for QA".into());
        assert_eq!(b.draft_of(rid, 3, 4).unwrap(), "wait for QA");
        let none = [None, None, None, None, None];
        let refused = |picks: &[u64], tx: u64| {
            let r = b.answer_questions(rid, picks, &none, tx).unwrap_err();
            (r.qi, r.why.into_owned())
        };
        assert_eq!(
            refused(&[1, 1, 2, 0, 0], 0b01000),
            (Some(4), "no typed answer".into())
        );
        b.set_draft(rid, 4, "3.5".into());
        assert_eq!(
            refused(&[1, 1, 2, 0, 0], 0b11000),
            (Some(4), "not a number".into())
        );
        b.set_draft(rid, 4, "12".into());
        assert_eq!(
            refused(&[1, 1, 7, 0, 0], 0b11000),
            (Some(2), "pick 1 to 2".into())
        );
        assert_eq!(
            refused(&[1, 1, 2, 1, 0], 0b11000),
            (Some(3), "a pick and a typed answer".into())
        );
        assert_eq!(
            refused(&[3, 1, 2, 0, 0], 0b11000),
            (Some(0), "one option on this question".into())
        );
        b.set_draft(rid, 0, "staging".into());
        b.answer_questions(rid, &[0, 2, 0b11, 0, 0], &none, 0b11001)
            .unwrap();
        let a = wait.await.unwrap().answers.unwrap();
        assert_eq!(
            Value::Object(a),
            json!({"Env": "staging", "Go": false, "Parts": ["UI", "DB"], "Note": "wait for QA", "Count": 12})
        );
    }

    #[test]
    fn a_form_is_held_only_when_a_linked_device_can_show_it() {
        let (b, _rx) = broker();
        let mixed = copilot_ask(&mixed_form()).unwrap();
        let choices = copilot_ask(&json!({"message": "x", "requestedSchema": {"properties": {
            "a": {"type": "string", "enum": ["1", "2"]}, "b": {"type": "boolean"}}}}))
        .unwrap();
        let six: Vec<String> = (1..=6).map(|i| i.to_string()).collect();
        let wide = copilot_ask(&json!({"message": "x", "requestedSchema": {"properties": {
            "a": {"type": "string", "enum": six}}}}))
        .unwrap();
        let watch = b.link();
        assert!(b.shows(&choices) && !b.shows(&mixed) && !b.shows(&wide));
        let reader = b.link_as(Shows::of(true, Some([6, 6])));
        assert!(b.shows(&mixed) && b.shows(&wide));
        reader.set(Shows::of(true, None));
        assert!(
            !b.shows(&mixed) && !b.shows(&wide),
            "absent ql is four by four"
        );
        let typed = copilot_ask(&json!({"message": "x", "requestedSchema": {"properties": {
            "a": {"type": "string"}, "b": {"type": "boolean"}}}}))
        .unwrap();
        assert!(b.shows(&typed));
        drop((watch, reader));
        assert_eq!(b.devices(), 0);
    }

    #[test]
    fn the_full_text_spells_out_what_the_watch_cannot_draw() {
        assert_eq!(detail_text("a\r\nb\tc\u{1b}[0m"), "a\nb^Ic^[[0m");
        assert_eq!(
            detail_text("caf\u{e9} \u{2014} ok\u{2026}"),
            "caf\u{e9} \u{2014} ok\u{2026}"
        );
        // invisible or look-alike characters are never shown as if they were not there
        assert_eq!(detail_text("rm\u{a0}-rf"), "rm\\u{a0}-rf");
        assert_eq!(detail_text("x\u{ad}y\u{200b}z"), "x\\u{ad}y\\u{200b}z");
        assert_eq!(detail_text("\u{1F600}\u{7f}\u{85}"), "\\u{1f600}^?\\u{85}");
        assert_eq!(
            detail_text("echo \"a    b\""),
            "echo \"a    b\"",
            "spaces are not collapsed"
        );
    }

    #[tokio::test]
    async fn the_window_rides_on_the_attention_and_counts_down() {
        let (b, mut rx) = broker();
        let (rid, _w) = b.open(bash("npm test", Duration::from_secs(60)));
        let Update::Attention(att) = next_update(&mut rx) else {
            panic!()
        };
        assert_eq!((att.left, att.win), (Some(60_000), Some(60_000)));
        assert_eq!(att.len, None, "the preview is the whole text");
        tokio::time::sleep(Duration::from_millis(120)).await;
        // a device that connects now counts down from what is left, not from the start
        let again = b.pending().pop().unwrap();
        assert_eq!(again.rid, rid);
        let left = again.left.unwrap();
        assert!(left <= 59_880 && left > 59_000, "left {left}");
        assert_eq!(again.win, Some(60_000));
    }

    #[tokio::test]
    async fn a_notice_has_no_countdown() {
        let (b, mut rx) = broker();
        b.open(ask(json!([{"question": "a", "options": []}])).unwrap());
        let Update::Attention(att) = next_update(&mut rx) else {
            panic!()
        };
        assert_eq!((att.left, att.win, &att.qs), (None, None, &None));
    }

    #[tokio::test]
    async fn a_long_or_reshaped_text_offers_its_full_text_by_rid() {
        let (b, mut rx) = broker();
        let long = format!("echo start && {} && echo end", "x".repeat(400));
        let (rid, _w) = b.open(bash(&long, Duration::from_secs(60)));
        let Update::Attention(att) = next_update(&mut rx) else {
            panic!()
        };
        assert!(att.text.as_ref().unwrap().ends_with('…'));
        assert_eq!(att.len, Some(long.len() as u64));
        assert_eq!(b.detail(rid).unwrap(), (2, long.clone()));
        // a short text whose preview had to be reshaped (two lines become one) is not whole either
        let (rid2, _w2) = b.open(bash("cd /tmp\nrm -rf build", Duration::from_secs(60)));
        let Update::Attention(att) = next_update(&mut rx) else {
            panic!()
        };
        assert_eq!(att.text.as_deref(), Some("cd /tmp rm -rf build"));
        assert_eq!(att.len, Some(20));
        assert_eq!(b.detail(rid2).unwrap().1, "cd /tmp\nrm -rf build");
        // detail is bound to the request: another rid, or a settled one, is stale
        assert_eq!(b.detail(rid + 1000).unwrap_err().0, ResultErr::Stale);
        b.cancel(rid, ClearWhy::Expired);
        assert_eq!(b.detail(rid).unwrap_err().0, ResultErr::Stale);
    }

    #[tokio::test]
    async fn past_the_cap_the_full_text_is_refused() {
        let (b, mut rx) = broker();
        let huge = "y".repeat(DETAIL_CAP + 1);
        let (rid, _w) = b.open(bash(&huge, Duration::from_secs(60)));
        let Update::Attention(att) = next_update(&mut rx) else {
            panic!()
        };
        assert_eq!(
            att.len,
            Some(DETAIL_CAP as u64 + 1),
            "the device learns it is too long"
        );
        assert_eq!(b.detail(rid).unwrap_err().0, ResultErr::Denied);
        let fits = "z".repeat(DETAIL_CAP);
        let (rid, _w) = b.open(bash(&fits, Duration::from_secs(60)));
        assert_eq!(b.detail(rid).unwrap().1.len(), DETAIL_CAP);
    }

    #[tokio::test]
    async fn handing_back_releases_the_hook_with_no_decision() {
        let (b, mut rx) = broker();
        let (rid, wait) = b.open(perm(false));
        let _ = next_update(&mut rx);
        assert!(
            !b.hand_back(rid, Some(99)),
            "another session's Open on PC hands nothing back"
        );
        assert!(
            !b.hand_back(rid + 1, Some(2)),
            "nor does another request id"
        );
        assert!(b.hand_back(rid, Some(2)));
        assert!(wait.await.is_err(), "no decision: the terminal asks");
        let Update::Clear(c) = next_update(&mut rx) else {
            panic!()
        };
        assert_eq!((c.rid, c.why), (rid, ClearWhy::HandedBack));
        // nothing can answer it afterwards, not even the hold that was already running
        assert_eq!(
            b.answer(rid, Decision::Approve).unwrap_err().0,
            ResultErr::Stale
        );
        assert!(!b.hand_back(rid, Some(2)));
    }

    #[tokio::test]
    async fn linked_devices_are_counted_while_their_guard_lives() {
        let (b, _rx) = broker();
        assert_eq!(b.devices(), 0);
        let one = b.link();
        let two = b.link();
        assert_eq!(b.devices(), 2);
        drop(one);
        assert_eq!(b.devices(), 1);
        drop(two);
        assert_eq!(b.devices(), 0);
    }

    #[test]
    fn text_is_tidied_and_clipped() {
        assert_eq!(
            tidy("npm\ttest\n\n-- --watch\u{7}=false  "),
            "npm test -- --watch=false"
        );
        let long = "x".repeat(200);
        let (b, _rx) = broker();
        let mut r = perm(false);
        r.text = Some(long);
        let (_, _w) = b.open(r);
        let att = b.pending().pop().unwrap();
        let text = att.text.unwrap();
        assert!(text.len() <= limits::TEXT && text.ends_with('…'), "{text}");
        // the watch's byte limit, not characters: a cut option keeps its mark
        let mut r = perm(false);
        r.opts = vec![(
            "Yes, don't ask again for this command".into(),
            Meaning::Allow,
        )];
        let (_, _w) = b.open(r);
        let att = b.pending().pop().unwrap();
        assert_eq!(att.opts.unwrap()[0], "Yes, don't ask again…");
    }

    #[tokio::test]
    async fn a_dictated_answer_goes_only_to_a_card_that_takes_one() {
        let (b, _rx) = broker();
        let card = |dictate: bool| Request {
            sid: 1,
            key: "copilot:s".into(),
            tool: Some("ask_user".into()),
            kind: AttKind::Question,
            title: None,
            text: None,
            opts: Vec::new(),
            ttl: Duration::from_secs(5),
            focus_only: !dictate,
            dictate,
            notice: false,
            standing: None,
            questions: Vec::new(),
            review: None,
            note: None,
        };
        let (plain, _w1) = b.open(card(false));
        let (text, w2) = b.open(card(true));
        assert!(b
            .pending()
            .iter()
            .any(|a| a.rid == text && a.acts == [Action::Focus, Action::Dictate]));
        assert!(!b.takes_dictation(plain) && b.takes_dictation(text));
        assert_eq!(
            b.answer_text(plain, "hi".into()).unwrap_err().0,
            ResultErr::Denied
        );
        // a dictation card has no options to pick
        assert_eq!(
            b.answer(text, Decision::Reply(0)).unwrap_err().0,
            ResultErr::Denied
        );
        b.answer_text(text, "hi".into()).unwrap();
        assert_eq!(w2.await.unwrap().answer.as_deref(), Some("hi"));
        assert_eq!(
            b.answer_text(text, "again".into()).unwrap_err().0,
            ResultErr::Stale
        );
    }

    #[tokio::test]
    async fn a_tool_ending_leaves_another_tools_card() {
        let (b, _rx) = broker();
        let card = |tool: Option<&str>| Request {
            sid: 1,
            key: "copilot:s".into(),
            tool: tool.map(str::to_owned),
            kind: AttKind::Question,
            title: None,
            text: None,
            opts: Vec::new(),
            ttl: Duration::from_secs(5),
            focus_only: true,
            dictate: false,
            notice: false,
            standing: None,
            questions: Vec::new(),
            review: None,
            note: None,
        };
        let (ask, _w1) = b.open(card(Some("ask_user")));
        let (screen, w2) = b.open(card(None));
        // a parallel `bash` call finishing: the form is still up, a screen-read prompt is not
        b.cancel_session("copilot:s", Some("bash"));
        assert!(w2.await.is_err());
        let left: Vec<u64> = b.pending().iter().map(|a| a.rid).collect();
        assert_eq!(left, vec![ask]);
        assert_ne!(ask, screen);
        b.cancel_session("copilot:s", Some("ask_user"));
        assert!(b.pending().is_empty());
    }
}
