//! Session registry: merges events from all `AgentSource`s into the device-visible
//! session list and broadcasts deltas.

use crate::text::Field;
use crate::trace::{Dir, Trace};
use crate::turn::DoneSummary;
use agentlink_proto::{
    Agent, Attention, Clear, InputSub, PermMode, PrState, SessState, Session, Usage, CTX_UNKNOWN,
};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Mutex;
use tokio::sync::broadcast;

/// Snapshot limit from the CDDL (`[0*32 session]`).
pub const MAX_SESSIONS: usize = 32;

/// Longest snooze a device may ask for.
const MAX_SNOOZE_MIN: u64 = 24 * 60;

/// What the focus driver needs to find the agent's terminal.
#[derive(Debug, Clone, Default, Serialize)]
pub struct HostCtx {
    pub cwd: Option<String>,
    pub env: BTreeMap<String, String>,
    /// Controlling tty of the agent (`/dev/ttysNNN`), as captured by the hook.
    pub tty: Option<String>,
    /// Hook's parent pid chain, nearest first (agent process, its shell, the terminal, ...).
    pub pids: Vec<u32>,
    /// Session key of a local Copilot session with no terminal (the desktop app): what is typed
    /// for it goes to its hook inbox (inbox.rs).
    pub inbox: Option<String>,
    /// A local Copilot session's own session-state directory, once its record was read there
    /// (copilot_state.rs): the session is over when the directory is gone.
    pub state: Option<PathBuf>,
}

/// Fields an `AgentSource` knows about; `None` = no information.
#[derive(Debug, Clone)]
pub struct SessionPatch {
    pub agent: Agent,
    pub state: Option<SessState>,
    pub sub: Option<InputSub>,
    pub repo: Option<String>,
    pub branch: Option<String>,
    pub tool: Option<String>,
    pub summary: Option<String>,
    pub step: Step,
    /// The closing question and its answers (ask.rs); ("", []) clears them when the agent moves on.
    pub ask: Option<(String, Vec<String>)>,
    /// A job's start (jobs.rs): the session's `t0`, which a hook-fed session sets itself at creation.
    pub t0: Option<u64>,
    /// A job's expected run time (0 = unknown) and exit status. Sent as given, even when equal
    /// to the last value: a reused session's new job must restate them.
    pub eta: Option<u64>,
    pub exit: Option<u64>,
    /// The agent's permission mode, from the hook payload (Claude Code's `permission_mode`; GAUGES.md).
    pub pm: Option<PermMode>,
    /// What this event did to the turn's done summary (turn.rs; Claude Code only).
    pub turn: Turn,
    /// The agent's last message (LAST-MESSAGE.md, lastmsg.rs).
    pub last: LastMsg,
    /// With [`LastMsg::Set`]: the message as markdown with its images (rich.rs, proto 0.35).
    pub rich: Option<std::sync::Arc<crate::rich::Rich>>,
    /// The error that ended the turn (session `er`, proto 0.31): its text; "" clears it (a new prompt).
    pub error: Option<String>,
    /// `Some(true)`: the user has seen the session (a prompt they typed, a session found again that
    /// they had seen). Entering done or error makes it unseen all the same.
    pub seen: Option<bool>,
    /// Context fill and model read from the agent's own log (Copilot's `events.jsonl`, `copilot_log.rs`),
    /// applied as a status-line run's readouts are.
    pub gauges: Option<crate::usage::Readout>,
    /// The turn's done summary as the agent's own log tells it (Copilot; DONE-SUMMARY.md), stored when
    /// the turn ends (done or error).
    pub done: Option<DoneSummary>,
    /// `true`: another session started this one (nested.rs). Sticky: never cleared once set.
    pub nested: bool,
    /// The key of the session that started this one, when known: it shows `work` while this one
    /// works (its own state at rest), so a coordinator waiting on its children still looks busy.
    pub parent: Option<String>,
}

/// What an event did to the session's last message.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum LastMsg {
    #[default]
    Keep,
    /// A turn ended with this message, already cleaned (`lastmsg::clean`, never empty).
    Set(String),
    /// A new prompt: the message described a turn that is over.
    Clear,
}

/// An event's part in the turn summary (DONE-SUMMARY.md).
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Turn {
    #[default]
    None,
    /// A user prompt: the tally starts over.
    Prompt,
    /// A tool call that changed a file or ran a test command.
    Tool(crate::turn::Effect),
}

/// What a hook line did to the turn's tool-step counter.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Step {
    #[default]
    None,
    /// A tool starts: `n` + 1, result cleared.
    Start,
    /// The current tool ended (true = succeeded).
    Result(bool),
    /// A new prompt: `n` = 0.
    Reset,
}

impl SessionPatch {
    pub fn new(agent: Agent) -> Self {
        SessionPatch {
            agent,
            state: None,
            sub: None,
            repo: None,
            branch: None,
            tool: None,
            summary: None,
            ask: None,
            t0: None,
            eta: None,
            exit: None,
            pm: None,
            turn: Turn::None,
            step: Step::None,
            last: LastMsg::Keep,
            rich: None,
            error: None,
            seen: None,
            gauges: None,
            done: None,
            nested: false,
            parent: None,
        }
    }
}

/// Where an event came from, as the source saw it. `host` is already sanitized.
#[derive(Debug, Clone, PartialEq)]
pub enum Via {
    Local,
    Remote {
        host: String,
        os: String,
        attach: Option<u64>,
    },
}

impl Via {
    /// Registry key for a source-level key. Remote keys can never equal a local one.
    pub fn key(&self, key: &str) -> String {
        match self {
            Via::Local => key.to_owned(),
            Via::Remote { host, .. } => format!("r:{}|{key}", host.to_lowercase()),
        }
    }
}

/// Where a recorded session lives. Only the daemon's own machine (or the local window that
/// holds the SSH connection) may ever be handed to a focus or scroll driver: see `route`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Origin {
    Local,
    Remote { host_idx: u64, attach: Option<u64> },
}

/// What a focus or scroll command may act on.
#[allow(clippy::large_enum_variant)]
pub enum Route {
    Unknown,
    /// A remote session without a live attach window.
    Unsupported,
    /// The session and the local context the drivers may use.
    Ready(Session, HostCtx),
}

#[derive(Debug)]
#[allow(clippy::large_enum_variant)] // short-lived, passed by value once
pub enum SessionEvent {
    /// `key` identifies the session within its source (e.g. `copilot:<sessionId>`).
    Update {
        key: String,
        via: Via,
        patch: SessionPatch,
        ctx: HostCtx,
    },
    End {
        key: String,
    },
}

/// Broadcast to every connected device link.
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum Update {
    /// Full object for a new session, otherwise only the changed keys.
    Upsert(Session),
    Gone(u64),
    /// A request the devices may answer (from the approval broker).
    Attention(Attention),
    /// That request is over: answered (on either side), expired or cancelled.
    Clear(Clear),
    /// The plan's rate-limit windows changed (usage.rs; devices with proto >= 0.10).
    Usage(Usage),
    /// The selection changed (sel.rs; devices with proto >= 0.34); `None` = the selected session ended.
    Sel(Option<crate::sel::Selection>),
    /// A session shown already turned out to be nested (nested.rs): a device that hides nested
    /// sessions drops it. Device-internal, nothing goes on the wire as such.
    Nested(u64),
}

