//! One connected device: handshake (hello → welcome → snapshot), then deltas out and
//! commands in.

use crate::broker::Decision;
use crate::ctx::{CoreCtx, Modules, Owner};
use crate::deltas::DeltaQueue;
use crate::focus::{FocusError, FocusTarget};
use crate::module::{claims, Admit, Device, LinkInfo, PreHello, ToLink};
use crate::registry::{now_unix, Route, Update};
use crate::rich::{Limits, ReadErr, BLOB_OVERHEAD, RICH_MINOR};
use crate::scroll::{Batch, Coalescer, RESULT_MIN_GAP};
use crate::text::Field;
use crate::trace::{Dir, Trace};
use crate::transport::Link;
use agentlink_proto::*;
use anyhow::{bail, Result};
use futures_util::FutureExt;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// Minimum hold-to-confirm for approvals (PROTOCOL §5).
const MIN_APPROVE_HOLD_MS: u64 = 1000;
/// Minimum hold for an approve that also saves a standing rule (STANDING-RULES.md §5): longer than a
/// plain approve, as the watch's own grant hold is (1600 ms against 1200).
const MIN_GRANT_HOLD_MS: u64 = 1500;

struct Conn {
    link: Box<dyn Link>,
    trace: Trace,
    src: String,
    next_id: u64,
    /// The privacy setting this link's welcome gave the device: gates the scroll preview.
    privacy: Privacy,
    /// Protocol minor the device announced in its hello.
    peer_minor: u64,
    /// The device can answer a card by dictation (`Action::Dictate`).
    dictate: bool,
    /// `session_upd` deltas waiting for the coalescing window.
    deltas: DeltaQueue,
    /// Job sessions (proto 0.9) withheld from a device that cannot decode them.
    hidden: HashSet<u64>,
    /// The device's hello uid, from proto 0.36: the key of the sessions it evicted (tidy.rs,
    /// `CoreCtx::tidy`), kept apart from `hidden`.
    tidy: Option<crate::tidy::Uid>,
    /// The device's hello uid when it hides nested sessions (nested.rs, `CoreCtx::nested`), kept
    /// apart from `hidden` and the evictions.
    nested: Option<crate::tidy::Uid>,
    /// The nested sessions withheld from this link.
    nested_held: HashSet<u64>,
    /// Requests this link has sent the device and not yet cleared: after a lag, the ones no longer
    /// pending get the `clear` the device missed (issue 20261109-2ec5).
    rids: HashSet<u64>,
    /// Counts this device as linked for the answer window (window.rs) once it has handshaken.
    linked: Option<crate::broker::Linked>,
    /// What this device shows of a request's questions (proto 0.32 `caps.ql`).
    shows: crate::broker::Shows,
    /// How this device shows text (proto 0.33 `caps.tc`).
    text: crate::text::TextProfile,
    /// The device modules, for the hooks before a hello (no module owns the link yet).
    modules: Modules,
    /// Who serves the link once its hello came, and what its hooks are told.
    served: Served,
    /// The device's last hello, once it has handshaken.
    hello: Option<Hello>,
    /// The notify setting this link last gave the device (`device_cfg.done_buzz`); `None` before
    /// proto 0.25.
    done_buzz: Option<DoneBuzz>,
    /// Envelopes read ahead while coalescing keyboard strokes, handed out by `recv` first; `None`
    /// is the link's end.
    pending: VecDeque<Option<Envelope>>,
}

/// A link as its owner sees it: the module that claimed it (or core's generic path), the host's id
/// for it once admitted, the link, and whether the module holds it.
#[derive(Default)]
struct Served {
    owner: Owner,
    id: u64,
    info: LinkInfo,
    held: bool,
}

impl Conn {
    /// An optional group: the device's minor knows it (`min`, its `<FEATURE>_MINOR`) and, from
    /// proto 0.26 (`CAPS_MINOR`), its feature flags claim it (PROTO-20).
    fn has(&self, min: u64, f: Feature) -> bool {
        self.peer_minor >= min && self.hello.as_ref().is_none_or(|h| claims(h, f))
    }
}

/// Terminal content leaves the daemon only when the device may show it (UI-V2 §4.4).
fn preview_allowed(privacy: Privacy) -> bool {
    privacy != Privacy::Meta
}

/// A scroll batch running against the terminal, and the result throttle (UI-V2 §6.1: at most
/// one `result` per 250 ms per device, only when the position changed or the command failed).
type Inflight = JoinHandle<(Batch, std::result::Result<ScrollPos, FocusError>)>;

#[derive(Default)]
struct ScrollState {
    co: Coalescer,
    last_pos: Option<ScrollPos>,
    last_sent: Option<Instant>,
    /// A changed position waiting for the throttle window: (re, result, due).
    deferred: Option<(u64, CmdResult, Instant)>,
}

impl ScrollState {
    fn start(shared: &CoreCtx, privacy: Privacy, target: FocusTarget, b: Batch) -> Inflight {
        let driver = shared.scroll.clone();
        let preview = preview_allowed(privacy);
        tokio::spawn(async move {
            let r = driver.scroll(&target, b.unit, b.delta, preview).await;
            (b, r)
        })
    }

    fn deferred_due(&self) -> Instant {
        self.deferred
            .as_ref()
            .map(|d| d.2)
            .unwrap_or_else(Instant::now)
    }
}

impl Conn {
    /// The device on this link as a module sees it, once it has handshaken.
    fn device<'a>(&'a self, id: u64, link: &'a LinkInfo, held: bool) -> Option<Device<'a>> {
        self.hello.as_ref().map(|hello| Device {
            id,
            link,
            hello,
            held,
        })
    }

    /// Devices reject unknown keys: `hn` needs proto 0.2, `snz`/`ntf`/`n`/`ok` 0.3. The step
    /// summary only goes to a device whose privacy allows content.
    fn for_peer(&self, mut s: Session) -> Session {
        if self.peer_minor < 2 {
            s.hn = None;
        }
        if self.peer_minor < PI_MINOR && s.ag == Some(Agent::Pi) {
            s.ag = Some(Agent::Other);
        }
        if self.peer_minor < 3 {
            (s.snz, s.ntf, s.n, s.ok) = (None, None, None, None);
        }
        // the closing question and its answers: proto 0.5, and agent content like the summary
        if self.peer_minor < ASK_MINOR || self.privacy == Privacy::Meta {
            (s.q, s.rp) = (None, None);
        }
        // a job's estimate and exit status: proto 0.9
        if self.peer_minor < JOBS_MINOR {
            (s.eta, s.exit) = (None, None);
        }
        // context fill, model, permission mode, pull request: proto 0.10 (GAUGES.md)
        if self.peer_minor < GAUGES_MINOR {
            (s.ctx, s.mdl, s.pm, s.pr, s.prs) = (None, None, None, None, None);
        }
        if self.peer_minor < PRESENCE_MINOR {
            s.hush = None;
        }
        // the turn's done summary: proto 0.14 (DONE-SUMMARY.md). Counts and seconds only, so privacy
        // `meta` does not withhold them; no file name is ever sent.
        if self.peer_minor < SUMMARY_MINOR {
            (s.fc, s.la, s.lr, s.tp, s.dur) = (None, None, None, None, None);
        }
        // the queued message's start: proto 0.17, agent content (`…` under meta: something is queued)
        if self.peer_minor < QUEUE_MINOR {
            s.qd = None;
        } else if self.privacy == Privacy::Meta {
            s.qd =
                s.qd.take()
                    .map(|q| if q.is_empty() { q } else { "…".into() });
        }
        // the agent's last message: proto 0.18 (LAST-MESSAGE.md). Under meta the device learns only that
        // there is one (id and length), never its start.
        if self.peer_minor < ANSWER_MINOR {
            (s.lm, s.ll, s.lp) = (None, None, None);
        } else if self.privacy == Privacy::Meta {
            s.lp = s.lp.map(|_| String::new());
        }
        // the error that ended the turn: proto 0.31, agent content (`…` under meta: the turn failed)
        if self.peer_minor < ERROR_MINOR {
            s.er = None;
        } else if self.privacy == Privacy::Meta {
            s.er =
                s.er.take()
                    .map(|e| if e.is_empty() { e } else { "…".into() });
        }
        // repo, branch, summary and question as long as this device shows them (proto 0.33 `caps.tc`)
        let t = &self.text;
        s.repo = s.repo.map(|v| t.session(v, Field::Repo));
        s.br = s.br.map(|v| t.session(v, Field::Branch));
        s.sum = s.sum.map(|v| t.session(v, Field::Summary));
        s.q = s.q.map(|v| t.session(v, Field::Question));
        // the last message's markdown form and images: proto 0.35, a device that claims caps.rich
        // (LAST-MESSAGE.md §5). Under meta: no images, and `lf` 0 (the reader gets no markdown).
        match self.rich_limits() {
            None => (s.lf, s.lx) = (None, None),
            Some(_) if self.privacy == Privacy::Meta => {
                s.lf = s.lf.map(|_| 0);
                s.lx = None;
            }
            Some(l) => s.lx = s.lx.map(|x| l.filter(&x)),
        }
        if self.privacy == Privacy::Meta {
            s.sum = None;
            // which pull request a session works on says what it works on
            (s.pr, s.prs) = (None, None);
        }
        s
    }

    /// What this device takes of a rich last message: `None` below proto 0.35 or without `caps.rich`.
    fn rich_limits(&self) -> Option<Limits> {
        if self.peer_minor < RICH_MINOR {
            return None;
        }
        self.hello.as_ref()?.caps.rich.as_ref().map(Limits::of)
    }

    /// A changed notify setting, to a device that can decode it (proto 0.25), before the finish it
    /// decides: an edit of `~/.agentlink/notify` reaches the watch with the next finish.
    async fn send_notify(&mut self, mode: DoneBuzz) -> Result<()> {
        if self.peer_minor < NOTIFY_MINOR || self.done_buzz == Some(mode) {
            return Ok(());
        }
        self.done_buzz = Some(mode);
        let cfg = DeviceCfg {
            privacy: None,
            alert: None,
            quiet_until: None,
            brightness: None,
            badge_handle: None,
            done_buzz: Some(mode),
        };
        self.send(None, Message::Cfg(cfg)).await
    }

    /// The plan's usage windows, to a device that can decode them (proto 0.10).
    async fn send_usage(&mut self, u: Option<Usage>) -> Result<()> {
        match u {
            Some(u) if self.has(GAUGES_MINOR, Feature::Usage) => {
                self.send(None, Message::Usage(u)).await
            }
            _ => Ok(()),
        }
    }

    /// A full replacement: the job sessions an old device cannot decode are left out.
    fn sessions_for_peer(&mut self, v: Vec<Session>) -> Vec<Session> {
        self.hidden.clear();
        let old = self.peer_minor < JOBS_MINOR;
        let mut out = Vec::with_capacity(v.len());
        for s in v {
            if old && s.ag == Some(Agent::Shell) {
                self.hidden.insert(s.sid);
            } else {
                out.push(self.for_peer(s));
            }
        }
        out
    }

    /// Whether a delta or `gone` for `sid` is withheld (it names a job session this device
    /// cannot decode: its first full object carries `ag`, later deltas do not).
    fn withheld(&mut self, s: &Session) -> bool {
        if self.peer_minor >= JOBS_MINOR {
            return false;
        }
        if s.ag == Some(Agent::Shell) {
            self.hidden.insert(s.sid);
        }
        self.hidden.contains(&s.sid)
    }

    /// `att` fit to this device's text profile (proto 0.33 `caps.tc`, [`crate::broker::Broker::refit`]).
    fn refit(&self, shared: &CoreCtx, att: Attention) -> Attention {
        let max_msg = self.hello.as_ref().map_or(0, |h| h.caps.max_msg);
        shared.broker.refit(att, &self.text, max_msg)
    }

    /// Sends `msg`, after the held deltas so the device sees everything in order.
    async fn send(&mut self, re: Option<u64>, mut msg: Message) -> Result<()> {
        if let Message::Attention(a) = &mut msg {
            self.rids.insert(a.rid);
            let dictated = a.acts.contains(&Action::Dictate);
            if !self.dictate {
                a.acts.retain(|x| *x != Action::Dictate);
            }
            // the answer window and the full text's length: proto 0.11 (ANSWER-WINDOW.md)
            if self.peer_minor < WINDOW_MINOR {
                (a.left, a.win, a.len) = (None, None, None);
            }
            if self.peer_minor < PRESENCE_MINOR {
                a.hush = None;
            }
            // the standing rule: proto 0.13 (STANDING-RULES.md); an older device offers Approve / Deny
            if self.peer_minor < RULES_MINOR {
                (a.rule, a.scope, a.wide) = (None, None, None);
            }
            // the questions this device can show (proto 0.32 `caps.ql`); a form it cannot is not
            // sent to it at all (KEYS 0.32 §2.6)
            if let Some(qs) = &a.qs {
                match self.shows.fits(qs, dictated) {
                    crate::broker::Fit::No => {
                        self.rids.remove(&a.rid);
                        return Ok(());
                    }
                    crate::broker::Fit::Plain => a.qs = None,
                    crate::broker::Fit::Yes => {}
                }
            }
            if self.peer_minor < QUESTIONS_MINOR {
                for q in a.qs.iter_mut().flatten() {
                    (q.qk, q.df, q.dt, q.ot) = (None, None, None, None);
                }
            }
            // the questions: proto 0.18; an older device answers by `opts` or not at all
            if self.peer_minor < ANSWER_MINOR {
                a.qs = None;
            }
            // the review body and the agent's note: proto 0.30 (REVIEW.md)
            if self.peer_minor < REVIEW_MINOR {
                (a.rv, a.rl, a.note, a.la, a.lr) = (None, None, None, None, None);
            }
        }
        if let Message::Clear(cl) = &mut msg {
            self.rids.remove(&cl.rid);
            if cl.why == ClearWhy::HandedBack && self.peer_minor < WINDOW_MINOR {
                cl.why = ClearWhy::Cancelled;
            }
        }
        if !self.deltas.is_empty() {
            for s in self.deltas.drain() {
                self.send_now(None, Message::SessionUpd(s)).await?;
            }
        }
        self.send_now(re, msg).await
    }

    /// Holds a session delta for coalescing; sends what it cannot be merged with.
    async fn send_delta(&mut self, s: Session) -> Result<()> {
        if self.withheld(&s) {
            return Ok(());
        }
        let s = self.for_peer(s);
        if s == Session::delta(s.sid) {
            return Ok(()); // every key it had is one this device does not take
        }
        match self.deltas.push(s, Instant::now()) {
            Some(out) => self.send_now(None, Message::SessionUpd(out)).await,
            None => Ok(()),
        }
    }

    async fn send_due_deltas(&mut self) -> Result<()> {
        for s in self.deltas.take_due(Instant::now()) {
            self.send_now(None, Message::SessionUpd(s)).await?;
        }
        Ok(())
    }

    async fn send_now(&mut self, re: Option<u64>, mut msg: Message) -> Result<()> {
        if let Some(hello) = &self.hello {
            let sv = &self.served;
            let dev = Device {
                id: sv.id,
                link: &sv.info,
                hello,
                held: sv.held,
            };
            sv.owner.outbound(&dev, &mut msg);
        }
        let env = Envelope {
            id: self.next_id,
            re,
            msg,
        };
        self.next_id += 1;
        let bytes = env.to_bytes()?;
        let private = matches!(&env.msg, Message::Result(r) if r.pos.as_ref().is_some_and(|p| p.preview.is_some()));
        if private {
            self.trace.proto_private(&self.src, Dir::Out, &env);
        } else {
            self.trace.proto(&self.src, Dir::Out, &env, &bytes);
        }
        self.link.send(bytes).await
    }

    /// The next envelope if one has already arrived, without waiting (`recv` is cancel-safe: it
    /// runs in `select!`). The link's end is kept for `recv`.
    fn ready(&mut self) -> Result<Option<Envelope>> {
        if self.pending.front().is_some_and(Option::is_none) {
            return Ok(None);
        }
        match self.recv().now_or_never() {
            Some(Ok(Some(env))) => Ok(Some(env)),
            Some(Ok(None)) => {
                self.pending.push_back(None);
                Ok(None)
            }
            Some(Err(e)) => Err(e),
            None => Ok(None),
        }
    }

    /// Next decodable envelope; undecodable frames are traced and skipped.
    async fn recv(&mut self) -> Result<Option<Envelope>> {
        if let Some(env) = self.pending.pop_front() {
            return Ok(env);
        }
        while let Some(bytes) = self.link.recv().await? {
            match Envelope::from_bytes(&bytes) {
                Ok(env) => {
                    // a trackpad stream is not traced move by move; clicks and scrolls are
                    let pointer_move = matches!(&env.msg, Message::Cmd(c)
                        if c.op == CmdOp::Pointer
                            && c.ptr.as_ref().is_none_or(crate::pointer::is_move_only));
                    if !pointer_move {
                        self.trace.proto(&self.src, Dir::In, &env, &bytes);
                    }
                    return Ok(Some(env));
                }
                Err(e) => {
                    let msg = json!({"error": e.to_string()});
                    self.trace.record(
                        &self.src,
                        Dir::In,
                        "decode_error",
                        None,
                        None,
                        msg,
                        Some(&bytes),
                    );
                }
            }
        }
        Ok(None)
    }
}

/// Welcome keys a device must know before it is sent them: `replies` arrived in proto 0.4, and an
/// older decoder would reject the whole message.
const REPLIES_MINOR: u64 = 4;
/// `session.q` / `session.rp` (the agent's closing question for the Reply list) need proto 0.5.
const ASK_MINOR: u64 = 5;
/// `cmd type` arguments from this value up name the session's own answers (`session.rp`); below
/// it, the welcome's fixed replies.
pub const SESSION_REPLY_BASE: u64 = 100;

/// `welcome.voice` and the audio messages need proto 0.6.
const VOICE_MINOR: u64 = 6;

/// `welcome.keys` and the keyboard messages need proto 0.7 and the device's `feature_keys`.
const KEYS_MINOR: u64 = 7;
/// `kb_cands.line`, a `kb_cands` after `kb_pick` / `kb_del` / `kb_send`, and one `kb_cands` for
/// strokes that queued up (the latest `seq` only) need proto 0.27 (PROTOCOL §6a). `kb_del` with
/// `arg` 1 needs nothing from the device: an older one never sends it.
const KEYS_EDIT_MINOR: u64 = 27;
/// Quick-reply tiles: `kb_replies` after a `kb_start` that opens a keyboard, and `cmd kb_reply`
/// (tiles.rs, PROTOCOL §6a), need proto 0.28.
const KEYS_REPLIES_MINOR: u64 = 28;
/// `power` reports (POWER.md) arrived in proto 0.19; a device below it sends none.
const POWER_MINOR: u64 = 19;
/// `power` spans (proto 0.29): each one stored is answered with a `result` (`re` = its id), so the
/// device knows it can drop it; one sent again is answered and not stored twice.
const SPAN_MINOR: u64 = 29;
/// Review bodies and notes (REVIEW.md): `attention.rv` / `rl` / `note` / `la` / `lr`, `cmd review`
/// and `detail.rv` need proto 0.30.
const REVIEW_MINOR: u64 = 30;
/// The error text that ended a turn (session `er`).
const ERROR_MINOR: u64 = 31;
/// Any word of the composition is edited (`kb_sel`, `kb_cands.tl` / `sel`) and the whole of it
/// read (`kb_text`): proto 0.32.
const KEYS_SEL_MINOR: u64 = 32;
/// Question kinds, defaults and "Other" (`ask_q` keys 4-7), `caps.ql`, answer keyboards
/// (`kb_start.rid` / `qi`), typed answers (`cmd answer.tx`) and `result.qi`: proto 0.32.
const QUESTIONS_MINOR: u64 = 32;
/// The device's charset and text limits (`caps.tc`, PROTOCOL.md §2a).
const TEXT_MINOR: u64 = 33;

/// `action_dictate` on an attention, and `dictate` naming its `rid`, need proto 0.8.
const DICTATE_MINOR: u64 = 8;

/// Job sessions (`ag` = shell), `session.eta` / `session.exit` and `cmd rerun` need proto 0.9.
const JOBS_MINOR: u64 = 9;

/// `session.ctx` / `mdl` / `pm` / `pr` / `prs` and the `usage` message need proto 0.10 (GAUGES.md).
const GAUGES_MINOR: u64 = 10;

/// `attention.left` / `win` / `len`, `detail` chunks, `clear` handed_back and the hand-back by
/// `focus` with a rid need proto 0.11 (ANSWER-WINDOW.md).
const WINDOW_MINOR: u64 = 11;
/// Presence: `hush` on an attention and on the delta that enters done / error (PRESENCE.md).
const PRESENCE_MINOR: u64 = 12;
/// Standing rules: `attention.rule` / `scope` / `wide` and `cmd.rh` with approve (STANDING-RULES.md).
const RULES_MINOR: u64 = 13;
/// The done summary: `session.fc` / `la` / `lr` / `tp` / `dur` (DONE-SUMMARY.md).
const SUMMARY_MINOR: u64 = 14;
/// A transcript of up to 2047 bytes (`voice::MAX_TEXT_BYTES`, issue f97a); older devices hold 255.
const LONG_TRANSCRIPT_MINOR: u64 = 16;
/// Queued messages: `session.qd`, `cmd.q` and `cmd unqueue` (PROTOCOL §6d).
const QUEUE_MINOR: u64 = 17;
/// The last message (`session.lm` / `ll` / `lp`, `detail` without a rid) and questions answered on the
/// watch (`attention.qs`, `cmd answer`), LAST-MESSAGE.md.
const ANSWER_MINOR: u64 = 18;
/// The trackpad: `welcome.pointer` and `cmd pointer` (EXPERIMENTS.md).
const POINTER_MINOR: u64 = 20;
/// The agent graph: `cmd graph` and its `graph` answer (GRAPH.md).
const GRAPH_MINOR: u64 = 22;
/// Which finishes buzz: `device_cfg.done_buzz` in `welcome` and `cfg` (notify.rs, PROTOCOL.md §6j).
const NOTIFY_MINOR: u64 = 25;
/// `agent_pi`; an older device's decoder rejects an agent value it does not know.
const PI_MINOR: u64 = 23;

/// The feature flag a command of an optional group needs (`Scroll` or `Pointer`).
fn group_of(op: CmdOp) -> Feature {
    if op == CmdOp::Pointer {
        Feature::Pointer
    } else {
        Feature::Scroll
    }
}

fn keys_offered(minor: u64, feats: &[Feature]) -> Option<bool> {
    (minor >= KEYS_MINOR && feats.contains(&Feature::Keys)).then_some(true)
}

fn welcome(
    host: &HostInfo,
    replies: Option<Vec<String>>,
    voice: Option<bool>,
    keys: Option<bool>,
    pointer: Option<bool>,
    done_buzz: Option<DoneBuzz>,
) -> Welcome {
    let tz = chrono::Local::now().offset().local_minus_utc() / 60;
    Welcome {
        proto: PROTO,
        host: host.clone(),
        time: TimeSync {
            unix: now_unix(),
            tz_off: tz as i64,
        },
        cfg: DeviceCfg {
            privacy: Some(Privacy::Preview),
            alert: Some(AlertMode::Full),
            quiet_until: None,
            brightness: None,
            badge_handle: None,
            done_buzz,
        },
        replies,
        voice,
        keys,
        pointer,
    }
}

pub async fn run_link(
    shared: Arc<CoreCtx>,
    link: Box<dyn Link>,
    transport: &'static str,
) -> Result<()> {
    let info = LinkInfo {
        transport,
        peer: link.peer(),
    };
    let peer = info.peer.clone();
    let mut c = Conn {
        pending: VecDeque::new(),
        link,
        trace: shared.trace.clone(),
        src: transport.to_owned(),
        next_id: 1,
        privacy: Privacy::Meta,
        peer_minor: 0,
        dictate: false,
        deltas: DeltaQueue::default(),
        hidden: HashSet::new(),
        tidy: None,
        nested: None,
        nested_held: HashSet::new(),
        rids: HashSet::new(),
        linked: None,
        shows: crate::broker::Shows::OLD,
        text: crate::text::TextProfile::DEFAULT,
        modules: shared.modules(),
        served: Served {
            info: info.clone(),
            ..Served::default()
        },
        hello: None,
        done_buzz: None,
    };

    let Some(hello) = await_hello(&shared, &mut c, &info).await? else {
        return Ok(());
    };
    // The first module that claims the device owns the link; none: core serves it (SPLIT.md §3.13).
    c.served.owner = c.modules.claim(&info, &hello.1);
    // Admission comes before any session data reaches the link (SPLIT.md §3.7).
    if c.served.owner.admit(&shared, &info, &hello.1) == Admit::Refuse
        && !refuse(&shared, &mut c, &info, &hello.1).await?
    {
        return Ok(());
    }
    let uid = hex::encode(hello.1.dev.uid);
    // Admitted after its hello: BLE connects to this device on its own from now on.
    c.link.served(&uid);
    // USB first: core's own device on BLE waits while it is on USB too (arbiter.rs).
    let yields = c.served.owner.is_core() && transport == "ble";
    if yields && !standby(&shared, &mut c, &info, &uid).await? {
        return Ok(());
    }
    let link_id = shared.next_link.fetch_add(1, Ordering::Relaxed);
    c.served.id = link_id;
    let mut dev_key = None;
    let mut updates = match handshake(&shared, &mut c, hello, link_id, &info, &mut dev_key).await {
        Ok(u) => u,
        Err(e) => {
            unlist(&shared, dev_key, link_id);
            return Err(e);
        }
    };
    let _usb = (transport == "usb").then(|| shared.usb.hold(&uid));
    let owner = c.served.owner.name();
    tracing::info!("device connected: {peer} ({transport}, served by {owner})");

    let result = tokio::select! {
        r = serve(&shared, &mut c, &mut updates, link_id, &info, &mut dev_key) => r,
        () = shared.usb.until(&uid, true), if yields => {
            tracing::info!("{peer}: the device is on usb now, ending its ble link");
            Ok(())
        }
    };
    unlist(&shared, dev_key, link_id);
    c.served.owner.link_down(link_id);
    shared.ota.link_down(link_id);
    shared.say.link_down(link_id);
    tracing::info!("device disconnected: {peer}");
    result
}

/// Lists link `link_id` as device `key`, in place of what the link listed before (a re-handshake).
/// The device's newest live link is the one shown.
fn list(shared: &CoreCtx, key: &str, link_id: u64, entry: Value) {
    let mut links = shared.device_links.lock().unwrap();
    let mut devices = shared.devices.lock().unwrap();
    let live = links.entry(key.to_owned()).or_default();
    live.retain(|(id, _)| *id != link_id);
    live.push((link_id, entry.clone()));
    devices.insert(key.to_owned(), entry);
}

/// Drops the link's entry from the device list. Another live link of the same device stays listed:
/// a BLE link ended because its device is on USB (issue 20261218-91b0) leaves the USB link shown,
/// whichever of the two handshook last.
fn unlist(shared: &CoreCtx, dev_key: Option<String>, link_id: u64) {
    let Some(key) = dev_key else { return };
    let mut links = shared.device_links.lock().unwrap();
    let mut devices = shared.devices.lock().unwrap();
    let Some(live) = links.get_mut(&key) else {
        return;
    };
    live.retain(|(id, _)| *id != link_id);
    match live.last() {
        Some((_, entry)) => {
            devices.insert(key, entry.clone());
        }
        None => {
            links.remove(&key);
            devices.remove(&key);
        }
    }
}

/// Waits for the link's hello; `None` when the link ends first. Core's BLE pairing flags
/// (ble/pairing.rs) and a module that watches silent links hear when the hello is late, arrives,
/// or never comes.
async fn await_hello(
    shared: &CoreCtx,
    c: &mut Conn,
    info: &LinkInfo,
) -> Result<Option<(u64, Hello)>> {
    let ble = (crate::trust::judged(info) == "ble").then(|| shared.pairing.hello_timeout());
    let late = match (c.modules.hello_timeout(info), ble) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    let timeout = tokio::time::sleep(late.unwrap_or_default());
    tokio::pin!(timeout);
    let mut flagged = false;
    let got = loop {
        tokio::select! {
            r = c.recv() => match r {
                Ok(Some(Envelope { id, msg: Message::Hello(h), .. })) => break Ok(Some((id, h))),
                Ok(Some(_)) => {} // nothing is valid before hello
                Ok(None) => break Ok(None),
                Err(e) => break Err(e),
            },
            () = &mut timeout, if late.is_some() && !flagged => {
                flagged = true;
                crate::ble::pre_hello(&shared.pairing, info, PreHello::Late);
                c.modules.pre_hello(info, PreHello::Late);
            }
        }
    };
    let ev = match &got {
        Ok(Some(_)) => PreHello::Hello,
        _ => PreHello::Ended,
    };
    crate::ble::pre_hello(&shared.pairing, info, ev);
    c.modules.pre_hello(info, ev);
    got
}

/// A BLE link of core's own device while the same device is on USB (arbiter.rs): no welcome, and
/// what it sends is dropped, until the USB link goes. Returns `true` then, so the link is served
/// from its hello on, and `false` when the BLE link ends first.
async fn standby(shared: &CoreCtx, c: &mut Conn, info: &LinkInfo, uid: &str) -> Result<bool> {
    if !shared.usb.on_usb(uid) {
        return Ok(true);
    }
    let peer = &info.peer;
    tracing::info!("device on standby: {peer} (ble; device {uid} is served on usb)");
    loop {
        tokio::select! {
            r = c.recv() => if r?.is_none() {
                tracing::info!("device disconnected: {peer} (standby)");
                return Ok(false);
            }, // what it sends meanwhile is dropped unread
            () = shared.usb.until(uid, false) => {
                tracing::info!("{peer}: device {uid} left usb, serving it on ble");
                return Ok(true);
            }
        }
    }
}

/// How often a refused device's link asks its module again.
const TRUST_RECHECK: std::time::Duration = std::time::Duration::from_secs(2);

/// A refused device (PROTOCOL.md §8): no welcome, no snapshot, nothing it sends is acted on. The link
/// stays open and silent until it drops, so the transport does not reconnect in a loop; `agentlink
/// status` lists it with `trusted: false` meanwhile. Returns `true` once the owning module admits it
/// after all (`agentlink pair` or `agentlink devices trust`), so the link is served from its hello on.
async fn refuse(shared: &CoreCtx, c: &mut Conn, info: &LinkInfo, hello: &Hello) -> Result<bool> {
    let key = format!("untrusted:{}", hex::encode(hello.dev.uid));
    let dev = serde_json::to_value(&hello.dev).unwrap_or_default();
    if let Ok(mut d) = shared.devices.lock() {
        d.insert(
            key.clone(),
            json!({"transport": info.transport, "peer": info.peer, "dev": dev, "trusted": false}),
        );
    }
    let mut recheck = tokio::time::interval(TRUST_RECHECK);
    let res = loop {
        tokio::select! {
            r = c.recv() => match r {
                Ok(Some(_)) => {} // dropped unread
                Ok(None) => break Ok(false),
                Err(e) => break Err(e),
            },
            _ = recheck.tick() => {
                if c.served.owner.readmit(shared, info, hello) {
                    break Ok(true);
                }
            }
        }
    };
    if let Ok(mut d) = shared.devices.lock() {
        d.remove(&key);
    }
    res
}

/// hello → welcome → snapshot. Also used for a hello on a live link (device reboot or
/// link timeout), which restarts the link's protocol state. Returns a fresh update
/// subscription.
async fn handshake(
    shared: &CoreCtx,
    c: &mut Conn,
    hello: (u64, Hello),
    link_id: u64,
    info: &LinkInfo,
    dev_key: &mut Option<String>,
) -> Result<tokio::sync::broadcast::Receiver<Update>> {
    let peer = &info.peer;
    if hello.1.proto.0 != PROTO.0 {
        bail!(
            "{peer}: protocol major {} not supported (daemon speaks {})",
            hello.1.proto.0,
            PROTO.0
        );
    }
    c.next_id = 1;
    c.peer_minor = hello.1.proto.1;
    c.hello = Some(hello.1.clone()); // the gates below read its flags
    let shows = crate::broker::Shows::of(c.peer_minor >= QUESTIONS_MINOR, hello.1.caps.ql);
    match &c.linked {
        Some(l) => l.set(shows),
        None => c.linked = Some(shared.broker.link_as(shows)),
    }
    c.shows = shows;
    c.text = match &hello.1.caps.tc {
        Some(tc) if c.peer_minor >= TEXT_MINOR => crate::text::TextProfile::of(tc),
        _ => crate::text::TextProfile::DEFAULT,
    };
    c.deltas.clear(); // the snapshot below carries them
    c.hidden.clear();
    c.tidy = (c.peer_minor >= crate::tidy::TIDY_MINOR).then_some(hello.1.dev.uid);
    c.nested = (!shared.nested.shows(&hello.1.dev)).then_some(hello.1.dev.uid);
    c.rids.clear(); // the welcome drops the device's cards; the pending ones are re-sent below

    // Subscribe before taking the snapshot so no update is lost in between.
    let (sessions, updates) = shared.registry.subscribe();
    let replies = (c.peer_minor >= REPLIES_MINOR).then(|| shared.replies.clone());
    let voice = (c.has(VOICE_MINOR, Feature::Voice) && shared.stt.is_some()).then_some(true);
    let keys = keys_offered(c.peer_minor, &hello.1.caps.feats);
    c.dictate = voice.is_some()
        && c.peer_minor >= DICTATE_MINOR
        && hello.1.caps.feats.contains(&Feature::Voice);
    let pointer =
        (c.has(POINTER_MINOR, Feature::Pointer) && shared.pointer.available()).then_some(true);
    c.done_buzz = (c.peer_minor >= NOTIFY_MINOR).then(crate::notify::mode);
    // One entry per device id, so a re-handshake or a reconnect on a new link replaces it. Listed
    // before the welcome: a device that has its snapshot is in `agentlink status` (issue 20261209-af11).
    let key = hex::encode(hello.1.dev.uid);
    let dev = serde_json::to_value(&hello.1.dev).unwrap_or_default();
    if let Some(old) = dev_key.take().filter(|k| *k != key) {
        unlist(shared, Some(old), link_id);
    }
    let entry = json!({"transport": info.transport, "peer": peer, "dev": dev, "link": link_id});
    list(shared, &key, link_id, entry);
    *dev_key = Some(key.clone());
    let w = welcome(&shared.host, replies, voice, keys, pointer, c.done_buzz);
    c.privacy = w.cfg.privacy.unwrap_or(Privacy::Meta);
    c.send(Some(hello.0), Message::Welcome(w)).await?;
    let sessions = unnested(shared, c, sessions);
    let sessions = untidied(shared, c, sessions);
    let mut sessions = c.sessions_for_peer(sessions);
    // capped only now, so the sessions this device does not show leave room for the ones it does
    sessions.truncate(crate::registry::MAX_SESSIONS);
    c.send(
        None,
        Message::Snapshot(Snapshot {
            sessions,
            away: None,
        }),
    )
    .await?;
    // Requests still waiting for an answer: a device that connects now can still give it.
    for att in shared.broker.pending() {
        let att = c.refit(shared, att);
        c.send(None, Message::Attention(att)).await?;
    }
    c.send_usage(shared.registry.usage()).await?;
    // the selection to follow, its maker's too: a device that rebooted has forgotten it (§6k)
    // (an evicted one is no selection for this device: §6m)
    if let Some(sel) = shared.registry.selection() {
        if c.peer_minor >= crate::sel::SEL_MINOR {
            let sel =
                Some(sel).filter(|s| !evicted(shared, c, s.sid) && !c.nested_held.contains(&s.sid));
            c.send(None, Message::Sel(crate::sel::wire(sel.as_ref())))
                .await?;
        }
    }

    let hello = c.hello.insert(hello.1);
    let dev = Device {
        id: link_id,
        link: info,
        hello,
        held: false,
    };
    c.served.owner.on_hello(&dev);
    // PROTOCOL §6c: a device that claims firmware updates can be sent one (`agentlink ota`); its
    // minor is checked when one is asked for, so the CLI can say why an old device is not offered
    if claims(hello, Feature::Ota) {
        if let Some(policy) = c.served.owner.firmware(&dev) {
            shared.ota.hello(crate::ota::OtaDevice {
                key,
                link_id,
                minor: hello.proto.1,
                fw: hello.dev.fw.clone(),
                usb: info.transport == "usb",
                peer: peer.clone(),
                board: hello.dev.board.clone(),
                policy,
            });
        }
    }
    Ok(updates)
}