struct Record {
    session: Session,
    /// Display only for remote sessions.
    ctx: HostCtx,
    origin: Origin,
    /// The running turn's tally; none until a prompt of a Claude Code or pi session is seen (turn.rs).
    tally: Option<crate::turn::Tally>,
    /// The agent's last message: its id (`session.lm`) and cleaned text, for `detail` without a rid.
    last: Option<(u64, String)>,
    /// The same message as markdown with its images, for a `caps.rich` device (rich.rs).
    rich: Option<std::sync::Arc<crate::rich::Rich>>,
    /// Another session started this one (nested.rs); kept off the wire.
    nested: bool,
    /// The key of the session that started this one ([`SessionPatch::parent`]).
    parent: Option<String>,
    /// `Some`: this session shows `work` only because a child works; its own state, put back when
    /// no child works any more. Only the state rolls up: no child text, request or delta.
    own: Option<Own>,
}

/// A parent's own state while a child's work shows over it ([`Registry::roll`]).
#[derive(Debug, Clone, Copy)]
struct Own {
    st: SessState,
    /// When its own state last changed.
    tst: Option<u64>,
    /// Its own turn ended (entered done) under the roll-up: putting it back is a finish.
    ended: bool,
}

/// A state a working child shows its parent busy over (not input or error: those need the user).
fn rests(s: Option<SessState>) -> bool {
    matches!(
        s,
        Some(SessState::Start | SessState::Idle | SessState::Done)
    )
}

struct RemoteHost {
    name: String,
    os: String,
}

struct Attach {
    socket: PathBuf,
    ctx: HostCtx,
}

#[derive(Default)]
struct State {
    next_sid: u64,
    by_key: HashMap<String, u64>,
    sessions: BTreeMap<u64, Record>,
    /// Host index = position + 1; 0 is the local machine.
    hosts: Vec<RemoteHost>,
    next_attach: u64,
    attaches: BTreeMap<u64, Attach>,
    /// The next last-message id (`session.lm`).
    next_lm: u64,
}

pub struct Registry {
    state: Mutex<State>,
    /// The account's usage windows (usage.rs), fed by local status lines.
    usage: Mutex<crate::usage::Tracker>,
    /// Every session's agent graph (graph.rs), fed by the raw hook lines.
    graphs: Mutex<crate::graph::Graphs>,
    /// The sessions seen since their last turn, kept across restarts (seen.rs). Never locked while
    /// `state` is waited for.
    seen: Mutex<crate::seen::SeenStore>,
    tx: broadcast::Sender<Update>,
    trace: Trace,
    /// The session the user last selected on a device (sel.rs). Locked after `state`, never before.
    selected: Mutex<Option<crate::sel::Selection>>,
}

type SummaryKeys = (
    Option<u64>,
    Option<u64>,
    Option<u64>,
    Option<bool>,
    Option<u64>,
);

fn summary_keys(s: &Session) -> SummaryKeys {
    (s.fc, s.la, s.lr, s.tp, s.dur)
}

/// Stores the summary's figures on the session; unknown ones are cleared.
fn set_summary(s: &mut Session, sum: &DoneSummary) {
    s.fc = sum.files;
    (s.la, s.lr) = sum.lines.map_or((None, None), |(a, r)| (Some(a), Some(r)));
    s.tp = sum.tests;
    s.dur = sum.secs;
}

/// Applies readouts (context fill, model, pull request) to `s`, noting changes in `d`; whether any.
fn apply_readout(s: &mut Session, d: &mut Session, r: &crate::usage::Readout) -> bool {
    let mut changed = false;
    // a context that was never known is not cleared: nothing to say yet
    if r.ctx.is_some() && !(s.ctx.is_none() && r.ctx == Some(CTX_UNKNOWN)) && set(&mut s.ctx, r.ctx)
    {
        d.ctx = s.ctx;
        changed = true;
    }
    if set(&mut s.mdl, r.mdl.clone()) {
        d.mdl = s.mdl.clone();
        changed = true;
    }
    if let Some((n, state)) = r.pr {
        let was = (s.pr.unwrap_or(0), s.prs.unwrap_or(PrState::None));
        if was != (n, state) && !(s.pr.is_none() && n == 0) {
            (s.pr, s.prs) = (Some(n), Some(state));
            (d.pr, d.prs) = (s.pr, s.prs);
            changed = true;
        }
    }
    changed
}

pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Bytes of a turn's error text a session keeps (session `er`).
pub const ERROR_MAX: usize = 120;

pub fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max - 1).collect();
    out.push('…');
    out
}

/// Sets `*slot` when the value differs; returns whether it changed.
fn set<T: PartialEq + Clone>(slot: &mut Option<T>, new: Option<T>) -> bool {
    match new {
        Some(v) if slot.as_ref() != Some(&v) => {
            *slot = Some(v);
            true
        }
        _ => false,
    }
}

impl Registry {
    pub fn new(trace: Trace) -> Self {
        let (tx, _) = broadcast::channel(256);
        Registry {
            state: Mutex::new(State {
                next_sid: 1,
                next_attach: 1,
                next_lm: crate::broker::first_rid(),
                ..Default::default()
            }),
            usage: Mutex::default(),
            graphs: Mutex::default(),
            seen: Mutex::default(),
            tx,
            trace,
            selected: Mutex::default(),
        }
    }

    /// A status-line run on this machine: records its rate-limit windows and publishes a `usage` body
    /// when the figures changed (usage.rs).
    pub fn record_usage(&self, rates: crate::usage::Rates) {
        let body = self.usage.lock().unwrap().record(rates, now_unix());
        if let Some(u) = body {
            self.publish(Update::Usage(u));
        }
    }

    /// The last published usage body, for a device that connects now.
    pub fn usage(&self) -> Option<Usage> {
        self.usage.lock().unwrap().last(now_unix())
    }

    /// A status-line run's readouts (context fill, model, pull request) for a session the hooks already
    /// created; an unknown key is ignored, so a status line alone never makes a card. Returns whether the
    /// session is known.
    pub fn readout(&self, key: &str, r: &crate::usage::Readout) -> bool {
        let upd = {
            let mut st = self.state.lock().unwrap();
            let Some(sid) = st.by_key.get(key).copied() else {
                return false;
            };
            let Some(rec) = st.sessions.get_mut(&sid) else {
                return false;
            };
            let mut d = Session::delta(sid);
            apply_readout(&mut rec.session, &mut d, r).then_some(d)
        };
        if let Some(d) = upd {
            self.publish(Update::Upsert(d));
        }
        true
    }

    pub fn apply(&self, ev: SessionEvent) {
        let mut nested = None;
        let mut rolled = Vec::new();
        let update = {
            let mut st = self.state.lock().unwrap();
            match ev {
                SessionEvent::Update {
                    key,
                    via,
                    mut patch,
                    ctx,
                } => {
                    // a session the user had seen before a restart, back at its next hook
                    if patch.seen.is_none()
                        && !st.by_key.contains_key(&key)
                        && self.seen.lock().unwrap().seen_since(&key, None)
                    {
                        patch.seen = Some(true);
                    }
                    let was = Self::nested_key(&st, &key);
                    let busy = Self::kids_work(&st, &key);
                    let u = Self::upsert(&mut st, key.clone(), via, patch, busy, ctx);
                    nested = (was == Some(false) && Self::nested_key(&st, &key) == Some(true))
                        .then(|| st.by_key.get(&key).copied())
                        .flatten();
                    let parent = st
                        .by_key
                        .get(&key)
                        .and_then(|sid| st.sessions.get(sid)?.parent.clone());
                    // as a parent (found after its children, say) and then its parent's view of it
                    rolled.extend(Self::roll(&mut st, &key));
                    rolled.extend(parent.and_then(|p| Self::roll(&mut st, &p)));
                    u
                }
                SessionEvent::End { key } => {
                    self.seen.lock().unwrap().clear(&key);
                    let gone = st.by_key.remove(&key).and_then(|sid| {
                        let rec = st.sessions.remove(&sid)?;
                        Some((sid, rec.parent))
                    });
                    gone.map(|(sid, parent)| {
                        rolled.extend(parent.and_then(|p| Self::roll(&mut st, &p)));
                        Update::Gone(sid)
                    })
                }
            }
        };
        if let Some(u) = update {
            self.publish(u);
        }
        for u in rolled {
            self.publish(u);
        }
        if let Some(sid) = nested {
            self.publish(Update::Nested(sid));
        }
    }

    /// Whether a session `key` started (its child) is working.
    fn kids_work(st: &State, key: &str) -> bool {
        st.sessions
            .values()
            .any(|r| r.parent.as_deref() == Some(key) && r.session.st == Some(SessState::Work))
    }

    /// Shows session `key` busy while a child works and it rests, or puts its own state back once
    /// none works: the delta, if its shown state changed.
    fn roll(st: &mut State, key: &str) -> Option<Update> {
        let busy = Self::kids_work(st, key);
        let rec = st.sessions.get_mut(st.by_key.get(key)?)?;
        let s = &mut rec.session;
        let mut d = Session::delta(s.sid);
        if busy && rec.own.is_none() && rests(s.st) {
            rec.own = Some(Own {
                st: s.st?,
                tst: s.tst,
                ended: false,
            });
            (s.st, s.tst, s.sub) = (Some(SessState::Work), Some(now_unix()), None);
        } else if !busy && rec.own.is_some() {
            let own = rec.own.take()?;
            s.st = Some(own.st);
            if own.ended {
                // its own turn ended under the roll-up: a finish now, as the hook's would have been
                s.tst = Some(now_unix());
                (s.seen, d.seen) = (Some(false), Some(false));
                if s.ntf == Some(true) {
                    (s.ntf, d.ntf) = (Some(false), Some(false));
                }
                d.dur = s.dur;
            } else {
                // back where it was: not a finish, so no buzz (`hush`, PROTOCOL §6m) and no line
                s.tst = own.tst;
                d.hush = (own.st == SessState::Done).then_some(true);
            }
        } else {
            return None;
        }
        (d.st, d.tst) = (s.st, s.tst);
        Some(Update::Upsert(d))
    }

    fn nested_key(st: &State, key: &str) -> Option<bool> {
        Some(st.sessions.get(st.by_key.get(key)?)?.nested)
    }

    /// Whether another session started session `sid` (nested.rs).
    pub fn nested(&self, sid: u64) -> bool {
        let st = self.state.lock().unwrap();
        st.sessions.get(&sid).is_some_and(|r| r.nested)
    }

    /// Keeps the seen marks in `path` from now on, starting from what it holds (seen.rs).
    pub fn persist_seen(&self, path: PathBuf) {
        let now = chrono::Utc::now().timestamp_millis();
        *self.seen.lock().unwrap() = crate::seen::SeenStore::load(path, now);
    }

    /// Whether the session `key` was seen after its last turn ended at `ended` (unix ms), as kept
    /// across restarts.
    pub fn seen_since(&self, key: &str, ended: Option<i64>) -> bool {
        self.seen.lock().unwrap().seen_since(key, ended)
    }

    /// Records a change of a session's `seen` in the kept marks.
    fn keep_seen(&self, sid: u64, seen: bool) {
        let key = {
            let st = self.state.lock().unwrap();
            st.by_key
                .iter()
                .find_map(|(k, s)| (*s == sid).then(|| k.clone()))
        };
        let Some(key) = key else { return };
        let mut store = self.seen.lock().unwrap();
        if seen {
            store.mark(&key, chrono::Utc::now().timestamp_millis());
        } else {
            store.clear(&key);
        }
    }

    /// Traces and broadcasts one update to every device link.
    pub fn publish(&self, u: Update) {
        if let Update::Upsert(Session {
            sid,
            seen: Some(seen),
            ..
        }) = &u
        {
            self.keep_seen(*sid, *seen);
        }
        let (kind, sid, rid, msg) = match &u {
            Update::Upsert(s) => {
                let mut v = serde_json::to_value(s).unwrap_or_default();
                crate::trace::redact_sum(&mut v);
                ("session_upd", s.sid, None, v)
            }
            Update::Gone(sid) => ("gone", *sid, None, serde_json::json!({"sid": sid})),
            Update::Attention(a) => (
                "attention",
                a.sid,
                Some(a.rid),
                serde_json::to_value(a).unwrap_or_default(),
            ),
            Update::Clear(c) => (
                "clear",
                0,
                Some(c.rid),
                serde_json::to_value(c).unwrap_or_default(),
            ),
            Update::Usage(u) => (
                "usage",
                0,
                None,
                serde_json::to_value(u).unwrap_or_default(),
            ),
            Update::Sel(s) => (
                "sel",
                s.as_ref().map_or(0, |s| s.sid),
                None,
                serde_json::to_value(s).unwrap_or_default(),
            ),
            Update::Nested(sid) => ("nested", *sid, None, serde_json::json!({"sid": sid})),
        };
        self.trace.record(
            "registry",
            Dir::Internal,
            kind,
            (sid != 0).then_some(sid),
            rid,
            msg,
            None,
        );
        let gone = match &u {
            Update::Gone(sid) => Some(*sid),
            _ => None,
        };
        let _ = self.tx.send(u); // no receivers is fine
        if let Some(sid) = gone {
            self.unselect(sid);
        }
    }

    /// Makes `sel` the selection and tells the devices; `false` when its session is gone. The same
    /// device selecting the same session again changes nothing.
    pub fn select(&self, sel: crate::sel::Selection) -> bool {
        // `state` stays locked until the selection is set, so a session that ends meanwhile is
        // either unknown here or cleared by its `gone` (publish), never left selected.
        let st = self.state.lock().unwrap();
        if !st.sessions.contains_key(&sel.sid) {
            return false;
        }
        let mut cur = self.selected.lock().unwrap();
        drop(st);
        if cur
            .as_ref()
            .is_some_and(|c| (c.sid, c.uid, c.link) == (sel.sid, sel.uid, sel.link))
        {
            return true;
        }
        *cur = Some(sel.clone());
        self.publish(Update::Sel(Some(sel)));
        true
    }

    /// The current selection, for a device that links now and for `agentlink status`.
    pub fn selection(&self) -> Option<crate::sel::Selection> {
        self.selected.lock().unwrap().clone()
    }

    /// Clears the selection when it is session `sid`, which ended.
    fn unselect(&self, sid: u64) {
        let mut cur = self.selected.lock().unwrap();
        if cur.as_ref().is_some_and(|c| c.sid == sid) {
            *cur = None;
            self.publish(Update::Sel(None));
        }
    }