/// Offers the link the narrator's spoken lines when its hello claims `say` at 0.37 (say.rs).
fn say_attach(shared: &CoreCtx, c: &Conn, link_id: u64, tx: &crate::module::LinkTx) {
    match &c.hello {
        Some(h) if c.has(crate::say::SAY_MINOR, Feature::Say) => {
            shared
                .say
                .attach(link_id, h.dev.class, h.caps.max_msg, tx.clone());
        }
        _ => shared.say.link_down(link_id),
    }
}

async fn serve(
    shared: &CoreCtx,
    c: &mut Conn,
    updates: &mut tokio::sync::broadcast::Receiver<Update>,
    link_id: u64,
    info: &LinkInfo,
    dev_key: &mut Option<String>,
) -> Result<()> {
    let (transport, peer) = (info.transport, &info.peer);
    let mut sc = ScrollState::default();
    // The running scroll batch lives outside `sc` so the select! branches borrow separate things.
    let mut inflight: Option<Inflight> = None;
    let (vtx, mut vrx) = tokio::sync::mpsc::unbounded_channel();
    let mut vs = VoiceState {
        recs: HashMap::new(),
        done: vtx,
        keys: crate::keys::KeysLink::default(),
    };
    // The modules' messages for this device, and their hold on the link (a bench run, BENCH.md §4:
    // no registry or broker traffic, its commands go to the module).
    let (mtx, mut mrx) = tokio::sync::mpsc::unbounded_channel();
    c.served.owner.on_link(link_id, &mtx);
    // core's firmware updates send through the same inbox (ota.rs)
    shared.ota.attach(link_id, mtx.clone());
    say_attach(shared, c, link_id, &mtx);
    loop {
        let deferred_due = sc.deferred_due();
        let deltas_due = c.deltas.next_due();
        tokio::select! {
            Some(m) = mrx.recv() => match m {
                ToLink::Send(msg) => c.send(None, *msg).await?,
                ToLink::Hold(on) => {
                    let was = std::mem::replace(&mut c.served.held, on);
                    shared.trace.record(&c.src, Dir::Internal, "bench_hold", None, None, json!({"on": on}), None);
                    if was && !on {
                        resync(shared, c).await?;
                    }
                }
            },
            env = c.recv() => match env? {
                None => return Ok(()),
                Some(Envelope { id, msg: Message::Hello(h), .. }) => {
                    shared.trace.record(&c.src, Dir::Internal, "rehandshake", None, None, json!({"peer": peer}), None);
                    // a device another module (or core) owns, or a refused one: the link ends
                    let owner = c.modules.claim(info, &h);
                    if !owner.same(&c.served.owner) || owner.admit(shared, info, &h) == Admit::Refuse {
                        return Ok(());
                    }
                    *updates = handshake(shared, c, (id, h), link_id, info, dev_key).await?;
                    say_attach(shared, c, link_id, &mtx);
                    tracing::info!("device re-handshake: {peer} ({transport})");
                }
                // held: the module answers every command, nothing reaches an agent or a terminal
                Some(Envelope { id, msg: Message::Cmd(cmd), .. }) if c.served.held => {
                    if let Some(dev) = c.device(link_id, info, true) {
                        // a module that does not take it drops it: the link is held
                        drop(c.served.owner.on_message(&dev, Message::Cmd(cmd)));
                    }
                    c.send(Some(id), Message::Result(CmdResult::ok())).await?;
                }
                Some(Envelope { id, re, msg }) => {
                    // a device's own messages (fw_ack, power, dbg_*) go to its module first
                    let msg = match c.device(link_id, info, c.served.held) {
                        Some(dev) => c.served.owner.on_message(&dev, msg),
                        None => Some(msg),
                    };
                    if let Some(Message::Said(s)) = msg {
                        // the device's answer to a spoken line: no reply (PROTOCOL.md §6n)
                        shared.say.said(link_id, s);
                    } else if let Some(msg) = msg {
                        handle(shared, c, Envelope { id, re, msg }, &mut sc, &mut inflight, &mut vs).await?;
                    }
                }
            },
            Some((aid, sid, text)) = vrx.recv() => {
                // the transcript waits for the user's hold; the device shows it meanwhile, and the hold
                // types only what the device could show
                let max = if c.peer_minor >= LONG_TRANSCRIPT_MINOR {
                    crate::voice::MAX_TEXT_BYTES
                } else {
                    crate::voice::OLD_MAX_TEXT_BYTES
                };
                let text = crate::voice::fit(&text, max);
                shared.transcripts.lock().unwrap().put(aid, sid, text.clone());
                c.send(None, Message::Transcript(Transcript { aid, text, autosend_ms: 0 })).await?;
            },
            done = async { inflight.as_mut().expect("guarded by the branch condition").await }, if inflight.is_some() => {
                inflight = None;
                let (b, res) = done?;
                scroll_done(shared, c, &mut sc, &mut inflight, b, res).await?;
            },
            _ = tokio::time::sleep_until(deferred_due), if sc.deferred.is_some() => {
                if let Some((re, r, _)) = sc.deferred.take() {
                    sc.last_sent = Some(Instant::now());
                    c.send(Some(re), Message::Result(r)).await?;
                }
            },
            _ = tokio::time::sleep_until(deltas_due.unwrap_or_else(Instant::now)), if deltas_due.is_some() => {
                c.send_due_deltas().await?;
            },
            u = updates.recv() => match u {
                // held for the bench: dropped here, the resync at the end brings the watch up to date
                Ok(_) | Err(RecvError::Lagged(_)) if c.served.held => {}
                Ok(Update::Upsert(mut s)) => {
                    let nested = held(shared, c, s.sid);
                    if nested && !crate::tidy::wants(&s) {
                        // nested, on a device that hides them: not a word of it, not even a buzz
                        c.nested_held.insert(s.sid);
                    } else {
                        // `hush` from the registry: back to a done that is no new finish (roll-up)
                        let back = s.hush == Some(true);
                        if enters_finished(&s) && !back {
                            c.send_notify(crate::notify::mode()).await?;
                        }
                        if c.peer_minor >= PRESENCE_MINOR && !back {
                            s.hush = finished_hush(shared, &s).await;
                        }
                        match c.tidy.filter(|u| shared.tidy.hidden(*u, s.sid)) {
                            // a need for the user brings it in, in full
                            _ if nested => surface(shared, c, s.sid).await?,
                            // evicted: only a need for the user brings it back, in full; work does not
                            Some(uid) if crate::tidy::wants(&s) => reveal(shared, c, uid, s.sid).await?,
                            Some(_) => {}
                            None => c.send_delta(s).await?,
                        }
                    }
                }
                Ok(Update::Gone(sid)) => {
                    let tidied = c.tidy.is_some_and(|u| shared.tidy.reveal(u, sid));
                    let nested = c.nested_held.remove(&sid);
                    shared.nested.forget(sid);
                    if !c.hidden.remove(&sid) && !tidied && !nested {
                        c.send(None, Message::Gone(Gone { sid })).await?
                    }
                }
                Ok(Update::Nested(sid)) => {
                    // shown already, then found nested: gone from a device that hides them
                    let shown = !c.hidden.contains(&sid) && !evicted(shared, c, sid);
                    if held(shared, c, sid) && c.nested_held.insert(sid) && shown {
                        c.send(None, Message::Gone(Gone { sid })).await?
                    }
                }
                Ok(Update::Attention(a)) => {
                    if held(shared, c, a.sid) {
                        surface(shared, c, a.sid).await?;
                    }
                    if let Some(uid) = c.tidy.filter(|u| shared.tidy.hidden(*u, a.sid)) {
                        reveal(shared, c, uid, a.sid).await?;
                    }
                    let a = c.refit(shared, a);
                    c.send(None, Message::Attention(a)).await?
                }
                Ok(Update::Clear(cl)) => c.send(None, Message::Clear(cl)).await?,
                Ok(Update::Usage(u)) => c.send_usage(Some(u)).await?,
                Ok(Update::Sel(sel)) => {
                    // selected (on another device): an evicted session comes back to follow it
                    let picked = sel.as_ref().map(|s| s.sid);
                    if let Some(sid) = picked.filter(|s| held(shared, c, *s)) {
                        surface(shared, c, sid).await?;
                    }
                    if let Some((uid, sid)) =
                        c.tidy.zip(picked).filter(|(u, s)| shared.tidy.hidden(*u, *s))
                    {
                        reveal(shared, c, uid, sid).await?;
                    }
                    if crate::sel::reaches(sel.as_ref(), c.peer_minor, c.served.id) {
                        c.send(None, Message::Sel(crate::sel::wire(sel.as_ref()))).await?
                    }
                }
                // Missed updates: the device has drifted, so send a full replacement.
                Err(RecvError::Lagged(_)) => resync(shared, c).await?,
                Err(RecvError::Closed) => return Ok(()),
            },
        }
    }
}

/// `Some(true)` when the delta enters done / error while the user has that session's terminal in front
/// of them: the watch need not buzz (PRESENCE.md). A session armed with Notify (the delta clears `ntf`)
/// is one the user asked to be told about, so it buzzes whatever presence says.
/// A full replacement of what the device shows: after missed updates, or after a bench run held the link.
async fn resync(shared: &CoreCtx, c: &mut Conn) -> Result<()> {
    c.deltas.clear();
    if let Some(dev) = c.hello.as_ref().map(|h| h.dev.clone()) {
        c.nested = (!shared.nested.shows(&dev)).then_some(dev.uid);
    }
    let sessions = unnested(shared, c, shared.registry.sessions());
    let sessions = untidied(shared, c, sessions);
    let mut sessions = c.sessions_for_peer(sessions);
    // capped only now, so the sessions this device does not show leave room for the ones it does
    sessions.truncate(crate::registry::MAX_SESSIONS);
    c.send(
        None,
        Message::Snapshot(Snapshot {
            sessions,
            away: None,
        }),
    )
    .await?;
    // A snapshot drops only the cards of sessions that are gone, so a request that
    // ended during the lag needs its own clear. Why it ended is lost: `cancelled`
    // removes the card without claiming an answer or a hand-back.
    let pending = shared.broker.pending();
    let open: HashSet<u64> = pending.iter().map(|a| a.rid).collect();
    let mut ended: Vec<u64> = c
        .rids
        .iter()
        .copied()
        .filter(|r| !open.contains(r))
        .collect();
    ended.sort_unstable();
    for rid in ended {
        c.send(
            None,
            Message::Clear(Clear {
                rid,
                why: ClearWhy::Cancelled,
            }),
        )
        .await?;
    }
    for att in pending {
        let att = c.refit(shared, att);
        c.send(None, Message::Attention(att)).await?;
    }
    c.send_usage(shared.registry.usage()).await?;
    // a selection made or cleared during the lag; none is sent as `sid` 0
    let sel = shared
        .registry
        .selection()
        .filter(|s| !evicted(shared, c, s.sid) && !c.nested_held.contains(&s.sid));
    if crate::sel::reaches(sel.as_ref(), c.peer_minor, c.served.id) {
        c.send(None, Message::Sel(crate::sel::wire(sel.as_ref())))
            .await?;
    }
    Ok(())
}

async fn finished_hush(shared: &CoreCtx, s: &Session) -> Option<bool> {
    if !enters_finished(s) {
        return None;
    }
    let (here, _, _) = crate::presence::global()
        .here_async(shared.registry.host_ctx(s.sid))
        .await;
    hush_finished(s, here)
}

/// The delta enters done / error.
fn enters_finished(s: &Session) -> bool {
    matches!(s.st, Some(SessState::Done | SessState::Error))
}

/// The Finished row of the table for a session at `here`, except that a session armed with Notify (the
/// delta that enters done clears `ntf`) buzzes whatever presence says.
fn hush_finished(s: &Session, here: crate::presence::Here) -> Option<bool> {
    (enters_finished(s) && s.ntf != Some(false))
        .then(|| crate::presence::hush(crate::presence::Event::Finished, here))
        .filter(|h| *h)
}

/// Recordings being received on one link, and where finished transcripts come back (voice.rs).
struct VoiceState {
    recs: HashMap<u64, crate::voice::Recording>,
    done: tokio::sync::mpsc::UnboundedSender<(u64, Option<u64>, String)>,
    /// The swipe keyboard open on this link (keys.rs); dropped with it.
    keys: crate::keys::KeysLink,
}

/// The session a keyboard action types into, with the refusals of quick replies (typing.rs).
fn keys_target(
    shared: &CoreCtx,
    sid: Option<u64>,
) -> std::result::Result<crate::keys::Target, ResultErr> {
    match sid.map_or(Route::Unknown, |sid| shared.registry.route(sid)) {
        Route::Ready(session, ctx) => {
            let refusal = crate::typing::refusal(&session, shared.broker.open_for(session.sid));
            Ok(crate::keys::Target {
                session,
                ctx,
                refusal,
            })
        }
        Route::Unknown => Err(ResultErr::Stale),
        Route::Unsupported => Err(ResultErr::Unsupported),
    }
}

/// `kb_stroke` and, for a device with proto >= 0.27, the strokes of the same keyboard that have
/// already arrived behind it: they are decoded together and answered once (keys.rs). The first
/// other message read stays queued for the main loop.
fn keys_batch(c: &mut Conn, first: KbStroke) -> Result<Vec<KbStroke>> {
    let kid = first.kid;
    let mut batch = vec![first];
    if c.peer_minor < KEYS_EDIT_MINOR || c.served.held {
        return Ok(batch);
    }
    while batch.len() < MAX_KEYS_BATCH {
        match c.ready()? {
            Some(Envelope {
                msg: Message::KbStroke(kb),
                ..
            }) if kb.kid == kid => batch.push(kb),
            Some(other) => {
                c.pending.push_back(Some(other));
                break;
            }
            None => break,
        }
    }
    Ok(batch)
}

/// A `kb_cands` as the device can decode it: `line` is proto 0.27 (PROTO-20).
fn keys_for_peer(peer_minor: u64, k: &mut KbCands) {
    if peer_minor < KEYS_EDIT_MINOR {
        k.line = None;
    }
    if peer_minor < KEYS_SEL_MINOR {
        (k.tl, k.sel) = (None, None);
    }
}

/// The `kb_cands` that refuses a `kb_start`: no keyboard opens.
fn kb_refused(kid: u64, err: ResultErr) -> KbCands {
    KbCands {
        kid,
        seq: 0,
        cands: Vec::new(),
        typed: None,
        err: Some(err),
        line: None,
        tl: None,
        sel: None,
    }
}

/// At most this many queued strokes are decoded together (a tap word rarely has more letters).
const MAX_KEYS_BATCH: usize = 32;