    /// Feeds one raw hook line to the agent graphs (GRAPH.md).
    pub fn graph_line(&self, v: &serde_json::Value, via: &Via) {
        self.graphs.lock().unwrap().on_line(v, via);
    }

    /// Session `sid`'s agent graph; `None` for a session that is gone.
    pub fn graph(&self, sid: u64) -> Option<agentlink_proto::Graph> {
        let key = {
            let st = self.state.lock().unwrap();
            st.by_key
                .iter()
                .find(|(_, s)| **s == sid)
                .map(|(k, _)| k.clone())?
        };
        Some(self.graphs.lock().unwrap().graph(&key, sid))
    }

    /// The device-visible id of a source session key, once it has been seen.
    pub fn sid_of(&self, key: &str) -> Option<u64> {
        self.state.lock().unwrap().by_key.get(key).copied()
    }

    /// The source key of a session of this machine: the reverse of [`Registry::sid_of`].
    pub fn key_of(&self, sid: u64) -> Option<String> {
        let st = self.state.lock().unwrap();
        let local = st.sessions.get(&sid)?.origin == Origin::Local;
        let key = st.by_key.iter().find(|(_, s)| **s == sid)?.0;
        local.then(|| key.clone())
    }

    /// Host index of a remote name (case-insensitive), allocated on first sight.
    fn origin_of(st: &mut State, via: &Via) -> Origin {
        let Via::Remote { host, os, attach } = via else {
            return Origin::Local;
        };
        let pos = st
            .hosts
            .iter()
            .position(|h| h.name.eq_ignore_ascii_case(host))
            .unwrap_or_else(|| {
                st.hosts.push(RemoteHost {
                    name: host.clone(),
                    os: os.clone(),
                });
                st.hosts.len() - 1
            });
        Origin::Remote {
            host_idx: pos as u64 + 1,
            attach: *attach,
        }
    }

    fn upsert(
        st: &mut State,
        key: String,
        via: Via,
        p: SessionPatch,
        kids_work: bool,
        ctx: HostCtx,
    ) -> Option<Update> {
        let now = now_unix();
        let origin = Self::origin_of(st, &via);
        let created = !st.by_key.contains_key(&key);
        let sid = *st.by_key.entry(key).or_insert(st.next_sid);
        if created {
            st.next_sid += 1;
            let mut s = Session::delta(sid);
            s.ag = Some(p.agent);
            s.st = Some(SessState::Start);
            s.t0 = Some(now);
            s.tst = Some(now);
            s.seen = Some(false);
            if let (Origin::Remote { host_idx, .. }, Via::Remote { host, .. }) = (origin, &via) {
                s.host = Some(host_idx);
                s.hn = Some(clip(host, 16));
            } else {
                s.host = Some(0);
            }
            st.sessions.insert(
                sid,
                Record {
                    session: s,
                    ctx: HostCtx::default(),
                    origin,
                    tally: None,
                    last: None,
                    rich: None,
                    nested: false,
                    parent: None,
                    own: None,
                },
            );
        }
        // a new message's id, never 0 and never reused in a daemon run (like a rid)
        let lm = matches!(p.last, LastMsg::Set(_)).then(|| {
            let id = st.next_lm;
            st.next_lm = if id >= u64::from(u32::MAX) { 1 } else { id + 1 };
            id
        });
        let rec = st.sessions.get_mut(&sid)?;
        rec.nested |= p.nested;
        if p.parent.is_some() {
            rec.parent.clone_from(&p.parent);
        }
        // its own state: at rest while a child works, it stays (or turns) busy
        let state = match p.state {
            Some(own) if kids_work && rests(Some(own)) => {
                let shown = rec.session.st;
                let was = rec.own.map_or(shown, |o| Some(o.st));
                let o = rec.own.get_or_insert(Own {
                    st: own,
                    tst: rec.session.tst,
                    ended: false,
                });
                if was != Some(own) {
                    (o.st, o.tst) = (own, Some(now));
                    o.ended |= own == SessState::Done;
                }
                Some(SessState::Work)
            }
            Some(own) => {
                rec.own = None;
                Some(own)
            }
            None => None,
        };
        rec.origin = origin; // the latest attach a session's lines arrived on wins
        let old = std::mem::replace(&mut rec.ctx, ctx);
        // A hook that failed to capture identity must not erase what an earlier one found.
        if rec.ctx.tty.is_none() {
            rec.ctx.tty = old.tty;
        }
        if rec.ctx.pids.is_empty() {
            rec.ctx.pids = old.pids;
        }
        if rec.ctx.env.is_empty() {
            rec.ctx.env = old.env;
        }
        if rec.ctx.state.is_none() {
            rec.ctx.state = old.state;
        }
        let s = &mut rec.session;
        let mut d = Session::delta(sid);
        let mut changed = created;
        macro_rules! upd {
            ($f:ident, $new:expr) => {
                if set(&mut s.$f, $new) {
                    d.$f = s.$f.clone();
                    changed = true;
                }
            };
        }
        upd!(st, state);
        if d.st.is_some() {
            s.tst = Some(now);
            d.tst = s.tst;
            if p.sub.is_none() {
                s.sub = None; // a delta cannot clear a key; devices only read `sub` while st = input
            }
        }
        upd!(sub, p.sub);
        // kept up to the most a device may show (proto 0.33 `caps.tc`); device.rs cuts per device
        upd!(repo, p.repo.map(|v| clip(&v, Field::Repo.ceiling())));
        upd!(br, p.branch.map(|v| clip(&v, Field::Branch.ceiling())));
        upd!(tool, p.tool);
        upd!(sum, p.summary.map(|v| clip(&v, Field::Summary.ceiling())));
        if d.st == Some(SessState::Work) && p.exit.is_none() {
            s.exit = None; // a new run: the last one's status must not reach a new device
        }
        if let Some(t0) = p.t0 {
            (s.t0, d.t0, changed) = (Some(t0), Some(t0), true);
        }
        if let Some(eta) = p.eta {
            (s.eta, d.eta, changed) = (Some(eta), Some(eta), true);
        }
        upd!(exit, p.exit);
        upd!(pm, p.pm);
        if let Some(r) = &p.gauges {
            changed |= apply_readout(s, &mut d, r);
        }
        if let Some((q, rp)) = p.ask {
            upd!(q, Some(q));
            upd!(rp, Some(rp));
        }
        match p.step {
            Step::None => {}
            Step::Start => {
                s.n = Some(s.n.unwrap_or(0) + 1);
                d.n = s.n;
                // absent = unchanged in a delta, so the device reads a new `n` as "running"
                s.ok = None;
                changed = true;
            }
            Step::Result(ok) if s.n.unwrap_or(0) > 0 => {
                if set(&mut s.ok, Some(ok)) {
                    d.ok = s.ok;
                    changed = true;
                }
            }
            Step::Result(_) => {}
            Step::Reset => {
                s.ok = None;
                if s.n.is_some_and(|n| n != 0) {
                    s.n = Some(0);
                    d.n = s.n;
                    changed = true;
                }
            }
        }
        // the done summary (DONE-SUMMARY.md): only from a turn whose prompt this daemon saw (Claude
        // Code, pi) or whose agent logs it itself (Copilot)
        let tallied = matches!(p.agent, Agent::Claude | Agent::Pi);
        if tallied || p.agent == Agent::Copilot {
            let now = std::time::Instant::now();
            match &p.turn {
                Turn::Prompt if tallied => {
                    rec.tally = Some(crate::turn::Tally::start(now));
                    set_summary(s, &DoneSummary::default());
                }
                Turn::Prompt => set_summary(s, &DoneSummary::default()),
                Turn::Tool(fx) => {
                    if let Some(t) = &mut rec.tally {
                        t.add(fx);
                    }
                }
                Turn::None => {}
            }
            if matches!(p.state, Some(SessState::Done | SessState::Error)) {
                let sum = if tallied {
                    rec.tally
                        .as_ref()
                        .map(|t| t.summary(now))
                        .unwrap_or_default()
                } else {
                    p.done.clone().unwrap_or_default()
                };
                let before = summary_keys(s);
                set_summary(s, &sum);
                if d.st.is_some() || summary_keys(s) != before {
                    (d.fc, d.la, d.lr, d.tp, d.dur) = (s.fc, s.la, s.lr, s.tp, s.dur);
                    changed |= !sum.is_empty();
                }
            }
        }
        match (&p.last, lm) {
            (LastMsg::Set(text), Some(id)) => {
                (s.lm, s.ll, s.lp) = (
                    Some(id),
                    Some(text.len() as u64),
                    Some(crate::lastmsg::preview(text)),
                );
                (d.lm, d.ll, d.lp) = (s.lm, s.ll, s.lp.clone());
                rec.last = Some((id, text.clone()));
                // the markdown form and its images; every device's caps filter them (device.rs)
                rec.rich = p.rich.clone();
                s.lf = Some(u64::from(rec.rich.is_some()));
                s.lx = Some(rec.rich.as_ref().map(|r| r.atts()).unwrap_or_default());
                (d.lf, d.lx) = (s.lf, s.lx.clone());
                changed = true;
            }
            (LastMsg::Clear, _) if rec.last.take().is_some() => {
                // stored as absent (a snapshot leaves the keys out); a delta cannot remove a key
                rec.rich = None;
                (s.lm, s.ll, s.lp, s.lf, s.lx) = (None, None, None, None, None);
                (d.lm, d.ll, d.lp) = (Some(0), Some(0), Some(String::new()));
                (d.lf, d.lx) = (Some(0), Some(Vec::new()));
                changed = true;
            }
            _ => {}
        }
        // the error that ended the turn: kept through the ack's idle until the next prompt
        if let Some(e) = p.error {
            let e = clip(&e, ERROR_MAX);
            if e.is_empty() {
                if s.er.take().is_some_and(|o| !o.is_empty()) {
                    d.er = Some(String::new());
                    changed = true;
                }
            } else if s.er.as_deref() != Some(e.as_str()) {
                (s.er, d.er) = (Some(e.clone()), Some(e));
                changed = true;
            }
        }
        if p.seen == Some(true) && s.seen != Some(true) {
            s.seen = Some(true);
            d.seen = Some(true);
            changed = true;
        }
        if matches!(d.st, Some(SessState::Done | SessState::Error)) {
            s.seen = Some(false);
            d.seen = Some(false);
            if s.ntf == Some(true) {
                s.ntf = Some(false);
                d.ntf = Some(false);
            }
        }
        if !changed {
            return None;
        }
        Some(Update::Upsert(if created { s.clone() } else { d }))
    }

    /// Applies a device command to one session and broadcasts what changed (`f` fills the delta
    /// and returns whether anything did). `None` = unknown sid.
    fn edit(
        &self,
        sid: u64,
        f: impl FnOnce(&mut Session, &mut Session, u64) -> bool,
    ) -> Option<()> {
        let upd = {
            let mut st = self.state.lock().unwrap();
            let s = &mut st.sessions.get_mut(&sid)?.session;
            let mut d = Session::delta(sid);
            f(s, &mut d, now_unix()).then_some(d)
        };
        if let Some(d) = upd {
            self.publish(Update::Upsert(d));
        }
        Some(())
    }

    /// Device `ack`: the user has seen the session's outcome; an error then rests as idle.
    pub fn ack(&self, sid: u64) -> Option<()> {
        self.edit(sid, |s, d, now| {
            let mut changed = false;
            if s.seen != Some(true) {
                s.seen = Some(true);
                d.seen = Some(true);
                changed = true;
            }
            if s.st == Some(SessState::Error) {
                s.st = Some(SessState::Idle);
                s.tst = Some(now);
                d.st = s.st;
                d.tst = s.tst;
                s.sub = None;
                changed = true;
            }
            changed
        })
    }

    /// The PC shows the user has seen the session (presence: its window focused while they are
    /// there). Unlike `ack`, an error stays an error.
    pub fn mark_seen(&self, sid: u64) -> Option<()> {
        self.edit(sid, |s, d, _| {
            if s.seen == Some(true) {
                return false;
            }
            s.seen = Some(true);
            d.seen = Some(true);
            true
        })
    }

    /// The sessions at rest that the user has not seen yet, with where they run (for presence).
    pub fn unseen(&self) -> Vec<(u64, HostCtx)> {
        let st = self.state.lock().unwrap();
        st.sessions
            .values()
            .filter(|r| {
                r.session.seen == Some(false)
                    && matches!(
                        r.session.st,
                        Some(SessState::Done | SessState::Error | SessState::Idle)
                    )
            })
            .map(|r| (r.session.sid, r.ctx.clone()))
            .collect()
    }

    /// The session's last open request ended (answered on a device or the PC, withdrawn or
    /// expired) and nothing else waits: a session still at `input` goes back to `work` at once,
    /// not at its next hook event. One that already moved on keeps its state.
    pub fn leave_input(&self, sid: u64) -> Option<()> {
        self.edit(sid, |s, d, now| {
            if s.st != Some(SessState::Input) {
                return false;
            }
            s.st = Some(SessState::Work);
            s.tst = Some(now);
            s.sub = None; // a delta cannot clear a key; devices read `sub` only while st = input
            (d.st, d.tst) = (s.st, s.tst);
            true
        })
    }

    /// Device `snooze`: until now + `minutes` (0 clears it).
    pub fn snooze(&self, sid: u64, minutes: u64) -> Option<()> {
        self.edit(sid, |s, d, now| {
            let until = if minutes == 0 {
                0
            } else {
                now + minutes.min(MAX_SNOOZE_MIN) * 60
            };
            s.snz = Some(until);
            d.snz = s.snz;
            true
        })
    }

    /// The session's last message: its id and cleaned text (LAST-MESSAGE.md).
    pub fn last_message(&self, sid: u64) -> Option<(u64, String)> {
        self.state.lock().unwrap().sessions.get(&sid)?.last.clone()
    }

    /// The session's last message as markdown with its images, and its id (rich.rs).
    pub fn rich_message(&self, sid: u64) -> Option<(u64, std::sync::Arc<crate::rich::Rich>)> {
        let st = self.state.lock().unwrap();
        let rec = st.sessions.get(&sid)?;
        Some((rec.last.as_ref()?.0, rec.rich.clone()?))
    }