async fn handle(
    shared: &CoreCtx,
    c: &mut Conn,
    env: Envelope,
    sc: &mut ScrollState,
    inflight: &mut Option<Inflight>,
    vs: &mut VoiceState,
) -> Result<()> {
    match env.msg {
        // a device that does not claim voice is not offered it, so its audio is dropped
        Message::AudioStart(a) if shared.stt.is_some() && c.has(VOICE_MINOR, Feature::Voice) => {
            vs.recs.clear(); // one recording at a time per watch
            vs.recs.insert(a.aid, crate::voice::Recording::new(a.sid));
            if let Some(stt) = &shared.stt {
                stt.warm();
            }
            Ok(())
        }
        Message::Audio(a) => {
            if let Some(r) = vs.recs.get_mut(&a.aid) {
                if !r.push(a.seq, a.data) {
                    vs.recs.remove(&a.aid); // longer than the watch ever records
                }
            }
            Ok(())
        }
        Message::AudioEnd(e) => {
            let (Some(rec), Some(stt)) = (vs.recs.remove(&e.aid), shared.stt.clone()) else {
                return Ok(());
            };
            let done = vs.done.clone();
            let dir = crate::paths::home().join("voice");
            tokio::task::spawn_blocking(move || {
                let pcm = rec.pcm();
                let t0 = Instant::now();
                let text = stt.transcribe(&pcm, &dir, e.aid).unwrap_or_else(|err| {
                    tracing::warn!("transcription failed: {err}");
                    String::new()
                });
                // the words are the user's: only their count reaches the log
                tracing::info!(
                    "recording {} ({:.1} s) transcribed in {} ms: {} words",
                    e.aid,
                    pcm.len() as f64 / crate::voice::RATE as f64,
                    t0.elapsed().as_millis(),
                    text.split_whitespace().count()
                );
                let _ = done.send((e.aid, rec.sid, text));
            });
            Ok(())
        }
        Message::KbStart(kb) => {
            // an answer keyboard (proto 0.32): the text it starts from, or why there is none
            let answer = match kb.rid.filter(|_| c.peer_minor >= QUESTIONS_MINOR) {
                Some(rid) => {
                    let qi = kb.qi.unwrap_or(0);
                    match shared.broker.draft_of(rid, qi, kb.sid) {
                        Ok(text) => Some((rid, qi, text)),
                        Err((e, _)) => {
                            return c.send(None, Message::KbCands(kb_refused(kb.kid, e))).await
                        }
                    }
                }
                None => None,
            };
            // an unusable layout or session: later strokes are answered `stale`
            let Ok(t) = keys_target(shared, Some(kb.sid)) else {
                return Ok(());
            };
            let tiles = if c.peer_minor >= KEYS_REPLIES_MINOR {
                crate::tiles::load(t.session.ag)
            } else {
                Vec::new()
            };
            let started = vs.keys.start(&shared.term, &t, &kb, tiles).await;
            let seeded = match (&answer, &started) {
                (Some((rid, qi, text)), crate::keys::Started::Opened(_)) => {
                    vs.keys.answer(kb.kid, *rid, *qi, text)
                }
                _ => None,
            };
            if let crate::keys::Started::Opened(r) = started {
                // no list, or a device below 0.28: no message it cannot decode
                if !r.tiles.is_empty() {
                    c.send(None, Message::KbReplies(r)).await?;
                }
            }
            // an answer keyboard shows the draft (or default) it starts from (spec 0.32 §2.3)
            match seeded {
                Some(mut k) => {
                    keys_for_peer(c.peer_minor, &mut k);
                    c.send(None, Message::KbCands(k)).await
                }
                None => Ok(()),
            }
        }
        Message::KbStroke(kb) => {
            let batch = keys_batch(c, kb)?;
            let last = batch.last().map_or((0, 0), |k| (k.kid, k.seq));
            let mut reply = match keys_target(shared, vs.keys.sid_of(last.0)) {
                Ok(t) => vs.keys.strokes(&shared.term, &t, &batch).await,
                Err(e) => KbCands {
                    kid: last.0,
                    seq: last.1,
                    cands: Vec::new(),
                    typed: None,
                    err: Some(e),
                    line: None,
                    tl: None,
                    sel: None,
                },
            };
            keys_for_peer(c.peer_minor, &mut reply);
            c.send(None, Message::KbCands(reply)).await
        }
        Message::Cmd(cmd)
            if matches!(
                cmd.op,
                CmdOp::KbPick | CmdOp::KbDel | CmdOp::KbSend | CmdOp::KbEnd | CmdOp::KbReply
            ) =>
        {
            let confirmed = cmd.confirmed_ms();
            let (res, shown) = match keys_target(shared, cmd.sid) {
                Ok(t) => {
                    vs.keys
                        .cmd(&shared.term, &t, cmd.op, cmd.arg, confirmed)
                        .await
                }
                Err(e) => (fail(e, "no terminal for this session"), None),
            };
            // an answer keyboard's Done or close: its text is kept with the request (proto 0.32)
            if let Some(d) = vs.keys.take_draft() {
                shared.broker.set_draft(d.rid, d.qi, d.text);
            }
            // the new state first, so the device has it when the result comes
            if let Some(shown) = shown.filter(|_| c.peer_minor >= KEYS_EDIT_MINOR) {
                // the composition after the command: a device below 0.27 does not expect it
                c.send(None, Message::KbCands(shown)).await?;
            }
            c.send(Some(env.id), Message::Result(res)).await
        }
        Message::Cmd(cmd) if matches!(cmd.op, CmdOp::KbSel | CmdOp::KbText) => {
            if !c.has(KEYS_SEL_MINOR, Feature::Keys) {
                let res = fail(
                    ResultErr::Unsupported,
                    "kb_sel and kb_text need proto 0.32 and feature_keys",
                );
                return c.send(Some(env.id), Message::Result(res)).await;
            }
            let sid = cmd.sid.unwrap_or(0);
            let off = match cmd.arg {
                Some(Arg::Uint(n)) => Some(n),
                _ => None,
            };
            if cmd.op == CmdOp::KbSel {
                let (res, shown) = vs.keys.select(sid, off);
                if let Some(shown) = shown {
                    c.send(None, Message::KbCands(shown)).await?;
                }
                c.send(Some(env.id), Message::Result(res)).await
            } else {
                // the page is the user's text: the trace keeps only that there was one (trace.rs)
                let (res, page) = vs.keys.page(sid, off.unwrap_or(0));
                if let Some(page) = page {
                    c.send(None, Message::KbText(page)).await?;
                }
                c.send(Some(env.id), Message::Result(res)).await
            }
        }
        Message::Cmd(cmd)
            if matches!(cmd.op, CmdOp::Scroll | CmdOp::Pointer) && !c.has(0, group_of(cmd.op)) =>
        {
            let res = fail(
                ResultErr::Unsupported,
                "the device does not claim this feature",
            );
            c.send(Some(env.id), Message::Result(res)).await
        }
        Message::Cmd(cmd) if cmd.op == CmdOp::Scroll => {
            scroll_cmd(shared, c, sc, inflight, env.id, &cmd).await
        }
        Message::Cmd(cmd) if cmd.op == CmdOp::Pointer => match pointer_cmd(shared, &cmd).await {
            Some(res) => c.send(Some(env.id), Message::Result(res)).await,
            None => Ok(()),
        },
        Message::Cmd(cmd) if cmd.op == CmdOp::Detail => detail_cmd(shared, c, env.id, &cmd).await,
        Message::Cmd(cmd) if cmd.op == CmdOp::View => {
            let res = view_cmd(shared, c, &cmd);
            c.send(Some(env.id), Message::Result(res)).await
        }
        Message::Cmd(cmd) if cmd.op == CmdOp::Review => review_cmd(shared, c, env.id, &cmd).await,
        Message::Cmd(cmd) if cmd.op == CmdOp::Tidy => {
            let res = tidy_cmd(shared, c).await?;
            c.send(Some(env.id), Message::Result(res)).await
        }
        Message::Cmd(cmd) if cmd.op == CmdOp::Evict => {
            let res = evict_cmd(shared, c, cmd.sid).await?;
            c.send(Some(env.id), Message::Result(res)).await
        }
        Message::Cmd(cmd) if cmd.op == CmdOp::Restore => {
            let res = restore_cmd(shared, c).await?;
            c.send(Some(env.id), Message::Result(res)).await
        }
        Message::Cmd(cmd) if cmd.op == CmdOp::Blob => blob_cmd(shared, c, env.id, &cmd).await,
        Message::Cmd(cmd) if cmd.op == CmdOp::Graph => {
            let graph = cmd.sid.and_then(|sid| shared.registry.graph(sid));
            match graph {
                _ if !c.has(GRAPH_MINOR, Feature::Graph) => {
                    let res = fail(
                        ResultErr::Unsupported,
                        "graph needs proto 0.22 and feature_graph",
                    );
                    c.send(Some(env.id), Message::Result(res)).await
                }
                Some(g) => c.send(Some(env.id), Message::Graph(g)).await,
                None => {
                    let res = fail(ResultErr::Stale, "unknown session");
                    c.send(Some(env.id), Message::Result(res)).await
                }
            }
        }
        Message::Cmd(cmd) if cmd.op == CmdOp::Answer => {
            let res = answer_cmd(shared, c.peer_minor, &cmd);
            c.send(Some(env.id), Message::Result(res)).await
        }
        Message::Cmd(cmd) => {
            if cmd.op == CmdOp::Focus && c.peer_minor >= WINDOW_MINOR {
                hand_back(shared, &cmd);
            }
            let res = handle_cmd(shared, &cmd).await;
            c.send(Some(env.id), Message::Result(res)).await
        }
        Message::Ping(_) => c.send(Some(env.id), Message::Pong(Empty {})).await,
        Message::Log(l) => {
            tracing::info!(target: "device", lvl = ?l.lvl, "device: {}", l.msg);
            Ok(())
        }
        // Traced on receipt; nothing else to do yet.
        // a firmware update's answers (ota.rs); a module may have taken them first
        Message::FwAck(a) => {
            if let Some(h) = &c.hello {
                shared.ota.on_ack(&hex::encode(h.dev.uid), a);
            }
            Ok(())
        }
        // a module may have taken it first (its own log)
        Message::Power(p) if c.has(POWER_MINOR, Feature::Power) => {
            if log_power(shared, c, &p) && c.peer_minor >= SPAN_MINOR {
                c.send(Some(env.id), Message::Result(CmdResult::ok()))
                    .await?;
            }
            Ok(())
        }
        Message::Power(p) => {
            tracing::debug!(
                "power span {:?}.{} dropped: feature_power not claimed (minor {})",
                p.boot,
                p.seq,
                c.peer_minor
            );
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Logs a power report (power.rs); true when it is in the log, written now or before. A failed write
/// is traced and answers nothing, so the device sends the span again.
fn log_power(shared: &CoreCtx, c: &Conn, p: &Power) -> bool {
    let (Some(log), Some(h)) = (&shared.power, &c.hello) else {
        return true;
    };
    let uid = hex::encode(h.dev.uid);
    let src = crate::power::Source {
        uid: &uid,
        board: &h.dev.board,
        fw: &h.dev.fw,
        transport: c.served.info.transport,
    };
    match log.record(&src, p, crate::registry::now_unix()) {
        Ok(_) => true,
        Err(e) => {
            tracing::warn!("power report from {uid} not logged: {e}");
            false
        }
    }
}

/// Open on PC on a request (`focus` with its `rid`, proto 0.11): the request goes back to the terminal
/// at once. It answers nothing: the hook ends with no decision, as when the window runs out.
fn hand_back(shared: &CoreCtx, cmd: &Cmd) {
    let Some(rid) = cmd.rid else {
        return;
    };
    let done = shared.broker.hand_back(rid, cmd.sid);
    shared
        .trace
        .audit("hand_back", cmd.sid, Some(rid), json!({"open": done}));
}

/// `cmd detail {rid, arg: off}` (proto 0.11, ANSWER-WINDOW.md §4): the full text of an open request
/// from byte `off`, as `detail` chunks of at most [`DETAIL_CHUNK`](crate::broker::DETAIL_CHUNK) bytes
/// cut on character boundaries, then one `result`. Without a rid (proto 0.18, LAST-MESSAGE.md §2.3): the
/// session's last message, its chunks naming the message (`lm`): as markdown naming the images it
/// takes for a device with `caps.rich` (proto 0.35, LAST-MESSAGE.md §5). Withheld under privacy `meta`.
async fn detail_cmd(shared: &CoreCtx, c: &mut Conn, id: u64, cmd: &Cmd) -> Result<()> {
    let off = match cmd.arg {
        None => Some(0),
        Some(Arg::Uint(o)) => usize::try_from(o).ok(),
        Some(_) => None,
    };
    let at = |text: String, off: usize| {
        if text.is_char_boundary(off) {
            Ok((text, off))
        } else {
            Err((ResultErr::Denied, "bad offset"))
        }
    };
    // (rid, sid, lm, text, off)
    let res = if c.peer_minor < WINDOW_MINOR {
        Err((ResultErr::Unsupported, "detail needs proto 0.11"))
    } else if !preview_allowed(c.privacy) {
        Err((ResultErr::Denied, "content is withheld"))
    } else {
        match (cmd.rid, off) {
            (_, None) => Err((ResultErr::Denied, "bad offset")),
            (None, _) if c.peer_minor < ANSWER_MINOR => Err((ResultErr::Denied, "rid required")),
            (None, Some(off)) => match cmd.sid {
                None => Err((ResultErr::Denied, "sid required")),
                Some(sid) => match shared.registry.last_message(sid) {
                    None => Err((ResultErr::Stale, "no last message")),
                    Some((lm, text)) => {
                        let rich = c.rich_limits().and_then(|l| {
                            let (rm, r) = shared.registry.rich_message(sid)?;
                            (rm == lm).then(|| r.markdown(&l.filter(&r.atts()), l.md_max))
                        });
                        at(rich.unwrap_or(text), off).map(|(t, o)| (None, sid, Some(lm), t, o))
                    }
                },
            },
            (Some(rid), Some(off)) => shared
                .broker
                .detail(rid)
                .and_then(|(sid, text)| at(text, off).map(|(t, o)| (Some(rid), sid, None, t, o))),
        }
    };
    let res = match res {
        Ok((rid, sid, lm, text, off)) => {
            let total = text.len() as u64;
            for (at, chunk) in chunks(&text, off, crate::broker::DETAIL_CHUNK) {
                let d = Detail {
                    rid,
                    sid: Some(sid),
                    text: chunk.to_owned(),
                    off: Some(at as u64),
                    total: Some(total),
                    lm,
                    rv: None,
                };
                c.send(None, Message::Detail(d)).await?;
            }
            CmdResult::ok()
        }
        Err((err, msg)) => fail(err, msg),
    };
    c.send(Some(id), Message::Result(res)).await
}

/// `cmd blob {sid, bl: {lm, id, off}}` (proto 0.35, LAST-MESSAGE.md §5): an image of the session's
/// last message from byte `off`, as `blob` chunks of at most `max_msg - 256` bytes, then one
/// `result`. Only the attachments the device's `caps.rich` take; the file is checked again.
/// Withheld under privacy `meta`. Never traced (trace.rs).
async fn blob_cmd(shared: &CoreCtx, c: &mut Conn, id: u64, cmd: &Cmd) -> Result<()> {
    let res = match (c.rich_limits(), cmd.sid, &cmd.bl) {
        (None, ..) => Err((
            ResultErr::Unsupported,
            "blob needs proto 0.35 and caps.rich",
        )),
        _ if !preview_allowed(c.privacy) => Err((ResultErr::Denied, "content is withheld")),
        (_, None, _) => Err((ResultErr::Denied, "sid required")),
        (_, _, None) => Err((ResultErr::Denied, "bl required")),
        (Some(l), Some(sid), Some(bl)) => match shared.registry.rich_message(sid) {
            None => Err((ResultErr::Stale, "no last message")),
            Some((lm, _)) if lm != bl.lm => Err((ResultErr::Stale, "message moved on")),
            Some((_, r)) if !l.filter(&r.atts()).iter().any(|a| a.id == bl.id) => {
                Err((ResultErr::Denied, "not an attachment this device takes"))
            }
            Some((lm, r)) => match r.read(&bl.id) {
                Err(ReadErr::Unknown) => Err((ResultErr::Denied, "no such attachment")),
                Err(ReadErr::Gone) => Err((ResultErr::Stale, "gone")),
                Ok((mime, data)) => match usize::try_from(bl.off.unwrap_or(0)) {
                    Ok(off) if off <= data.len() => Ok((sid, lm, bl.id.clone(), mime, data, off)),
                    _ => Err((ResultErr::Denied, "bad offset")),
                },
            },
        },
    };
    let res = match res {
        Ok((sid, lm, aid, mime, data, off)) => {
            let max_msg = c.hello.as_ref().map_or(0, |h| h.caps.max_msg);
            let step = usize::try_from(max_msg.saturating_sub(BLOB_OVERHEAD).clamp(256, 65536))
                .unwrap_or(256);
            let total = data.len() as u64;
            let mut at = off;
            while at < data.len() {
                let end = (at + step).min(data.len());
                let b = Blob {
                    sid,
                    lm,
                    id: aid.clone(),
                    off: at as u64,
                    total,
                    r#type: mime.into(),
                    data: data[at..end].to_vec(),
                };
                c.send(None, Message::Blob(b)).await?;
                at = end;
            }
            CmdResult::ok()
        }
        Err((err, msg)) => fail(err, msg),
    };
    c.send(Some(id), Message::Result(res)).await
}

/// `cmd review {rid, arg: off}` (proto 0.30, REVIEW.md): the review body of an open request from
/// byte `off`, as `detail` chunks that carry `rv`, then one `result`. Refused where `cmd detail` is
/// (privacy `meta`), and below proto 0.30.
async fn review_cmd(shared: &CoreCtx, c: &mut Conn, id: u64, cmd: &Cmd) -> Result<()> {
    let off = match cmd.arg {
        None => Some(0),
        Some(Arg::Uint(o)) => usize::try_from(o).ok(),
        Some(_) => None,
    };
    let res = if c.peer_minor < REVIEW_MINOR {
        Err((ResultErr::Unsupported, "review needs proto 0.30"))
    } else if !preview_allowed(c.privacy) {
        Err((ResultErr::Denied, "content is withheld"))
    } else {
        match (cmd.rid, off) {
            (None, _) => Err((ResultErr::Denied, "rid required")),
            (Some(rid), off) => shared
                .broker
                .review(rid)
                .and_then(|(sid, kind, body)| match off {
                    Some(o) if body.is_char_boundary(o) => Ok((rid, sid, kind, body, o)),
                    _ => Err((ResultErr::Denied, "bad offset")),
                }),
        }
    };
    let res = match res {
        Ok((rid, sid, kind, body, off)) => {
            let total = body.len() as u64;
            for (at, chunk) in chunks(&body, off, crate::broker::DETAIL_CHUNK) {
                let d = Detail {
                    rid: Some(rid),
                    sid: Some(sid),
                    text: chunk.to_owned(),
                    off: Some(at as u64),
                    total: Some(total),
                    lm: None,
                    rv: Some(u64::from(kind)),
                };
                c.send(None, Message::Detail(d)).await?;
            }
            CmdResult::ok()
        }
        Err((err, msg)) => fail(err, msg),
    };
    c.send(Some(id), Message::Result(res)).await
}

/// Why `cmd` is not confirmed for at least `min_ms`, `None` when it is: the method (`cf`, proto 0.38)
/// must be one this daemon knows, and its time (`hold_ms`) long enough.
fn unconfirmed(cmd: &Cmd, min_ms: u64) -> Option<&'static str> {
    match cmd.confirmed_ms() {
        None => Some("unknown confirmation method"),
        Some(ms) if ms < min_ms => Some("hold-to-confirm too short"),
        Some(_) => None,
    }
}

/// `cmd answer {sid, rid, picks, aids}` (proto 0.18, LAST-MESSAGE.md §3.2): every answer to a request's
/// questions at once, after a hold. A recording's transcript is the free answer to its question; the
/// transcripts are used up only when the broker took the answer, so a refused one costs nothing.
fn answer_cmd(shared: &CoreCtx, minor: u64, cmd: &Cmd) -> CmdResult {
    let detail = serde_json::to_value(cmd).unwrap_or_default();
    let res = (|| {
        if minor < ANSWER_MINOR {
            return fail(ResultErr::Unsupported, "answer needs proto 0.18");
        }
        if let Some(why) = unconfirmed(cmd, MIN_APPROVE_HOLD_MS) {
            return fail(ResultErr::Denied, why);
        }
        let Some(rid) = cmd.rid else {
            return fail(ResultErr::Denied, "rid required");
        };
        let picks = cmd.picks.clone().unwrap_or_default();
        let aids = cmd.aids.clone().unwrap_or_else(|| vec![0; picks.len()]);
        if aids.len() != picks.len() {
            return fail(ResultErr::Denied, "one entry per question");
        }
        let Some(sid) = shared.broker.sid_of(rid) else {
            return fail(ResultErr::Stale, "no pending request for rid");
        };
        if cmd.sid.is_some_and(|s| s != sid) {
            return fail(ResultErr::Stale, "not that session's request");
        }
        let mut transcripts = shared.transcripts.lock().unwrap();
        let mut texts = Vec::with_capacity(aids.len());
        for &aid in &aids {
            if aid == 0 {
                texts.push(None);
                continue;
            }
            match transcripts.peek(aid, sid) {
                Some(t) => texts.push(Some(t.to_owned())),
                None => return fail(ResultErr::Stale, "no transcript for that recording"),
            }
        }
        // typed drafts: proto 0.32 (KEYS 0.32 §2.4)
        let tx = cmd.tx.filter(|_| minor >= QUESTIONS_MINOR).unwrap_or(0);
        match shared.broker.answer_questions(rid, &picks, &texts, tx) {
            Ok(_) => {
                for &aid in aids.iter().filter(|a| **a != 0) {
                    transcripts.take(aid, sid);
                }
                tracing::info!("rid {rid} answered from device: {} questions", picks.len());
                CmdResult::ok()
            }
            Err(r) => CmdResult {
                // the question it is about: proto 0.32
                qi: r.qi.filter(|_| minor >= QUESTIONS_MINOR).map(|i| i as u64),
                ..fail(r.err, &r.why)
            },
        }
    })();
    // indices and recording ids only: never a label or a transcript
    shared.trace.audit(
        "approval",
        cmd.sid,
        cmd.rid,
        json!({"cmd": detail, "result": res}),
    );
    res
}

/// `text[off..]` in pieces of at most `max` bytes, each cut on a character boundary, with its offset.
/// An empty rest is one empty piece, so the device always hears the total.
fn chunks(text: &str, off: usize, max: usize) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut at = off;
    loop {
        let mut end = (at + max).min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        out.push((at, &text[at..end]));
        if end >= text.len() {
            return out;
        }
        at = end;
    }
}

/// `cmd view` (proto 0.34, PROTOCOL.md §6k): the user selected session `sid` on this device, so the
/// others follow it.
fn view_cmd(shared: &CoreCtx, c: &Conn, cmd: &Cmd) -> CmdResult {
    let Some(hello) = c.hello.as_ref() else {
        return fail(ResultErr::Unsupported, "view before hello");
    };
    let sel = crate::sel::Selection {
        sid: cmd.sid.unwrap_or(0),
        by: hello.dev.class,
        uid: hello.dev.uid,
        link: c.served.id,
        at: crate::registry::now_unix(),
    };
    if shared.registry.select(sel) {
        CmdResult::ok()
    } else {
        fail(ResultErr::Stale, "unknown session")
    }
}

/// `cmd tidy` (proto 0.36, PROTOCOL.md §6m): evicts each resting session from this device, `gone`
/// to this link only. Ones evicted already are not sent again.
async fn tidy_cmd(shared: &CoreCtx, c: &mut Conn) -> Result<CmdResult> {
    let Some(uid) = c.tidy else {
        return Ok(fail(ResultErr::Unsupported, "tidy needs proto 0.36"));
    };
    let pending = pending_sids(shared);
    let sel = shared.registry.selection().map(|s| s.sid);
    let rest = shared
        .registry
        .sessions()
        .into_iter()
        .filter(|s| crate::tidy::resting(s, &pending, sel) && !c.nested_held.contains(&s.sid))
        .map(|s| s.sid);
    let gone = shared.tidy.hide(uid, rest);
    curated(shared, c, "tidy", gone.len());
    for sid in gone {
        c.send(None, Message::Gone(Gone { sid })).await?;
    }
    Ok(CmdResult::ok())
}

/// `cmd evict` (proto 0.36, §6m): evicts session `sid` from this device whatever its state, `gone`
/// to this link only. The selection, when it is `sid`, is cleared for this device alone.
async fn evict_cmd(shared: &CoreCtx, c: &mut Conn, sid: Option<u64>) -> Result<CmdResult> {
    let Some(uid) = c.tidy else {
        return Ok(fail(ResultErr::Unsupported, "evict needs proto 0.36"));
    };
    let known = sid.filter(|sid| shared.registry.sessions().iter().any(|s| s.sid == *sid));
    let Some(sid) = known else {
        return Ok(fail(ResultErr::Stale, "unknown session"));
    };
    let gone = shared.tidy.hide(uid, [sid]);
    curated(shared, c, "evict", gone.len());
    if !gone.is_empty() {
        c.send(None, Message::Gone(Gone { sid })).await?;
        if shared.registry.selection().is_some_and(|s| s.sid == sid) {
            c.send(None, Message::Sel(crate::sel::wire(None))).await?;
        }
    }
    Ok(CmdResult::ok())
}

/// `cmd restore` (proto 0.36, §6m): every session evicted from this device comes back, in full.
async fn restore_cmd(shared: &CoreCtx, c: &mut Conn) -> Result<CmdResult> {
    let Some(uid) = c.tidy else {
        return Ok(fail(ResultErr::Unsupported, "restore needs proto 0.36"));
    };
    let back = shared.tidy.restore(uid);
    curated(shared, c, "restore", back.len());
    for s in shared.registry.sessions() {
        if back.contains(&s.sid) && !c.nested_held.contains(&s.sid) {
            c.send_delta(s).await?;
        }
    }
    Ok(CmdResult::ok())
}

/// Traces a curating cmd: how many sessions it moved, never which.
fn curated(shared: &CoreCtx, c: &Conn, what: &str, n: usize) {
    let meta = json!({ "sessions": n });
    shared
        .trace
        .record(&c.src, Dir::Internal, what, None, None, meta, None);
}

/// The sessions a request waits on: never tidied away, and they end an eviction.
fn pending_sids(shared: &CoreCtx) -> HashSet<u64> {
    shared.broker.pending().iter().map(|a| a.sid).collect()
}

/// Whether this device evicted session `sid`.
fn evicted(shared: &CoreCtx, c: &Conn, sid: u64) -> bool {
    c.tidy.is_some_and(|u| shared.tidy.hidden(u, sid))
}

/// A snapshot for this device without the sessions it evicted, with the ones that came to need the
/// user while it was away put back.
fn untidied(shared: &CoreCtx, c: &Conn, sessions: Vec<Session>) -> Vec<Session> {
    let Some(uid) = c.tidy else {
        return sessions;
    };
    let pending = pending_sids(shared);
    shared
        .tidy
        .filter(uid, sessions, |s| crate::tidy::needs(s, &pending))
}

/// Whether `sid` is a nested session this device hides and has not been shown (nested.rs).
fn held(shared: &CoreCtx, c: &Conn, sid: u64) -> bool {
    c.nested
        .is_some_and(|u| shared.registry.nested(sid) && !shared.nested.contains(u, sid))
}

/// A snapshot for a device that hides nested sessions: without the ones it has not been shown,
/// except those that need the user or are the selection, which it is shown from now on.
fn unnested(shared: &CoreCtx, c: &mut Conn, sessions: Vec<Session>) -> Vec<Session> {
    c.nested_held.clear();
    let Some(uid) = c.nested else {
        return sessions;
    };
    let pending = pending_sids(shared);
    let sel = shared.registry.selection().map(|s| s.sid);
    let mut out = Vec::with_capacity(sessions.len());
    for s in sessions {
        if !shared.registry.nested(s.sid) || shared.nested.contains(uid, s.sid) {
            out.push(s);
        } else if crate::tidy::needs(&s, &pending) || sel == Some(s.sid) {
            shared.nested.insert(uid, s.sid);
            out.push(s);
        } else {
            c.nested_held.insert(s.sid);
        }
    }
    out
}

/// Shows a nested session to this device from now on: in full, as a new one (an eviction of it ends
/// too, it needs the user).
async fn surface(shared: &CoreCtx, c: &mut Conn, sid: u64) -> Result<()> {
    if let Some(uid) = c.nested {
        shared.nested.insert(uid, sid);
    }
    c.nested_held.remove(&sid);
    match c.tidy {
        Some(uid) => reveal(shared, c, uid, sid).await,
        None => match shared
            .registry
            .sessions()
            .into_iter()
            .find(|s| s.sid == sid)
        {
            Some(s) => c.send_delta(s).await,
            None => Ok(()),
        },
    }
}

/// Shows an evicted session to this device again: in full, as a new one.
async fn reveal(shared: &CoreCtx, c: &mut Conn, uid: crate::tidy::Uid, sid: u64) -> Result<()> {
    shared.tidy.reveal(uid, sid);
    match shared
        .registry
        .sessions()
        .into_iter()
        .find(|s| s.sid == sid)
    {
        Some(s) => c.send_delta(s).await,
        None => Ok(()),
    }
}

fn fail(err: ResultErr, msg: &str) -> CmdResult {
    CmdResult {
        ok: false,
        err: Some(err),
        msg: Some(msg.into()),
        pos: None,
        qi: None,
    }
}

/// `cmd pointer` (proto 0.20, EXPERIMENTS.md): moves the daemon machine's own pointer, whichever host the
/// sessions run on. Answered only when it fails, and then at most once a second (`ErrGate`).
async fn pointer_cmd(shared: &CoreCtx, cmd: &Cmd) -> Option<CmdResult> {
    use crate::pointer::PointerError;
    let res = match cmd.ptr.clone() {
        None => Err(PointerError::Internal("pointer needs ptr".into())),
        Some(a) => {
            let p = shared.pointer.clone();
            tokio::task::spawn_blocking(move || p.apply(&a))
                .await
                .unwrap_or_else(|e| Err(PointerError::Internal(e.to_string())))
        }
    };
    let e = res.err()?;
    if !shared.pointer_err.pass(std::time::Instant::now()) {
        return None;
    }
    shared.trace.record(
        "pointer",
        Dir::Internal,
        "pointer_error",
        None,
        None,
        json!({"err": format!("{e:?}")}),
        None,
    );
    Some(match e {
        PointerError::Unsupported => fail(ResultErr::Unsupported, "no pointer on this host"),
        PointerError::Denied(m) => fail(ResultErr::Denied, &m),
        PointerError::Internal(m) => fail(ResultErr::Internal, &m),
    })
}

/// The batch a scroll command asks for, or the result that refuses it.
fn scroll_batch(id: u64, cmd: &Cmd) -> std::result::Result<Batch, CmdResult> {
    let Some(sid) = cmd.sid else {
        return Err(fail(ResultErr::Denied, "sid required"));
    };
    let Some(Arg::Scroll(a)) = &cmd.arg else {
        return Err(fail(ResultErr::Denied, "scroll needs a scroll_arg"));
    };
    Ok(Batch {
        sid,
        unit: a.unit,
        delta: a.delta,
        re: id,
        n: 1,
    })
}

/// `cmd_op_scroll`: read-only on the PC, so no audit line; one trace line per batch, never
/// per command, and never the preview (UI-V2 §6.2).
async fn scroll_cmd(
    shared: &CoreCtx,
    c: &mut Conn,
    sc: &mut ScrollState,
    inflight: &mut Option<Inflight>,
    id: u64,
    cmd: &Cmd,
) -> Result<()> {
    let b = match scroll_batch(id, cmd) {
        Ok(b) => b,
        Err(r) => return c.send(Some(id), Message::Result(r)).await,
    };
    let (session, ctx) = match shared.registry.route(b.sid) {
        Route::Ready(s, ctx) => (s, ctx),
        Route::Unknown => {
            let r = fail(ResultErr::Stale, "unknown session");
            return c.send(Some(id), Message::Result(r)).await;
        }
        Route::Unsupported => {
            let r = fail(ResultErr::Unsupported, "scroll unsupported here");
            return c.send(Some(id), Message::Result(r)).await;
        }
    };
    if let Some(b) = sc.co.push(b) {
        let target = FocusTarget {
            sid: session.sid,
            agent: session.ag,
            ctx,
        };
        *inflight = Some(ScrollState::start(shared, c.privacy, target, b));
    }
    Ok(())
}

async fn scroll_done(
    shared: &CoreCtx,
    c: &mut Conn,
    sc: &mut ScrollState,
    inflight: &mut Option<Inflight>,
    b: Batch,
    res: std::result::Result<ScrollPos, FocusError>,
) -> Result<()> {
    let now = Instant::now();
    let mut line = json!({"unit": b.unit, "delta": b.delta, "cmds": b.n, "ok": res.is_ok()});
    let out = match res {
        Ok(pos) => {
            line["lines_above"] = pos.lines_above.into();
            line["at_bottom"] = pos.at_bottom.into();
            let changed = sc.last_pos.as_ref() != Some(&pos);
            sc.last_pos = Some(pos.clone());
            changed.then(|| CmdResult {
                pos: Some(pos),
                ..CmdResult::ok()
            })
        }
        Err(e) => {
            tracing::warn!("scroll sid={} failed: {e:?}", b.sid);
            line["err"] = format!("{e:?}").into();
            sc.deferred = None; // a stale position after a failure would mislead
            Some(match e {
                FocusError::NoWindow => fail(ResultErr::NoWindow, "no window found"),
                FocusError::Unsupported => fail(ResultErr::Unsupported, "scroll unsupported here"),
                FocusError::Internal(m) => fail(ResultErr::Internal, &m),
            })
        }
    };
    shared.trace.record(
        &c.src,
        Dir::Internal,
        "scroll",
        Some(b.sid),
        None,
        line,
        None,
    );
    if let Some(r) = out {
        let due = sc
            .last_sent
            .map(|t| t + RESULT_MIN_GAP)
            .filter(|d| *d > now);
        match due {
            Some(d) if r.ok => sc.deferred = Some((b.re, r, d)), // the newest position wins
            _ => {
                sc.deferred = None;
                sc.last_sent = Some(now);
                c.send(Some(b.re), Message::Result(r)).await?;
            }
        }
    }
    if let Some(next) = sc.co.done() {
        match shared.registry.route(next.sid) {
            Route::Ready(session, ctx) => {
                *inflight = Some(ScrollState::start(
                    shared,
                    c.privacy,
                    FocusTarget {
                        sid: session.sid,
                        agent: session.ag,
                        ctx,
                    },
                    next,
                ))
            }
            Route::Unknown | Route::Unsupported => {
                // the session ended (or lost its window) mid-burst: drop what was queued for it
                while sc.co.done().is_some() {}
            }
        }
    }
    Ok(())
}

async fn handle_cmd(shared: &CoreCtx, cmd: &Cmd) -> CmdResult {
    let detail = serde_json::to_value(cmd).unwrap_or_default();
    match cmd.op {
        CmdOp::Focus => {
            let route = cmd
                .sid
                .map_or(Route::Unknown, |sid| shared.registry.route(sid));
            let (session, ctx) = match route {
                Route::Ready(s, ctx) => (s, ctx),
                Route::Unknown => return fail(ResultErr::Stale, "unknown session"),
                Route::Unsupported => {
                    return fail(ResultErr::Unsupported, "focus unsupported here")
                }
            };
            let target = FocusTarget {
                sid: session.sid,
                agent: session.ag,
                ctx,
            };
            let res = shared.focus.focus(&target).await;
            if let Err(e) = &res {
                tracing::warn!("focus sid={} failed: {e:?}", session.sid);
            }
            shared.trace.audit(
                "focus",
                cmd.sid,
                None,
                json!({"cmd": detail, "ok": res.is_ok()}),
            );
            match res {
                Ok(()) => CmdResult::ok(),
                Err(FocusError::NoWindow) => fail(ResultErr::NoWindow, "no window found"),
                Err(FocusError::Unsupported) => {
                    fail(ResultErr::Unsupported, "focus unsupported here")
                }
                Err(FocusError::Internal(m)) => fail(ResultErr::Internal, &m),
            }
        }
        CmdOp::Approve | CmdOp::Deny | CmdOp::Reply => {
            // The broker holds the hook that is waiting for this rid; an unknown or settled rid
            // is stale, so a race against the terminal answer is safe (PROTOCOL §5).
            let decision = match cmd.op {
                // with `rh` (proto 0.13): approve and save the standing rule the device showed
                CmdOp::Approve => match cmd.rh {
                    None => Some(Decision::Approve),
                    Some(h) => u32::try_from(h).ok().map(Decision::Grant),
                },
                CmdOp::Deny => Some(Decision::Deny),
                _ => match cmd.arg {
                    Some(Arg::Uint(i)) => usize::try_from(i).ok().map(Decision::Reply),
                    _ => None,
                },
            };
            let res = match (cmd.rid, decision) {
                (None, _) => fail(ResultErr::Denied, "rid required"),
                (_, None) if cmd.op == CmdOp::Approve => fail(ResultErr::Denied, "bad rule hash"),
                (_, None) => fail(ResultErr::Denied, "reply needs an option index"),
                (Some(rid), Some(d)) => {
                    // a grant needs the longer time; anything else that allows needs the approve time
                    let min = match d {
                        Decision::Grant(_) => Some(MIN_GRANT_HOLD_MS),
                        _ if shared.broker.grants(rid, &d) => Some(MIN_APPROVE_HOLD_MS),
                        _ => None,
                    };
                    match min.and_then(|m| unconfirmed(cmd, m)) {
                        Some(why) => fail(ResultErr::Denied, why),
                        None => match shared.broker.answer(rid, d) {
                            Ok(outcome) => {
                                tracing::info!(
                                    "rid {rid} answered from device: {:?}",
                                    outcome.decision
                                );
                                if let Some(saved) = &outcome.saved {
                                    audit_rule(shared, cmd.sid, rid, saved);
                                }
                                CmdResult::ok()
                            }
                            Err((err, msg)) => fail(err, msg),
                        },
                    }
                }
            };
            shared.trace.audit(
                "approval",
                cmd.sid,
                cmd.rid,
                json!({"cmd": detail, "result": res}),
            );
            res
        }
        CmdOp::Rerun => rerun_cmd(shared, cmd).await,
        CmdOp::Cancel if is_job(shared, cmd.sid) => cancel_job(shared, cmd).await,
        // a job is not a conversation: nothing to type a reply or a transcript into
        CmdOp::Type | CmdOp::Dictate if is_job(shared, cmd.sid) => {
            fail(ResultErr::Denied, "not for terminal jobs")
        }
        CmdOp::Ack | CmdOp::Snooze | CmdOp::NotifyDone => {
            let reg = &shared.registry;
            let arg = match cmd.arg {
                Some(Arg::Uint(n)) => Some(n),
                _ => None,
            };
            let done = cmd.sid.and_then(|sid| match cmd.op {
                // a finished job's card is removed, not just marked seen
                CmdOp::Ack if shared.jobs.dismiss(sid) => Some(()),
                CmdOp::Ack => {
                    // a desktop session's turn held for a reply ends with its card
                    if let Some(key) = reg.host_ctx(sid).and_then(|c| c.inbox) {
                        crate::inbox::global().release(&key);
                    }
                    reg.ack(sid)
                }
                CmdOp::Snooze => reg.snooze(sid, arg.unwrap_or(30)),
                _ => reg.notify_done(sid, arg != Some(0)),
            });
            match done {
                Some(()) => CmdResult::ok(),
                None => fail(ResultErr::Stale, "unknown session"),
            }
        }
        CmdOp::Unqueue => {
            let res = match cmd.sid {
                Some(sid) if shared.queue.remove(sid) => {
                    shared.registry.set_qd(sid, "");
                    CmdResult::ok()
                }
                _ => fail(ResultErr::Stale, "nothing queued"),
            };
            shared.trace.audit(
                "unqueue",
                cmd.sid,
                None,
                json!({"cmd": detail, "ok": res.ok}),
            );
            res
        }
        CmdOp::Type | CmdOp::Cancel | CmdOp::Dictate => type_cmd(shared, cmd).await,
        _ => fail(ResultErr::Unsupported, "command not implemented"),
    }
}

/// The audit record of a standing rule granted from the device (STANDING-RULES.md §6): the rule as Claude
/// Code saves it, where, the session, and (in the audit line itself) the time. No command output.
fn audit_rule(shared: &CoreCtx, sid: Option<u64>, rid: u64, saved: &crate::broker::Saved) {
    use crate::standing::scope_words;
    let destination = match saved.scope {
        agentlink_proto::RuleScope::Session => "session",
        agentlink_proto::RuleScope::Project => "localSettings",
    };
    tracing::info!(
        "rid {rid}: standing rule granted from the device for {}",
        scope_words(saved.scope)
    );
    shared.trace.audit(
        "standing_rule",
        sid,
        Some(rid),
        json!({"rule": saved.rule, "scope": scope_words(saved.scope), "destination": destination,
               "wide": saved.wide, "session": saved.key}),
    );
}

/// A transcript answering card `rid` (`Action::Dictate`); the card's owner types it.
fn dictate_answer(shared: &CoreCtx, detail: &Value, sid: u64, rid: u64, aid: u64) -> CmdResult {
    let res = if !shared.broker.takes_dictation(rid) {
        fail(ResultErr::Stale, "no card for that answer")
    } else {
        match shared.transcripts.lock().unwrap().take(aid, sid) {
            None => fail(ResultErr::Stale, "no transcript for that recording"),
            Some(text) => match shared.broker.answer_text(rid, text) {
                Ok(_) => {
                    tracing::info!("rid {rid} answered from device by dictation");
                    CmdResult::ok()
                }
                Err((err, msg)) => fail(err, msg),
            },
        }
    };
    shared.trace.audit(
        "approval",
        Some(sid),
        Some(rid),
        json!({"cmd": detail, "result": res}),
    );
    res
}

/// Quick reply (`Type`, arg = index into the welcome's replies) or interrupt (`Cancel`, Esc, only
/// after a hold) typed into the session's terminal (typing.rs; issue 20261110-b150).
async fn type_cmd(shared: &CoreCtx, cmd: &Cmd) -> CmdResult {
    let detail = serde_json::to_value(cmd).unwrap_or_default();
    let route = cmd
        .sid
        .map_or(Route::Unknown, |sid| shared.registry.route(sid));
    let (session, ctx) = match route {
        Route::Ready(s, ctx) => (s, ctx),
        Route::Unknown => return fail(ResultErr::Stale, "unknown session"),
        Route::Unsupported => return fail(ResultErr::Unsupported, "no terminal for this session"),
    };
    let queueing = cmd.q == Some(true) && matches!(cmd.op, CmdOp::Type | CmdOp::Dictate);
    if queueing && cmd.rid.is_some() {
        return fail(ResultErr::Denied, "a queued message answers no request");
    }
    // a queued message types at once, even mid-turn; it waits only while typing would answer a prompt
    let mut busy =
        queueing && !crate::queue::can_take_input(&session, shared.broker.open_for(session.sid));
    let mut source = String::new();
    let text = if cmd.op == CmdOp::Dictate {
        // a transcript is the user's own words, sent only after a hold, like an approval
        if let Some(why) = unconfirmed(cmd, MIN_APPROVE_HOLD_MS) {
            return fail(ResultErr::Denied, why);
        }
        let aid = match cmd.arg {
            Some(Arg::Uint(a)) => a,
            _ => return fail(ResultErr::Denied, "dictate needs a recording id"),
        };
        if let Some(rid) = cmd.rid {
            // an answer to that card (a form's free-text field), not a new prompt
            return dictate_answer(shared, &detail, session.sid, rid, aid);
        }
        // a dictation that would be refused is held instead, as with `q` (issue 20261217-8288): the
        // device may have dropped the recording, so a refusal would lose the user's words
        busy |= crate::typing::refusal(&session, shared.broker.open_for(session.sid)).is_some();
        source = format!("recording {aid}");
        let Some(text) = shared.transcripts.lock().unwrap().take(aid, session.sid) else {
            return fail(ResultErr::Stale, "no transcript for that recording");
        };
        Some(text)
    } else if cmd.op == CmdOp::Type {
        let text = match cmd.arg {
            Some(Arg::Uint(i)) if i >= SESSION_REPLY_BASE => {
                usize::try_from(i - SESSION_REPLY_BASE)
                    .ok()
                    .and_then(|j| session.rp.as_ref()?.get(j).cloned())
            }
            Some(Arg::Uint(i)) => usize::try_from(i)
                .ok()
                .and_then(|j| shared.replies.get(j).cloned()),
            _ => None,
        };
        let Some(text) = text else {
            return fail(ResultErr::Denied, "no such reply");
        };
        if !busy {
            if let Some(why) = crate::typing::refusal(&session, shared.broker.open_for(session.sid))
            {
                return fail(ResultErr::Denied, why);
            }
        }
        if let Some(Arg::Uint(i)) = cmd.arg {
            source = format!("reply {i}");
        }
        Some(text)
    } else {
        if let Some(why) = unconfirmed(cmd, MIN_APPROVE_HOLD_MS) {
            return fail(ResultErr::Denied, why);
        }
        if !stoppable(&session, shared.broker.open_for(session.sid)) {
            return fail(ResultErr::Stale, "not working");
        }
        None
    };
    if let (true, Some(text)) = (busy, &text) {
        return queue_message(shared, cmd, &ctx, text, source).await;
    }
    let term = shared.term.clone();
    let res = tokio::task::spawn_blocking(move || match text {
        Some(t) => crate::typing::type_reply(term.as_ref(), &ctx, &t),
        None => crate::typing::interrupt(term.as_ref(), &ctx),
    })
    .await
    .unwrap_or_else(|e| Err(e.to_string()));
    // the reply's text is the user's own fixed list, not terminal content: the index is enough
    shared.trace.audit(
        match cmd.op {
            CmdOp::Type => "type",
            CmdOp::Dictate => "dictate",
            _ => "interrupt",
        },
        cmd.sid,
        None,
        json!({"cmd": detail, "ok": res.is_ok()}),
    );
    typing_result(res)
}

/// Whether Esc would stop a running turn (issue 20261126-9ecf). Checked when the stop arrives,
/// not when the watch offered it: the turn may have ended during the hold. Only `start` and `work`
/// count, the states the watch offers Stop in (nav.c). At an idle prompt Esc does nothing useful
/// (a second one opens rewind) and in a permission or question dialog it picks "No", a decision
/// that belongs to Deny; an open request is such a dialog even before the state says so.
fn stoppable(session: &Session, request_open: bool) -> bool {
    !request_open && matches!(session.st, Some(SessState::Start | SessState::Work))
}

/// Holds `text` until the session can take input (queue.rs). The terminal must at least be one
/// that can be typed into, so a hopeless queue fails now.
async fn queue_message(
    shared: &CoreCtx,
    cmd: &Cmd,
    ctx: &crate::registry::HostCtx,
    text: &str,
    source: String,
) -> CmdResult {
    let (term, probe) = (shared.term.clone(), ctx.clone());
    let screen = tokio::task::spawn_blocking(move || term.read_screen(&probe))
        .await
        .unwrap_or(Err(FocusError::Internal("typing task failed".into())));
    if matches!(screen, Err(FocusError::Unsupported)) {
        return fail(ResultErr::Unsupported, "this terminal cannot be typed into");
    }
    let Some(sid) = cmd.sid else {
        return fail(ResultErr::Stale, "unknown session");
    };
    let qd = shared.queue.put(sid, text.to_owned(), source.clone());
    shared.registry.set_qd(sid, &qd);
    // the source (reply index or recording), never the text
    shared.trace.audit(
        "queue",
        cmd.sid,
        None,
        json!({"cmd": serde_json::to_value(cmd).unwrap_or_default(), "source": source}),
    );
    CmdResult::ok()
}

fn typing_result(res: std::result::Result<(), String>) -> CmdResult {
    match res {
        Ok(()) => CmdResult::ok(),
        Err(m) if m.contains("cannot be typed") => fail(ResultErr::Unsupported, &m),
        Err(m) if m.contains("no window") => fail(ResultErr::NoWindow, &m),
        Err(m) => fail(ResultErr::Denied, &m),
    }
}

fn is_job(shared: &CoreCtx, sid: Option<u64>) -> bool {
    sid.and_then(|s| shared.registry.agent_of(s)) == Some(Agent::Shell)
}

/// `Cancel` on a job: Ctrl-C for the shell's terminal (SIGINT to its foreground process group),
/// only after a hold.
async fn cancel_job(shared: &CoreCtx, cmd: &Cmd) -> CmdResult {
    if let Some(why) = unconfirmed(cmd, MIN_APPROVE_HOLD_MS) {
        return fail(ResultErr::Denied, why);
    }
    let Some(pid) = cmd.sid.and_then(|sid| shared.jobs.shell_pid(sid)) else {
        return fail(ResultErr::Stale, "unknown job");
    };
    let res = tokio::task::spawn_blocking(move || crate::jobs::interrupt_foreground(pid))
        .await
        .unwrap_or_else(|e| Err(crate::jobs::CancelErr::Failed(e.to_string())));
    shared.trace.audit(
        "interrupt",
        cmd.sid,
        None,
        json!({"cmd": serde_json::to_value(cmd).unwrap_or_default(), "ok": res.is_ok()}),
    );
    use crate::jobs::CancelErr;
    match res {
        Ok(()) => CmdResult::ok(),
        Err(CancelErr::Stale) => fail(ResultErr::Stale, "nothing runs in that terminal"),
        Err(CancelErr::Unsupported) => fail(ResultErr::Unsupported, "stop unsupported here"),
        Err(CancelErr::Failed(m)) => fail(ResultErr::Internal, &m),
    }
}

/// `Rerun`: a finished job's command line typed into its terminal again, after a hold. The
/// audit line names the command like `type` does (the op and sid), never the text.
async fn rerun_cmd(shared: &CoreCtx, cmd: &Cmd) -> CmdResult {
    use crate::jobs::RerunErr;
    if let Some(why) = unconfirmed(cmd, MIN_APPROVE_HOLD_MS) {
        return fail(ResultErr::Denied, why);
    }
    let route = cmd
        .sid
        .map_or(Route::Unknown, |sid| shared.registry.route(sid));
    let (session, ctx) = match route {
        Route::Ready(s, ctx) => (s, ctx),
        Route::Unknown => return fail(ResultErr::Stale, "unknown session"),
        Route::Unsupported => return fail(ResultErr::Unsupported, "no terminal for this session"),
    };
    if session.ag != Some(Agent::Shell) {
        return fail(ResultErr::Denied, "only a finished job can run again");
    }
    let text = match shared.jobs.rerun_text(session.sid) {
        Ok(t) => t,
        Err(RerunErr::Stale) => return fail(ResultErr::Stale, "no finished job"),
        Err(RerunErr::Busy) => return fail(ResultErr::Denied, "the terminal is busy"),
        Err(RerunErr::Untypable) => {
            return fail(ResultErr::Denied, "that command cannot be typed again")
        }
    };
    let term = shared.term.clone();
    let res =
        tokio::task::spawn_blocking(move || crate::typing::type_reply(term.as_ref(), &ctx, &text))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
    shared.trace.audit(
        "rerun",
        cmd.sid,
        None,
        json!({"cmd": serde_json::to_value(cmd).unwrap_or_default(), "ok": res.is_ok()}),
    );
    typing_result(res)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broker::Broker;
    use crate::ctx::host_info;
    use crate::focus::{FocusDriver, ScrollDriver, Terminal};
    use crate::registry::Registry;
    use async_trait::async_trait;
    use std::collections::BTreeMap;
    use std::sync::Mutex;
    use tokio::sync::mpsc;

    struct NoFocus;
    #[async_trait]
    impl FocusDriver for NoFocus {
        async fn focus(&self, _: &FocusTarget) -> Result<(), FocusError> {
            Err(FocusError::Unsupported)
        }
    }

    /// Records every scroll call, takes 60 ms each (so a burst piles up behind it) and keeps a
    /// position of its own: `lines_above` grows by the lines scrolled up.
    #[derive(Default)]
    struct FakeScroll {
        calls: Mutex<Vec<(u64, ScrollUnit, i64, bool)>>,
        lines_above: Mutex<i64>,
        unsupported: bool,
    }
    #[async_trait]
    impl ScrollDriver for FakeScroll {
        async fn scroll(
            &self,
            t: &FocusTarget,
            unit: ScrollUnit,
            delta: i64,
            preview: bool,
        ) -> Result<ScrollPos, FocusError> {
            self.calls
                .lock()
                .unwrap()
                .push((t.sid, unit, delta, preview));
            tokio::time::sleep(std::time::Duration::from_millis(60)).await;
            if self.unsupported {
                return Err(FocusError::Unsupported);
            }
            let mut la = self.lines_above.lock().unwrap();
            *la = match unit {
                ScrollUnit::Lines => (*la - delta).max(0),
                ScrollUnit::Pages => (*la - delta * 40).max(0),
                ScrollUnit::ToEnd => 0,
            };
            Ok(ScrollPos {
                lines_above: *la as u64,
                at_bottom: *la == 0,
                total: Some(1200),
                preview: preview.then(|| "$ npm test".into()),
            })
        }
    }

    struct ChanLink {
        rx: mpsc::UnboundedReceiver<Vec<u8>>,
        tx: mpsc::UnboundedSender<Vec<u8>>,
    }
    #[async_trait]
    impl Link for ChanLink {
        fn peer(&self) -> String {
            "test".into()
        }
        async fn send(&mut self, frame: Vec<u8>) -> Result<()> {
            let _ = self.tx.send(frame);
            Ok(())
        }
        async fn recv(&mut self) -> Result<Option<Vec<u8>>> {
            Ok(self.rx.recv().await)
        }
    }

    struct Dev {
        to_daemon: mpsc::UnboundedSender<Vec<u8>>,
        from_daemon: mpsc::UnboundedReceiver<Vec<u8>>,
    }
    impl Dev {
        async fn next(&mut self) -> Envelope {
            let b =
                tokio::time::timeout(std::time::Duration::from_secs(5), self.from_daemon.recv())
                    .await
                    .expect("timeout")
                    .expect("link closed");
            Envelope::from_bytes(&b).unwrap()
        }
    }

    fn hello_bytes(fw: &str) -> Vec<u8> {
        hello_with_minor(fw, 1)
    }

    fn hello_with_minor(fw: &str, minor: u64) -> Vec<u8> {
        let p = format!(
            "{}/../../../protocol/vectors/base/hello_sim.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let v: Value = serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap();
        let mut env =
            Envelope::from_bytes(&hex::decode(v["cbor_hex"].as_str().unwrap()).unwrap()).unwrap();
        if let Message::Hello(h) = &mut env.msg {
            h.dev.fw = fw.into();
            h.proto = Version(0, minor);
        }
        env.to_bytes().unwrap()
    }

    fn shared() -> Arc<CoreCtx> {
        shared_with(Arc::new(FakeScroll::default()))
    }

    fn shared_with(scroll: Arc<dyn ScrollDriver>) -> Arc<CoreCtx> {
        let trace = Trace::null();
        let registry = Arc::new(Registry::new(trace.clone()));
        Arc::new(CoreCtx::new(
            registry.clone(),
            Arc::new(Broker::new(registry)),
            trace,
            Arc::new(NoFocus),
            scroll,
        ))
    }

    fn scroll_cmd(sid: u64, unit: ScrollUnit, delta: i64, seq: u64) -> Cmd {
        Cmd {
            op: CmdOp::Scroll,
            sid: Some(sid),
            rid: None,
            arg: Some(Arg::Scroll(ScrollArg {
                unit,
                delta,
                seq: Some(seq),
            })),
            hold_ms: None,
            rh: None,
            q: None,
            picks: None,
            aids: None,
            ptr: None,
            tx: None,
            bl: None,
            cf: None,
        }
    }

    fn add_session(shared: &CoreCtx) -> u64 {
        use crate::registry::{SessionEvent, SessionPatch};
        let mut p = SessionPatch::new(Agent::Claude);
        p.state = Some(SessState::Work);
        shared.registry.apply(SessionEvent::Update {
            key: "claude:s".into(),
            via: crate::registry::Via::Local,
            patch: p,
            ctx: crate::registry::HostCtx::default(),
        });
        shared.registry.sid_of("claude:s").unwrap()
    }

    /// Records the keys a quick reply or interrupt types (issue 20261110-b150).
    #[derive(Default)]
    struct FakeTerm {
        sent: Mutex<Vec<String>>,
    }
    impl Terminal for FakeTerm {
        fn read_screen(&self, _: &crate::registry::HostCtx) -> Result<String, FocusError> {
            Ok("> \n".into())
        }
        fn send_keys(&self, _: &crate::registry::HostCtx, k: &str) -> Result<(), FocusError> {
            self.sent.lock().unwrap().push(k.to_owned());
            Ok(())
        }
    }

    fn shared_typing(term: Arc<FakeTerm>) -> Arc<CoreCtx> {
        let trace = Trace::null();
        let registry = Arc::new(Registry::new(trace.clone()));
        let mut s = CoreCtx::new(
            registry.clone(),
            Arc::new(Broker::new(registry)),
            trace,
            Arc::new(NoFocus),
            Arc::new(FakeScroll::default()),
        );
        s.term = term;
        s.replies = vec!["Continue".into(), "Run the tests".into()];
        Arc::new(s)
    }

    fn type_cmd_of(op: CmdOp, sid: u64, arg: Option<u64>, hold_ms: Option<u64>) -> Cmd {
        Cmd {
            op,
            sid: Some(sid),
            rid: None,
            arg: arg.map(Arg::Uint),
            hold_ms,
            rh: None,
            q: None,
            picks: None,
            aids: None,
            ptr: None,
            tx: None,
            bl: None,
            cf: None,
        }
    }

    #[test]
    fn keys_are_offered_only_to_devices_that_ask_for_them() {
        assert_eq!(
            keys_offered(7, &[Feature::Scroll, Feature::Keys]),
            Some(true)
        );
        assert_eq!(keys_offered(6, &[Feature::Keys]), None, "protocol too old");
        assert_eq!(
            keys_offered(7, &[Feature::Voice]),
            None,
            "feature not advertised"
        );
    }

    #[tokio::test]
    async fn quick_reply_types_the_named_reply_and_enter() {
        let term = Arc::new(FakeTerm::default());
        let shared = shared_typing(term.clone());
        let sid = add_session(&shared);
        let r = handle_cmd(&shared, &type_cmd_of(CmdOp::Type, sid, Some(1), None)).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(*term.sent.lock().unwrap(), vec!["Run the tests", "\\r"]);
        let r = handle_cmd(&shared, &type_cmd_of(CmdOp::Type, sid, Some(5), None)).await;
        assert!(!r.ok && r.err == Some(ResultErr::Denied), "no such reply");
        let r = handle_cmd(&shared, &type_cmd_of(CmdOp::Type, 999, Some(0), None)).await;
        assert!(!r.ok && r.err == Some(ResultErr::Stale));
    }

    #[tokio::test]
    async fn quick_reply_from_the_sessions_own_answers() {
        use crate::registry::{SessionEvent, SessionPatch};
        let term = Arc::new(FakeTerm::default());
        let shared = shared_typing(term.clone());
        let sid = add_session(&shared);
        let mut p = SessionPatch::new(Agent::Claude);
        p.state = Some(SessState::Done);
        p.ask = Some((
            "Should I flash it?".into(),
            vec!["Yes, go ahead".into(), "No".into()],
        ));
        shared.registry.apply(SessionEvent::Update {
            key: "claude:s".into(),
            via: crate::registry::Via::Local,
            patch: p,
            ctx: crate::registry::HostCtx::default(),
        });
        let r = handle_cmd(
            &shared,
            &type_cmd_of(CmdOp::Type, sid, Some(SESSION_REPLY_BASE + 1), None),
        )
        .await;
        assert!(r.ok, "{r:?}");
        assert_eq!(*term.sent.lock().unwrap(), vec!["No", "\\r"]);
        let r = handle_cmd(
            &shared,
            &type_cmd_of(CmdOp::Type, sid, Some(SESSION_REPLY_BASE + 2), None),
        )
        .await;
        assert!(
            !r.ok && r.err == Some(ResultErr::Denied),
            "past the session's answers"
        );
    }

    #[test]
    fn the_closing_question_reaches_only_devices_that_know_it() {
        let mut s = Session::delta(1);
        s.q = Some("Should I flash it?".into());
        s.rp = Some(vec!["Yes, go ahead".into()]);
        for (minor, privacy, want) in [
            (4, Privacy::Preview, false),
            (5, Privacy::Meta, false),
            (5, Privacy::Preview, true),
        ] {
            let (_tx, rx) = mpsc::unbounded_channel();
            let (tx, _rx) = mpsc::unbounded_channel();
            let c = Conn {
                pending: VecDeque::new(),
                link: Box::new(ChanLink { rx, tx }),
                trace: Trace::null(),
                src: "t".into(),
                next_id: 1,
                privacy,
                peer_minor: minor,
                dictate: false,
                deltas: DeltaQueue::default(),
                hidden: HashSet::new(),
                tidy: None,
                nested: None,
                nested_held: HashSet::new(),
                rids: HashSet::new(),
                linked: None,
                shows: crate::broker::Shows::OLD,
                text: crate::text::TextProfile::DEFAULT,
                modules: Modules::default(),
                served: Served::default(),
                hello: None,
                done_buzz: None,
            };
            let out = c.for_peer(s.clone());
            assert_eq!(
                out.q.is_some() && out.rp.is_some(),
                want,
                "minor {minor} {privacy:?}"
            );
        }
    }

    #[tokio::test]
    async fn quick_reply_is_refused_while_a_request_is_open() {
        let term = Arc::new(FakeTerm::default());
        let shared = shared_typing(term.clone());
        let sid = add_session(&shared);
        let payload = json!({"tool_name": "Bash", "tool_input": {"command": "rm -rf build"}});
        let req = crate::broker::request_of(
            sid,
            "claude:s".into(),
            "claude",
            "PermissionRequest",
            &payload,
            std::time::Duration::from_secs(15),
        )
        .unwrap();
        let (_rid, _wait) = shared.broker.open(req);
        let r = handle_cmd(&shared, &type_cmd_of(CmdOp::Type, sid, Some(0), None)).await;
        assert!(!r.ok && r.err == Some(ResultErr::Denied), "{r:?}");
        assert!(term.sent.lock().unwrap().is_empty(), "nothing typed");
    }

    fn set_state(shared: &CoreCtx, st: SessState) {
        use crate::registry::{SessionEvent, SessionPatch};
        let mut p = SessionPatch::new(Agent::Claude);
        p.state = Some(st);
        shared.registry.apply(SessionEvent::Update {
            key: "claude:s".into(),
            via: crate::registry::Via::Local,
            patch: p,
            ctx: crate::registry::HostCtx::default(),
        });
    }

    fn qd_of(shared: &CoreCtx, sid: u64) -> Option<String> {
        shared
            .registry
            .snapshot()
            .into_iter()
            .find(|s| s.sid == sid)?
            .qd
    }

    fn queue_cmd(op: CmdOp, sid: u64, arg: Option<u64>) -> Cmd {
        Cmd {
            q: Some(true),
            ..type_cmd_of(op, sid, arg, Some(1250))
        }
    }

    fn set_asking(shared: &CoreCtx) {
        use crate::registry::{SessionEvent, SessionPatch};
        let mut p = SessionPatch::new(Agent::Claude);
        p.state = Some(SessState::Input);
        p.sub = Some(InputSub::Approval);
        shared.registry.apply(SessionEvent::Update {
            key: "claude:s".into(),
            via: crate::registry::Via::Local,
            patch: p,
            ctx: crate::registry::HostCtx::default(),
        });
    }

    #[tokio::test]
    async fn a_queued_reply_types_at_once_even_while_the_agent_works() {
        let term = Arc::new(FakeTerm::default());
        let shared = shared_typing(term.clone());
        let sid = add_session(&shared); // working
        let r = handle_cmd(&shared, &queue_cmd(CmdOp::Type, sid, Some(0))).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(*term.sent.lock().unwrap(), vec!["Continue", "\\r"]);
        assert_eq!(qd_of(&shared, sid), None, "nothing held");
        set_state(&shared, SessState::Done);
        let r = handle_cmd(&shared, &queue_cmd(CmdOp::Type, sid, Some(1))).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(term.sent.lock().unwrap().len(), 4);
    }

    #[tokio::test]
    async fn a_reply_queued_while_the_agent_asks_waits_and_shows_its_start() {
        let term = Arc::new(FakeTerm::default());
        let shared = shared_typing(term.clone());
        let sid = add_session(&shared);
        set_asking(&shared);
        let r = handle_cmd(&shared, &queue_cmd(CmdOp::Type, sid, Some(1))).await;
        assert!(r.ok, "{r:?}");
        assert!(
            term.sent.lock().unwrap().is_empty(),
            "typing would answer the approval"
        );
        assert_eq!(qd_of(&shared, sid).as_deref(), Some("Run the tests"));
        let r = handle_cmd(&shared, &queue_cmd(CmdOp::Type, sid, Some(0))).await;
        assert!(r.ok);
        assert_eq!(
            qd_of(&shared, sid).as_deref(),
            Some("Run the tests Continue"),
            "a new one follows the old"
        );
    }

    #[tokio::test]
    async fn queueing_for_a_request_is_denied() {
        let shared = shared_typing(Arc::new(FakeTerm::default()));
        let sid = add_session(&shared);
        let mut cmd = queue_cmd(CmdOp::Type, sid, Some(0));
        cmd.rid = Some(7);
        let r = handle_cmd(&shared, &cmd).await;
        assert!(!r.ok && r.err == Some(ResultErr::Denied), "{r:?}");
        assert_eq!(qd_of(&shared, sid), None);
    }

    #[tokio::test]
    async fn queued_dictation_takes_the_transcript_now() {
        let term = Arc::new(FakeTerm::default());
        let shared = shared_typing(term.clone());
        let sid = add_session(&shared);
        set_asking(&shared);
        let r = handle_cmd(&shared, &queue_cmd(CmdOp::Dictate, sid, Some(9))).await;
        assert!(!r.ok && r.err == Some(ResultErr::Stale), "no transcript");
        shared
            .transcripts
            .lock()
            .unwrap()
            .put(9, Some(sid), "fix the\nbug".into());
        let r = handle_cmd(&shared, &queue_cmd(CmdOp::Dictate, sid, Some(9))).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(qd_of(&shared, sid).as_deref(), Some("fix the bug"));
        assert!(shared.transcripts.lock().unwrap().take(9, sid).is_none());
    }

    #[tokio::test]
    async fn unqueue_clears_the_message_and_is_stale_without_one() {
        let shared = shared_typing(Arc::new(FakeTerm::default()));
        let sid = add_session(&shared);
        let un = type_cmd_of(CmdOp::Unqueue, sid, None, None);
        let r = handle_cmd(&shared, &un).await;
        assert!(!r.ok && r.err == Some(ResultErr::Stale));
        set_asking(&shared);
        handle_cmd(&shared, &queue_cmd(CmdOp::Type, sid, Some(0))).await;
        let r = handle_cmd(&shared, &un).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(qd_of(&shared, sid).as_deref(), Some(""));
        assert!(shared.queue.is_empty_for(sid));
        let r = handle_cmd(&shared, &type_cmd_of(CmdOp::Unqueue, 999, None, None)).await;
        assert!(!r.ok && r.err == Some(ResultErr::Stale));
    }

    #[tokio::test]
    async fn a_held_message_is_typed_once_when_the_prompt_clears() {
        let term = Arc::new(FakeTerm::default());
        let shared = shared_typing(term.clone());
        crate::queue::spawn_delivery(shared.clone(), std::time::Duration::from_millis(20));
        let sid = add_session(&shared);
        set_asking(&shared);
        handle_cmd(&shared, &queue_cmd(CmdOp::Type, sid, Some(1))).await;
        set_asking(&shared);
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        assert!(term.sent.lock().unwrap().is_empty(), "still asking");
        set_state(&shared, SessState::Work); // answered: the agent works again and takes the message
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(*term.sent.lock().unwrap(), vec!["Run the tests", "\\r"]);
        assert_eq!(qd_of(&shared, sid).as_deref(), Some(""));
        set_state(&shared, SessState::Idle);
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        assert_eq!(term.sent.lock().unwrap().len(), 2, "not typed twice");
    }

    /// Issue 20261217-8288: dictating while the agent asks loses nothing. A dictation without `q`
    /// is held as if it had one, a second one is added after the first, and both are typed, in
    /// order, as one message once the question is answered.
    #[tokio::test]
    async fn dictations_while_the_agent_asks_are_all_kept_and_typed_in_order() {
        use crate::registry::{SessionEvent, SessionPatch};
        let term = Arc::new(FakeTerm::default());
        let shared = shared_typing(term.clone());
        crate::queue::spawn_delivery(shared.clone(), std::time::Duration::from_millis(20));
        let sid = add_session(&shared);
        let mut p = SessionPatch::new(Agent::Claude);
        p.state = Some(SessState::Input);
        p.sub = Some(InputSub::Question);
        shared.registry.apply(SessionEvent::Update {
            key: "claude:s".into(),
            via: crate::registry::Via::Local,
            patch: p,
            ctx: crate::registry::HostCtx::default(),
        });
        let mut t = shared.transcripts.lock().unwrap();
        t.put(172, Some(sid), "use the old port".into());
        t.put(173, Some(sid), "and rerun".into());
        drop(t);
        // older firmware: no `q`
        let r = handle_cmd(
            &shared,
            &type_cmd_of(CmdOp::Dictate, sid, Some(172), Some(1250)),
        )
        .await;
        assert!(r.ok, "held, not refused: {r:?}");
        assert_eq!(qd_of(&shared, sid).as_deref(), Some("use the old port"));
        let r = handle_cmd(&shared, &queue_cmd(CmdOp::Dictate, sid, Some(173))).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(
            qd_of(&shared, sid).as_deref(),
            Some("use the old port and rerun")
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(term.sent.lock().unwrap().is_empty(), "still asking");
        set_state(&shared, SessState::Work);
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(
            *term.sent.lock().unwrap(),
            vec!["use the old port and rerun", "\\r"]
        );
        assert_eq!(qd_of(&shared, sid).as_deref(), Some(""));
        // a quick reply without `q` is still refused: it is one tap to send again
        set_asking(&shared);
        let r = handle_cmd(&shared, &type_cmd_of(CmdOp::Type, sid, Some(0), None)).await;
        assert!(!r.ok && r.err == Some(ResultErr::Denied), "{r:?}");
    }

    #[tokio::test]
    async fn a_refused_delivery_keeps_the_message() {
        #[derive(Default)]
        struct Dialog {
            reads: std::sync::atomic::AtomicUsize,
        }
        impl Terminal for Dialog {
            fn read_screen(&self, _: &crate::registry::HostCtx) -> Result<String, FocusError> {
                self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok("❯ 1. Yes\n  2. No".into())
            }
            fn send_keys(&self, _: &crate::registry::HostCtx, _: &str) -> Result<(), FocusError> {
                panic!("typed into a dialog");
            }
        }
        let mut shared = Arc::try_unwrap(shared_typing(Arc::new(FakeTerm::default())))
            .ok()
            .unwrap();
        let dialog = Arc::new(Dialog::default());
        shared.term = dialog.clone();
        let shared = Arc::new(shared);
        crate::queue::spawn_delivery(shared.clone(), std::time::Duration::from_millis(20));
        let sid = add_session(&shared);
        set_asking(&shared);
        handle_cmd(&shared, &queue_cmd(CmdOp::Type, sid, Some(0))).await;
        set_state(&shared, SessState::Done);
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(!shared.queue.is_empty_for(sid), "kept for the next change");
        assert_eq!(qd_of(&shared, sid).as_deref(), Some("Continue"));
        let tries = || dialog.reads.load(std::sync::atomic::Ordering::SeqCst);
        let first = tries();
        // an unrelated update does not retry
        shared.registry.set_qd(sid, "Continue ");
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert_eq!(tries(), first, "no retry without a state change");
        set_state(&shared, SessState::Work);
        set_state(&shared, SessState::Done);
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(tries() > first, "retried after the next state change");
    }

    #[test]
    fn the_queued_start_reaches_only_devices_that_know_it() {
        let mut s = Session::delta(1);
        s.qd = Some("fix the bug".into());
        for (minor, privacy, want) in [
            (16, Privacy::Preview, None),
            (17, Privacy::Preview, Some("fix the bug")),
            (17, Privacy::Meta, Some("…")),
        ] {
            let (_tx, rx) = mpsc::unbounded_channel();
            let (tx, _rx) = mpsc::unbounded_channel();
            let c = Conn {
                pending: VecDeque::new(),
                link: Box::new(ChanLink { rx, tx }),
                trace: Trace::null(),
                src: "t".into(),
                next_id: 1,
                privacy,
                peer_minor: minor,
                dictate: false,
                deltas: DeltaQueue::default(),
                hidden: HashSet::new(),
                tidy: None,
                nested: None,
                nested_held: HashSet::new(),
                rids: HashSet::new(),
                linked: None,
                shows: crate::broker::Shows::OLD,
                text: crate::text::TextProfile::DEFAULT,
                modules: Modules::default(),
                served: Served::default(),
                hello: None,
                done_buzz: None,
            };
            assert_eq!(c.for_peer(s.clone()).qd.as_deref(), want, "minor {minor}");
        }
        let (_tx, rx) = mpsc::unbounded_channel();
        let (tx, _rx) = mpsc::unbounded_channel();
        let c = Conn {
            pending: VecDeque::new(),
            link: Box::new(ChanLink { rx, tx }),
            trace: Trace::null(),
            src: "t".into(),
            next_id: 1,
            privacy: Privacy::Meta,
            peer_minor: 17,
            dictate: false,
            deltas: DeltaQueue::default(),
            hidden: HashSet::new(),
            tidy: None,
            nested: None,
            nested_held: HashSet::new(),
            rids: HashSet::new(),
            linked: None,
            shows: crate::broker::Shows::OLD,
            text: crate::text::TextProfile::DEFAULT,
            modules: Modules::default(),
            served: Served::default(),
            hello: None,
            done_buzz: None,
        };
        s.qd = Some(String::new());
        assert_eq!(
            c.for_peer(s).qd.as_deref(),
            Some(""),
            "cleared stays cleared"
        );
    }

    #[tokio::test]
    async fn interrupt_needs_a_hold_then_sends_escape() {
        let term = Arc::new(FakeTerm::default());
        let shared = shared_typing(term.clone());
        let sid = add_session(&shared);
        let r = handle_cmd(&shared, &type_cmd_of(CmdOp::Cancel, sid, None, Some(300))).await;
        assert!(
            !r.ok && r.err == Some(ResultErr::Denied),
            "a short hold is refused"
        );
        assert!(term.sent.lock().unwrap().is_empty());
        let r = handle_cmd(&shared, &type_cmd_of(CmdOp::Cancel, sid, None, Some(1250))).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(*term.sent.lock().unwrap(), vec!["\\x1b"]);
    }

    #[tokio::test]
    async fn stop_reaches_only_a_working_session() {
        let term = Arc::new(FakeTerm::default());
        let shared = shared_typing(Arc::clone(&term));
        let sid = add_session(&shared);
        let stop = type_cmd_of(CmdOp::Cancel, sid, None, Some(1250));
        // the turn ended during the hold, or a dialog is up: Esc would land on the prompt or say No
        for st in [SessState::Done, SessState::Idle, SessState::Error] {
            set_state(&shared, st);
            let r = handle_cmd(&shared, &stop).await;
            assert_eq!(r.err, Some(ResultErr::Stale), "{st:?}");
        }
        set_asking(&shared);
        assert_eq!(handle_cmd(&shared, &stop).await.err, Some(ResultErr::Stale));
        set_state(&shared, SessState::Work);
        let payload = json!({"tool_name": "Bash", "tool_input": {"command": "ls"}});
        let req = crate::broker::request_of(
            sid,
            "claude:s".into(),
            "claude",
            "PermissionRequest",
            &payload,
            std::time::Duration::from_secs(15),
        )
        .unwrap();
        let (rid, _wait) = shared.broker.open(req);
        let r = handle_cmd(&shared, &stop).await;
        assert_eq!(r.err, Some(ResultErr::Stale), "an open request is a dialog");
        assert!(term.sent.lock().unwrap().is_empty(), "no Esc typed");
        shared.broker.cancel(rid, ClearWhy::Cancelled);
        for st in [SessState::Start, SessState::Work] {
            set_state(&shared, st);
            assert!(handle_cmd(&shared, &stop).await.ok, "{st:?}");
        }
        assert_eq!(term.sent.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn replies_reach_only_devices_that_know_them() {
        for (minor, want) in [(3u64, false), (4, true)] {
            let shared = shared_typing(Arc::new(FakeTerm::default()));
            let mut d = spawn_link(&shared);
            d.to_daemon.send(hello_with_minor("1.0.0", minor)).unwrap();
            let w = d.next().await;
            let Message::Welcome(w) = w.msg else {
                panic!("welcome first")
            };
            assert_eq!(w.replies.is_some(), want, "minor {minor}");
        }
    }

    /// A burst of scroll commands is summed behind the running one, each batch answers with the
    /// position (only when it changed), the preview rides along under the welcome's privacy, and
    /// a terminal without a scroll API answers `unsupported`.
    #[tokio::test]
    async fn scroll_bursts_are_coalesced_and_answered_with_positions() {
        let drv = Arc::new(FakeScroll::default());
        let shared = shared_with(drv.clone());
        let sid = add_session(&shared);
        let mut d = spawn_link(&shared);
        d.to_daemon.send(hello_bytes("1.0.0")).unwrap();
        d.next().await; // welcome
        d.next().await; // snapshot (the session is in it)

        for i in 0..5u64 {
            d.to_daemon
                .send(cmd_bytes(10 + i, scroll_cmd(sid, ScrollUnit::Lines, -3, i)))
                .unwrap();
        }
        // first batch: the first command alone; second batch: the other four summed
        let r1 = d.next().await;
        assert_eq!(r1.re, Some(10));
        let Message::Result(r) = r1.msg else { panic!() };
        assert_eq!(
            (r.ok, r.pos.as_ref().map(|p| p.lines_above)),
            (true, Some(3))
        );
        let r2 = d.next().await;
        assert_eq!(
            r2.re,
            Some(14),
            "the result answers the newest command folded in"
        );
        let Message::Result(r) = r2.msg else { panic!() };
        let pos = r.pos.unwrap();
        assert_eq!(
            (pos.lines_above, pos.at_bottom, pos.total),
            (15, false, Some(1200))
        );
        assert_eq!(
            pos.preview.as_deref(),
            Some("$ npm test"),
            "welcome privacy is preview"
        );
        {
            let calls = drv.calls.lock().unwrap();
            assert_eq!(calls.len(), 2, "{calls:?}");
            assert_eq!(calls[0], (sid, ScrollUnit::Lines, -3, true));
            assert_eq!(calls[1], (sid, ScrollUnit::Lines, -12, true));
        }
        // back to the bottom: a position change, answered
        d.to_daemon
            .send(cmd_bytes(20, scroll_cmd(sid, ScrollUnit::ToEnd, 1, 9)))
            .unwrap();
        let Message::Result(r) = d.next().await.msg else {
            panic!()
        };
        assert!(r.pos.unwrap().at_bottom);
        // scrolling down while live changes nothing: no result at all
        d.to_daemon
            .send(cmd_bytes(21, scroll_cmd(sid, ScrollUnit::Lines, 3, 10)))
            .unwrap();
        let quiet =
            tokio::time::timeout(std::time::Duration::from_millis(400), d.from_daemon.recv()).await;
        assert!(quiet.is_err(), "unchanged position must not be answered");
        // unknown session and a malformed argument are refused at once
        d.to_daemon
            .send(cmd_bytes(22, scroll_cmd(4242, ScrollUnit::Lines, -3, 11)))
            .unwrap();
        assert_eq!(result_of(&mut d).await.err, Some(ResultErr::Stale));
        d.to_daemon
            .send(cmd_bytes(
                23,
                cmd(CmdOp::Scroll, None, Some(Arg::Uint(3)), None),
            ))
            .unwrap();
        assert_eq!(result_of(&mut d).await.err, Some(ResultErr::Denied));
    }

    #[tokio::test]
    async fn scroll_on_an_unsupported_terminal_fails_fast() {
        let drv = Arc::new(FakeScroll {
            unsupported: true,
            ..Default::default()
        });
        let shared = shared_with(drv);
        let sid = add_session(&shared);
        let mut d = spawn_link(&shared);
        d.to_daemon.send(hello_bytes("1.0.0")).unwrap();
        d.next().await;
        d.next().await;
        d.to_daemon
            .send(cmd_bytes(10, scroll_cmd(sid, ScrollUnit::Pages, -1, 0)))
            .unwrap();
        let r = result_of(&mut d).await;
        assert_eq!(
            (r.ok, r.err, r.pos),
            (false, Some(ResultErr::Unsupported), None)
        );
    }

    #[test]
    fn preview_needs_privacy_above_meta() {
        assert!(!preview_allowed(Privacy::Meta));
        assert!(preview_allowed(Privacy::Preview));
        assert!(preview_allowed(Privacy::Full));
    }

    fn cmd_bytes(id: u64, cmd: Cmd) -> Vec<u8> {
        Envelope::new(id, Message::Cmd(cmd)).to_bytes().unwrap()
    }

    fn cmd(op: CmdOp, rid: Option<u64>, arg: Option<Arg>, hold_ms: Option<u64>) -> Cmd {
        Cmd {
            op,
            sid: Some(1),
            rid,
            arg,
            hold_ms,
            rh: None,
            q: None,
            picks: None,
            aids: None,
            ptr: None,
            tx: None,
            bl: None,
            cf: None,
        }
    }

    async fn result_of(d: &mut Dev) -> CmdResult {
        match d.next().await.msg {
            Message::Result(r) => r,
            m => panic!("expected result, got {m:?}"),
        }
    }

    /// Approve, deny and reply reach the broker and release the hook; stale rids are refused;
    /// a device that connects late is told about the open request.
    #[tokio::test]
    async fn commands_answer_the_broker() {
        use crate::broker::{Meaning, Request};
        use std::time::Duration;
        let shared = shared();
        let req = |opts: Vec<(String, Meaning)>| Request {
            sid: 1,
            key: "claude:s".into(),
            tool: Some("Bash".into()),
            kind: AttKind::Approval,
            title: Some("Run shell command".into()),
            text: Some("npm test".into()),
            opts,
            ttl: Duration::from_secs(15),
            focus_only: false,
            dictate: false,
            notice: false,
            standing: None,
            questions: Vec::new(),
            review: None,
            note: None,
        };
        let (rid, wait) = shared.broker.open(req(vec![]));
        let mut d = spawn_link(&shared);
        d.to_daemon.send(hello_bytes("1.0.0")).unwrap();
        d.next().await; // welcome
        d.next().await; // snapshot
        let Message::Attention(att) = d.next().await.msg else {
            panic!("pending attention after snapshot")
        };
        assert_eq!(att.rid, rid);

        // too short a hold is refused and the request stays open
        d.to_daemon
            .send(cmd_bytes(
                1,
                cmd(CmdOp::Approve, Some(rid), None, Some(400)),
            ))
            .unwrap();
        let r = result_of(&mut d).await;
        assert_eq!((r.ok, r.err), (false, Some(ResultErr::Denied)));
        // a proper hold approves: result ok, hook released, clear broadcast
        d.to_daemon
            .send(cmd_bytes(
                2,
                cmd(CmdOp::Approve, Some(rid), None, Some(1250)),
            ))
            .unwrap();
        assert!(result_of(&mut d).await.ok);
        assert_eq!(wait.await.unwrap().decision, "allow");
        let Message::Clear(c) = d.next().await.msg else {
            panic!()
        };
        assert_eq!((c.rid, c.why), (rid, ClearWhy::AnsweredDev));
        // the same rid again is stale
        d.to_daemon
            .send(cmd_bytes(3, cmd(CmdOp::Deny, Some(rid), None, None)))
            .unwrap();
        assert_eq!(result_of(&mut d).await.err, Some(ResultErr::Stale));

        // reply with an option index, delivered as an attention while connected
        let (rid, wait) = shared.broker.open(req(vec![
            ("Yes".into(), Meaning::Allow),
            ("Yes, this one too".into(), Meaning::Allow),
            ("No".into(), Meaning::Deny),
        ]));
        let Message::Attention(att) = d.next().await.msg else {
            panic!()
        };
        assert_eq!((att.rid, att.grant_mask), (rid, Some(3)));
        // a granting option needs the full hold too, even though it travels as a reply
        for short in [None, Some(400)] {
            d.to_daemon
                .send(cmd_bytes(
                    4,
                    cmd(CmdOp::Reply, Some(rid), Some(Arg::Uint(1)), short),
                ))
                .unwrap();
            let r = result_of(&mut d).await;
            assert_eq!((r.ok, r.err), (false, Some(ResultErr::Denied)));
        }
        d.to_daemon
            .send(cmd_bytes(
                4,
                cmd(CmdOp::Reply, Some(rid), Some(Arg::Uint(1)), Some(1250)),
            ))
            .unwrap();
        assert!(result_of(&mut d).await.ok);
        let out = wait.await.unwrap();
        assert_eq!((out.decision, out.permissions), ("allow", None));
        let _clear = d.next().await;
        // reply without an index, and deny of an unknown rid
        d.to_daemon
            .send(cmd_bytes(5, cmd(CmdOp::Reply, Some(rid), None, None)))
            .unwrap();
        assert_eq!(result_of(&mut d).await.err, Some(ResultErr::Denied));
        d.to_daemon
            .send(cmd_bytes(6, cmd(CmdOp::Deny, Some(4242), None, None)))
            .unwrap();
        assert_eq!(result_of(&mut d).await.err, Some(ResultErr::Stale));
    }

    /// A request that ends while the link lags behind the broadcast is cleared on the device by the
    /// resync, even though its session lives on (issue 20261109-2ec5).
    #[tokio::test]
    async fn a_lag_clears_the_requests_that_ended_meanwhile() {
        let shared = shared();
        let sid = add_session(&shared);
        let mut d = linked(&shared, 1).await;
        let mut req = long_req("npm test", 60);
        req.sid = sid;
        let (gone, _w1) = shared.broker.open(req.clone());
        let (open, _w2) = shared.broker.open(req);
        for rid in [gone, open] {
            let Message::Attention(a) = d.next().await.msg else {
                panic!("attention")
            };
            assert_eq!(a.rid, rid);
        }
        // the link task does not run until we await: the clear falls out of the full channel
        shared.broker.cancel(gone, ClearWhy::AnsweredPc);
        for _ in 0..300 {
            shared.registry.publish(Update::Upsert(Session::delta(sid)));
        }
        assert!(matches!(d.next().await.msg, Message::Snapshot(_)));
        let Message::Clear(c) = d.next().await.msg else {
            panic!("the missed clear")
        };
        assert_eq!((c.rid, c.why), (gone, ClearWhy::Cancelled));
        let Message::Attention(a) = d.next().await.msg else {
            panic!("the open request again")
        };
        assert_eq!(a.rid, open);
    }

    fn long_req(text: &str, ttl_s: u64) -> crate::broker::Request {
        crate::broker::Request {
            sid: 1,
            key: "claude:s".into(),
            tool: Some("Bash".into()),
            kind: AttKind::Approval,
            title: Some("Run shell command".into()),
            text: Some(text.into()),
            opts: Vec::new(),
            ttl: std::time::Duration::from_secs(ttl_s),
            focus_only: false,
            dictate: false,
            notice: false,
            standing: None,
            questions: Vec::new(),
            review: None,
            note: None,
        }
    }

    /// Connects a device speaking proto 0.`minor` and reads past the welcome and the snapshot.
    async fn linked(shared: &Arc<CoreCtx>, minor: u64) -> Dev {
        let mut d = spawn_link(shared);
        d.to_daemon.send(hello_with_minor("1.0.0", minor)).unwrap();
        d.next().await; // welcome
        d.next().await; // snapshot
        d
    }

    /// A hello at proto 0.`minor` that declares `tc` (proto 0.33).
    fn hello_tc(minor: u64, tc: agentlink_proto::TextCaps) -> Vec<u8> {
        let mut env = Envelope::from_bytes(&hello_with_minor("1.0.0", minor)).unwrap();
        if let Message::Hello(h) = &mut env.msg {
            h.caps.tc = Some(tc);
            h.caps.max_msg = 8192;
        }
        env.to_bytes().unwrap()
    }

    fn unicode_tc() -> agentlink_proto::TextCaps {
        agentlink_proto::TextCaps {
            cs: agentlink_proto::Charset::Unicode,
            title: Some(120),
            text: Some(640),
            opt: Some(96),
            ah: None,
            aq: None,
            al: None,
            ad: None,
            repo: Some(64),
            br: None,
            sum: None,
            sq: None,
        }
    }

    /// A device that declares `caps.tc` (proto 0.33) gets the title, text and options as the agent
    /// wrote them and as long as it says; one below 0.33, or without `tc`, gets them as before.
    #[tokio::test]
    async fn a_device_gets_text_as_its_caps_tc_says() {
        use crate::broker::{Meaning, Request};
        use crate::text::HIDDEN;
        use std::time::Duration;
        let shared = shared();
        let title = "Запустить команду в репозитории agentlink".to_owned();
        let text = format!("✨ {}", "x".repeat(300));
        let opt = "Да, и не спрашивать снова для этой команды".to_owned();
        let req = |sid| Request {
            sid,
            key: format!("claude:{sid}"),
            tool: Some("Bash".into()),
            kind: AttKind::Approval,
            title: Some(title.clone()),
            text: Some(text.clone()),
            opts: vec![(opt.clone(), Meaning::Allow)],
            ttl: Duration::from_secs(15),
            focus_only: false,
            dictate: false,
            notice: false,
            standing: None,
            questions: Vec::new(),
            review: None,
            note: None,
        };
        let connect = |hello: Vec<u8>| {
            let mut d = spawn_link(&shared);
            d.to_daemon.send(hello).unwrap();
            d
        };
        let mut big = connect(hello_tc(33, unicode_tc()));
        let mut old = connect(hello_tc(32, unicode_tc()));
        let mut plain = connect(hello_with_minor("1.0.0", 33));
        for d in [&mut big, &mut old, &mut plain] {
            d.next().await; // welcome
            d.next().await; // snapshot
        }
        let (_rid, _wait) = shared.broker.open(req(1));
        let att = |m: Message| match m {
            Message::Attention(a) => a,
            m => panic!("expected attention, got {m:?}"),
        };
        let a = att(big.next().await.msg);
        assert_eq!(a.title.as_deref(), Some(title.as_str()));
        assert_eq!(a.opts, Some(vec![opt.clone()]));
        assert_eq!(
            a.text.as_deref(),
            Some(text.as_str()),
            "640 bytes hold it all"
        );
        let full = crate::broker::detail_text(&text);
        assert_eq!(
            a.len,
            Some(full.len() as u64),
            "the reader's text spells out ✨"
        );
        for d in [&mut old, &mut plain] {
            let a = att(d.next().await.msg);
            assert_eq!(a.title, Some(format!("{HIDDEN} agentlink")));
            assert!(a.text.as_ref().unwrap().len() <= agentlink_proto::limits::TEXT);
            assert!(a.opts.as_ref().unwrap()[0].len() <= agentlink_proto::limits::OPTION);
        }
        // a device that links while it is open gets it fit too
        let mut late = connect(hello_tc(33, unicode_tc()));
        let a = loop {
            if let Message::Attention(a) = late.next().await.msg {
                break a;
            }
        };
        assert_eq!(a.title.as_deref(), Some(title.as_str()));
    }

    #[test]
    fn a_session_is_cut_as_its_device_says() {
        let mut c = test_conn(33);
        let mut s = Session::delta(1);
        s.repo = Some("r".repeat(100));
        s.sum = Some("s".repeat(300));
        let out = c.for_peer(s.clone());
        assert_eq!(out.repo.as_deref().map(|r| r.chars().count()), Some(32));
        assert_eq!(out.sum.as_deref().map(|r| r.chars().count()), Some(80));
        c.text = crate::text::TextProfile::of(&unicode_tc());
        let out = c.for_peer(s);
        assert_eq!(out.repo.as_deref().map(str::len), Some(64));
        assert_eq!(
            out.sum.as_deref().map(|r| r.chars().count()),
            Some(80),
            "sum not declared"
        );
    }

    fn view(id: u64, sid: u64) -> Vec<u8> {
        cmd_bytes(
            id,
            Cmd {
                sid: Some(sid),
                ..cmd(CmdOp::View, None, None, None)
            },
        )
    }

    async fn sel_of(d: &mut Dev) -> agentlink_proto::Sel {
        match d.next().await.msg {
            Message::Sel(s) => s,
            m => panic!("expected sel, got {m:?}"),
        }
    }

    /// PROTOCOL.md §6k: a selection reaches the other 0.34 devices, not its maker and not a 0.33
    /// device; a device that links later is told it; it clears to `sid` 0 when its session ends.
    #[tokio::test]
    async fn a_selection_is_followed_by_the_other_devices_until_its_session_ends() {
        let shared = shared();
        let sid = add_session(&shared);
        let mut a = linked(&shared, 34).await;
        let mut b = linked(&shared, 34).await;
        let mut old = linked(&shared, 33).await;

        a.to_daemon.send(view(5, sid)).unwrap();
        assert!(result_of(&mut a).await.ok);
        let s = sel_of(&mut b).await;
        assert_eq!((s.sid, s.by), (sid, Some(DeviceClass::Sim)));
        assert!(s.uid.is_some());
        // the 0.33 device was sent nothing: its next message is its own result
        old.to_daemon.send(view(6, 999)).unwrap();
        assert!(!result_of(&mut old).await.ok);
        // the same selection again is not sent again; an unknown session is stale
        a.to_daemon.send(view(7, sid)).unwrap();
        assert!(result_of(&mut a).await.ok);
        a.to_daemon.send(view(8, 999)).unwrap();
        let r = result_of(&mut a).await;
        assert_eq!((r.ok, r.err), (false, Some(ResultErr::Stale)));
        assert_eq!(shared.registry.selection().map(|s| s.sid), Some(sid));

        let mut late = linked(&shared, 34).await;
        assert_eq!(sel_of(&mut late).await.sid, sid);

        shared.registry.publish(Update::Gone(sid));
        for d in [&mut a, &mut b, &mut late] {
            assert!(matches!(d.next().await.msg, Message::Gone(_)));
            let s = sel_of(d).await;
            assert_eq!((s.sid, s.by, s.uid), (0, None, None));
        }
        assert!(shared.registry.selection().is_none());
    }

    /// A session `key` in state `st`; returns its sid.
    fn put(shared: &CoreCtx, key: &str, st: SessState) -> u64 {
        use crate::registry::{SessionEvent, SessionPatch};
        let mut p = SessionPatch::new(Agent::Claude);
        p.state = Some(st);
        shared.registry.apply(SessionEvent::Update {
            key: key.into(),
            via: crate::registry::Via::Local,
            patch: p,
            ctx: crate::registry::HostCtx::default(),
        });
        shared.registry.sid_of(key).unwrap()
    }

    /// Links a device with hello uid `[uid; 8]` at proto 0.`minor`; returns it and its snapshot's sids.
    async fn link_as(shared: &Arc<CoreCtx>, minor: u64, uid: u8) -> (Dev, Vec<u64>) {
        let mut env = Envelope::from_bytes(&hello_with_minor("1.0.0", minor)).unwrap();
        if let Message::Hello(h) = &mut env.msg {
            h.dev.uid = [uid; 8];
        }
        let mut d = spawn_link(shared);
        d.to_daemon.send(env.to_bytes().unwrap()).unwrap();
        d.next().await; // welcome
        let Message::Snapshot(snap) = d.next().await.msg else {
            panic!("snapshot after welcome")
        };
        (d, snap.sessions.iter().map(|s| s.sid).collect())
    }

    fn curate(id: u64, op: CmdOp, sid: Option<u64>) -> Vec<u8> {
        cmd_bytes(
            id,
            Cmd {
                sid,
                ..cmd(op, None, None, None)
            },
        )
    }

    /// Reads up to the result for cmd `id`; returns what came before it, and the result.
    async fn answer(d: &mut Dev, id: u64) -> (Vec<Message>, CmdResult) {
        let mut seen = Vec::new();
        loop {
            let env = d.next().await;
            match env.msg {
                Message::Result(r) if env.re == Some(id) => return (seen, r),
                m => seen.push(m),
            }
        }
    }

    fn gones(msgs: &[Message]) -> Vec<u64> {
        msgs.iter()
            .filter_map(|m| match m {
                Message::Gone(g) => Some(g.sid),
                _ => None,
            })
            .collect()
    }

    /// The full sessions (`ag` set, as for a new one) among `msgs`.
    fn upserts(msgs: &[Message]) -> Vec<u64> {
        msgs.iter()
            .filter_map(|m| match m {
                Message::SessionUpd(s) if s.ag.is_some() => Some(s.sid),
                _ => None,
            })
            .collect()
    }

    /// Reads until `want` matches; returns what came before it, and it.
    async fn until(d: &mut Dev, want: impl Fn(&Message) -> bool) -> (Vec<Message>, Message) {
        let mut seen = Vec::new();
        loop {
            let m = d.next().await.msg;
            if want(&m) {
                return (seen, m);
            }
            seen.push(m);
        }
    }

    fn upd_of(sid: u64) -> impl Fn(&Message) -> bool {
        move |m| matches!(m, Message::SessionUpd(s) if s.sid == sid)
    }

    /// PROTOCOL.md §6m: tidy evicts the resting sessions from its own device only, not a working one
    /// nor the selection; the eviction outlasts a relink of that device; another device keeps all.
    #[tokio::test]
    async fn tidy_evicts_the_resting_sessions_from_its_device_only() {
        let shared = shared();
        let done = put(&shared, "claude:done", SessState::Done);
        let work = put(&shared, "claude:work", SessState::Work);
        let picked = put(&shared, "claude:picked", SessState::Idle);
        let (mut a, _) = link_as(&shared, 36, 1).await;
        let (mut b, _) = link_as(&shared, 36, 2).await;
        b.to_daemon.send(view(1, picked)).unwrap();
        assert!(answer(&mut b, 1).await.1.ok);
        until(&mut a, |m| matches!(m, Message::Sel(_))).await;

        a.to_daemon.send(curate(2, CmdOp::Tidy, None)).unwrap();
        let (seen, r) = answer(&mut a, 2).await;
        assert!(r.ok);
        assert_eq!(gones(&seen), vec![done]);
        a.to_daemon.send(curate(3, CmdOp::Tidy, None)).unwrap();
        let (seen, r) = answer(&mut a, 3).await;
        assert!(r.ok && gones(&seen).is_empty(), "already evicted");

        let (_a2, snap) = link_as(&shared, 36, 1).await;
        assert!(snap.contains(&work) && snap.contains(&picked) && !snap.contains(&done));
        let (_b2, snap) = link_as(&shared, 36, 2).await;
        assert!(snap.contains(&done), "another device's list is its own");
    }

    /// §6m: an evicted working session stays evicted through work, and comes back in full when it
    /// waits for input; another one comes back on a request.
    #[tokio::test]
    async fn an_evicted_session_returns_only_when_it_needs_the_user() {
        let shared = shared();
        let w = put(&shared, "claude:w", SessState::Work);
        let x = put(&shared, "claude:x", SessState::Work);
        let other = put(&shared, "claude:o", SessState::Idle);
        let (mut a, _) = link_as(&shared, 36, 1).await;
        for (id, sid) in [(1, w), (2, x)] {
            a.to_daemon
                .send(curate(id, CmdOp::Evict, Some(sid)))
                .unwrap();
            let (seen, r) = answer(&mut a, id).await;
            assert!(r.ok);
            assert_eq!(gones(&seen), vec![sid]);
        }
        put(&shared, "claude:w", SessState::Done);
        put(&shared, "claude:w", SessState::Work);
        put(&shared, "claude:o", SessState::Work); // a marker after w's work, in order
        let (seen, _) = until(&mut a, upd_of(other)).await;
        assert!(
            !seen.iter().any(upd_of(w)),
            "work does not bring it back: {seen:?}"
        );

        put(&shared, "claude:w", SessState::Input);
        let (_, m) = until(&mut a, upd_of(w)).await;
        let Message::SessionUpd(s) = m else {
            unreachable!()
        };
        assert_eq!((s.st, s.ag.is_some()), (Some(SessState::Input), true));

        let req = crate::broker::Request {
            sid: x,
            key: "claude:x".into(),
            ..rule_req()
        };
        let (_rid, _wait) = shared.broker.open(req);
        let (seen, _) = until(&mut a, |m| matches!(m, Message::Attention(_))).await;
        assert_eq!(upserts(&seen), vec![x], "in full, before its attention");
        let (_, snap) = link_as(&shared, 36, 1).await;
        assert!(snap.contains(&w) && snap.contains(&x));
    }

    /// §6m: evicting the selection clears it for that device alone, also on relink; another device
    /// selecting it brings it back; restore brings back every evicted session in full.
    #[tokio::test]
    async fn evict_and_restore_curate_one_device() {
        let shared = shared();
        let s1 = put(&shared, "claude:1", SessState::Work);
        let s2 = put(&shared, "claude:2", SessState::Done);
        let s3 = put(&shared, "claude:3", SessState::Idle);
        let (mut a, _) = link_as(&shared, 36, 1).await;
        let (mut b, _) = link_as(&shared, 36, 2).await;
        b.to_daemon.send(view(1, s1)).unwrap();
        assert!(answer(&mut b, 1).await.1.ok);
        until(&mut a, |m| matches!(m, Message::Sel(_))).await;

        a.to_daemon.send(curate(2, CmdOp::Evict, Some(s1))).unwrap();
        let (seen, r) = answer(&mut a, 2).await;
        assert!(r.ok);
        assert!(
            matches!(&seen[..], [Message::Gone(g), Message::Sel(s)] if g.sid == s1 && s.sid == 0)
        );
        assert_eq!(shared.registry.selection().map(|s| s.sid), Some(s1));
        a.to_daemon
            .send(curate(3, CmdOp::Evict, Some(999)))
            .unwrap();
        assert_eq!(answer(&mut a, 3).await.1.err, Some(ResultErr::Stale));
        a.to_daemon.send(curate(4, CmdOp::Evict, None)).unwrap();
        assert_eq!(answer(&mut a, 4).await.1.err, Some(ResultErr::Stale));

        let (mut a2, snap) = link_as(&shared, 36, 1).await;
        assert!(!snap.contains(&s1));
        let (_, m) = until(&mut a2, |m| matches!(m, Message::Sel(_))).await;
        assert!(
            matches!(m, Message::Sel(s) if s.sid == 0),
            "not its selection"
        );
        drop(a2);

        // b selects it again (after another): a follows, so it comes back first
        b.to_daemon.send(view(5, s3)).unwrap();
        b.to_daemon.send(view(6, s1)).unwrap();
        let (seen, m) = until(&mut a, |m| matches!(m, Message::Sel(s) if s.sid == s1)).await;
        assert!(upserts(&seen).contains(&s1), "{seen:?} then {m:?}");

        for (id, sid) in [(7, s2), (8, s3)] {
            a.to_daemon
                .send(curate(id, CmdOp::Evict, Some(sid)))
                .unwrap();
            answer(&mut a, id).await;
        }
        a.to_daemon.send(curate(9, CmdOp::Restore, None)).unwrap();
        let (seen, r) = answer(&mut a, 9).await;
        assert!(r.ok);
        let mut back = upserts(&seen);
        back.sort();
        assert_eq!(back, vec![s2, s3]);
        let (_, snap) = link_as(&shared, 36, 1).await;
        assert!([s1, s2, s3].iter().all(|s| snap.contains(s)));
    }

    /// §6m: a device below 0.36 is told the curating cmds are unsupported, and loses nothing.
    #[tokio::test]
    async fn curating_needs_proto_0_36() {
        let shared = shared();
        let sid = put(&shared, "claude:d", SessState::Done);
        let (mut d, _) = link_as(&shared, 35, 1).await;
        for (id, op) in [(1, CmdOp::Tidy), (2, CmdOp::Evict), (3, CmdOp::Restore)] {
            d.to_daemon.send(curate(id, op, Some(sid))).unwrap();
            let (seen, r) = answer(&mut d, id).await;
            assert_eq!((r.ok, r.err), (false, Some(ResultErr::Unsupported)));
            assert!(gones(&seen).is_empty());
        }
        let (_, snap) = link_as(&shared, 36, 1).await;
        assert!(snap.contains(&sid));
    }

    /// §6m at machine speed: a burst of tidies, evicts and restores is answered in full and in
    /// order, each session gets one `gone` per eviction, and a tidy racing a session that comes to
    /// wait for input leaves it shown.
    #[tokio::test]
    async fn a_burst_of_curating_cmds_and_a_race_settle() {
        let shared = shared();
        let rest: Vec<u64> = (0..5)
            .map(|i| put(&shared, &format!("claude:r{i}"), SessState::Done))
            .collect();
        let racer = put(&shared, "claude:racer", SessState::Idle);
        let (mut d, _) = link_as(&shared, 36, 1).await;
        for id in 1..=20 {
            d.to_daemon.send(curate(id, CmdOp::Tidy, None)).unwrap();
        }
        put(&shared, "claude:racer", SessState::Input);
        let mut seen = Vec::new();
        for id in 1..=20 {
            let (m, r) = answer(&mut d, id).await;
            assert!(r.ok, "tidy {id}");
            seen.extend(m);
        }
        let mut g = gones(&seen);
        g.sort();
        g.dedup();
        assert_eq!(gones(&seen).len(), g.len(), "one gone each: {seen:?}");
        assert!(rest.iter().all(|s| g.contains(s)));

        // evict and restore alternate 20 times, ending on restore
        for i in 0..40u64 {
            let op = if i % 2 == 0 {
                CmdOp::Evict
            } else {
                CmdOp::Restore
            };
            d.to_daemon
                .send(curate(100 + i, op, Some(rest[0])))
                .unwrap();
        }
        for i in 0..40u64 {
            assert!(answer(&mut d, 100 + i).await.1.ok);
        }
        let (_, snap) = link_as(&shared, 36, 1).await;
        let mut want = rest.clone();
        want.push(racer);
        assert!(
            want.iter().all(|s| snap.contains(s)),
            "restored, racer shown: {snap:?}"
        );
    }

    /// A daemon whose nested setting is `rules` (nested.rs), not the machine's.
    fn shared_nested(rules: &str) -> Arc<CoreCtx> {
        let mut s = shared();
        Arc::get_mut(&mut s).unwrap().nested.rules = Some(rules.into());
        s
    }

    /// Like `put`, for a session another session started (a Project's child session).
    fn put_nested(shared: &CoreCtx, key: &str, st: SessState) -> u64 {
        use crate::registry::{SessionEvent, SessionPatch};
        let mut p = SessionPatch::new(Agent::Copilot);
        p.state = Some(st);
        p.nested = true;
        shared.registry.apply(SessionEvent::Update {
            key: key.into(),
            via: crate::registry::Via::Local,
            patch: p,
            ctx: crate::registry::HostCtx::default(),
        });
        shared.registry.sid_of(key).unwrap()
    }

    fn put_kid(shared: &CoreCtx, key: &str, parent: &str, st: SessState) -> u64 {
        use crate::registry::{SessionEvent, SessionPatch};
        let mut p = SessionPatch::new(Agent::Copilot);
        (p.state, p.nested, p.parent) = (Some(st), true, Some(parent.into()));
        shared.registry.apply(SessionEvent::Update {
            key: key.into(),
            via: crate::registry::Via::Local,
            patch: p,
            ctx: crate::registry::HostCtx::default(),
        });
        shared.registry.sid_of(key).unwrap()
    }

    /// Issue 20261218-cda4: a coordinator shown busy for its hidden child goes back to its own done
    /// with `hush` (no buzz, no notify cfg); only its own turn ending under the roll-up is a finish.
    #[tokio::test]
    async fn a_coordinator_back_to_its_own_done_does_not_buzz_but_a_real_end_does() {
        let shared = shared_nested("");
        let top = put(&shared, "claude:top", SessState::Done);
        let (mut a, _) = link_as(&shared, 36, 1).await;
        put_kid(&shared, "copilot:kid", "claude:top", SessState::Work);
        let (_, m) = until(&mut a, upd_of(top)).await;
        let Message::SessionUpd(s) = m else {
            unreachable!()
        };
        assert_eq!(s.st, Some(SessState::Work));
        put_kid(&shared, "copilot:kid", "claude:top", SessState::Done);
        let (seen, m) = until(&mut a, upd_of(top)).await;
        let Message::SessionUpd(s) = m else {
            unreachable!()
        };
        assert_eq!(
            (s.st, s.hush, s.seen),
            (Some(SessState::Done), Some(true), None)
        );
        assert!(
            !seen.iter().any(|m| matches!(m, Message::Cfg(_))),
            "no notify cfg: {seen:?}"
        );

        // its own turn runs and ends while the child works: a finish once the child stops
        put_kid(&shared, "copilot:kid", "claude:top", SessState::Work);
        put(&shared, "claude:top", SessState::Work);
        put(&shared, "claude:top", SessState::Done);
        put_kid(&shared, "copilot:kid", "claude:top", SessState::Idle);
        let mut last = None;
        while let (_, Message::SessionUpd(s)) = until(&mut a, upd_of(top)).await {
            if s.st == Some(SessState::Done) {
                last = Some(s);
                break;
            }
        }
        let s = last.unwrap();
        assert_eq!((s.hush, s.seen), (None, Some(false)), "a real finish");
    }

    /// Issue 20261218-cda4: a nested session stays off a device that hides them (the default),
    /// through work and done (so the watch does not buzz), until it waits for input; from then on that device keeps it, also
    /// after a relink. A device the setting names shows it all along, of any proto.
    #[tokio::test]
    async fn a_nested_session_reaches_a_hiding_device_only_when_it_needs_the_user() {
        let shared = shared_nested("hide\nshow 0202020202020202");
        let top = put(&shared, "claude:top", SessState::Idle);
        let kid = put_nested(&shared, "copilot:kid", SessState::Work);
        let (mut a, snap) = link_as(&shared, 36, 1).await;
        assert_eq!(snap, vec![top]);
        let (_b, snap) = link_as(&shared, 35, 2).await;
        assert!(snap.contains(&kid), "shown where the setting says so");

        put_nested(&shared, "copilot:kid", SessState::Done);
        put(&shared, "claude:top", SessState::Work); // a marker after kid's done, in order
        let (seen, _) = until(&mut a, upd_of(top)).await;
        assert!(
            !seen.iter().any(upd_of(kid)),
            "nothing of it, so no buzz: {seen:?}"
        );

        put_nested(&shared, "copilot:kid", SessState::Input);
        let (_, m) = until(&mut a, upd_of(kid)).await;
        let Message::SessionUpd(s) = m else {
            unreachable!()
        };
        assert_eq!(
            (s.st, s.ag.is_some()),
            (Some(SessState::Input), true),
            "in full"
        );
        put_nested(&shared, "copilot:kid", SessState::Work);
        until(&mut a, upd_of(kid)).await;
        let (_, snap) = link_as(&shared, 36, 1).await;
        assert!(snap.contains(&kid), "it stays once shown");
    }

    /// Issue 20261218-cda4: a session shown, then found nested, is gone from a hiding device; a
    /// request brings it back before its attention; a withheld session that ends sends no `gone`;
    /// tidy leaves a withheld session alone.
    #[tokio::test]
    async fn a_session_found_nested_later_leaves_and_a_request_brings_it_back() {
        let shared = shared_nested("");
        let c = put(&shared, "copilot:c", SessState::Work);
        let held = put_nested(&shared, "copilot:held", SessState::Done);
        let top = put(&shared, "claude:top", SessState::Work);
        let (mut a, snap) = link_as(&shared, 36, 1).await;
        assert!(snap.contains(&c) && !snap.contains(&held));

        put_nested(&shared, "copilot:c", SessState::Work);
        let (_, m) = until(&mut a, |m| matches!(m, Message::Gone(_))).await;
        assert!(matches!(m, Message::Gone(g) if g.sid == c));
        put_nested(&shared, "copilot:c", SessState::Work); // already nested: no second gone

        a.to_daemon.send(curate(1, CmdOp::Tidy, None)).unwrap();
        let (seen, r) = answer(&mut a, 1).await;
        assert!(r.ok);
        assert!(gones(&seen).is_empty(), "withheld, not shown: {seen:?}");

        let req = crate::broker::Request {
            sid: c,
            key: "copilot:c".into(),
            ..rule_req()
        };
        let (_rid, _wait) = shared.broker.open(req);
        let (seen, _) = until(&mut a, |m| matches!(m, Message::Attention(_))).await;
        assert_eq!(upserts(&seen), vec![c], "in full, before its attention");

        shared.registry.apply(crate::registry::SessionEvent::End {
            key: "copilot:held".into(),
        });
        put(&shared, "claude:top", SessState::Done);
        let (seen, _) = until(&mut a, upd_of(top)).await;
        assert!(!gones(&seen).contains(&held), "{seen:?}");
    }

    /// Issue 20261218-cda4: the sessions a device does not show (withheld nested ones, its
    /// evictions) are left out before the snapshot is capped, so they never push the older
    /// sessions it does show out of it. A device that shows them all still gets the cap.
    #[tokio::test]
    async fn sessions_a_device_does_not_show_leave_room_in_its_snapshot() {
        let shared = shared_nested("hide\nshow 0202020202020202");
        let old: Vec<u64> = (0..3)
            .map(|i| put(&shared, &format!("claude:old{i}"), SessState::Idle))
            .collect();
        for (i, sid) in old.iter().enumerate() {
            shared.registry.set_tst(*sid, 100 + i as u64);
        }
        for i in 0..40 {
            let sid = put_nested(&shared, &format!("copilot:kid{i}"), SessState::Work);
            shared.registry.set_tst(sid, 1000 + i);
        }
        let (_a, snap) = link_as(&shared, 36, 1).await;
        let mut want = old.clone();
        want.reverse();
        assert_eq!(snap, want, "only the top-level ones, all of them");
        let (_b, snap) = link_as(&shared, 36, 2).await;
        assert_eq!(snap.len(), crate::registry::MAX_SESSIONS);
        assert!(
            !snap.iter().any(|s| old.contains(s)),
            "newest first, capped"
        );

        // evictions too: 40 newer resting sessions tidied away let the older ones back in
        let shared = shared_nested("");
        let work: Vec<u64> = (0..2)
            .map(|i| put(&shared, &format!("claude:w{i}"), SessState::Work))
            .collect();
        for (i, sid) in work.iter().enumerate() {
            shared.registry.set_tst(*sid, 100 + i as u64);
        }
        for i in 0..40 {
            let sid = put(&shared, &format!("claude:d{i}"), SessState::Done);
            shared.registry.set_tst(sid, 1000 + i);
        }
        let (mut a, snap) = link_as(&shared, 36, 1).await;
        assert!(
            !snap.iter().any(|s| work.contains(s)),
            "capped away at first"
        );
        a.to_daemon.send(curate(1, CmdOp::Tidy, None)).unwrap();
        assert!(answer(&mut a, 1).await.1.ok);
        let (_, snap) = link_as(&shared, 36, 1).await;
        assert_eq!(snap, vec![work[1], work[0]]);
    }

    fn rule_req() -> crate::broker::Request {
        let payload = json!({"tool_name": "Bash", "tool_input": {"command": "npm test"},
            "permission_suggestions": [
                {"type": "setMode", "mode": "acceptEdits", "destination": "session"},
                {"type": "addRules", "rules": [{"toolName": "Bash", "ruleContent": "npm test:*"}],
                 "behavior": "allow", "destination": "localSettings"}]});
        crate::broker::request_of(
            1,
            "claude:s".into(),
            "claude",
            "PermissionRequest",
            &payload,
            std::time::Duration::from_secs(30),
        )
        .unwrap()
    }

    fn grant_cmd(rid: u64, rh: u64, hold_ms: u64) -> Cmd {
        Cmd {
            rh: Some(rh),
            ..cmd(CmdOp::Approve, Some(rid), None, Some(hold_ms))
        }
    }

    /// The next `result`, past the `clear` and `attention` that answering and opening requests send.
    async fn next_result(dev: &mut Dev) -> CmdResult {
        loop {
            if let Message::Result(r) = dev.next().await.msg {
                return r;
            }
        }
    }

    /// Proto 0.38: `cf` names how the user confirmed. Two-step takes the same minimum times as a hold and is
    /// audited as such; a method the daemon does not know confirms nothing; absent is a hold.
    #[tokio::test]
    async fn an_approval_is_confirmed_by_a_known_method_and_audited_with_it() {
        let dir = std::env::temp_dir().join(format!("al-cf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let audit = dir.join("audit.jsonl");
        let _ = std::fs::remove_file(&audit);
        let trace = Trace::new(dir.join("trace"), audit.clone());
        let registry = Arc::new(Registry::new(trace.clone()));
        let shared = Arc::new(CoreCtx::new(
            Arc::clone(&registry),
            Arc::new(Broker::new(registry)),
            trace,
            Arc::new(NoFocus),
            Arc::new(FakeScroll::default()),
        ));
        let approve = |rid, hold_ms, cf| Cmd {
            cf,
            ..cmd(CmdOp::Approve, Some(rid), None, Some(hold_ms))
        };
        let (rid, wait) = shared.broker.open(rule_req());
        let mut dev = linked(&shared, 38).await;
        let Message::Attention(_) = dev.next().await.msg else {
            panic!()
        };
        let h = u64::from(crate::standing::hash(
            "Bash(npm test:*)",
            agentlink_proto::RuleScope::Project,
            true,
        ));
        let unknown = "unknown confirmation method";
        let short = "hold-to-confirm too short";
        let grant = |hold_ms, cf| Cmd {
            cf,
            ..grant_cmd(rid, h, hold_ms)
        };
        for (c, why) in [
            (approve(rid, 999, Some(1)), short),
            (approve(rid, 999, None), short),
            (approve(rid, 5000, Some(2)), unknown),
            (grant(1499, Some(1)), short),
            (grant(5000, Some(2)), unknown),
        ] {
            dev.to_daemon.send(cmd_bytes(1, c)).unwrap();
            let r = result_of(&mut dev).await;
            assert_eq!(
                (r.ok, r.err, r.msg.as_deref()),
                (false, Some(ResultErr::Denied), Some(why))
            );
        }
        assert_eq!(shared.broker.pending().len(), 1, "still open");
        dev.to_daemon
            .send(cmd_bytes(2, approve(rid, 1000, Some(1))))
            .unwrap();
        assert!(next_result(&mut dev).await.ok);
        assert_eq!(
            serde_json::to_value(wait.await.unwrap()).unwrap()["decision"],
            "allow"
        );
        // absent still means hold, and a grant in two steps works at the grant time
        for (cf, hold_ms, rule) in [(None, 1000, false), (Some(1), 1500, true)] {
            let (rid, _wait) = shared.broker.open(rule_req());
            let c = if rule {
                Cmd {
                    cf,
                    ..grant_cmd(rid, h, hold_ms)
                }
            } else {
                approve(rid, hold_ms, cf)
            };
            dev.to_daemon.send(cmd_bytes(3, c)).unwrap();
            assert!(next_result(&mut dev).await.ok);
        }
        let log = std::fs::read_to_string(&audit).unwrap();
        let accepted: Vec<Value> = log
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .filter(|l| l["kind"] == "approval" && l["msg"]["result"]["ok"] == true)
            .map(|l| l["msg"]["cmd"].clone())
            .collect();
        assert_eq!(accepted.len(), 3);
        assert_eq!(
            (&accepted[0]["cf"], &accepted[0]["hold_ms"]),
            (&json!("two_step"), &json!(1000))
        );
        assert_eq!(accepted[1].get("cf"), None, "a hold is the absent method");
        assert_eq!(accepted[2]["cf"], "two_step");
        assert!(log.contains(r#""cf":2"#), "a refused method is on record");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// STANDING-RULES.md: the rule reaches only devices speaking 0.13; a grant needs the longer hold and the
    /// hash of the very rule offered; it releases the hook with that one entry and writes the audit line.
    #[tokio::test]
    async fn a_standing_rule_reaches_only_0_13_and_needs_its_own_hash_and_hold() {
        use agentlink_proto::RuleScope;
        let dir = std::env::temp_dir().join(format!("al-rule-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let audit = dir.join("audit.jsonl");
        let trace = Trace::new(dir.join("trace"), audit.clone());
        let registry = Arc::new(Registry::new(trace.clone()));
        let shared = Arc::new(CoreCtx::new(
            registry.clone(),
            Arc::new(Broker::new(registry)),
            trace,
            Arc::new(NoFocus),
            Arc::new(FakeScroll::default()),
        ));
        let (rid, wait) = shared.broker.open(rule_req());
        // an older watch: Approve / Deny only, no rule keys, and approve allows once
        let mut old = linked(&shared, 12).await;
        let Message::Attention(a) = old.next().await.msg else {
            panic!()
        };
        assert_eq!((a.rid, &a.rule, a.scope, a.wide), (rid, &None, None, None));
        assert!(
            a.opts.is_none(),
            "no 'don't ask again' option for an old watch either"
        );
        let mut new = linked(&shared, 13).await;
        let Message::Attention(a) = new.next().await.msg else {
            panic!()
        };
        assert_eq!(a.rule.as_deref(), Some("Bash(npm test:*)"));
        assert_eq!((a.scope, a.wide), (Some(RuleScope::Project), Some(true)));
        let h = u64::from(crate::standing::hash(
            "Bash(npm test:*)",
            RuleScope::Project,
            true,
        ));
        // the approve hold is not enough for a grant; nor a hash of another rule, nor one past u32
        for (c, want) in [
            (grant_cmd(rid, h, 1250), ResultErr::Denied),
            (grant_cmd(rid, h ^ 1, 1600), ResultErr::Denied),
            (grant_cmd(rid, 1 << 40, 1600), ResultErr::Denied),
            (grant_cmd(rid + 1, h, 1600), ResultErr::Stale),
        ] {
            new.to_daemon.send(cmd_bytes(1, c)).unwrap();
            let r = result_of(&mut new).await;
            assert_eq!((r.ok, r.err), (false, Some(want)));
        }
        assert_eq!(shared.broker.pending().len(), 1, "still open");
        new.to_daemon
            .send(cmd_bytes(2, grant_cmd(rid, h, 1600)))
            .unwrap();
        assert!(result_of(&mut new).await.ok);
        let out = wait.await.unwrap();
        let line = serde_json::to_value(&out).unwrap();
        assert_eq!(line["decision"], "allow");
        assert_eq!(line["permissions"].as_array().unwrap().len(), 1);
        assert_eq!(line["permissions"][0]["destination"], "localSettings");
        assert_eq!(
            line["permissions"][0]["rules"][0]["ruleContent"],
            "npm test:*"
        );
        // the audit log: rule, scope, session, time; no command and no output
        let log = std::fs::read_to_string(&audit).unwrap();
        let rec: Value = log
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .find(|v| v["kind"] == "standing_rule")
            .expect("a standing_rule audit line");
        assert_eq!(rec["msg"]["rule"], "Bash(npm test:*)");
        assert_eq!(rec["msg"]["scope"], "this project");
        assert_eq!(rec["msg"]["destination"], "localSettings");
        assert_eq!(rec["msg"]["session"], "claude:s");
        assert_eq!(rec["rid"], rid);
        assert!(rec["ts"].is_string());
        assert!(!rec.to_string().contains("tool_input"));
        // answered: the same grant again is stale
        new.next().await; // clear
        new.to_daemon
            .send(cmd_bytes(3, grant_cmd(rid, h, 1600)))
            .unwrap();
        assert_eq!(result_of(&mut new).await.err, Some(ResultErr::Stale));
    }

    /// The text of every `detail` chunk up to the command's `result`, which it returns.
    async fn detail_chunks(d: &mut Dev) -> (Vec<Detail>, CmdResult) {
        let mut chunks = Vec::new();
        loop {
            match d.next().await.msg {
                Message::Detail(c) => chunks.push(c),
                Message::Result(r) => return (chunks, r),
                m => panic!("unexpected {m:?}"),
            }
        }
    }

    #[tokio::test]
    async fn the_window_and_full_text_reach_only_devices_speaking_0_11() {
        let shared = shared();
        let text = format!("deploy{}", " --flag".repeat(60));
        let (rid, _wait) = shared.broker.open(long_req(&text, 60));
        let mut old = linked(&shared, 10).await;
        let mut new = linked(&shared, 11).await;
        let Message::Attention(a) = old.next().await.msg else {
            panic!()
        };
        assert_eq!(
            (a.left, a.win, a.len),
            (None, None, None),
            "an old decoder rejects unknown keys"
        );
        let Message::Attention(a) = new.next().await.msg else {
            panic!()
        };
        assert_eq!(a.win, Some(60_000));
        assert!(
            a.left.unwrap() <= 60_000 && a.left.unwrap() > 50_000,
            "what is left, not the whole window"
        );
        assert_eq!(a.len, Some(text.len() as u64));
        // Open on PC from the 0.10 watch focuses only: the request stays open
        old.to_daemon
            .send(cmd_bytes(1, cmd(CmdOp::Focus, Some(rid), None, None)))
            .unwrap();
        let _focus_result = result_of(&mut old).await; // no such session here: only the hand-back matters
        assert_eq!(shared.broker.pending().len(), 1);
        // from the 0.11 watch it also hands the request back at once
        new.to_daemon
            .send(cmd_bytes(1, cmd(CmdOp::Focus, Some(rid), None, None)))
            .unwrap();
        let _focus_result = result_of(&mut new).await;
        assert!(shared.broker.pending().is_empty());
        let Message::Clear(c) = new.next().await.msg else {
            panic!()
        };
        assert_eq!((c.rid, c.why), (rid, ClearWhy::HandedBack));
        let Message::Clear(c) = old.next().await.msg else {
            panic!()
        };
        assert_eq!(
            (c.rid, c.why),
            (rid, ClearWhy::Cancelled),
            "an old decoder knows no handed_back"
        );
        // and the answer that might still be on its way is stale
        new.to_daemon
            .send(cmd_bytes(
                2,
                cmd(CmdOp::Approve, Some(rid), None, Some(1250)),
            ))
            .unwrap();
        assert_eq!(result_of(&mut new).await.err, Some(ResultErr::Stale));
    }

    #[tokio::test]
    async fn the_full_text_arrives_in_chunks_bound_to_its_request() {
        let shared = shared();
        // multi-byte characters across chunk edges, 2.6 KB in all
        let text = "é".repeat(700) + &"x".repeat(1200);
        let (rid, wait) = shared.broker.open(long_req(&text, 60));
        let mut d = linked(&shared, 11).await;
        let _att = d.next().await;
        d.to_daemon
            .send(cmd_bytes(
                5,
                cmd(CmdOp::Detail, Some(rid), Some(Arg::Uint(0)), None),
            ))
            .unwrap();
        let (chunks, r) = detail_chunks(&mut d).await;
        assert!(r.ok);
        assert!(chunks.len() >= 3);
        let mut whole = String::new();
        for c in &chunks {
            assert_eq!(
                (c.rid, c.sid, c.total),
                (Some(rid), Some(1), Some(text.len() as u64))
            );
            assert_eq!(c.off, Some(whole.len() as u64), "in order, no gap");
            assert!(c.text.len() <= crate::broker::DETAIL_CHUNK);
            whole.push_str(&c.text);
        }
        assert_eq!(whole, text);
        // after a dropped link the watch resumes where it got to
        let resume = chunks[0].text.len() as u64;
        d.to_daemon
            .send(cmd_bytes(
                6,
                cmd(CmdOp::Detail, Some(rid), Some(Arg::Uint(resume)), None),
            ))
            .unwrap();
        let (rest, r) = detail_chunks(&mut d).await;
        assert!(r.ok);
        assert_eq!(rest[0].off, Some(resume));
        assert_eq!(
            rest.iter().map(|c| c.text.as_str()).collect::<String>(),
            &text[resume as usize..]
        );
        // an offset inside a character, the wrong request, or no request: no text at all
        for (id, rid, off, err) in [
            (7, Some(rid), 1, ResultErr::Denied),
            (8, Some(rid + 77), 0, ResultErr::Stale),
            (9, None, 0, ResultErr::Denied),
        ] {
            d.to_daemon
                .send(cmd_bytes(
                    id,
                    cmd(CmdOp::Detail, rid, Some(Arg::Uint(off)), None),
                ))
                .unwrap();
            let (none, r) = detail_chunks(&mut d).await;
            assert!(none.is_empty());
            assert_eq!(r.err, Some(err));
        }
        // a transfer does not hold up an answer sent right behind it, and the daemon never asks
        // whether the text was read (that lock is the watch's; a hold is the proof here)
        d.to_daemon
            .send(cmd_bytes(
                10,
                cmd(CmdOp::Detail, Some(rid), Some(Arg::Uint(0)), None),
            ))
            .unwrap();
        d.to_daemon
            .send(cmd_bytes(
                11,
                cmd(CmdOp::Approve, Some(rid), None, Some(1250)),
            ))
            .unwrap();
        let (_, r) = detail_chunks(&mut d).await;
        assert!(r.ok);
        assert!(result_of(&mut d).await.ok);
        assert_eq!(wait.await.unwrap().decision, "allow");
        let _clear = d.next().await;
        // once answered there is no text to fetch
        d.to_daemon
            .send(cmd_bytes(
                12,
                cmd(CmdOp::Detail, Some(rid), Some(Arg::Uint(0)), None),
            ))
            .unwrap();
        let (none, r) = detail_chunks(&mut d).await;
        assert!(none.is_empty());
        assert_eq!(r.err, Some(ResultErr::Stale));
    }

    #[tokio::test]
    async fn detail_needs_proto_0_11_and_content_privacy() {
        let shared = shared();
        let (rid, _w) = shared.broker.open(long_req(&"y".repeat(500), 60));
        let mut d = linked(&shared, 10).await;
        let _att = d.next().await;
        d.to_daemon
            .send(cmd_bytes(
                5,
                cmd(CmdOp::Detail, Some(rid), Some(Arg::Uint(0)), None),
            ))
            .unwrap();
        let (none, r) = detail_chunks(&mut d).await;
        assert!(none.is_empty());
        assert_eq!(r.err, Some(ResultErr::Unsupported));
        // privacy meta: the length still says the preview is not the whole text (so the watch keeps
        // Approve locked), but the text itself never leaves the daemon
        let (_tx, rx) = mpsc::unbounded_channel();
        let (tx, mut out) = mpsc::unbounded_channel();
        let mut c = Conn {
            pending: VecDeque::new(),
            link: Box::new(ChanLink { rx, tx }),
            trace: Trace::null(),
            src: "t".into(),
            next_id: 1,
            privacy: Privacy::Meta,
            peer_minor: 11,
            dictate: false,
            deltas: DeltaQueue::default(),
            hidden: HashSet::new(),
            tidy: None,
            nested: None,
            nested_held: HashSet::new(),
            rids: HashSet::new(),
            linked: None,
            shows: crate::broker::Shows::OLD,
            text: crate::text::TextProfile::DEFAULT,
            modules: Modules::default(),
            served: Served::default(),
            hello: None,
            done_buzz: None,
        };
        c.send(
            None,
            Message::Attention(shared.broker.pending().pop().unwrap()),
        )
        .await
        .unwrap();
        let Message::Attention(a) = Envelope::from_bytes(&out.recv().await.unwrap())
            .unwrap()
            .msg
        else {
            panic!()
        };
        assert_eq!(a.len, Some(500));
        assert!(a.win.is_some(), "the countdown is metadata");
        detail_cmd(
            &shared,
            &mut c,
            3,
            &cmd(CmdOp::Detail, Some(rid), Some(Arg::Uint(0)), None),
        )
        .await
        .unwrap();
        let env = Envelope::from_bytes(&out.recv().await.unwrap()).unwrap();
        let Message::Result(r) = env.msg else {
            panic!("no detail under meta, got {:?}", env.msg)
        };
        assert_eq!(r.err, Some(ResultErr::Denied));
    }

    /// An Edit approval whose new text is `lines` lines long, with the agent's note (REVIEW.md).
    fn edit_req(lines: usize) -> crate::broker::Request {
        let new: Vec<String> = (0..lines)
            .map(|i| format!("let v{i} = {i}; // é"))
            .collect();
        let payload = json!({"tool_name": "Edit", "tool_input": {"file_path": "src/a.rs",
            "old_string": "let v0 = 0;", "new_string": new.join("\n"),
            "description": "Number the values"}});
        crate::broker::request_of(
            1,
            "claude:s".into(),
            "claude",
            "PermissionRequest",
            &payload,
            std::time::Duration::from_mins(1),
        )
        .unwrap()
    }

    fn review_cmd_bytes(id: u64, rid: u64, off: u64) -> Vec<u8> {
        cmd_bytes(
            id,
            cmd(CmdOp::Review, Some(rid), Some(Arg::Uint(off)), None),
        )
    }

    #[tokio::test]
    async fn the_review_reaches_only_0_30() {
        let shared = shared();
        let (rid, _w) = shared.broker.open(edit_req(3));
        let mut old = linked(&shared, 29).await;
        let mut new = linked(&shared, 30).await;
        let Message::Attention(a) = old.next().await.msg else {
            panic!()
        };
        assert_eq!(
            (a.rv, a.rl, a.note.as_deref(), a.la, a.lr),
            (None, None, None, None, None),
            "a 0.29 device gets none of keys 17-21"
        );
        old.to_daemon.send(review_cmd_bytes(5, rid, 0)).unwrap();
        let (none, r) = detail_chunks(&mut old).await;
        assert!(none.is_empty());
        assert_eq!(r.err, Some(ResultErr::Unsupported));
        let Message::Attention(a) = new.next().await.msg else {
            panic!()
        };
        let body =
            "src/a.rs\n@\n-let v0 = 0;\n+let v0 = 0; // é\n+let v1 = 1; // é\n+let v2 = 2; // é\n";
        assert_eq!(a.rv, Some(u64::from(ReviewKind::Diff)));
        assert_eq!(a.rl, Some(body.len() as u64));
        assert_eq!(a.note.as_deref(), Some("Number the values"));
        assert_eq!((a.la, a.lr), (Some(3), Some(1)));
        new.to_daemon.send(review_cmd_bytes(6, rid, 0)).unwrap();
        let (chunks, r) = detail_chunks(&mut new).await;
        assert!(r.ok);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].text, body);
        assert_eq!(
            (chunks[0].rid, chunks[0].off, chunks[0].total, chunks[0].rv),
            (Some(rid), Some(0), Some(body.len() as u64), Some(1))
        );
        // a request's own text is still a detail without rv
        new.to_daemon
            .send(cmd_bytes(
                7,
                cmd(CmdOp::Detail, Some(rid), Some(Arg::Uint(0)), None),
            ))
            .unwrap();
        let (chunks, r) = detail_chunks(&mut new).await;
        assert!(r.ok);
        assert!(chunks.iter().all(|c| c.rv.is_none()));
    }

    #[tokio::test]
    async fn a_long_review_comes_in_chunks_with_rv_from_any_boundary() {
        let shared = shared();
        let (rid, _w) = shared.broker.open(edit_req(120));
        let (_, _, body) = shared.broker.review(rid).unwrap();
        assert!(body.len() > 2 * crate::broker::DETAIL_CHUNK && body.len() <= 4096);
        let mut d = linked(&shared, 30).await;
        let _att = d.next().await;
        d.to_daemon.send(review_cmd_bytes(5, rid, 0)).unwrap();
        let (chunks, r) = detail_chunks(&mut d).await;
        assert!(r.ok);
        assert!(chunks.len() >= 3);
        assert!(chunks
            .iter()
            .all(|c| c.rv == Some(1) && c.text.len() <= 1024));
        assert_eq!(
            chunks.iter().map(|c| c.text.as_str()).collect::<String>(),
            body
        );
        // from a later offset; an offset inside a character is denied
        let at = chunks[1].off.unwrap();
        d.to_daemon.send(review_cmd_bytes(6, rid, at)).unwrap();
        let (rest, r) = detail_chunks(&mut d).await;
        assert!(r.ok);
        assert_eq!(rest[0].off, Some(at));
        let inside = body.find('é').unwrap() as u64 + 1;
        d.to_daemon.send(review_cmd_bytes(7, rid, inside)).unwrap();
        let (none, r) = detail_chunks(&mut d).await;
        assert!(none.is_empty());
        assert_eq!(r.err, Some(ResultErr::Denied));
    }

    #[tokio::test]
    async fn a_review_is_stale_when_gone_and_denied_without_a_body_or_under_meta() {
        let shared = shared();
        let mut d = linked(&shared, 30).await;
        // unknown rid
        d.to_daemon.send(review_cmd_bytes(5, 4242, 0)).unwrap();
        let (none, r) = detail_chunks(&mut d).await;
        assert!(none.is_empty());
        assert_eq!(r.err, Some(ResultErr::Stale));
        // a shell command has no review body (only its note)
        let (rid, _w) = shared.broker.open(long_req("npm test", 60));
        let _att = d.next().await;
        d.to_daemon.send(review_cmd_bytes(6, rid, 0)).unwrap();
        let (none, r) = detail_chunks(&mut d).await;
        assert!(none.is_empty());
        assert_eq!(r.err, Some(ResultErr::Denied));
        // privacy meta: refused, nothing sent
        let (rid, _w2) = shared.broker.open(edit_req(2));
        let (_tx, rx) = mpsc::unbounded_channel();
        let (tx, mut out) = mpsc::unbounded_channel();
        let mut c = test_conn(30);
        c.link = Box::new(ChanLink { rx, tx });
        c.privacy = Privacy::Meta;
        review_cmd(
            &shared,
            &mut c,
            3,
            &cmd(CmdOp::Review, Some(rid), None, None),
        )
        .await
        .unwrap();
        let env = Envelope::from_bytes(&out.recv().await.unwrap()).unwrap();
        let Message::Result(r) = env.msg else {
            panic!("no review under meta, got {:?}", env.msg)
        };
        assert_eq!(r.err, Some(ResultErr::Denied));
    }

    /// Ends the turn of session `claude:s` with `text` as its last message (LAST-MESSAGE.md).
    fn stop_with(shared: &CoreCtx, text: &str) {
        use crate::registry::{LastMsg, SessionEvent, SessionPatch};
        let mut p = SessionPatch::new(Agent::Claude);
        p.state = Some(SessState::Done);
        p.last = LastMsg::Set(crate::lastmsg::clean(text));
        shared.registry.apply(SessionEvent::Update {
            key: "claude:s".into(),
            via: crate::registry::Via::Local,
            patch: p,
            ctx: crate::registry::HostCtx::default(),
        });
    }

    fn last_cmd(id: u64, sid: Option<u64>, off: u64) -> Vec<u8> {
        cmd_bytes(
            id,
            Cmd {
                sid,
                ..cmd(CmdOp::Detail, None, Some(Arg::Uint(off)), None)
            },
        )
    }

    #[test]
    fn the_last_message_reaches_only_0_18_and_only_its_existence_under_meta() {
        let mut s = Session::delta(1);
        (s.lm, s.ll, s.lp) = (Some(7), Some(300), Some("Built and flashed.".into()));
        let mut c = test_conn(17);
        let out = c.for_peer(s.clone());
        assert_eq!((out.lm, out.ll, out.lp), (None, None, None));
        c.peer_minor = 18;
        assert_eq!(c.for_peer(s.clone()), s);
        c.privacy = Privacy::Meta;
        let out = c.for_peer(s.clone());
        assert_eq!(
            (out.lm, out.ll, out.lp.as_deref()),
            (Some(7), Some(300), Some("")),
            "a message exists, nothing of what it says"
        );
        // the clear still clears
        (s.lm, s.ll, s.lp) = (Some(0), Some(0), Some(String::new()));
        assert_eq!(c.for_peer(s.clone()).lp.as_deref(), Some(""));
    }

    #[test]
    fn a_turns_error_reaches_only_0_31_and_only_its_existence_under_meta() {
        let mut s = Session::delta(1);
        s.er = Some("API Error: 529 Overloaded".into());
        let mut c = test_conn(30);
        assert_eq!(c.for_peer(s.clone()).er, None);
        c.peer_minor = 31;
        assert_eq!(c.for_peer(s.clone()), s);
        c.privacy = Privacy::Meta;
        assert_eq!(c.for_peer(s.clone()).er.as_deref(), Some("…"));
        s.er = Some(String::new());
        assert_eq!(
            c.for_peer(s.clone()).er.as_deref(),
            Some(""),
            "the clear still clears"
        );
    }

    #[tokio::test]
    async fn the_last_message_is_read_in_chunks_bound_to_its_id() {
        let shared = shared();
        let sid = add_session(&shared);
        let md = format!("## Done\n\n{}", "Ça marche — **très** bien. ".repeat(100));
        stop_with(&shared, &md);
        let (lm, text) = shared.registry.last_message(sid).unwrap();
        assert!(text.starts_with("Done\n\nÇa marche — très bien."));
        let mut d = spawn_link(&shared);
        d.to_daemon.send(hello_with_minor("1.0.0", 18)).unwrap();
        d.next().await; // welcome
        let Message::Snapshot(snap) = d.next().await.msg else {
            panic!("snapshot")
        };
        let s = &snap.sessions[0];
        assert_eq!((s.lm, s.ll), (Some(lm), Some(text.len() as u64)));
        assert!(s.lp.as_deref().unwrap().starts_with("Done Ça marche"));
        assert!(s.lp.as_ref().unwrap().len() <= crate::lastmsg::PREVIEW_MAX);
        d.to_daemon.send(last_cmd(5, Some(sid), 0)).unwrap();
        let (chunks, r) = detail_chunks(&mut d).await;
        assert!(r.ok && chunks.len() >= 3);
        let mut whole = String::new();
        for c in &chunks {
            assert_eq!(
                (c.rid, c.sid, c.lm, c.total),
                (None, Some(sid), Some(lm), Some(text.len() as u64))
            );
            assert_eq!(c.off, Some(whole.len() as u64));
            assert!(c.text.len() <= crate::broker::DETAIL_CHUNK);
            whole.push_str(&c.text);
        }
        assert_eq!(whole, text);
        // resumed from where the reader got to
        let resume = chunks[0].text.len() as u64;
        d.to_daemon.send(last_cmd(6, Some(sid), resume)).unwrap();
        let (rest, r) = detail_chunks(&mut d).await;
        assert!(r.ok);
        assert_eq!(rest[0].off, Some(resume));
        // inside a character, another session, no session: nothing
        let inside = text
            .char_indices()
            .find(|(_, c)| c.len_utf8() > 1)
            .unwrap()
            .0 as u64
            + 1;
        for (id, sid, off, err) in [
            (7, Some(sid), inside, ResultErr::Denied),
            (8, Some(sid + 9), 0, ResultErr::Stale),
            (9, None, 0, ResultErr::Denied),
        ] {
            d.to_daemon.send(last_cmd(id, sid, off)).unwrap();
            let (none, r) = detail_chunks(&mut d).await;
            assert!(none.is_empty());
            assert_eq!(r.err, Some(err), "cmd {id}");
        }
        // a new message has a new id; a new prompt clears it and the delta says so
        stop_with(&shared, "Second answer.");
        let (lm2, _) = shared.registry.last_message(sid).unwrap();
        assert_ne!(lm2, lm);
        let Message::SessionUpd(u) = d.next().await.msg else {
            panic!("delta")
        };
        assert_eq!(
            (u.lm, u.ll, u.lp.as_deref()),
            (Some(lm2), Some(14), Some("Second answer."))
        );
        {
            use crate::registry::{LastMsg, SessionEvent, SessionPatch};
            let mut p = SessionPatch::new(Agent::Claude);
            p.state = Some(SessState::Work);
            p.last = LastMsg::Clear;
            shared.registry.apply(SessionEvent::Update {
                key: "claude:s".into(),
                via: crate::registry::Via::Local,
                patch: p,
                ctx: crate::registry::HostCtx::default(),
            });
        }
        let Message::SessionUpd(u) = d.next().await.msg else {
            panic!("delta")
        };
        assert_eq!((u.lm, u.ll, u.lp.as_deref()), (Some(0), Some(0), Some("")));
        assert_eq!(
            shared.registry.snapshot()[0].lm,
            None,
            "a snapshot leaves it out"
        );
        d.to_daemon.send(last_cmd(10, Some(sid), 0)).unwrap();
        let (none, r) = detail_chunks(&mut d).await;
        assert!(none.is_empty());
        assert_eq!(r.err, Some(ResultErr::Stale), "no message: stale");
    }

    /// A hello at proto 0.`minor` that claims `caps.rich` with the defaults, `max_msg` 600.
    fn hello_rich(minor: u64) -> Envelope {
        let mut env = Envelope::from_bytes(&hello_with_minor("1.0.0", minor)).unwrap();
        if let Message::Hello(h) = &mut env.msg {
            h.caps.rich = Some(RichCaps {
                md_max: 0,
                att_max: None,
                att_n: None,
                types: None,
            });
            h.caps.max_msg = 600;
        }
        env
    }

    /// A Claude `Stop` for session `s` whose message shows `plot.png`, a file in `cwd`.
    fn stop_rich(shared: &CoreCtx, cwd: &std::path::Path, md: &str) {
        let line = json!({"agent": "claude", "event": "Stop", "payload": {
            "session_id": "s", "cwd": cwd.to_str().unwrap(), "last_assistant_message": md}});
        let ev = crate::hook_source::to_session_event(&line, &crate::registry::Via::Local).unwrap();
        shared.registry.apply(ev);
    }

    async fn blob_chunks(d: &mut Dev) -> (Vec<Blob>, CmdResult) {
        let mut chunks = Vec::new();
        loop {
            match d.next().await.msg {
                Message::Blob(b) => chunks.push(b),
                Message::Result(r) => return (chunks, r),
                m => panic!("unexpected {m:?}"),
            }
        }
    }

    fn blob_cmd_bytes(id: u64, sid: u64, lm: u64, aid: &str, off: Option<u64>) -> Vec<u8> {
        cmd_bytes(
            id,
            Cmd {
                sid: Some(sid),
                bl: Some(BlobArg {
                    lm,
                    id: aid.into(),
                    off,
                }),
                ..cmd(CmdOp::Blob, None, None, None)
            },
        )
    }

    /// LAST-MESSAGE.md §5: a 0.35 device with caps.rich gets `lf`/`lx`, the markdown naming its
    /// images and the images in `blob` chunks; the watch's text and keys are what they were.
    #[tokio::test]
    async fn a_rich_device_reads_the_markdown_and_its_images_and_the_watch_is_unchanged() {
        use crate::rich::tests::PNG_1X1;
        let dir = std::env::temp_dir().join(format!("al-rich-dev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut png = PNG_1X1.to_vec();
        png.resize(1000, 0);
        std::fs::write(dir.join("plot.png"), &png).unwrap();
        let shared = shared();
        let sid = add_session(&shared);
        let md = "## Result\n\n![the plot](plot.png)\n\n```mermaid\ngraph TD; A-->B\n```\n";
        stop_rich(&shared, &dir, md);
        let (lm, text) = shared.registry.last_message(sid).unwrap();
        assert_eq!(
            text,
            crate::lastmsg::clean(md),
            "the cleaned text is untouched"
        );

        // the watch (0.35, no caps.rich): no new keys, the plain text, blob unsupported
        let mut w = spawn_link(&shared);
        w.to_daemon.send(hello_with_minor("1.0.0", 35)).unwrap();
        w.next().await;
        let Message::Snapshot(snap) = w.next().await.msg else {
            panic!("snapshot")
        };
        assert_eq!(
            (snap.sessions[0].lf.clone(), snap.sessions[0].lx.clone()),
            (None, None)
        );
        w.to_daemon.send(last_cmd(2, Some(sid), 0)).unwrap();
        let (chunks, r) = detail_chunks(&mut w).await;
        assert!(r.ok);
        assert_eq!(
            chunks.iter().map(|c| c.text.as_str()).collect::<String>(),
            text
        );
        w.to_daemon
            .send(blob_cmd_bytes(3, sid, lm, "a1", None))
            .unwrap();
        assert_eq!(result_of(&mut w).await.err, Some(ResultErr::Unsupported));

        // the reader
        let mut d = spawn_link(&shared);
        d.to_daemon
            .send(hello_rich(35).to_bytes().unwrap())
            .unwrap();
        d.next().await;
        let Message::Snapshot(snap) = d.next().await.msg else {
            panic!("snapshot")
        };
        let s = &snap.sessions[0];
        assert_eq!(s.lf, Some(1));
        let lx = s.lx.clone().unwrap();
        assert_eq!(lx.len(), 1);
        assert_eq!(
            (
                lx[0].id.as_str(),
                lx[0].r#type.as_str(),
                lx[0].size,
                lx[0].w,
                lx[0].h
            ),
            ("a1", "image/png", 1000, Some(2), Some(3))
        );
        assert_eq!(lx[0].alt.as_deref(), Some("the plot"));
        d.to_daemon.send(last_cmd(4, Some(sid), 0)).unwrap();
        let (chunks, r) = detail_chunks(&mut d).await;
        assert!(r.ok);
        let rich = chunks.iter().map(|c| c.text.as_str()).collect::<String>();
        assert!(rich.contains("![the plot](al:a1)"), "{rich}");
        assert!(
            rich.contains("```mermaid\ngraph TD; A-->B\n```"),
            "fences travel as text"
        );
        assert!(!rich.contains("plot.png"), "no path reaches the device");

        d.to_daemon
            .send(blob_cmd_bytes(5, sid, lm, "a1", None))
            .unwrap();
        let (chunks, r) = blob_chunks(&mut d).await;
        assert!(r.ok);
        assert!(chunks.len() >= 3, "max_msg 600: chunks of 344");
        let mut whole = Vec::new();
        for c in &chunks {
            assert_eq!((c.sid, c.lm, c.id.as_str(), c.total), (sid, lm, "a1", 1000));
            assert_eq!(c.off, whole.len() as u64);
            assert!(c.data.len() <= 600 - 256);
            whole.extend_from_slice(&c.data);
        }
        assert_eq!(whole, png);
        // resumed; past the end; unknown id; an old message; the file gone
        d.to_daemon
            .send(blob_cmd_bytes(6, sid, lm, "a1", Some(900)))
            .unwrap();
        let (rest, r) = blob_chunks(&mut d).await;
        assert!(r.ok);
        assert_eq!((rest.len(), rest[0].off, rest[0].data.len()), (1, 900, 100));
        for (id, lm, aid, off, err) in [
            (7, lm, "a1", Some(1001), ResultErr::Denied),
            (8, lm, "a9", None, ResultErr::Denied),
            (9, lm + 1, "a1", None, ResultErr::Stale),
        ] {
            d.to_daemon
                .send(blob_cmd_bytes(id, sid, lm, aid, off))
                .unwrap();
            let (none, r) = blob_chunks(&mut d).await;
            assert!(none.is_empty());
            assert_eq!(r.err, Some(err), "cmd {id}");
        }
        std::fs::remove_file(dir.join("plot.png")).unwrap();
        d.to_daemon
            .send(blob_cmd_bytes(10, sid, lm, "a1", None))
            .unwrap();
        let (none, r) = blob_chunks(&mut d).await;
        assert!(none.is_empty());
        assert_eq!(
            (r.err, r.msg.as_deref()),
            (Some(ResultErr::Stale), Some("gone"))
        );
        let _ = std::fs::remove_dir_all(&dir);

        // below 0.35, caps.rich or not: nothing new
        let mut old = spawn_link(&shared);
        old.to_daemon
            .send(hello_rich(34).to_bytes().unwrap())
            .unwrap();
        old.next().await;
        let Message::Snapshot(snap) = old.next().await.msg else {
            panic!("snapshot")
        };
        assert_eq!(
            (snap.sessions[0].lf.clone(), snap.sessions[0].lx.clone()),
            (None, None)
        );
    }

    /// Privacy `meta`: `lf` 0, no images, no markdown and no blob.
    #[tokio::test]
    async fn privacy_meta_withholds_the_rich_message() {
        let mut s = Session::delta(1);
        (s.lm, s.lf) = (Some(7), Some(1));
        s.lx = Some(vec![Att {
            id: "a1".into(),
            r#type: "image/png".into(),
            size: 9,
            alt: Some("x".into()),
            w: None,
            h: None,
        }]);
        let Message::Hello(h) = hello_rich(35).msg else {
            panic!()
        };
        let mut c = Conn {
            hello: Some(h),
            ..test_conn(35)
        };
        assert_eq!(c.for_peer(s.clone()).lx, s.lx);
        c.privacy = Privacy::Meta;
        let out = c.for_peer(s.clone());
        assert_eq!((out.lf, out.lx), (Some(0), None));
        let shared = shared();
        let sid = add_session(&shared);
        stop_with(&shared, "done");
        let (_tx, rx) = mpsc::unbounded_channel();
        let (tx, mut out) = mpsc::unbounded_channel();
        c.link = Box::new(ChanLink { rx, tx });
        let ask = Cmd {
            sid: Some(sid),
            bl: Some(BlobArg {
                lm: 1,
                id: "a1".into(),
                off: None,
            }),
            ..cmd(CmdOp::Blob, None, None, None)
        };
        blob_cmd(&shared, &mut c, 3, &ask).await.unwrap();
        let Message::Result(r) = Envelope::from_bytes(&out.recv().await.unwrap())
            .unwrap()
            .msg
        else {
            panic!("no blob under meta")
        };
        assert_eq!(r.err, Some(ResultErr::Denied));
    }

    /// `cmd graph` (GRAPH.md): a reply to the cmd, stale for a gone session,
    /// unsupported below proto 0.22.
    #[tokio::test]
    async fn the_graph_answers_its_cmd_from_0_22() {
        let shared = shared();
        let sid = add_session(&shared);
        let line = json!({"agent": "claude", "event": "PreToolUse",
            "payload": {"session_id": "s", "tool_use_id": "u1", "tool_name": "Bash",
                        "tool_input": {"command": "git status"}}});
        shared
            .registry
            .graph_line(&line, &crate::registry::Via::Local);
        let ask = |id, sid| {
            cmd_bytes(
                id,
                Cmd {
                    sid: Some(sid),
                    ..cmd(CmdOp::Graph, None, None, None)
                },
            )
        };
        let mut d = linked(&shared, 22).await;
        d.to_daemon.send(ask(2, sid)).unwrap();
        let env = d.next().await;
        assert_eq!(env.re, Some(2));
        let Message::Graph(g) = env.msg else {
            panic!("expected graph, got {:?}", env.msg)
        };
        assert_eq!(
            (g.sid, g.nodes, g.la, g.drop),
            (sid, vec![crate::graph::GIT], None, None)
        );
        d.to_daemon.send(ask(3, sid + 1)).unwrap();
        assert_eq!(result_of(&mut d).await.err, Some(ResultErr::Stale));
        let mut old = linked(&shared, 21).await;
        old.to_daemon.send(ask(1, sid)).unwrap();
        assert_eq!(result_of(&mut old).await.err, Some(ResultErr::Unsupported));
    }

    #[tokio::test]
    async fn the_last_message_needs_0_18_and_content_privacy() {
        let shared = shared();
        let sid = add_session(&shared);
        stop_with(&shared, "All done.");
        // a 0.17 device: no keys, and detail without a rid is what it always was
        let mut d = spawn_link(&shared);
        d.to_daemon.send(hello_with_minor("1.0.0", 17)).unwrap();
        d.next().await;
        let Message::Snapshot(snap) = d.next().await.msg else {
            panic!()
        };
        assert_eq!((snap.sessions[0].lm, snap.sessions[0].ll), (None, None));
        assert_eq!(snap.sessions[0].lp, None);
        d.to_daemon.send(last_cmd(1, Some(sid), 0)).unwrap();
        let (none, r) = detail_chunks(&mut d).await;
        assert!(none.is_empty());
        assert_eq!(
            (r.err, r.msg.as_deref()),
            (Some(ResultErr::Denied), Some("rid required"))
        );
        let mut old = linked(&shared, 10).await;
        old.to_daemon.send(last_cmd(1, Some(sid), 0)).unwrap();
        assert_eq!(result_of(&mut old).await.err, Some(ResultErr::Unsupported));
        // privacy meta: refused, nothing sent
        let (_tx, rx) = mpsc::unbounded_channel();
        let (tx, mut out) = mpsc::unbounded_channel();
        let mut c = Conn {
            privacy: Privacy::Meta,
            link: Box::new(ChanLink { rx, tx }),
            ..test_conn(18)
        };
        let ask = Cmd {
            sid: Some(sid),
            ..cmd(CmdOp::Detail, None, Some(Arg::Uint(0)), None)
        };
        detail_cmd(&shared, &mut c, 3, &ask).await.unwrap();
        let Message::Result(r) = Envelope::from_bytes(&out.recv().await.unwrap())
            .unwrap()
            .msg
        else {
            panic!("no detail under meta")
        };
        assert_eq!(r.err, Some(ResultErr::Denied));
    }

    fn two_questions(sid: u64) -> crate::broker::Request {
        let payload = json!({"tool_name": "AskUserQuestion", "tool_input": {"questions": [
            {"question": "Which framework?", "header": "Framework", "multiSelect": false,
             "options": [{"label": "React"}, {"label": "Vue"}]},
            {"question": "Which parts?", "header": "Parts", "multiSelect": true,
             "options": [{"label": "Router"}, {"label": "Store"}, {"label": "Tests"}]}]}});
        crate::broker::request_of(
            sid,
            "claude:s".into(),
            "claude",
            "PermissionRequest",
            &payload,
            std::time::Duration::from_secs(30),
        )
        .unwrap()
    }

    fn answer_of(rid: Option<u64>, picks: &[u64], aids: Option<&[u64]>, hold_ms: u64) -> Cmd {
        Cmd {
            picks: Some(picks.to_vec()),
            aids: aids.map(<[u64]>::to_vec),
            ..cmd(CmdOp::Answer, rid, None, Some(hold_ms))
        }
    }

    #[tokio::test]
    async fn questions_are_answered_with_a_hold_and_a_refusal_costs_no_transcript() {
        let dir = std::env::temp_dir().join(format!("al-answer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let audit = dir.join("audit.jsonl");
        let trace = Trace::new(dir.join("trace"), audit.clone());
        let registry = Arc::new(Registry::new(trace.clone()));
        let shared = Arc::new(CoreCtx::new(
            registry.clone(),
            Arc::new(Broker::new(registry)),
            trace,
            Arc::new(NoFocus),
            Arc::new(FakeScroll::default()),
        ));
        let sid = add_session(&shared);
        let (rid, wait) = shared.broker.open(two_questions(sid));
        let mut old = linked(&shared, 17).await;
        let Message::Attention(a) = old.next().await.msg else {
            panic!()
        };
        assert_eq!(
            (a.qs, a.acts),
            (None, vec![Action::Focus]),
            "Open on PC only"
        );
        let mut new = linked(&shared, 18).await;
        let Message::Attention(a) = new.next().await.msg else {
            panic!()
        };
        assert_eq!(a.qs.as_ref().map(Vec::len), Some(2));
        old.to_daemon
            .send(cmd_bytes(1, answer_of(Some(rid), &[1, 1], None, 1250)))
            .unwrap();
        assert_eq!(result_of(&mut old).await.err, Some(ResultErr::Unsupported));
        shared
            .transcripts
            .lock()
            .unwrap()
            .put(5, Some(sid), "Svelte".into());
        for (c, want) in [
            (answer_of(Some(rid), &[1, 1], None, 0), ResultErr::Denied),
            (answer_of(Some(rid), &[1, 1], None, 900), ResultErr::Denied),
            (answer_of(None, &[1, 1], None, 1250), ResultErr::Denied),
            (
                answer_of(Some(rid), &[1, 1], Some(&[0]), 1250),
                ResultErr::Denied,
            ),
            (answer_of(Some(rid), &[1], None, 1250), ResultErr::Denied),
            (answer_of(Some(rid), &[3, 1], None, 1250), ResultErr::Denied),
            (
                answer_of(Some(rid), &[1, 1], Some(&[5, 0]), 1250),
                ResultErr::Denied,
            ),
            (
                answer_of(Some(rid), &[0, 1], Some(&[9, 0]), 1250),
                ResultErr::Stale,
            ),
            (
                answer_of(Some(rid + 1), &[1, 1], None, 1250),
                ResultErr::Stale,
            ),
            (
                Cmd {
                    sid: Some(sid + 1),
                    ..answer_of(Some(rid), &[1, 1], None, 1250)
                },
                ResultErr::Stale,
            ),
        ] {
            new.to_daemon.send(cmd_bytes(2, c.clone())).unwrap();
            let r = result_of(&mut new).await;
            assert_eq!((r.ok, r.err), (false, Some(want)), "{c:?}");
            assert_eq!(
                shared.transcripts.lock().unwrap().peek(5, sid),
                Some("Svelte"),
                "nothing used up by {c:?}"
            );
        }
        assert_eq!(shared.broker.pending().len(), 1, "still open");
        new.to_daemon
            .send(cmd_bytes(
                3,
                answer_of(Some(rid), &[0, 0b101], Some(&[5, 0]), 1250),
            ))
            .unwrap();
        assert!(result_of(&mut new).await.ok);
        assert_eq!(
            shared.transcripts.lock().unwrap().peek(5, sid),
            None,
            "used up"
        );
        let out = wait.await.unwrap();
        assert_eq!(
            serde_json::to_value(&out).unwrap(),
            json!({"decision": "allow", "answers": {"Which framework?": "Svelte", "Which parts?": "Router, Tests"}})
        );
        let Message::Clear(c) = new.next().await.msg else {
            panic!()
        };
        assert_eq!((c.rid, c.why), (rid, ClearWhy::AnsweredDev));
        new.to_daemon
            .send(cmd_bytes(4, answer_of(Some(rid), &[1, 1], None, 1250)))
            .unwrap();
        assert_eq!(result_of(&mut new).await.err, Some(ResultErr::Stale));
        // the audit log has the commands (indices, recording ids), never a label or the words
        let log = std::fs::read_to_string(&audit).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let lines: Vec<Value> = log
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .filter(|v: &Value| v["kind"] == "approval")
            .collect();
        assert_eq!(lines.len(), 13);
        assert!(
            lines
                .iter()
                .any(|l| l["msg"]["cmd"]["picks"] == json!([0, 5])
                    && l["msg"]["result"]["ok"] == true)
        );
        for word in ["Svelte", "Router", "React", "Which"] {
            assert!(!log.contains(word), "{word} in the audit log");
        }
    }

    #[test]
    fn chunks_cut_on_character_boundaries() {
        let t = "aé€😀".repeat(3);
        for max in [4usize, 5, 7, 100] {
            let cs = chunks(&t, 0, max);
            assert_eq!(cs.iter().map(|(_, c)| *c).collect::<String>(), t);
            assert!(cs.iter().all(|(_, c)| c.len() <= max && !c.is_empty()));
        }
        assert_eq!(
            chunks("", 0, 8),
            vec![(0, "")],
            "an empty text still says its total"
        );
        assert_eq!(chunks("abc", 3, 8), vec![(3, "")]);
    }

    #[tokio::test]
    async fn a_linked_device_counts_until_its_link_ends() {
        let shared = shared();
        assert_eq!(shared.broker.devices(), 0);
        let d = linked(&shared, 11).await;
        assert_eq!(shared.broker.devices(), 1);
        drop(d);
        for _ in 0..50 {
            if shared.broker.devices() == 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(shared.broker.devices(), 0);
    }

    fn spawn_link(shared: &Arc<CoreCtx>) -> Dev {
        let (to_daemon, rx) = mpsc::unbounded_channel();
        let (tx, from_daemon) = mpsc::unbounded_channel();
        let shared = shared.clone();
        tokio::spawn(async move {
            let _ = run_link(shared, Box::new(ChanLink { rx, tx }), "ws").await;
        });
        Dev {
            to_daemon,
            from_daemon,
        }
    }

    fn fws(shared: &CoreCtx) -> Vec<String> {
        shared
            .devices
            .lock()
            .unwrap()
            .values()
            .map(|d| d["dev"]["fw"].as_str().unwrap().to_owned())
            .collect()
    }

    #[tokio::test]
    async fn second_hello_restarts_ids_and_updates_device() {
        let shared = shared();
        let mut d = spawn_link(&shared);
        for fw in ["1.0.0", "1.0.1"] {
            d.to_daemon.send(hello_bytes(fw)).unwrap();
            let w = d.next().await;
            assert!(matches!(w.msg, Message::Welcome(_)));
            assert_eq!(w.id, 1);
            let s = d.next().await;
            assert!(matches!(s.msg, Message::Snapshot(_)));
            assert_eq!(s.id, 2);
        }
        assert_eq!(fws(&shared), ["1.0.1"]);
    }

    #[tokio::test]
    async fn reconnect_on_new_link_replaces_device_entry() {
        let shared = shared();
        let mut a = spawn_link(&shared);
        a.to_daemon.send(hello_bytes("1.0.0")).unwrap();
        a.next().await;
        a.next().await;
        let mut b = spawn_link(&shared);
        b.to_daemon.send(hello_bytes("1.0.1")).unwrap();
        b.next().await;
        b.next().await;
        assert_eq!(fws(&shared), ["1.0.1"]);

        // The stale link ending must not remove the newer entry.
        drop(a);
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(fws(&shared), ["1.0.1"]);
        drop(b);
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(fws(&shared).is_empty());
    }

    fn add_remote_session(shared: &CoreCtx) -> u64 {
        use crate::registry::{SessionEvent, SessionPatch, Via};
        let via = Via::Remote {
            host: "WIN-BUILD01".into(),
            os: "win".into(),
            attach: None,
        };
        let mut p = SessionPatch::new(Agent::Copilot);
        p.state = Some(SessState::Work);
        let key = via.key("copilot:r");
        shared.registry.apply(SessionEvent::Update {
            key: key.clone(),
            via,
            patch: p,
            ctx: crate::registry::HostCtx::default(),
        });
        shared.registry.sid_of(&key).unwrap()
    }

    #[tokio::test]
    async fn host_name_only_reaches_devices_speaking_proto_0_2() {
        let shared = shared();
        let sid = add_remote_session(&shared);
        for (minor, want) in [(1, None), (2, Some("WIN-BUILD01"))] {
            let mut d = spawn_link(&shared);
            d.to_daemon.send(hello_with_minor("1.0.0", minor)).unwrap();
            d.next().await;
            let Message::Snapshot(s) = d.next().await.msg else {
                panic!("snapshot")
            };
            assert_eq!(
                (s.sessions[0].host, s.sessions[0].hn.as_deref()),
                (Some(1), want)
            );

            let mut upd = Session::delta(sid);
            upd.hn = Some("WIN-BUILD01".into());
            shared.registry.publish(Update::Upsert(upd));
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            let ping = Envelope {
                id: 99,
                re: None,
                msg: Message::Ping(Empty {}),
            };
            d.to_daemon.send(ping.to_bytes().unwrap()).unwrap();
            // A held delta goes out before the pong; one left empty is not sent at all.
            let mut m = d.next().await.msg;
            if let Message::SessionUpd(u) = m {
                assert_eq!(u.hn.as_deref(), want);
                m = d.next().await.msg;
            } else {
                assert_eq!(want, None);
            }
            assert!(matches!(m, Message::Pong(_)), "{m:?}");
        }
    }

    #[test]
    fn for_peer_strips_keys_the_device_cannot_take() {
        let (_tx, rx) = mpsc::unbounded_channel();
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut c = Conn {
            pending: VecDeque::new(),
            link: Box::new(ChanLink { rx, tx }),
            trace: Trace::null(),
            src: "t".into(),
            next_id: 1,
            privacy: Privacy::Preview,
            peer_minor: 2,
            dictate: false,
            deltas: DeltaQueue::default(),
            hidden: HashSet::new(),
            tidy: None,
            nested: None,
            nested_held: HashSet::new(),
            rids: HashSet::new(),
            linked: None,
            shows: crate::broker::Shows::OLD,
            text: crate::text::TextProfile::DEFAULT,
            modules: Modules::default(),
            served: Served::default(),
            hello: None,
            done_buzz: None,
        };
        let mut s = Session::delta(1);
        (s.snz, s.ntf, s.n, s.ok, s.sum) = (
            Some(5),
            Some(true),
            Some(2),
            Some(true),
            Some("bash · ls".into()),
        );
        let out = c.for_peer(s.clone());
        assert_eq!((out.snz, out.ntf, out.n, out.ok), (None, None, None, None));
        assert_eq!(out.sum.as_deref(), Some("bash · ls"));
        c.peer_minor = 3;
        let out = c.for_peer(s.clone());
        assert_eq!((out.snz, out.n, out.ok), (Some(5), Some(2), Some(true)));
        c.privacy = Privacy::Meta;
        assert_eq!(c.for_peer(s).sum, None);
    }

    fn test_conn(peer_minor: u64) -> Conn {
        let (_tx, rx) = mpsc::unbounded_channel();
        let (tx, _rx) = mpsc::unbounded_channel();
        Conn {
            pending: VecDeque::new(),
            link: Box::new(ChanLink { rx, tx }),
            trace: Trace::null(),
            src: "t".into(),
            next_id: 1,
            privacy: Privacy::Preview,
            peer_minor,
            dictate: false,
            deltas: DeltaQueue::default(),
            hidden: HashSet::new(),
            tidy: None,
            nested: None,
            nested_held: HashSet::new(),
            rids: HashSet::new(),
            linked: None,
            shows: crate::broker::Shows::OLD,
            text: crate::text::TextProfile::DEFAULT,
            modules: Modules::default(),
            served: Served::default(),
            hello: None,
            done_buzz: None,
        }
    }

    #[test]
    fn kb_cands_line_reaches_only_0_27() {
        let k = KbCands {
            kid: 1,
            seq: 2,
            cands: vec!["go".into()],
            typed: Some(0),
            err: None,
            line: Some("go".into()),
            tl: None,
            sel: None,
        };
        let mut old = k.clone();
        keys_for_peer(KEYS_EDIT_MINOR - 1, &mut old);
        assert_eq!(old.line, None);
        let mut new = k.clone();
        keys_for_peer(KEYS_EDIT_MINOR, &mut new);
        assert_eq!(new, k);
    }

    #[test]
    fn kb_cands_tl_and_sel_reach_only_0_32() {
        let k = KbCands {
            kid: 1,
            seq: 2,
            cands: vec!["go".into()],
            typed: None,
            err: None,
            line: Some("so go".into()),
            tl: Some(5),
            sel: Some(ByteSpan(3, 2)),
        };
        let mut old = k.clone();
        keys_for_peer(KEYS_SEL_MINOR - 1, &mut old);
        assert_eq!(
            (old.tl, old.sel, old.line.as_deref()),
            (None, None, Some("so go"))
        );
        let mut new = k.clone();
        keys_for_peer(KEYS_SEL_MINOR, &mut new);
        assert_eq!(new, k);
    }

    fn copilot_form(sid: u64) -> crate::broker::Request {
        let args = json!({"message": "Release", "requestedSchema": {"properties": {
            "env": {"type": "string", "title": "Env", "enum": ["dev", "prod"]},
            "note": {"type": "string", "title": "Note"}}}});
        crate::broker::request_of(
            sid,
            "copilot:s".into(),
            "copilot",
            "preToolUse",
            &json!({"toolName": "ask_user", "toolArgs": args}),
            std::time::Duration::from_secs(30),
        )
        .unwrap()
    }

    /// Proto 0.32: a form with a typed question reaches only a device that can show it; `tx`
    /// and `result.qi` are read and written only at 0.32; `kb_sel` and `kb_text` need 0.32 and keys.
    #[tokio::test]
    async fn typed_questions_reach_only_0_32_and_refusals_name_the_question() {
        let shared = shared();
        let sid = add_session(&shared);
        let mut old = linked(&shared, 31).await;
        let mut new = spawn_link(&shared);
        let mut hello = Envelope::from_bytes(&hello_with_minor("1.0.0", 32)).unwrap();
        if let Message::Hello(h) = &mut hello.msg {
            h.caps.ql = Some([6, 6]);
        }
        new.to_daemon.send(hello.to_bytes().unwrap()).unwrap();
        new.next().await; // welcome
        new.next().await; // snapshot
        let (rid, wait) = shared.broker.open(copilot_form(sid));
        let Message::Attention(a) = new.next().await.msg else {
            panic!()
        };
        let qs = a.qs.unwrap();
        assert_eq!((qs[0].ot, qs[1].qk), (Some(true), Some(QKind::Text)));
        // the old device was told nothing: its next message answers its own command
        for op in [CmdOp::KbSel, CmdOp::KbText] {
            old.to_daemon
                .send(cmd_bytes(1, cmd(op, None, Some(Arg::Uint(0)), None)))
                .unwrap();
            assert_eq!(result_of(&mut old).await.err, Some(ResultErr::Unsupported));
        }
        let answer = |tx| Cmd {
            sid: Some(sid),
            tx: Some(tx),
            ..answer_of(Some(rid), &[1, 0], None, 1250)
        };
        // below 0.32, tx is not read: the text question is unanswered, and no qi is sent
        old.to_daemon.send(cmd_bytes(2, answer(0b10))).unwrap();
        let r = result_of(&mut old).await;
        assert_eq!((r.err, r.qi), (Some(ResultErr::Denied), None));
        new.to_daemon.send(cmd_bytes(2, answer(0b10))).unwrap();
        let r = result_of(&mut new).await;
        assert_eq!(
            (r.err, r.qi),
            (Some(ResultErr::Denied), Some(1)),
            "no draft yet"
        );
        shared.broker.set_draft(rid, 1, "after lunch".into());
        new.to_daemon.send(cmd_bytes(3, answer(0b10))).unwrap();
        assert!(result_of(&mut new).await.ok);
        assert_eq!(
            serde_json::to_value(wait.await.unwrap()).unwrap()["answers"],
            json!({"Env": "dev", "Note": "after lunch"})
        );
    }

    /// Proto 0.32 §2.3: an answer keyboard opens on the question's stored draft, and the device is
    /// sent it (`kb_cands` seq 0 with `line` and `tl`), whether or not it reuses its kid.
    #[tokio::test]
    async fn an_answer_keyboard_is_shown_the_draft_it_starts_from() {
        let term = Arc::new(FakeTerm::default());
        let shared = shared_typing(Arc::clone(&term));
        let sid = add_session(&shared);
        let (rid, _wait) = shared.broker.open(copilot_form(sid));
        shared.broker.set_draft(rid, 1, "after lunch".into());
        let keys = agentlink_keys::Layout::stopwatch_qwerty().to_packed();
        let (_tx, rx) = mpsc::unbounded_channel();
        let (otx, mut out) = mpsc::unbounded_channel();
        let mut c = Conn {
            link: Box::new(ChanLink { rx, tx: otx }),
            ..test_conn(QUESTIONS_MINOR)
        };
        let (vtx, _vrx) = mpsc::unbounded_channel();
        let mut vs = VoiceState {
            recs: HashMap::new(),
            done: vtx,
            keys: crate::keys::KeysLink::default(),
        };
        let (mut sc, mut inflight) = (ScrollState::default(), None);
        for kid in [5, 5, 6] {
            let start = Envelope::new(
                1,
                Message::KbStart(KbStart {
                    kid,
                    sid,
                    keys: keys.clone(),
                    rid: Some(rid),
                    qi: Some(1),
                }),
            );
            handle(&shared, &mut c, start, &mut sc, &mut inflight, &mut vs)
                .await
                .unwrap();
            let mut shown = vec![];
            while let Ok(b) = out.try_recv() {
                if let Message::KbCands(k) = Envelope::from_bytes(&b).unwrap().msg {
                    shown.push(k);
                }
            }
            let [k] = shown.as_slice() else {
                panic!("one kb_cands for kid {kid}, got {shown:?}")
            };
            assert_eq!(
                (k.kid, k.seq, k.err, k.line.as_deref(), k.tl),
                (kid, 0, None, Some("after lunch"), Some(11))
            );
            // the device closes it keeping the draft, then opens it again
            let end = Envelope::new(
                2,
                Message::Cmd(type_cmd_of(CmdOp::KbEnd, sid, Some(0), None)),
            );
            handle(&shared, &mut c, end, &mut sc, &mut inflight, &mut vs)
                .await
                .unwrap();
            while out.try_recv().is_ok() {}
        }
        assert!(
            term.sent.lock().unwrap().is_empty(),
            "an answer types nothing"
        );
    }

    /// The bench's form (a text, an integer and an enum question): each typed answer drafted on an
    /// answer keyboard closed with Done, then one `cmd answer` with the enum's pick and `tx`.
    #[tokio::test]
    async fn a_form_answered_with_two_keyboard_drafts_and_a_pick_releases_the_hook() {
        let term = Arc::new(FakeTerm::default());
        let shared = shared_typing(Arc::clone(&term));
        let sid = add_session(&shared);
        let args = json!({"message": "Release", "requestedSchema": {"properties": {
            "note": {"type": "string", "title": "Note"},
            "count": {"type": "integer", "title": "Count"},
            "env": {"type": "string", "title": "Env", "enum": ["dev", "prod"]}}}});
        let req = crate::broker::request_of(
            sid,
            "claude:s".into(),
            "copilot",
            "preToolUse",
            &json!({"toolName": "ask_user", "toolArgs": args}),
            std::time::Duration::from_secs(30),
        )
        .unwrap();
        let (rid, wait) = shared.broker.open(req);
        let att = shared.broker.pending().pop().unwrap();
        let qs = att.qs.unwrap();
        let kinds: Vec<_> = qs.iter().map(|q| q.qk).collect();
        assert_eq!(kinds, [Some(QKind::Text), Some(QKind::Number), None]);
        let (_tx, rx) = mpsc::unbounded_channel();
        let (otx, mut out) = mpsc::unbounded_channel();
        let mut c = Conn {
            link: Box::new(ChanLink { rx, tx: otx }),
            ..test_conn(QUESTIONS_MINOR)
        };
        let (vtx, _vrx) = mpsc::unbounded_channel();
        let mut vs = VoiceState {
            recs: HashMap::new(),
            done: vtx,
            keys: crate::keys::KeysLink::default(),
        };
        let (mut sc, mut inflight) = (ScrollState::default(), None);
        let keys = agentlink_keys::Layout::stopwatch_qwerty().to_packed();
        for (qi, kid, text) in [(0u64, 5u64, "ship it"), (1, 6, "42")] {
            // the keyboard starts from the draft so far: seed it as a default would be
            shared.broker.set_draft(rid, qi, text.into());
            let start = Message::KbStart(KbStart {
                kid,
                sid,
                keys: keys.clone(),
                rid: Some(rid),
                qi: Some(qi),
            });
            handle(
                &shared,
                &mut c,
                Envelope::new(1, start),
                &mut sc,
                &mut inflight,
                &mut vs,
            )
            .await
            .unwrap();
            shared.broker.set_draft(rid, qi, String::new());
            let done = type_cmd_of(CmdOp::KbSend, sid, None, None);
            handle(
                &shared,
                &mut c,
                Envelope::new(2, Message::Cmd(done)),
                &mut sc,
                &mut inflight,
                &mut vs,
            )
            .await
            .unwrap();
            let mut ok = false;
            while let Ok(b) = out.try_recv() {
                if let Message::Result(r) = Envelope::from_bytes(&b).unwrap().msg {
                    ok = r.ok;
                }
            }
            assert!(ok, "Done on q{qi}");
            assert_eq!(shared.broker.draft_of(rid, qi, sid).unwrap(), text);
        }
        let answer = Cmd {
            sid: Some(sid),
            tx: Some(0b011),
            ..answer_of(Some(rid), &[0, 0, 0b10], None, 1300)
        };
        let answer = Cmd {
            aids: None,
            ..answer
        };
        handle(
            &shared,
            &mut c,
            Envelope::new(3, Message::Cmd(answer)),
            &mut sc,
            &mut inflight,
            &mut vs,
        )
        .await
        .unwrap();
        let r = loop {
            if let Message::Result(r) = Envelope::from_bytes(&out.try_recv().unwrap()).unwrap().msg
            {
                break r;
            }
        };
        assert!(r.ok, "{r:?}");
        assert_eq!(
            serde_json::to_value(wait.await.unwrap()).unwrap()["answers"],
            json!({"Note": "ship it", "Count": 42, "Env": "prod"})
        );
    }

    /// Issue 20261207-82c5: a keyboard that opens gets its tiles (0.28 only), a tile goes into the
    /// line with the new state before the result, and Enter waits for `kb_send`.
    #[tokio::test]
    async fn tiles_reach_only_0_28_and_a_tile_fills_the_line() {
        let term = Arc::new(FakeTerm::default());
        let shared = shared_typing(Arc::clone(&term));
        let sid = add_session(&shared);
        let keys = agentlink_keys::Layout::stopwatch_qwerty().to_packed();
        let start = |kid| {
            Envelope::new(
                1,
                Message::KbStart(KbStart {
                    kid,
                    sid,
                    keys: keys.clone(),
                    rid: None,
                    qi: None,
                }),
            )
        };
        for minor in [KEYS_REPLIES_MINOR, KEYS_REPLIES_MINOR - 1] {
            let (_tx, rx) = mpsc::unbounded_channel();
            let (otx, mut out) = mpsc::unbounded_channel();
            let mut c = Conn {
                link: Box::new(ChanLink { rx, tx: otx }),
                ..test_conn(minor)
            };
            let (vtx, _vrx) = mpsc::unbounded_channel();
            let mut vs = VoiceState {
                recs: HashMap::new(),
                done: vtx,
                keys: crate::keys::KeysLink::default(),
            };
            let (mut sc, mut inflight) = (ScrollState::default(), None);
            handle(&shared, &mut c, start(5), &mut sc, &mut inflight, &mut vs)
                .await
                .unwrap();
            // a layer swap (the same kid) sends no second list
            handle(&shared, &mut c, start(5), &mut sc, &mut inflight, &mut vs)
                .await
                .unwrap();
            let mut got = vec![];
            while let Ok(b) = out.try_recv() {
                got.push(Envelope::from_bytes(&b).unwrap().msg);
            }
            if minor < KEYS_REPLIES_MINOR {
                assert!(got.is_empty(), "a 0.27 device cannot decode kb_replies");
                continue;
            }
            let [Message::KbReplies(r)] = got.as_slice() else {
                panic!("one kb_replies, got {got:?}")
            };
            assert_eq!(r.kid, 5);
            assert!(!r.tiles.is_empty() && r.tiles.len() <= crate::tiles::MAX_TILES);
            let want = r.tiles[0].text.clone();
            let cmd = type_cmd_of(CmdOp::KbReply, sid, Some(0), None);
            handle(
                &shared,
                &mut c,
                Envelope::new(9, Message::Cmd(cmd)),
                &mut sc,
                &mut inflight,
                &mut vs,
            )
            .await
            .unwrap();
            let shown = Envelope::from_bytes(&out.try_recv().unwrap()).unwrap();
            let Message::KbCands(k) = shown.msg else {
                panic!("the line first")
            };
            assert_eq!(k.line.as_deref(), Some(want.as_str()));
            let res = Envelope::from_bytes(&out.try_recv().unwrap()).unwrap();
            assert!(matches!(res.msg, Message::Result(r) if r.ok));
            assert_eq!(*term.sent.lock().unwrap(), vec![want], "no Enter");
        }
    }

    /// Issue 20261206-e51c: strokes of one keyboard that already arrived are taken together, the
    /// first other message waits for the main loop, and a device below 0.27 gets one by one.
    #[tokio::test]
    async fn queued_strokes_are_batched_only_for_0_27() {
        let stroke = |kid: u64, seq: u64| KbStroke {
            kid,
            seq,
            pts: vec![1, 0, 2, 0, 0, 0],
        };
        let frame = |id: u64, msg: Message| Envelope::new(id, msg).to_bytes().unwrap();
        for (minor, want) in [
            (KEYS_EDIT_MINOR, vec![1, 2, 3]),
            (KEYS_EDIT_MINOR - 1, vec![1]),
        ] {
            let (tx, rx) = mpsc::unbounded_channel();
            let (otx, _orx) = mpsc::unbounded_channel();
            let mut c = Conn {
                link: Box::new(ChanLink { rx, tx: otx }),
                ..test_conn(minor)
            };
            tx.send(frame(2, Message::KbStroke(stroke(5, 2)))).unwrap();
            tx.send(frame(3, Message::KbStroke(stroke(5, 3)))).unwrap();
            tx.send(frame(4, Message::Ping(Empty {}))).unwrap();
            tx.send(frame(5, Message::KbStroke(stroke(5, 4)))).unwrap();
            let batch = keys_batch(&mut c, stroke(5, 1)).unwrap();
            assert_eq!(batch.iter().map(|k| k.seq).collect::<Vec<_>>(), want);
            if minor >= KEYS_EDIT_MINOR {
                let next = c.recv().await.unwrap().unwrap();
                assert!(matches!(next.msg, Message::Ping(_)), "kept in order");
                let next = c.recv().await.unwrap().unwrap();
                assert!(matches!(next.msg, Message::KbStroke(k) if k.seq == 4));
            }
        }
        // a stroke of another keyboard ends the batch too, and the link's end is kept
        let (tx, rx) = mpsc::unbounded_channel();
        let (otx, _orx) = mpsc::unbounded_channel();
        let mut c = Conn {
            link: Box::new(ChanLink { rx, tx: otx }),
            ..test_conn(KEYS_EDIT_MINOR)
        };
        tx.send(frame(2, Message::KbStroke(stroke(6, 2)))).unwrap();
        drop(tx);
        assert_eq!(keys_batch(&mut c, stroke(5, 1)).unwrap().len(), 1);
        assert!(c.recv().await.unwrap().is_some());
        assert!(keys_batch(&mut c, stroke(5, 3)).unwrap().len() == 1);
        assert!(c.recv().await.unwrap().is_none(), "the end is not lost");
    }

    #[tokio::test]
    async fn notify_setting_goes_only_to_0_25_and_only_when_it_changes() {
        let sent = |minor: u64, modes: &[DoneBuzz]| {
            let modes = modes.to_vec();
            async move {
                let (_tx, rx) = mpsc::unbounded_channel();
                let (tx, mut out) = mpsc::unbounded_channel();
                let mut c = Conn {
                    link: Box::new(ChanLink { rx, tx }),
                    ..test_conn(minor)
                };
                c.done_buzz = (minor >= NOTIFY_MINOR).then_some(DoneBuzz::All); // as the welcome gave it
                for m in modes {
                    c.send_notify(m).await.unwrap();
                }
                drop(c);
                let mut got = vec![];
                while let Some(b) = out.recv().await {
                    let Message::Cfg(cfg) = Envelope::from_bytes(&b).unwrap().msg else {
                        panic!("not a cfg")
                    };
                    assert_eq!(cfg.privacy, None, "a partial update: only done_buzz");
                    got.push(cfg.done_buzz.unwrap());
                }
                got
            }
        };
        let flip = [
            DoneBuzz::All,
            DoneBuzz::Armed,
            DoneBuzz::Armed,
            DoneBuzz::All,
        ];
        assert_eq!(sent(25, &flip).await, [DoneBuzz::Armed, DoneBuzz::All]);
        assert!(
            sent(24, &flip).await.is_empty(),
            "an older watch cannot decode cfg.5"
        );
        let w = welcome(&host_info(), None, None, None, None, None);
        assert_eq!(w.cfg.done_buzz, None);
    }

    #[test]
    fn hush_only_for_a_finished_session_in_front_of_the_user_and_only_to_0_12() {
        use crate::presence::Here;
        let fin = |st, ntf| {
            let mut s = Session::delta(1);
            s.st = Some(st);
            s.ntf = ntf;
            s
        };
        for st in [SessState::Done, SessState::Error] {
            assert_eq!(hush_finished(&fin(st, None), Here::Focused), Some(true));
            assert_eq!(hush_finished(&fin(st, None), Here::AtKeyboard), None);
            assert_eq!(hush_finished(&fin(st, None), Here::Away), None);
            // armed with Notify: the user asked to be told
            assert_eq!(hush_finished(&fin(st, Some(false)), Here::Focused), None);
        }
        for st in [SessState::Work, SessState::Input, SessState::Idle] {
            assert_eq!(hush_finished(&fin(st, None), Here::Focused), None, "{st:?}");
        }
        // an older device gets neither key
        let mut s = fin(SessState::Done, None);
        s.hush = Some(true);
        let mut c = test_conn(11);
        assert_eq!(c.for_peer(s.clone()).hush, None);
        c.peer_minor = 12;
        assert_eq!(c.for_peer(s).hush, Some(true));
    }

    #[test]
    fn a_pi_session_reaches_an_older_device_as_other() {
        let mut s = Session::delta(1);
        s.ag = Some(Agent::Pi);
        let mut c = test_conn(PI_MINOR - 1);
        assert_eq!(c.for_peer(s.clone()).ag, Some(Agent::Other));
        c.peer_minor = PI_MINOR;
        assert_eq!(c.for_peer(s).ag, Some(Agent::Pi));
    }

    /// A shell whose job ran (and ended, when `exit` is given) in a `CoreCtx` with a fake terminal.
    fn job_shared(term: Arc<FakeTerm>, exit: Option<u64>) -> (Arc<CoreCtx>, u64) {
        use crate::jobs::{Config, Jobs};
        let trace = Trace::null();
        let registry = Arc::new(Registry::new(trace.clone()));
        let mut s = CoreCtx::new(
            registry.clone(),
            Arc::new(Broker::new(registry)),
            trace,
            Arc::new(NoFocus),
            Arc::new(FakeScroll::default()),
        );
        s.term = term;
        s.jobs = Arc::new(Jobs::new(
            s.registry.clone(),
            Config {
                min: std::time::Duration::ZERO,
                ..Default::default()
            },
        ));
        let now = std::time::Instant::now();
        s.jobs.start(
            now,
            1000,
            4321,
            "cargo test -- --nocapture",
            Default::default(),
        );
        s.jobs.tick(now);
        if let Some(code) = exit {
            s.jobs.end(now, 4321, code);
        }
        let sid = s.registry.sid_of("shell:4321").unwrap();
        (Arc::new(s), sid)
    }

    #[tokio::test]
    async fn rerun_types_a_finished_jobs_line_and_refuses_the_rest() {
        let term = Arc::new(FakeTerm::default());
        let (shared, sid) = job_shared(term.clone(), Some(1));
        let rerun = |sid, hold| type_cmd_of(CmdOp::Rerun, sid, None, hold);
        let r = handle_cmd(&shared, &rerun(sid, Some(300))).await;
        assert_eq!(
            (r.ok, r.err),
            (false, Some(ResultErr::Denied)),
            "needs a hold"
        );
        let r = handle_cmd(&shared, &rerun(999, Some(1250))).await;
        assert_eq!(r.err, Some(ResultErr::Stale));
        assert!(term.sent.lock().unwrap().is_empty());
        let agent = add_session(&shared);
        let r = handle_cmd(&shared, &rerun(agent, Some(1250))).await;
        assert_eq!(r.err, Some(ResultErr::Denied), "not a job");

        let r = handle_cmd(&shared, &rerun(sid, Some(1250))).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(
            *term.sent.lock().unwrap(),
            vec!["cargo test -- --nocapture", "\\r"]
        );

        // the shell is running something again: refused
        shared
            .jobs
            .start(std::time::Instant::now(), 1, 4321, "ls", Default::default());
        let r = handle_cmd(&shared, &rerun(sid, Some(1250))).await;
        assert_eq!(r.err, Some(ResultErr::Denied));
        assert_eq!(term.sent.lock().unwrap().len(), 2);

        // a job still running (no finished one) is not a finished job
        let (running, sid) = job_shared(Arc::new(FakeTerm::default()), None);
        let r = handle_cmd(&running, &rerun(sid, Some(1250))).await;
        assert_eq!(r.err, Some(ResultErr::Stale));
        // no quick replies or transcripts for a job
        let r = handle_cmd(&running, &type_cmd_of(CmdOp::Type, sid, Some(0), None)).await;
        assert_eq!(r.err, Some(ResultErr::Denied));
    }

    #[tokio::test]
    async fn stop_needs_a_hold_and_a_running_foreground_job() {
        let term = Arc::new(FakeTerm::default());
        let (shared, sid) = job_shared(term.clone(), None);
        let stop = |sid, hold| type_cmd_of(CmdOp::Cancel, sid, None, hold);
        let r = handle_cmd(&shared, &stop(sid, Some(300))).await;
        assert_eq!(r.err, Some(ResultErr::Denied));
        // shell pid 4321 is not a process of this machine's tty: nothing to interrupt
        let r = handle_cmd(&shared, &stop(sid, Some(1250))).await;
        assert!(!r.ok);
        assert!(
            term.sent.lock().unwrap().is_empty(),
            "a job is stopped with SIGINT, never Esc"
        );
    }

    #[tokio::test]
    async fn ack_removes_a_finished_job_but_only_marks_a_running_one() {
        let (shared, sid) = job_shared(Arc::new(FakeTerm::default()), None);
        let ack = type_cmd_of(CmdOp::Ack, sid, None, None);
        assert!(handle_cmd(&shared, &ack).await.ok);
        assert_eq!(
            shared.registry.snapshot()[0].seen,
            Some(true),
            "still there"
        );
        shared.jobs.end(std::time::Instant::now(), 4321, 0);
        assert!(handle_cmd(&shared, &ack).await.ok);
        assert!(shared.registry.snapshot().is_empty());
        assert_eq!(handle_cmd(&shared, &ack).await.err, Some(ResultErr::Stale));
    }

    #[tokio::test]
    async fn jobs_reach_only_devices_speaking_proto_0_9() {
        let (shared, sid) = job_shared(Arc::new(FakeTerm::default()), None);
        let agent = add_session(&shared);
        for (minor, sees) in [(8, false), (9, true)] {
            let mut d = spawn_link(&shared);
            d.to_daemon.send(hello_with_minor("1.0.0", minor)).unwrap();
            d.next().await;
            let Message::Snapshot(s) = d.next().await.msg else {
                panic!("snapshot")
            };
            let sids: Vec<u64> = s.sessions.iter().map(|s| s.sid).collect();
            assert_eq!(sids.contains(&sid), sees, "minor {minor}");
            assert!(sids.contains(&agent));
            let job = s.sessions.iter().find(|s| s.sid == sid);
            assert_eq!(job.map(|s| s.eta), sees.then_some(Some(0)));

            // a delta, the finish with its exit status, and the card's removal
            shared.jobs.end(std::time::Instant::now(), 4321, 2);
            shared.registry.publish(Update::Gone(sid));
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
            let ping = Envelope {
                id: 99,
                re: None,
                msg: Message::Ping(Empty {}),
            };
            d.to_daemon.send(ping.to_bytes().unwrap()).unwrap();
            let mut seen = Vec::new();
            loop {
                match d.next().await.msg {
                    Message::Pong(_) => break,
                    m => seen.push(m),
                }
            }
            if sees {
                assert!(
                    matches!(&seen[0], Message::SessionUpd(u) if u.exit == Some(2)),
                    "{seen:?}"
                );
                assert!(matches!(seen.last(), Some(Message::Gone(g)) if g.sid == sid));
            } else {
                assert!(seen.is_empty(), "nothing for an old device: {seen:?}");
            }
            // the next round starts from a fresh job
            if minor == 8 {
                let now = std::time::Instant::now();
                shared
                    .jobs
                    .start(now, 1000, 4321, "cargo test", Default::default());
                shared.jobs.tick(now);
            }
        }
    }

    #[test]
    fn job_estimate_and_exit_are_stripped_for_old_devices() {
        let (_tx, rx) = mpsc::unbounded_channel();
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut c = Conn {
            pending: VecDeque::new(),
            link: Box::new(ChanLink { rx, tx }),
            trace: Trace::null(),
            src: "t".into(),
            next_id: 1,
            privacy: Privacy::Preview,
            peer_minor: 8,
            dictate: false,
            deltas: DeltaQueue::default(),
            hidden: HashSet::new(),
            tidy: None,
            nested: None,
            nested_held: HashSet::new(),
            rids: HashSet::new(),
            linked: None,
            shows: crate::broker::Shows::OLD,
            text: crate::text::TextProfile::DEFAULT,
            modules: Modules::default(),
            served: Served::default(),
            hello: None,
            done_buzz: None,
        };
        let mut s = Session::delta(1);
        (s.eta, s.exit) = (Some(60), Some(1));
        let out = c.for_peer(s.clone());
        assert_eq!((out.eta, out.exit), (None, None));
        c.peer_minor = 9;
        let out = c.for_peer(s);
        assert_eq!((out.eta, out.exit), (Some(60), Some(1)));
    }

    #[test]
    fn gauge_fields_need_proto_0_10_and_the_pull_request_needs_privacy() {
        let (_tx, rx) = mpsc::unbounded_channel();
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut c = Conn {
            pending: VecDeque::new(),
            link: Box::new(ChanLink { rx, tx }),
            trace: Trace::null(),
            src: "t".into(),
            next_id: 1,
            privacy: Privacy::Preview,
            peer_minor: 9,
            dictate: false,
            deltas: DeltaQueue::default(),
            hidden: HashSet::new(),
            tidy: None,
            nested: None,
            nested_held: HashSet::new(),
            rids: HashSet::new(),
            linked: None,
            shows: crate::broker::Shows::OLD,
            text: crate::text::TextProfile::DEFAULT,
            modules: Modules::default(),
            served: Served::default(),
            hello: None,
            done_buzz: None,
        };
        let mut s = Session::delta(1);
        (s.ctx, s.mdl, s.pm, s.pr, s.prs) = (
            Some(72),
            Some("Opus".into()),
            Some(PermMode::Plan),
            Some(12),
            Some(PrState::Approved),
        );
        let out = c.for_peer(s.clone());
        assert_eq!(out, Session::delta(1), "an 0.9 device gets none of them");
        c.peer_minor = 10;
        assert_eq!(c.for_peer(s.clone()), s);
        c.privacy = Privacy::Meta;
        let out = c.for_peer(s);
        assert_eq!(
            (out.ctx, out.pm, out.pr, out.prs),
            (Some(72), Some(PermMode::Plan), None, None)
        );
    }

    #[test]
    fn done_summary_needs_proto_0_14_and_survives_privacy_meta() {
        let (_tx, rx) = mpsc::unbounded_channel();
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut c = Conn {
            pending: VecDeque::new(),
            link: Box::new(ChanLink { rx, tx }),
            trace: Trace::null(),
            src: "t".into(),
            next_id: 1,
            privacy: Privacy::Preview,
            peer_minor: 13,
            dictate: false,
            deltas: DeltaQueue::default(),
            hidden: HashSet::new(),
            tidy: None,
            nested: None,
            nested_held: HashSet::new(),
            rids: HashSet::new(),
            linked: None,
            shows: crate::broker::Shows::OLD,
            text: crate::text::TextProfile::DEFAULT,
            modules: Modules::default(),
            served: Served::default(),
            hello: None,
            done_buzz: None,
        };
        let mut s = Session::delta(1);
        (s.fc, s.la, s.lr, s.tp, s.dur) = (Some(3), Some(120), Some(14), Some(false), Some(252));
        assert_eq!(
            c.for_peer(s.clone()),
            Session::delta(1),
            "an 0.13 device gets none of it"
        );
        c.peer_minor = 14;
        assert_eq!(c.for_peer(s.clone()), s);
        // counts and seconds are metadata: the text-withholding mode keeps them
        c.privacy = Privacy::Meta;
        assert_eq!(c.for_peer(s.clone()), s);
    }

    #[tokio::test]
    async fn usage_reaches_only_devices_speaking_proto_0_10() {
        use crate::usage::{Rates, Window};
        let shared = shared();
        let now = now_unix();
        let w = |pct| Window {
            pct,
            resets_at: now + 3600,
        };
        // a reading from before the device connected is handed over after the snapshot
        shared.registry.record_usage(Rates {
            five_hour: Some(w(42.0)),
            seven_day: None,
        });
        for (minor, sees) in [(9, false), (10, true)] {
            let mut d = spawn_link(&shared);
            d.to_daemon.send(hello_with_minor("1.0.0", minor)).unwrap();
            d.next().await; // welcome
            d.next().await; // snapshot
            shared.registry.record_usage(Rates {
                five_hour: Some(w(43.0 + minor as f64)),
                seven_day: None,
            });
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
            let ping = Envelope {
                id: 99,
                re: None,
                msg: Message::Ping(Empty {}),
            };
            d.to_daemon.send(ping.to_bytes().unwrap()).unwrap();
            let mut seen = Vec::new();
            loop {
                match d.next().await.msg {
                    Message::Pong(_) => break,
                    Message::Usage(u) => seen.push(u.h5),
                    m => panic!("unexpected {m:?}"),
                }
            }
            if sees {
                assert_eq!(seen.len(), 2, "{seen:?}");
                assert_eq!(seen[1], Some(53));
            } else {
                assert!(seen.is_empty(), "nothing for an old device: {seen:?}");
            }
        }
    }

    #[tokio::test]
    async fn ack_snooze_and_notify_commands_edit_the_session() {
        let shared = shared();
        let sid = add_remote_session(&shared);
        let mut d = spawn_link(&shared);
        d.to_daemon.send(hello_with_minor("1.0.0", 3)).unwrap();
        d.next().await; // welcome
        d.next().await; // snapshot
        let mut id = 1;
        for (op, arg) in [
            (CmdOp::Snooze, Some(Arg::Uint(0))),
            (CmdOp::NotifyDone, None),
            (CmdOp::NotifyDone, Some(Arg::Uint(0))),
            (CmdOp::Ack, None),
        ] {
            let c = Cmd {
                sid: Some(sid),
                ..cmd(op, None, arg, None)
            };
            d.to_daemon.send(cmd_bytes(id, c)).unwrap();
            id += 1;
            let mut ok = false;
            let mut upd = None;
            for _ in 0..2 {
                match d.next().await.msg {
                    Message::Result(r) => ok = r.ok,
                    Message::SessionUpd(u) => upd = Some(u),
                    m => panic!("{m:?}"),
                }
            }
            assert!(ok);
            let u = upd.unwrap();
            match op {
                CmdOp::Snooze => assert_eq!(u.snz, Some(0)),
                CmdOp::NotifyDone => assert_eq!(u.ntf, Some(id == 3)),
                _ => assert_eq!(u.seen, Some(true)),
            }
        }
        let c = Cmd {
            sid: Some(99),
            ..cmd(CmdOp::Ack, None, None, None)
        };
        d.to_daemon.send(cmd_bytes(id, c)).unwrap();
        assert_eq!(result_of(&mut d).await.err, Some(ResultErr::Stale));
    }

    /// A burst of hook events from 4 sessions: each step's start and result reach the device as
    /// one delta, every step and state change still arrives in order, a `clear` is not
    /// overtaken by the deltas published before it, and the device ends up with the registry's
    /// state.
    #[tokio::test]
    async fn a_burst_of_deltas_is_coalesced_without_losing_steps_or_order() {
        use crate::registry::{SessionEvent, SessionPatch, Step, Via};
        const STEPS: u64 = 8;
        let shared = shared();
        let mut d = spawn_link(&shared);
        d.to_daemon.send(hello_with_minor("1.0.0", 3)).unwrap();
        d.next().await; // welcome
        d.next().await; // snapshot
        let (_, mut published) = shared.registry.subscribe();
        let apply = |key: &str, f: &dyn Fn(&mut SessionPatch)| {
            let mut p = SessionPatch::new(Agent::Copilot);
            f(&mut p);
            shared.registry.apply(SessionEvent::Update {
                key: key.into(),
                via: Via::Local,
                patch: p,
                ctx: crate::registry::HostCtx::default(),
            });
        };
        let keys: Vec<String> = (0..4).map(|i| format!("copilot:s{i}")).collect();
        for k in &keys {
            apply(k, &|p| p.state = Some(SessState::Start));
            apply(k, &|p| {
                (p.state, p.step) = (Some(SessState::Work), Step::Reset)
            });
        }
        for n in 1..=STEPS {
            for k in &keys {
                apply(k, &|p| {
                    (p.state, p.step) = (Some(SessState::Work), Step::Start);
                    (p.tool, p.summary) = (Some("bash".into()), Some(format!("bash · step {n}")));
                });
                apply(k, &|p| {
                    (p.state, p.step) = (Some(SessState::Work), Step::Result(true))
                });
            }
            if n == 4 {
                shared.registry.publish(Update::Clear(Clear {
                    rid: 7,
                    why: ClearWhy::Cancelled,
                }));
            }
        }
        for k in &keys {
            apply(k, &|p| p.state = Some(SessState::Done));
        }
        let mut before = 0;
        while let Ok(u) = published.try_recv() {
            before += matches!(u, Update::Upsert(_)) as usize;
        }

        let sids: Vec<u64> = keys
            .iter()
            .map(|k| shared.registry.sid_of(k).unwrap())
            .collect();
        let mut model: BTreeMap<u64, Session> = BTreeMap::new();
        let mut steps: BTreeMap<u64, Vec<(u64, Option<bool>)>> = BTreeMap::new();
        let mut states: BTreeMap<u64, Vec<SessState>> = BTreeMap::new();
        let mut after = 0;
        let mut cleared = false;
        while model
            .values()
            .filter(|s| s.st == Some(SessState::Done))
            .count()
            < 4
        {
            match d.next().await.msg {
                Message::SessionUpd(u) => {
                    after += 1;
                    if let Some(n) = u.n {
                        steps.entry(u.sid).or_default().push((n, u.ok));
                    } else if let Some(ok) = u.ok {
                        steps.get_mut(&u.sid).unwrap().last_mut().unwrap().1 = Some(ok);
                    }
                    states.entry(u.sid).or_default().extend(u.st);
                    model
                        .entry(u.sid)
                        .or_insert_with(|| Session::delta(u.sid))
                        .merge(&u);
                }
                Message::Clear(c) => {
                    assert_eq!(c.rid, 7);
                    // everything published before the clear went out before it
                    for sid in &sids {
                        assert_eq!(steps[sid].last(), Some(&(4, Some(true))));
                    }
                    cleared = true;
                }
                m => panic!("{m:?}"),
            }
        }
        assert!(cleared);
        eprintln!("4 sessions x {STEPS} steps: {before} deltas published, {after} frames sent");
        assert_eq!(before, 4 * (2 + 2 * STEPS as usize + 1));
        assert_eq!(after, 4 * (1 + STEPS as usize));
        let want: Vec<_> = (1..=STEPS).map(|n| (n, Some(true))).collect();
        for s in shared.registry.snapshot() {
            assert_eq!(steps[&s.sid], want);
            assert_eq!(
                states[&s.sid],
                [SessState::Start, SessState::Work, SessState::Done]
            );
            assert_eq!(model[&s.sid], s);
        }
    }

    #[tokio::test]
    async fn focus_on_a_remote_session_without_attach_never_reaches_the_driver() {
        struct Counting(Mutex<u32>);
        #[async_trait]
        impl FocusDriver for Counting {
            async fn focus(&self, _: &FocusTarget) -> Result<(), FocusError> {
                *self.0.lock().unwrap() += 1;
                Ok(())
            }
        }
        let drv = Arc::new(Counting(Mutex::new(0)));
        let trace = Trace::null();
        let registry = Arc::new(Registry::new(trace.clone()));
        let shared = Arc::new(CoreCtx::new(
            registry.clone(),
            Arc::new(Broker::new(registry)),
            trace,
            drv.clone(),
            Arc::new(FakeScroll::default()),
        ));
        let remote = add_remote_session(&shared);
        let local = add_session(&shared);
        let c = |sid| Cmd {
            sid: Some(sid),
            ..cmd(CmdOp::Focus, None, None, None)
        };
        let r = handle_cmd(&shared, &c(remote)).await;
        assert_eq!((r.ok, r.err), (false, Some(ResultErr::Unsupported)));
        assert_eq!(*drv.0.lock().unwrap(), 0);
        assert!(handle_cmd(&shared, &c(local)).await.ok);
        assert_eq!(*drv.0.lock().unwrap(), 1);
    }

    fn pointer_cmd_bytes(id: u64, ptr: PointerArg) -> Vec<u8> {
        cmd_bytes(
            id,
            Cmd {
                ptr: Some(ptr),
                ..cmd(CmdOp::Pointer, None, None, None)
            },
        )
    }

    fn ping_bytes(id: u64) -> Vec<u8> {
        Envelope {
            id,
            re: None,
            msg: Message::Ping(Empty {}),
        }
        .to_bytes()
        .unwrap()
    }

    #[tokio::test]
    async fn the_trackpad_drives_the_pointer_and_answers_only_failures_once_a_second() {
        let fake = Arc::new(crate::pointer::fake::Fake::default());
        let trace = Trace::null();
        let registry = Arc::new(Registry::new(trace.clone()));
        let mut s = CoreCtx::new(
            registry.clone(),
            Arc::new(Broker::new(registry)),
            trace,
            Arc::new(NoFocus),
            Arc::new(FakeScroll::default()),
        );
        s.pointer = fake.clone();
        let shared = Arc::new(s);

        // offered only to a device that speaks 0.20
        for (minor, offered) in [(19, None), (20, Some(true))] {
            let mut d = spawn_link(&shared);
            d.to_daemon.send(hello_with_minor("1.0.0", minor)).unwrap();
            let Message::Welcome(w) = d.next().await.msg else {
                panic!("welcome")
            };
            assert_eq!(w.pointer, offered, "minor {minor}");
        }

        let mut d = spawn_link(&shared);
        d.to_daemon.send(hello_with_minor("1.0.0", 20)).unwrap();
        d.next().await; // welcome
        d.next().await; // snapshot
        let mv = PointerArg {
            dx: Some(12),
            dy: Some(-5),
            btn: None,
            n: None,
            wheel: None,
        };
        let dbl = PointerArg {
            btn: Some(PointerBtn::Left),
            n: Some(2),
            dx: None,
            dy: None,
            wheel: None,
        };
        d.to_daemon.send(pointer_cmd_bytes(5, mv.clone())).unwrap();
        d.to_daemon.send(pointer_cmd_bytes(6, dbl.clone())).unwrap();
        d.to_daemon.send(ping_bytes(7)).unwrap();
        let e = d.next().await;
        assert!(
            matches!(e.msg, Message::Pong(_)),
            "no result for a pointer cmd that worked"
        );
        assert_eq!(e.re, Some(7));
        assert_eq!(*fake.got.lock().unwrap(), vec![mv.clone(), dbl]);

        // a refused stream answers once, not per command
        *fake.fail.lock().unwrap() = Some(crate::pointer::PointerError::Denied("allow it".into()));
        for id in 8..12 {
            d.to_daemon.send(pointer_cmd_bytes(id, mv.clone())).unwrap();
        }
        d.to_daemon.send(ping_bytes(12)).unwrap();
        let e = d.next().await;
        let Message::Result(r) = e.msg else {
            panic!("result")
        };
        assert_eq!(
            (e.re, r.ok, r.err),
            (Some(8), false, Some(ResultErr::Denied))
        );
        assert!(matches!(d.next().await.msg, Message::Pong(_)));
    }

    /// A module that holds the link when told, and takes the commands sent while it holds it.
    #[derive(Default)]
    struct Holder {
        tx: std::sync::Mutex<Option<crate::module::LinkTx>>,
        cmds: std::sync::Mutex<Vec<CmdOp>>,
    }

    impl crate::module::DeviceModule for Holder {
        fn name(&self) -> &'static str {
            "holder"
        }
        fn claims(&self, _link: &LinkInfo, _hello: &Hello) -> bool {
            true
        }
        fn on_link(&self, _id: u64, tx: crate::module::LinkTx) {
            *self.tx.lock().unwrap() = Some(tx);
        }
        fn on_message(&self, dev: &Device<'_>, msg: Message) -> Option<Message> {
            match msg {
                Message::Cmd(c) if dev.held => {
                    self.cmds.lock().unwrap().push(c.op);
                    None
                }
                m => Some(m),
            }
        }
    }

    /// SPLIT.md §3.2: a module's messages go out through the host; while it holds the link, registry
    /// updates are dropped and commands go to it (the host acks them); giving the link back resyncs.
    #[tokio::test]
    async fn a_module_holding_the_link_takes_its_commands_and_giving_it_back_resyncs() {
        let shared = shared();
        let holder = Arc::new(Holder::default());
        shared.add_module(Arc::clone(&holder) as _);
        let mut d = linked(&shared, 19).await;
        let tx = holder.tx.lock().unwrap().clone().unwrap();
        tx.send(ToLink::Hold(true)).unwrap();
        tx.send(ToLink::Send(Box::new(Message::Gone(Gone { sid: 42 }))))
            .unwrap();
        assert!(matches!(
            d.next().await.msg,
            Message::Gone(Gone { sid: 42 })
        ));
        let real = add_session(&shared); // held: not sent
        d.to_daemon
            .send(cmd_bytes(5, cmd(CmdOp::Approve, Some(77), None, None)))
            .unwrap();
        let e = d.next().await;
        assert_eq!(e.re, Some(5));
        assert!(matches!(e.msg, Message::Result(CmdResult { ok: true, .. })));
        assert_eq!(*holder.cmds.lock().unwrap(), vec![CmdOp::Approve]);
        tx.send(ToLink::Hold(false)).unwrap();
        let Message::Snapshot(s) = d.next().await.msg else {
            panic!("a resync, not the held update")
        };
        assert_eq!(
            s.sessions.iter().map(|s| s.sid).collect::<Vec<_>>(),
            vec![real]
        );
    }

    /// Owns the simulator's class and counts the messages it edits on their way out.
    #[derive(Default)]
    struct SimOwner {
        edited: std::sync::atomic::AtomicUsize,
    }

    impl crate::module::DeviceModule for SimOwner {
        fn name(&self) -> &'static str {
            "sim-owner"
        }
        fn claims(&self, _link: &LinkInfo, hello: &Hello) -> bool {
            hello.dev.class == DeviceClass::Sim
        }
        fn outbound(&self, dev: &Device<'_>, _msg: &mut Message) {
            assert_eq!(dev.hello.dev.class, DeviceClass::Sim, "only its own links");
            self.edited.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn hello_class(class: DeviceClass) -> Vec<u8> {
        let mut env = Envelope::from_bytes(&hello_with_minor("1.0.0", 26)).unwrap();
        if let Message::Hello(h) = &mut env.msg {
            h.dev.class = class;
        }
        env.to_bytes().unwrap()
    }

    /// SPLIT.md §3.13: a module's `outbound` runs only on links it claimed; a new hello that would
    /// give a live link to another owner ends the link.
    #[tokio::test]
    async fn a_claimed_link_is_its_modules_alone_and_a_new_owner_ends_it() {
        let shared = shared();
        let owner = Arc::new(SimOwner::default());
        shared.add_module(Arc::clone(&owner) as _);

        let mut desk = spawn_link(&shared);
        desk.to_daemon.send(hello_class(DeviceClass::Desk)).unwrap();
        assert!(matches!(desk.next().await.msg, Message::Welcome(_)));
        assert!(matches!(desk.next().await.msg, Message::Snapshot(_)));
        assert_eq!(owner.edited.load(Ordering::Relaxed), 0, "core's link");

        let mut sim = spawn_link(&shared);
        sim.to_daemon.send(hello_class(DeviceClass::Sim)).unwrap();
        assert!(matches!(sim.next().await.msg, Message::Welcome(_)));
        assert!(matches!(sim.next().await.msg, Message::Snapshot(_)));
        let mine = owner.edited.load(Ordering::Relaxed);
        assert!(mine >= 2, "welcome and snapshot edited: {mine}");

        sim.to_daemon.send(hello_class(DeviceClass::Desk)).unwrap();
        let ended =
            tokio::time::timeout(std::time::Duration::from_secs(5), sim.from_daemon.recv()).await;
        assert!(matches!(ended, Ok(None)), "the link ends: {ended:?}");
        assert_eq!(owner.edited.load(Ordering::Relaxed), mine);
    }

    /// A hello at proto 0.`minor` that claims exactly `feats`.
    fn hello_feats(minor: u64, feats: &[Feature]) -> Vec<u8> {
        let mut env = Envelope::from_bytes(&hello_with_minor("1.0.0", minor)).unwrap();
        if let Message::Hello(h) = &mut env.msg {
            h.caps.feats = Feats::from(feats.to_vec());
        }
        env.to_bytes().unwrap()
    }

    /// Proto 0.37: only a link whose hello claims `say` takes spoken lines; its `said` reaches the
    /// line in flight, and a link that goes is no longer offered one (PROTOCOL.md §6n).
    #[tokio::test]
    async fn from_0_37_a_device_that_claims_say_takes_the_narrators_lines() {
        use crate::narrator::{Kind, Line, Said as Item, Source};
        use agentlink_proto::{Said, SaidStatus, SayEnd};
        let shared = shared();
        let sim = vec!["sim".to_string()];
        for (minor, feats, served) in [
            (36, &[Feature::Say][..], false),
            (37, &[][..], false),
            (37, &[Feature::Say][..], true),
        ] {
            let mut d = spawn_link(&shared);
            d.to_daemon.send(hello_feats(minor, feats)).unwrap();
            assert!(matches!(d.next().await.msg, Message::Welcome(_)));
            assert!(matches!(d.next().await.msg, Message::Snapshot(_)));
            assert_eq!(
                shared.say.targets(&sim).len(),
                usize::from(served),
                "minor {minor}"
            );
            if !served {
                continue;
            }
            let line = Line {
                text: "Core finished.".into(),
                clip: None,
                items: vec![Item {
                    sid: 1,
                    rid: None,
                    kind: Kind::Done,
                }],
                source: Source::Template,
                to: sim.clone(),
            };
            let hub = Arc::clone(&shared.say);
            let spoken = tokio::spawn(async move { hub.speak(&line, &|| false).await });
            let Message::SayStart(st) = d.next().await.msg else {
                panic!("say_start")
            };
            assert_eq!((st.text.as_str(), st.ms), ("Core finished.", 0));
            let said = |st, next| Envelope::new(9, Message::Said(Said { cid: 0, st, next }));
            let mut want = said(SaidStatus::Want, Some(0));
            if let Message::Said(s) = &mut want.msg {
                s.cid = st.cid;
            }
            d.to_daemon.send(want.to_bytes().unwrap()).unwrap();
            assert!(matches!(
                d.next().await.msg,
                Message::SayEnd(SayEnd { cancel: None, .. })
            ));
            let mut heard = said(SaidStatus::Heard, None);
            if let Message::Said(s) = &mut heard.msg {
                s.cid = st.cid;
            }
            d.to_daemon.send(heard.to_bytes().unwrap()).unwrap();
            let out = spoken.await.unwrap();
            assert_eq!(out.len(), 1);
            assert_eq!(out[0].1, crate::say::Outcome::Said(SaidStatus::Heard));
            drop(d);
            for _ in 0..100 {
                if shared.say.targets(&sim).is_empty() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            assert!(shared.say.targets(&sim).is_empty(), "link down");
        }
    }

    /// PROTO-20 from proto 0.26 (`CAPS_MINOR`): an optional group reaches only a device that claims
    /// its flag (the trackpad, usage, the graph, scroll); a device at 0.25 gets every group its minor
    /// knows, whatever its flags say, as before.
    #[tokio::test]
    async fn from_0_26_a_group_reaches_only_a_device_that_claims_it() {
        use crate::usage::{Rates, Window};
        let fake = Arc::new(crate::pointer::fake::Fake::default());
        let trace = Trace::null();
        let registry = Arc::new(Registry::new(trace.clone()));
        let mut ctx = CoreCtx::new(
            Arc::clone(&registry),
            Arc::new(Broker::new(registry)),
            trace,
            Arc::new(NoFocus),
            Arc::new(FakeScroll::default()),
        );
        ctx.pointer = fake;
        let shared = Arc::new(ctx);
        let sid = add_session(&shared);
        shared.registry.record_usage(Rates {
            five_hour: Some(Window {
                pct: 42.0,
                resets_at: now_unix() + 3600,
            }),
            seven_day: None,
        });
        let unclaimed = "the device does not claim this feature";
        let all = [
            Feature::Pointer,
            Feature::Usage,
            Feature::Graph,
            Feature::Scroll,
        ];
        for (minor, feats, served) in [
            (25, &[][..], true),
            (26, &[][..], false),
            (26, &all[..], true),
        ] {
            let case = format!("minor {minor}, {} flags", feats.len());
            let mut d = spawn_link(&shared);
            d.to_daemon.send(hello_feats(minor, feats)).unwrap();
            let Message::Welcome(welcome) = d.next().await.msg else {
                panic!("welcome")
            };
            assert_eq!(welcome.pointer, served.then_some(true), "{case}: trackpad");
            assert!(matches!(d.next().await.msg, Message::Snapshot(_)));
            let graph = Cmd {
                sid: Some(sid),
                ..cmd(CmdOp::Graph, None, None, None)
            };
            d.to_daemon.send(cmd_bytes(2, graph)).unwrap();
            let mut usage = false;
            let answer = loop {
                let env = d.next().await;
                match env.msg {
                    Message::Usage(_) => usage = true,
                    m if env.re == Some(2) => break m,
                    m => panic!("{case}: unexpected {m:?}"),
                }
            };
            assert_eq!(usage, served, "{case}: usage");
            assert_eq!(
                matches!(
                    answer,
                    Message::Result(CmdResult {
                        err: Some(ResultErr::Unsupported),
                        ..
                    })
                ),
                !served,
                "{case}: graph {answer:?}"
            );
            for (id, op) in [(3, CmdOp::Scroll), (4, CmdOp::Pointer)] {
                if op == CmdOp::Pointer && served {
                    continue; // a served trackpad answers only failures
                }
                let command = Cmd {
                    sid: Some(sid),
                    ..cmd(op, None, None, None)
                };
                d.to_daemon.send(cmd_bytes(id, command)).unwrap();
                let reply = loop {
                    let env = d.next().await;
                    if env.re == Some(id) {
                        break env.msg;
                    }
                };
                let refused = matches!(&reply, Message::Result(CmdResult { msg: Some(why), .. }) if why == unclaimed);
                assert_eq!(refused, !served, "{case}: {op:?} {reply:?}");
            }
        }
    }

    /// A fake device on `transport`, peer "test".
    fn spawn_on(shared: &Arc<CoreCtx>, transport: &'static str) -> Dev {
        let (to_daemon, rx) = mpsc::unbounded_channel();
        let (tx, from_daemon) = mpsc::unbounded_channel();
        let shared = Arc::clone(shared);
        tokio::spawn(async move {
            let _ = run_link(shared, Box::new(ChanLink { rx, tx }), transport).await;
        });
        Dev {
            to_daemon,
            from_daemon,
        }
    }

    /// A core whose BLE links must say hello within 50 ms, with its trusted list in a scratch home.
    fn shared_ble(name: &str) -> (Arc<CoreCtx>, std::path::PathBuf) {
        let home = std::env::temp_dir().join(format!("al-core-ble-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let trace = Trace::null();
        let registry = Arc::new(Registry::new(trace.clone()));
        let mut s = CoreCtx::new(
            Arc::clone(&registry),
            Arc::new(Broker::new(registry)),
            trace,
            Arc::new(NoFocus),
            Arc::new(FakeScroll::default()),
        );
        s.pairing = Arc::new(crate::ble::pairing::Pairing::new(
            std::time::Duration::from_millis(50),
        ));
        s.trust_home = Some(home.clone());
        (Arc::new(s), home)
    }

    async fn unpaired_after(shared: &CoreCtx, ms: u64) -> Vec<Value> {
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
        shared.pairing.status()
    }

    /// Moved from the watch's module (issue 20261205-8702): a BLE device that links and says nothing
    /// is not paired, until it says hello.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_ble_device_without_a_hello_is_not_paired_until_it_says_one() {
        let (shared, home) = shared_ble("nohello");
        let d = spawn_on(&shared, "ble");
        assert!(unpaired_after(&shared, 10).await.is_empty());
        let u = unpaired_after(&shared, 150).await;
        assert_eq!(u.len(), 1);
        assert_eq!(u[0]["why"], "no_hello");
        assert_eq!(u[0]["linked"], true);
        assert_eq!(u[0]["hint"], "agentlink pair");
        assert!(fws(&shared).is_empty());
        drop(d);
        let u = unpaired_after(&shared, 50).await;
        assert_eq!(u[0]["linked"], false);
        // paired now: it links again and says hello (the first BLE device is trusted)
        let mut again = spawn_on(&shared, "ble");
        again
            .to_daemon
            .send(hello_class(DeviceClass::Desk))
            .unwrap();
        assert!(matches!(again.next().await.msg, Message::Welcome(_)));
        assert!(shared.pairing.status().is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn a_ble_device_that_drops_before_its_hello_is_not_paired() {
        let (shared, _home) = shared_ble("dropped");
        drop(spawn_on(&shared, "ble"));
        let u = unpaired_after(&shared, 20).await;
        assert_eq!(u.len(), 1);
        assert_eq!(u[0]["why"], "dropped");
        assert_eq!(u[0]["linked"], false);
    }

    #[tokio::test]
    async fn links_on_other_transports_are_never_flagged() {
        let (shared, _home) = shared_ble("other");
        let _d = spawn_on(&shared, "usb");
        assert!(unpaired_after(&shared, 80).await.is_empty());
    }

    /// A desk-class device (the X4 reader) on BLE with no module is core's: served when trusted,
    /// silent and listed as not trusted when not, and served once `agentlink pair` lists it.
    #[tokio::test(flavor = "multi_thread")]
    async fn core_serves_a_trusted_desk_on_ble_and_holds_a_stranger() {
        let (shared, home) = shared_ble("desk");
        std::fs::create_dir_all(&home).unwrap();
        // the owner's watch, trusted under the old file name
        std::fs::write(home.join(crate::trust::LEGACY_FILE), "aabbccdd00112233\n").unwrap();
        let mut d = spawn_on(&shared, "ble");
        d.to_daemon.send(hello_class(DeviceClass::Desk)).unwrap();
        let quiet =
            tokio::time::timeout(std::time::Duration::from_millis(300), d.from_daemon.recv()).await;
        assert!(quiet.is_err(), "a stranger gets nothing: {quiet:?}");
        let listed = shared.devices.lock().unwrap().clone();
        let (key, dev) = listed.iter().next().unwrap();
        assert_eq!(key, "untrusted:0102030405060708");
        assert_eq!(dev["trusted"], false);
        // `agentlink pair` adds it; the link notices within TRUST_RECHECK
        std::fs::write(home.join(crate::trust::FILE), "0102030405060708 # pair\n").unwrap();
        assert!(matches!(d.next().await.msg, Message::Welcome(_)));
        assert!(matches!(d.next().await.msg, Message::Snapshot(_)));
        assert_eq!(fws(&shared).len(), 1);
        let _ = std::fs::remove_dir_all(&home);
    }

    /// Issue 20261205-8702: a device core serves on USB and BLE at once gets one link, the USB one.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_device_on_usb_and_ble_is_served_once_over_usb() {
        let (shared, home) = shared_ble("arb");
        // on BLE first: served there (the first BLE device is trusted)
        let mut ble = spawn_on(&shared, "ble");
        ble.to_daemon.send(hello_class(DeviceClass::Desk)).unwrap();
        assert!(matches!(ble.next().await.msg, Message::Welcome(_)));
        // plugged in: USB is served and the BLE link ends
        let mut usb = spawn_on(&shared, "usb");
        usb.to_daemon.send(hello_class(DeviceClass::Desk)).unwrap();
        assert!(matches!(usb.next().await.msg, Message::Welcome(_)));
        let ended = loop {
            match tokio::time::timeout(std::time::Duration::from_secs(5), ble.from_daemon.recv())
                .await
            {
                Ok(Some(_)) => {} // what was on its way before
                other => break other,
            }
        };
        assert!(matches!(ended, Ok(None)), "the ble link ends: {ended:?}");
        // BLE links again: it waits, silent, while USB serves
        let mut ble = spawn_on(&shared, "ble");
        ble.to_daemon.send(hello_class(DeviceClass::Desk)).unwrap();
        let quiet = tokio::time::timeout(
            std::time::Duration::from_millis(300),
            ble.from_daemon.recv(),
        )
        .await;
        assert!(quiet.is_err(), "standby: {quiet:?}");
        // unplugged: BLE takes over
        drop(usb);
        assert!(matches!(ble.next().await.msg, Message::Welcome(_)));
        let _ = std::fs::remove_dir_all(&home);
    }

    /// Issue 20261218-91b0: a device's USB and BLE links listed in either order; ending one leaves
    /// the other shown, and the entry goes only with the last.
    #[test]
    fn ending_one_of_a_devices_links_leaves_the_other_listed() {
        let (shared, _home) = shared_ble("list");
        let shown = |s: &CoreCtx| {
            s.devices
                .lock()
                .unwrap()
                .get("k")
                .map(|d| (d["transport"].clone(), d["link"].as_u64()))
        };
        for (first, second) in [(1, 2), (2, 1)] {
            let at = |id| json!({"transport": if id == 1 { "usb" } else { "ble" }, "link": id});
            list(&shared, "k", first, at(first));
            list(&shared, "k", second, at(second));
            unlist(&shared, Some("k".into()), 2); // the BLE duplicate ends
            assert_eq!(
                shown(&shared),
                Some((json!("usb"), Some(1))),
                "{first} then {second}"
            );
            unlist(&shared, Some("k".into()), 2); // twice: nothing more
            assert_eq!(shown(&shared), Some((json!("usb"), Some(1))));
            unlist(&shared, Some("k".into()), 1);
            assert_eq!(shown(&shared), None);
            assert!(shared.device_links.lock().unwrap().is_empty());
        }
    }

    /// Issue 20261218-91b0, from the integrator's log: the watch's USB and BLE hellos 1 ms apart. The
    /// BLE link is served or waits, then ends or stays on standby; the USB link stays in `status`.
    #[tokio::test(flavor = "multi_thread")]
    async fn usb_and_ble_hellos_at_once_leave_the_usb_link_listed() {
        for round in 0..20 {
            let (shared, home) = shared_ble(&format!("race{round}"));
            let mut usb = spawn_on(&shared, "usb");
            let mut ble = spawn_on(&shared, "ble");
            if round % 2 == 0 {
                usb.to_daemon.send(hello_class(DeviceClass::Desk)).unwrap();
                ble.to_daemon.send(hello_class(DeviceClass::Desk)).unwrap();
            } else {
                ble.to_daemon.send(hello_class(DeviceClass::Desk)).unwrap();
                usb.to_daemon.send(hello_class(DeviceClass::Desk)).unwrap();
            }
            assert!(matches!(usb.next().await.msg, Message::Welcome(_)));
            // the BLE link ends (served first) or stays silent (standby)
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(300);
            while let Ok(Some(_)) = tokio::time::timeout_at(deadline, ble.from_daemon.recv()).await
            {
            }
            let listed = shared.devices.lock().unwrap().clone();
            let dev = listed.get("0102030405060708");
            assert_eq!(
                dev.map(|d| d["transport"].clone()),
                Some(json!("usb")),
                "round {round}: {listed:?}"
            );
            drop(ble);
            drop(usb);
            let _ = std::fs::remove_dir_all(&home);
        }
    }

    /// Issue 20261217-d74c: a USB link that stops answering is closed, and the same device's BLE link,
    /// waiting on standby meanwhile, is welcomed then. While USB answers, BLE stays on standby.
    #[cfg(feature = "usb")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_silent_usb_link_ends_and_its_device_is_served_on_ble() {
        use crate::usb::tests_support as usb;
        use std::time::Duration;
        let (shared, home) = shared_ble("silent");
        let (daemon_side, io) = tokio::io::duplex(1 << 16);
        let mut dev = usb::Device::new(io);
        let link = usb::link(daemon_side, usb::timing(100, 600));
        let s = Arc::clone(&shared);
        tokio::spawn(async move {
            let _ = run_link(s, link, "usb").await;
        });
        dev.send(&hello_class(DeviceClass::Desk)).await;
        assert!(matches!(dev.next().await.unwrap().msg, Message::Welcome(_)));
        // the device answers each ping until told to stop, then goes silent with the port open
        let (stop, mut stopped) = tokio::sync::oneshot::channel::<()>();
        let device = tokio::spawn(async move {
            let mut answering = true;
            loop {
                tokio::select! {
                    _ = &mut stopped, if answering => answering = false,
                    env = dev.next() => match env {
                        None => return, // the daemon closed its end
                        Some(e) if answering && matches!(e.msg, Message::Ping(_)) => {
                            dev.send(&usb::pong()).await;
                        }
                        Some(_) => {}
                    }
                }
            }
        });

        let mut ble = spawn_on(&shared, "ble");
        ble.to_daemon.send(hello_class(DeviceClass::Desk)).unwrap();
        let quiet = tokio::time::timeout(Duration::from_millis(1200), ble.from_daemon.recv()).await;
        assert!(quiet.is_err(), "standby while usb answers: {quiet:?}");

        stop.send(()).unwrap();
        let t0 = std::time::Instant::now();
        assert!(matches!(ble.next().await.msg, Message::Welcome(_)));
        assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
        tokio::time::timeout(Duration::from_secs(2), device)
            .await
            .expect("the usb port is closed")
            .unwrap();
        let _ = std::fs::remove_dir_all(&home);
    }

    /// The ids the next `n` results answer.
    async fn answers(d: &mut Dev, n: usize) -> Vec<u64> {
        let mut seen = Vec::new();
        while seen.len() < n {
            let env = d.next().await;
            if let (Message::Result(r), Some(re)) = (&env.msg, env.re) {
                assert!(r.ok, "{r:?}");
                seen.push(re);
            }
        }
        seen
    }

    /// A reader core serves logs its power spans (power.rs): each stored one is answered with a
    /// `result` from proto 0.29 (a span sent again too, written once); a device that does not claim
    /// `power` is not logged, and one below 0.29 gets no answer.
    #[tokio::test(flavor = "multi_thread")]
    async fn core_logs_power_spans_and_answers_each_from_0_29() {
        let home = std::env::temp_dir().join(format!("al-core-power-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let reader = |minor: u64, feats: &[Feature]| {
            let mut env = Envelope::from_bytes(&hello_with_minor("1.0.0", minor)).unwrap();
            if let Message::Hello(h) = &mut env.msg {
                h.dev.class = DeviceClass::Desk;
                h.caps.feats = Feats::from(feats.to_vec());
            }
            env.to_bytes().unwrap()
        };
        let span = |id: u64, seq: u64| {
            let p = Power {
                mv: 3950,
                pct: 72,
                off: 300_000,
                seq,
                boot: Some(318),
                t: Some(1_796_745_600 + seq * 300),
                ..Power::default()
            };
            Envelope {
                id,
                re: None,
                msg: Message::Power(p),
            }
            .to_bytes()
            .unwrap()
        };
        let mut s = CoreCtx::new(
            Arc::new(Registry::new(Trace::null())),
            Arc::new(Broker::new(Arc::new(Registry::new(Trace::null())))),
            Trace::null(),
            Arc::new(NoFocus),
            Arc::new(FakeScroll::default()),
        );
        s.power = Some(crate::power::PowerLog::new(&home));
        let shared = Arc::new(s);

        let mut d = spawn_on(&shared, "usb");
        d.to_daemon.send(reader(29, &[Feature::Power])).unwrap();
        assert!(matches!(d.next().await.msg, Message::Welcome(_)));
        for (id, seq) in [(5, 0), (6, 1), (7, 1)] {
            d.to_daemon.send(span(id, seq)).unwrap();
        }
        assert_eq!(
            answers(&mut d, 3).await,
            [5, 6, 7],
            "a resent span is answered too"
        );
        let csv = home.join(agentlink_proto::battery::POWER_CSV);
        let logged = agentlink_proto::powerlog::parse(&std::fs::read_to_string(&csv).unwrap());
        assert_eq!(
            logged.iter().map(|s| s.seq).collect::<Vec<_>>(),
            [0, 1],
            "written once"
        );
        assert_eq!(logged[0].board, "sim");
        assert_eq!(logged[0].transport, "usb");
        drop(d);

        // no power claimed: not logged, not answered
        let mut d = spawn_on(&shared, "usb");
        d.to_daemon.send(reader(29, &[])).unwrap();
        assert!(matches!(d.next().await.msg, Message::Welcome(_)));
        d.to_daemon.send(span(8, 2)).unwrap();
        d.to_daemon.send(ping_bytes(9)).unwrap();
        loop {
            match d.next().await.msg {
                Message::Pong(_) => break,
                Message::Result(r) => panic!("no answer to an unclaimed report: {r:?}"),
                _ => {}
            }
        }
        drop(d);

        // 0.28: logged, not answered
        let mut d = spawn_on(&shared, "usb");
        d.to_daemon.send(reader(28, &[Feature::Power])).unwrap();
        assert!(matches!(d.next().await.msg, Message::Welcome(_)));
        d.to_daemon.send(span(8, 3)).unwrap();
        d.to_daemon.send(ping_bytes(9)).unwrap();
        loop {
            match d.next().await.msg {
                Message::Pong(_) => break,
                Message::Result(r) => panic!("no answer below 0.29: {r:?}"),
                _ => {}
            }
        }
        let logged = agentlink_proto::powerlog::parse(&std::fs::read_to_string(&csv).unwrap());
        assert_eq!(logged.iter().map(|s| s.seq).collect::<Vec<_>>(), [0, 1, 3]);
        assert_eq!(
            shared.power.as_ref().unwrap().status().len(),
            1,
            "one device"
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    /// The watch's module does its own choosing: its BLE link is not ended by its USB one.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_claimed_device_on_usb_and_ble_keeps_both_links() {
        let (shared, home) = shared_ble("arb-claimed");
        shared.add_module(Arc::new(SimOwner::default()) as _);
        let mut ble = spawn_on(&shared, "ble");
        ble.to_daemon.send(hello_class(DeviceClass::Sim)).unwrap();
        assert!(matches!(ble.next().await.msg, Message::Welcome(_)));
        let mut usb = spawn_on(&shared, "usb");
        usb.to_daemon.send(hello_class(DeviceClass::Sim)).unwrap();
        assert!(matches!(usb.next().await.msg, Message::Welcome(_)));
        ble.to_daemon.send(ping_bytes(9)).unwrap();
        loop {
            if matches!(ble.next().await.msg, Message::Pong(_)) {
                break;
            }
        }
        let _ = std::fs::remove_dir_all(&home);
    }
}