    /// Sets `qd`, the start of the session's queued message (`""` = none).
    pub fn set_qd(&self, sid: u64, text: &str) -> Option<()> {
        self.edit(sid, |s, d, _| {
            if set(&mut s.qd, Some(text.to_owned())) {
                d.qd = s.qd.clone();
                return true;
            }
            false
        })
    }

    /// Device `notify_done`: arm or disarm the one-shot "tell me when it finishes".
    pub fn notify_done(&self, sid: u64, arm: bool) -> Option<()> {
        self.edit(sid, |s, d, _| {
            if set(&mut s.ntf, Some(arm)) {
                d.ntf = s.ntf;
                return true;
            }
            false
        })
    }

    /// Every session (newest state change first, not capped: a device leaves out the ones it does
    /// not show before it caps its snapshot) and a receiver that sees every update applied after it.
    pub fn subscribe(&self) -> (Vec<Session>, broadcast::Receiver<Update>) {
        let st = self.state.lock().unwrap();
        (Self::all(&st), self.tx.subscribe())
    }

    /// Current sessions, newest state change first, capped as a snapshot is.
    pub fn snapshot(&self) -> Vec<Session> {
        let mut v = self.sessions();
        v.truncate(MAX_SESSIONS);
        v
    }

    /// Backdates session `sid`'s last state change (tests: the clock counts whole seconds).
    #[cfg(test)]
    pub fn set_tst(&self, sid: u64, tst: u64) {
        if let Some(r) = self.state.lock().unwrap().sessions.get_mut(&sid) {
            r.session.tst = Some(tst);
        }
    }

    /// Every session, newest state change first, not capped.
    pub fn sessions(&self) -> Vec<Session> {
        Self::all(&self.state.lock().unwrap())
    }

    fn all(st: &State) -> Vec<Session> {
        let mut v: Vec<Session> = st.sessions.values().map(|r| r.session.clone()).collect();
        v.sort_by_key(|s| std::cmp::Reverse(s.tst));
        v
    }

    /// The context a focus or scroll driver may use for `sid`. A remote session's own context
    /// describes another machine and is never returned.
    pub fn route(&self, sid: u64) -> Route {
        let st = self.state.lock().unwrap();
        let Some(rec) = st.sessions.get(&sid) else {
            return Route::Unknown;
        };
        let ctx = match rec.origin {
            Origin::Local => rec.ctx.clone(),
            Origin::Remote {
                attach: Some(id), ..
            } => match st.attaches.get(&id) {
                Some(a) => a.ctx.clone(),
                None => return Route::Unsupported,
            },
            Origin::Remote { attach: None, .. } => return Route::Unsupported,
        };
        Route::Ready(rec.session.clone(), ctx)
    }

    /// The terminal identity of a session on this machine (its own, or its attach window's), for
    /// presence. `None` for a session whose terminal is on another host with no attach window.
    pub fn host_ctx(&self, sid: u64) -> Option<HostCtx> {
        match self.route(sid) {
            Route::Ready(_, ctx) => Some(ctx),
            _ => None,
        }
    }

    /// The agent kind of a session.
    pub fn agent_of(&self, sid: u64) -> Option<Agent> {
        self.state.lock().unwrap().sessions.get(&sid)?.session.ag
    }

    /// Whether a local non-job session runs in the terminal with this tty: its own card covers
    /// whatever the shell runs there (jobs.rs).
    pub fn tty_hosts_agent(&self, tty: &str) -> bool {
        let st = self.state.lock().unwrap();
        st.sessions.values().any(|r| {
            r.origin == Origin::Local
                && r.session.ag != Some(Agent::Shell)
                && r.ctx.tty.as_deref() == Some(tty)
        })
    }

    /// Host index of a session (0 = local), for audit lines.
    pub fn host_of(&self, sid: u64) -> Option<u64> {
        self.state.lock().unwrap().sessions.get(&sid)?.session.host
    }

    pub fn new_attach_id(&self) -> u64 {
        let mut st = self.state.lock().unwrap();
        st.next_attach += 1;
        st.next_attach - 1
    }

    /// Sessions that arrive through `id` become routable until `drop_attach`.
    pub fn add_attach(&self, id: u64, socket: PathBuf, ctx: HostCtx) {
        self.state
            .lock()
            .unwrap()
            .attaches
            .insert(id, Attach { socket, ctx });
    }

    /// Drops the sessions whose `sessionEnd` will never come (issue 14): one that rested (not working
    /// and not waiting for the user) for more than `max_idle` s, and a local one that `gone(ctx)`
    /// says its agent has dropped.
    pub fn prune(&self, now: u64, max_idle: u64, gone: impl Fn(&HostCtx) -> bool) {
        let rolled: Vec<Update>;
        let dropped: Vec<u64> = {
            let mut st = self.state.lock().unwrap();
            let st = &mut *st;
            let keys: Vec<(String, u64)> = st
                .by_key
                .iter()
                .filter(|(_, sid)| {
                    st.sessions.get(sid).is_some_and(|r| {
                        let resting =
                            !matches!(r.session.st, Some(SessState::Work | SessState::Input));
                        let stale =
                            resting && now.saturating_sub(r.session.tst.unwrap_or(now)) > max_idle;
                        stale || (r.origin == Origin::Local && gone(&r.ctx))
                    })
                })
                .map(|(k, sid)| (k.clone(), *sid))
                .collect();
            let mut parents = Vec::new();
            for (key, sid) in &keys {
                st.by_key.remove(key);
                parents.extend(st.sessions.remove(sid).and_then(|r| r.parent));
            }
            rolled = parents.iter().filter_map(|p| Self::roll(st, p)).collect();
            keys.into_iter().map(|(_, sid)| sid).collect()
        };
        for sid in dropped {
            self.publish(Update::Gone(sid));
        }
        for u in rolled {
            self.publish(u);
        }
    }

    /// Closes an attach. Its sessions go too: once the tunnel is down their `sessionEnd` can
    /// never arrive, and a live one comes back with its next hook through a new attach.
    pub fn drop_attach(&self, id: u64) {
        let gone: Vec<u64> = {
            let mut st = self.state.lock().unwrap();
            st.attaches.remove(&id);
            let sids: Vec<u64> = st
                .sessions
                .iter()
                .filter(
                    |(_, r)| matches!(r.origin, Origin::Remote { attach: Some(a), .. } if a == id),
                )
                .map(|(sid, _)| *sid)
                .collect();
            for sid in &sids {
                st.sessions.remove(sid);
            }
            st.by_key.retain(|_, sid| !sids.contains(sid));
            sids
        };
        for sid in gone {
            self.publish(Update::Gone(sid));
        }
    }

    pub fn attach_sockets(&self) -> Vec<PathBuf> {
        let st = self.state.lock().unwrap();
        st.attaches.values().map(|a| a.socket.clone()).collect()
    }

    /// `{idx, name, os, sessions}` per remote host, for `agentlink status`.
    pub fn remotes(&self) -> Vec<serde_json::Value> {
        let st = self.state.lock().unwrap();
        st.hosts
            .iter()
            .enumerate()
            .map(|(i, h)| {
                let idx = i as u64 + 1;
                let n = st
                    .sessions
                    .values()
                    .filter(
                        |r| matches!(r.origin, Origin::Remote { host_idx, .. } if host_idx == idx),
                    )
                    .count();
                serde_json::json!({"idx": idx, "name": h.name, "os": h.os, "sessions": n})
            })
            .collect()
    }

    /// `{id, socket, window}` per live attach; `window` has only the terminal-identifying env.
    pub fn attaches(&self) -> Vec<serde_json::Value> {
        let st = self.state.lock().unwrap();
        st.attaches
            .iter()
            .map(|(id, a)| {
                let window: BTreeMap<_, _> = ["KITTY_WINDOW_ID", "TMUX_PANE", "TERM_PROGRAM"]
                    .into_iter()
                    .filter_map(|k| Some((k, a.ctx.env.get(k)?)))
                    .collect();
                serde_json::json!({"id": id, "socket": a.socket, "window": window})
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reg() -> Registry {
        Registry::new(Trace::null())
    }

    fn ev(state: SessState) -> SessionEvent {
        let mut p = SessionPatch::new(Agent::Copilot);
        p.state = Some(state);
        SessionEvent::Update {
            key: "k".into(),
            via: Via::Local,
            patch: p,
            ctx: HostCtx::default(),
        }
    }

    fn kid(key: &str, parent: &str, state: SessState) -> SessionEvent {
        let mut p = SessionPatch::new(Agent::Copilot);
        p.state = Some(state);
        p.nested = true;
        p.parent = Some(parent.into());
        SessionEvent::Update {
            key: key.into(),
            via: Via::Local,
            patch: p,
            ctx: HostCtx::default(),
        }
    }

    fn st_of(r: &Registry, key: &str) -> Option<SessState> {
        let sid = r.sid_of(key)?;
        r.sessions().into_iter().find(|s| s.sid == sid)?.st
    }

    /// Issue 20261218-cda4: a coordinator resting while its children work shows busy; only `st`
    /// rolls up, in a bare delta.
    #[test]
    fn a_working_child_shows_its_resting_parent_busy_until_no_child_works() {
        let r = reg();
        r.apply(ev(SessState::Idle)); // the parent, "k"
        let (_, mut rx) = r.subscribe();
        r.apply(kid("a", "k", SessState::Work));
        let _ = rx.try_recv(); // the child's own
        let Update::Upsert(d) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(d.sid, r.sid_of("k").unwrap());
        let mut bare = Session::delta(d.sid);
        (bare.st, bare.tst) = (Some(SessState::Work), d.tst);
        assert_eq!(d, bare, "the state only, nothing of the child's");

        // its own turn ends while the child works: still busy, no flicker
        r.apply(ev(SessState::Work));
        r.apply(ev(SessState::Idle));
        assert_eq!(st_of(&r, "k"), Some(SessState::Work));

        // two children: busy until both rest
        r.apply(kid("b", "k", SessState::Work));
        r.apply(kid("a", "k", SessState::Idle));
        assert_eq!(st_of(&r, "k"), Some(SessState::Work));
        r.apply(kid("b", "k", SessState::Done));
        assert_eq!(st_of(&r, "k"), Some(SessState::Idle), "its own state back");

        // a child that ends while working lets it go too; needing the user is not rolled up
        r.apply(kid("a", "k", SessState::Work));
        assert_eq!(st_of(&r, "k"), Some(SessState::Work));
        r.apply(SessionEvent::End { key: "a".into() });
        assert_eq!(st_of(&r, "k"), Some(SessState::Idle));
        r.apply(kid("b", "k", SessState::Input));
        assert_eq!(st_of(&r, "k"), Some(SessState::Idle));
        r.apply(ev(SessState::Input));
        r.apply(kid("b", "k", SessState::Work));
        assert_eq!(
            st_of(&r, "k"),
            Some(SessState::Input),
            "its own request wins"
        );
    }

    #[test]
    fn a_child_of_an_unknown_parent_changes_nothing_until_the_parent_comes() {
        let r = reg();
        r.apply(ev(SessState::Idle));
        let (_, mut rx) = r.subscribe();
        r.apply(kid("a", "elsewhere", SessState::Work));
        assert!(matches!(rx.try_recv(), Ok(Update::Upsert(s)) if s.sid == r.sid_of("a").unwrap()));
        assert!(rx.try_recv().is_err(), "no parent, no roll-up");
        assert_eq!(st_of(&r, "k"), Some(SessState::Idle));
        // the parent shows up later (found again after a restart, or its first hook)
        let mut p = SessionPatch::new(Agent::Copilot);
        p.state = Some(SessState::Idle);
        r.apply(SessionEvent::Update {
            key: "elsewhere".into(),
            via: Via::Local,
            patch: p,
            ctx: HostCtx::default(),
        });
        assert_eq!(st_of(&r, "elsewhere"), Some(SessState::Work));
        // the child's process is gone: pruned, it lets its parent rest again
        let only_kid = |c: &HostCtx| c.cwd.as_deref() == Some("/kid");
        let mut e = kid("a", "elsewhere", SessState::Work);
        if let SessionEvent::Update { ctx, .. } = &mut e {
            ctx.cwd = Some("/kid".into());
        }
        r.apply(e);
        r.prune(now_unix(), 60, only_kid);
        assert_eq!(st_of(&r, "a"), None);
        assert_eq!(st_of(&r, "elsewhere"), Some(SessState::Idle));
    }

    #[test]
    fn new_session_then_delta_then_gone() {
        let r = reg();
        let (_, mut rx) = r.subscribe();
        r.apply(ev(SessState::Work));
        let Update::Upsert(full) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(
            (full.sid, full.st, full.ag),
            (1, Some(SessState::Work), Some(Agent::Copilot))
        );
        r.apply(ev(SessState::Work));
        assert!(rx.try_recv().is_err(), "no change, no update");
        r.apply(ev(SessState::Done));
        let Update::Upsert(d) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!((d.st, d.ag, d.t0), (Some(SessState::Done), None, None));
        r.apply(SessionEvent::End { key: "k".into() });
        assert!(matches!(rx.try_recv().unwrap(), Update::Gone(1)));
    }

    #[test]
    fn prune_drops_rested_and_gone_sessions_but_not_busy_ones() {
        let r = reg();
        let at = |key: &str, state| {
            let SessionEvent::Update { via, patch, .. } = ev(state) else {
                unreachable!()
            };
            let ctx = HostCtx {
                cwd: Some(key.into()),
                ..Default::default()
            };
            r.apply(SessionEvent::Update {
                key: key.into(),
                via,
                patch,
                ctx,
            });
        };
        at("done", SessState::Done);
        at("work", SessState::Work);
        at("ask", SessState::Input);
        at("dropped", SessState::Work);
        let (_, mut rx) = r.subscribe();
        let now = now_unix();
        r.prune(now, 60, |c| c.cwd.as_deref() == Some("dropped"));
        assert!(matches!(rx.try_recv().unwrap(), Update::Gone(4)));
        assert!(rx.try_recv().is_err(), "nothing rested long enough");
        r.prune(now + 61, 60, |_| false);
        assert!(matches!(rx.try_recv().unwrap(), Update::Gone(1)));
        assert!(rx.try_recv().is_err(), "working and waiting sessions stay");
        assert_eq!(r.snapshot().len(), 2);
    }

    fn remote(host: &str, attach: Option<u64>) -> Via {
        Via::Remote {
            host: host.into(),
            os: "win".into(),
            attach,
        }
    }

    fn remote_ev(host: &str, attach: Option<u64>, key: &str, env: &[(&str, &str)]) -> SessionEvent {
        let via = remote(host, attach);
        let mut p = SessionPatch::new(Agent::Copilot);
        p.state = Some(SessState::Work);
        SessionEvent::Update {
            key: via.key(key),
            via,
            patch: p,
            ctx: HostCtx {
                env: env
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
                ..Default::default()
            },
        }
    }

    fn step_ev(step: Step, state: SessState) -> SessionEvent {
        let SessionEvent::Update {
            key,
            via,
            mut patch,
            ctx,
        } = ev(state)
        else {
            unreachable!()
        };
        patch.step = step;
        SessionEvent::Update {
            key,
            via,
            patch,
            ctx,
        }
    }

    fn next_delta(rx: &mut broadcast::Receiver<Update>) -> Session {
        let Update::Upsert(d) = rx.try_recv().unwrap() else {
            panic!()
        };
        d
    }

    #[test]
    fn steps_count_ok_and_reset() {
        let r = reg();
        let (_, mut rx) = r.subscribe();
        r.apply(step_ev(Step::Result(true), SessState::Work));
        next_delta(&mut rx); // created
        assert_eq!(r.snapshot()[0].ok, None, "no step running: result ignored");
        r.apply(step_ev(Step::Start, SessState::Work));
        let d = next_delta(&mut rx);
        assert_eq!((d.n, d.ok), (Some(1), None));
        r.apply(step_ev(Step::Result(false), SessState::Work));
        let d = next_delta(&mut rx);
        assert_eq!((d.n, d.ok), (None, Some(false)));
        r.apply(step_ev(Step::Start, SessState::Work));
        let d = next_delta(&mut rx);
        assert_eq!((d.n, d.ok), (Some(2), None));
        assert_eq!(r.snapshot()[0].ok, None, "stored ok cleared while it runs");
        r.apply(step_ev(Step::Reset, SessState::Work));
        assert_eq!(next_delta(&mut rx).n, Some(0));
    }

    #[test]
    fn finishing_clears_seen_and_disarms_notify_ack_and_snooze() {
        let r = reg();
        let (_, mut rx) = r.subscribe();
        r.apply(ev(SessState::Work));
        next_delta(&mut rx);
        assert_eq!(r.ack(9), None);
        r.notify_done(1, true).unwrap();
        assert_eq!(next_delta(&mut rx).ntf, Some(true));
        r.apply(ev(SessState::Done));
        let d = next_delta(&mut rx);
        assert_eq!((d.seen, d.ntf), (Some(false), Some(false)));
        r.ack(1).unwrap();
        let d = next_delta(&mut rx);
        assert_eq!((d.seen, d.st), (Some(true), None), "done stays done");
        r.apply(ev(SessState::Work));
        next_delta(&mut rx);
        r.apply(ev(SessState::Error));
        assert_eq!(next_delta(&mut rx).seen, Some(false));
        r.ack(1).unwrap();
        let d = next_delta(&mut rx);
        assert_eq!((d.seen, d.st), (Some(true), Some(SessState::Idle)));
        r.snooze(1, 30).unwrap();
        let until = next_delta(&mut rx).snz.unwrap();
        assert!((until - now_unix() - 1800) <= 1);
        r.snooze(1, 99999).unwrap();
        assert!(next_delta(&mut rx).snz.unwrap() <= now_unix() + 86400);
        r.snooze(1, 0).unwrap();
        assert_eq!(next_delta(&mut rx).snz, Some(0));
    }

    #[test]
    fn remote_session_gets_host_index_name_and_its_own_key() {
        let r = reg();
        r.apply(ev(SessState::Work)); // local key "k"
        r.apply(remote_ev("WIN-BUILD01-LONGNAME-X", None, "k", &[]));
        r.apply(remote_ev("win-build01-longname-x", None, "k", &[]));
        r.apply(remote_ev("other", None, "k", &[]));
        let by_sid = |sid| r.snapshot().into_iter().find(|s| s.sid == sid).unwrap();
        let (local, rem, rem2) = (by_sid(1), by_sid(2), by_sid(3));
        assert_eq!((local.host, local.hn), (Some(0), None));
        assert_eq!(rem.host, Some(1));
        assert_eq!(rem.hn.as_deref(), Some("WIN-BUILD01-LON…"));
        assert_eq!(rem2.host, Some(2), "same name (any case) reuses the index");
        assert_eq!(
            r.snapshot().len(),
            3,
            "same session id on another host is distinct"
        );
        assert_eq!(r.remotes()[0]["sessions"], 1);
    }

    #[test]
    fn remote_focus_target_is_only_ever_the_live_attach_window() {
        let r = reg();
        r.apply(remote_ev("h", None, "a", &[("TMUX_PANE", "%remote")]));
        assert!(matches!(r.route(1), Route::Unsupported));
        assert!(matches!(r.route(99), Route::Unknown));

        let id = r.new_attach_id();
        let win = HostCtx {
            env: [("KITTY_WINDOW_ID".to_string(), "7".to_string())].into(),
            ..Default::default()
        };
        r.add_attach(id, "/x/remote-1.sock".into(), win);
        r.apply(remote_ev("h", Some(id), "a", &[("TMUX_PANE", "%remote")]));
        let Route::Ready(_, ctx) = r.route(1) else {
            panic!("routable")
        };
        assert_eq!(
            ctx.env.get("KITTY_WINDOW_ID").map(String::as_str),
            Some("7")
        );
        assert!(!ctx.env.contains_key("TMUX_PANE"));
        assert_eq!(r.attaches()[0]["window"]["KITTY_WINDOW_ID"], "7");

        assert_eq!(r.key_of(1), None, "another machine's");
        let (_, mut rx) = r.subscribe();
        r.drop_attach(id);
        assert!(matches!(rx.try_recv().unwrap(), Update::Gone(1)));
        assert!(
            matches!(r.route(1), Route::Unknown),
            "its sessions end with it"
        );
        assert_eq!(r.sid_of(&remote("h", None).key("a")), None);
        r.apply(ev(SessState::Work));
        assert_eq!(r.key_of(2).as_deref(), Some("k"));
        assert!(
            matches!(r.route(2), Route::Ready(..)),
            "local stays routable"
        );
    }

    #[test]
    fn dropping_an_attach_keeps_sessions_of_other_attaches_and_remote_sock() {
        let r = reg();
        let (a, b) = (r.new_attach_id(), r.new_attach_id());
        r.add_attach(a, "/x/a.sock".into(), HostCtx::default());
        r.add_attach(b, "/x/b.sock".into(), HostCtx::default());
        r.apply(remote_ev("h", Some(a), "1", &[]));
        r.apply(remote_ev("h", Some(b), "2", &[]));
        r.apply(remote_ev("h", None, "3", &[]));
        r.drop_attach(a);
        assert!(matches!(r.route(1), Route::Unknown));
        assert!(matches!(r.route(2), Route::Ready(..)));
        assert!(matches!(r.route(3), Route::Unsupported));
        // a session that is still alive returns with its next hook
        r.apply(remote_ev("h", Some(b), "1", &[]));
        assert_eq!(r.remotes()[0]["sessions"], 3);
    }
}
