//! The narrator (docs/design/NARRATOR.md, agent mode Phase 0): speaks what needs the user (a
//! question, an approval, an error) and finished turns, never progress.
//!
//! - **Batch.** The first event opens a window (`window_s`, 10-20 s); everything that arrives in it
//!   becomes one line.
//! - **Write.** A local LLM behind an OpenAI-compatible API (loopback only) writes the line from the
//!   events' facts. Slow, unavailable or ungrounded (a name or number not in the facts): a template.
//! - **Speak.** One worker composes, synthesizes (Kokoro through `tts_cmd`, else macOS `say`) and
//!   plays each line in turn, so two lines never overlap. A line whose requests were all answered
//!   while it waited is dropped; one with some answered is rewritten from the template.
//! - **Route.** A [`Line`] is text, a WAV clip and the sid/rid of what it says, addressed to the
//!   device classes in `speak_to`. Phase 1: it is spoken on the linked devices of those classes that
//!   claim `say` (say.rs, PROTOCOL.md §6n) and withdrawn there once its requests settle; when no such
//!   device is linked it plays on the PC's speakers (`fallback = pc`, the default) or not at all.
//!
//! Off by default: `~/.agentlink/narrator` (`key = value` lines), `AGENTLINK_NARRATOR=1|0` overrides
//! `enabled`. Read at start. Traces carry counts, sources and timings, never the line or agent text.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use agentlink_proto::{AttKind, InputSub, SessState, Session};
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use tokio::time::{timeout, Instant};

use crate::registry::{Registry, Update};
use crate::say::SayHub;

/// The settings file under the daemon's home.
pub const FILE: &str = "narrator";

/// The instruction the narrator LLM gets before the events.
const SYSTEM: &str = "You read coding-agent events aloud to someone away from the screen. \
Write one or two short sentences, under 30 words in all. First who needs the user and for what, \
then who finished and what it concluded or returned, from its summary. Never list the tools, \
commands or steps it used. Each event already happened; do not link them. Use only the names and \
numbers given; add no others. Plain words: no file names, paths, code or symbols.";

/// Longest part of a finished turn's message the LLM reads, and the template speaks, in chars.
const SUMMARY_MAX: usize = 400;
const SAID_MAX: usize = 160;

/// Longest line the LLM may write, in bytes and in words.
const MAX_LEN: usize = 300;
const MAX_WORDS: usize = 40;

/// The narrator's settings.
#[derive(Debug, Clone, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent switches read from the file"
)]
pub struct Config {
    pub enabled: bool,
    /// How long the first event waits for others to join its line.
    pub window: Duration,
    /// OpenAI-compatible base URL (`…/v1`) on loopback; empty or `off` = template lines only.
    pub llm_url: String,
    pub llm_model: String,
    pub llm_timeout: Duration,
    /// Text on stdin, the WAV path appended as the last argument. Empty = macOS `say`.
    pub tts_cmd: Vec<String>,
    pub tts_timeout: Duration,
    /// Plays a WAV, its path appended as the last argument.
    pub play_cmd: Vec<String>,
    /// Device classes that get spoken lines ("Only the watch gets spoken responses": `watch`).
    /// Empty = nothing is spoken.
    pub speak_to: Vec<String>,
    /// Play a line on the PC's speakers when no device in `speak_to` that claims `say` is linked.
    pub fallback: bool,
    /// Speak needs-you events (question, approval, error).
    pub needs: bool,
    /// Speak finished turns.
    pub done: bool,
    /// Names, kinds and counts only: no question, title, error or summary text reaches the LLM or
    /// the template.
    pub private: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            enabled: false,
            window: Duration::from_secs(15),
            llm_url: "http://127.0.0.1:11434/v1".into(),
            llm_model: "qwen3:4b-instruct".into(),
            llm_timeout: Duration::from_millis(4000),
            tts_cmd: Vec::new(),
            tts_timeout: Duration::from_secs(20),
            play_cmd: vec!["afplay".into()],
            speak_to: vec!["watch".into()],
            fallback: true,
            needs: true,
            done: true,
            private: false,
        }
    }
}

impl Config {
    /// Parses `key = value` lines; `#` starts a comment, unknown keys and bad values keep defaults.
    pub fn parse(text: &str) -> Config {
        let mut c = Config::default();
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or_default();
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let (k, v) = (k.trim(), v.trim());
            let ms = |d: &mut Duration| {
                if let Ok(n) = v.parse::<u64>() {
                    *d = Duration::from_millis(n);
                }
            };
            match k {
                "enabled" => c.enabled = flag(v).unwrap_or(c.enabled),
                "window_s" => {
                    if let Ok(n) = v.parse::<u64>() {
                        c.window = Duration::from_secs(n.clamp(10, 20));
                    }
                }
                "llm_url" => v.clone_into(&mut c.llm_url),
                "llm_model" => v.clone_into(&mut c.llm_model),
                "llm_timeout_ms" => ms(&mut c.llm_timeout),
                "tts_cmd" => c.tts_cmd = argv(v),
                "tts_timeout_ms" => ms(&mut c.tts_timeout),
                "play_cmd" => c.play_cmd = argv(v),
                "speak_to" => c.speak_to = list(v),
                "fallback" => match v.to_ascii_lowercase().as_str() {
                    "pc" | "mac" => c.fallback = true,
                    "none" | "off" => c.fallback = false,
                    _ => {}
                },
                "speak" => {
                    let l = list(v);
                    c.needs = l.iter().any(|w| w == "needs");
                    c.done = l.iter().any(|w| w == "done");
                }
                "private" => c.private = flag(v).unwrap_or(c.private),
                _ => {}
            }
        }
        c
    }

    /// The settings as they stand: the file, then `AGENTLINK_NARRATOR` for `enabled`.
    pub fn load() -> Config {
        let mut c = std::fs::read_to_string(crate::paths::home().join(FILE))
            .map_or_else(|_| Config::default(), |t| Config::parse(&t));
        if let Some(on) = std::env::var("AGENTLINK_NARRATOR")
            .ok()
            .as_deref()
            .and_then(flag)
        {
            c.enabled = on;
        }
        c
    }

    fn llm_on(&self) -> bool {
        !matches!(self.llm_url.as_str(), "" | "off")
    }
}

fn flag(v: &str) -> Option<bool> {
    match v.to_ascii_lowercase().as_str() {
        "1" | "true" | "on" | "yes" => Some(true),
        "0" | "false" | "off" | "no" => Some(false),
        _ => None,
    }
}

fn list(v: &str) -> Vec<String> {
    v.split([',', ' '])
        .map(|w| w.trim().to_ascii_lowercase())
        .filter(|w| !w.is_empty() && w != "none")
        .collect()
}

/// Splits a command at spaces; a leading `~/` is the user's home.
fn argv(v: &str) -> Vec<String> {
    let home = std::env::var("HOME").unwrap_or_default();
    v.split_whitespace()
        .map(|a| match a.strip_prefix("~/") {
            Some(rest) if !home.is_empty() => format!("{home}/{rest}"),
            _ => a.to_owned(),
        })
        .collect()
}

/// What an event asks of the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Question,
    Approval,
    Error,
    Done,
}

impl Kind {
    fn needs(self) -> bool {
        self != Kind::Done
    }
}

/// One spoken event: the session, the request (when the broker holds one) and the facts the line
/// may use, taken when the window closes.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Item {
    pub sid: u64,
    pub rid: Option<u64>,
    pub kind: Option<Kind>,
    /// The question, the approval's title, or the error.
    pub detail: Option<String>,
    pub name: String,
    /// What the agent returned: its final message made speakable (a finished turn only).
    pub summary: Option<String>,
    pub fc: Option<u64>,
    pub la: Option<u64>,
    pub lr: Option<u64>,
    pub tp: Option<bool>,
    pub dur: Option<u64>,
}

impl Item {
    fn kind(&self) -> Kind {
        self.kind.unwrap_or(Kind::Done)
    }
}

/// Who wrote a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Llm,
    Template,
}

/// What a line says, for the device it goes to (Phase 1: the watch's captions and its "answer this").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Said {
    pub sid: u64,
    pub rid: Option<u64>,
    pub kind: Kind,
}

/// A spoken line: the narrator's output, shaped to travel to a device later.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub text: String,
    /// WAV; `None` when synthesis failed (a device could still show the caption).
    pub clip: Option<Vec<u8>>,
    pub items: Vec<Said>,
    pub source: Source,
    /// Device classes it is for (`speak_to`).
    pub to: Vec<String>,
}

/// Writes a line from the facts (the narrator LLM).
#[async_trait]
pub trait Writer: Send + Sync {
    async fn write(&self, system: &str, facts: &str) -> Result<String>;
}

/// Turns a line into a WAV clip (TTS).
#[async_trait]
pub trait Voice: Send + Sync {
    async fn synth(&self, text: &str) -> Result<Vec<u8>>;
}

/// Delivers a line; returns when it has been heard, so the next waits. `stale` turns true once
/// every request the line names has settled: a sink that can still withdraw it does.
#[async_trait]
pub trait Sink: Send + Sync {
    async fn play(&self, line: &Line, stale: &(dyn Fn() -> bool + Send + Sync)) -> Result<()>;
}

/// A session's last message, cleaned (`Registry::last_message`).
pub type LastFn = Arc<dyn Fn(u64) -> Option<String> + Send + Sync>;

/// The narrator's writer, voice and sink, and where it reads a finished turn's last message.
pub struct Parts {
    pub writer: Option<Arc<dyn Writer>>,
    pub last: Option<LastFn>,
    pub voice: Arc<dyn Voice>,
    pub sink: Arc<dyn Sink>,
}

impl std::fmt::Debug for Parts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Parts")
            .field("writer", &self.writer.is_some())
            .finish_non_exhaustive()
    }
}

/// Starts the narrator on the registry's updates with the real LLM and TTS, speaking on the devices
/// in `hub` (else the PC's speakers, as `fallback` says).
pub fn spawn(reg: &Arc<Registry>, cfg: Config, hub: Arc<SayHub>) {
    let writer: Option<Arc<dyn Writer>> = if cfg.llm_on() {
        match HttpWriter::new(&cfg.llm_url, &cfg.llm_model) {
            Ok(w) => Some(Arc::new(w)),
            Err(e) => {
                tracing::warn!("narrator: template lines only: {e:#}");
                None
            }
        }
    } else {
        None
    };
    tracing::info!(
        "narrator: on, window {} s, llm {}, to {:?}, pc fallback {}",
        cfg.window.as_secs(),
        if writer.is_some() {
            &cfg.llm_model
        } else {
            "off"
        },
        cfg.speak_to,
        cfg.fallback
    );
    let lookup = Arc::clone(reg);
    let parts = Parts {
        writer,
        last: Some(Arc::new(move |sid| {
            lookup.last_message(sid).map(|(_, text)| text)
        })),
        voice: Arc::new(CmdVoice {
            argv: cfg.tts_cmd.clone(),
            limit: cfg.tts_timeout,
        }),
        sink: Arc::new(DeviceSink {
            hub,
            fallback: cfg.fallback.then(|| {
                Arc::new(Speaker {
                    argv: cfg.play_cmd.clone(),
                }) as Arc<dyn Sink>
            }),
        }),
    };
    let (snap, rx) = reg.subscribe();
    start(snap, rx, cfg, parts);
}

/// The sessions as the narrator last saw them and the requests still open (rid → sid).
#[derive(Default)]
struct Mirror {
    sess: HashMap<u64, Session>,
    open: HashMap<u64, u64>,
    last: Option<LastFn>,
}

impl Mirror {
    /// Nothing left to say: the request was answered, or the session moved on.
    fn settled(&self, it: &Item) -> bool {
        if let Some(rid) = it.rid {
            return !self.open.contains_key(&rid);
        }
        let Some(st) = self.sess.get(&it.sid).and_then(|s| s.st) else {
            return true;
        };
        match it.kind() {
            Kind::Question | Kind::Approval => st != SessState::Input,
            Kind::Error => st != SessState::Error,
            Kind::Done => matches!(
                st,
                SessState::Start | SessState::Work | SessState::Input | SessState::Error
            ),
        }
    }

    /// The event `u` is, if it is one to speak; updates the mirror either way.
    fn observe(&mut self, u: &Update) -> Option<Item> {
        match u {
            Update::Upsert(d) => {
                let prev = self.sess.get(&d.sid).and_then(|s| s.st);
                let s = self
                    .sess
                    .entry(d.sid)
                    .and_modify(|s| s.merge(d))
                    .or_insert_with(|| d.clone());
                let now = d.st.filter(|&n| Some(n) != prev)?;
                let (kind, detail) = match now {
                    SessState::Input if s.sub == Some(InputSub::Approval) => (Kind::Approval, None),
                    SessState::Input => (Kind::Question, s.q.clone()),
                    SessState::Error => (Kind::Error, s.er.clone()),
                    // `hush` from the registry: a parent back to its own done, not a new finish
                    SessState::Done if d.hush == Some(true) => return None,
                    SessState::Done => (Kind::Done, None),
                    _ => return None,
                };
                // the broker's request says it better, with a rid that settles it
                if kind.needs() && self.open.values().any(|&sid| sid == d.sid) {
                    return None;
                }
                Some(Item {
                    sid: d.sid,
                    kind: Some(kind),
                    detail,
                    ..Item::default()
                })
            }
            Update::Attention(a) => {
                let kind = match a.kind {
                    AttKind::Approval => Kind::Approval,
                    AttKind::Question => Kind::Question,
                    AttKind::Error => Kind::Error,
                    AttKind::Done => return None,
                };
                if self.open.insert(a.rid, a.sid).is_some() {
                    return None; // sent again (a refit, a new link)
                }
                let q = a.qs.as_ref().and_then(|qs| qs.first()).map(|q| q.q.clone());
                let detail = match kind {
                    Kind::Question => q.or_else(|| a.text.clone()).or_else(|| a.title.clone()),
                    _ => a.title.clone().or_else(|| a.text.clone()),
                };
                Some(Item {
                    sid: a.sid,
                    rid: Some(a.rid),
                    kind: Some(kind),
                    detail,
                    ..Item::default()
                })
            }
            Update::Clear(c) => {
                self.open.remove(&c.rid);
                None
            }
            Update::Gone(sid) => {
                self.sess.remove(sid);
                self.open.retain(|_, s| s != sid);
                None
            }
            _ => None,
        }
    }

    /// Fills in the facts from the session as it is now.
    fn facts(&self, mut it: Item) -> Item {
        let s = self.sess.get(&it.sid);
        it.name = name(it.sid, s.and_then(|s| s.repo.as_deref()));
        if it.kind() != Kind::Done {
            return it;
        }
        // what the agent returned, never `sum`: that is its last tool step, not the result
        let last = self.last.as_ref().and_then(|f| f(it.sid));
        it.summary = last
            .or_else(|| s.and_then(|s| s.lp.clone()))
            .map(|t| speakable(&t))
            .filter(|t| !t.is_empty());
        if let Some(s) = s {
            (it.fc, it.la, it.lr, it.tp, it.dur) = (s.fc, s.la, s.lr, s.tp, s.dur);
        }
        it
    }
}

fn lock(m: &Mutex<Mirror>) -> MutexGuard<'_, Mirror> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How a line names a session: its label with separators as spaces, else its number.
fn name(sid: u64, repo: Option<&str>) -> String {
    let n: String = repo
        .unwrap_or_default()
        .chars()
        .map(|c| if matches!(c, '-' | '_' | '.') { ' ' } else { c })
        .collect();
    let n = n.split_whitespace().collect::<Vec<_>>().join(" ");
    if n.is_empty() {
        format!("session {sid}")
    } else {
        n
    }
}

/// Adds `it` to the batch unless it repeats what is there; a request replaces its session's state.
fn add(batch: &mut Vec<Item>, it: Item) {
    if it.rid.is_some() {
        batch.retain(|b| !(b.rid.is_none() && b.sid == it.sid && b.kind().needs()));
    } else if batch.iter().any(|b| {
        b.sid == it.sid && (b.kind() == it.kind() || (it.kind().needs() && b.rid.is_some()))
    }) {
        return;
    }
    batch.push(it);
}

/// Runs the narrator on a registry snapshot and its updates; returns the intake and worker tasks.
pub fn start(
    snap: Vec<Session>,
    rx: broadcast::Receiver<Update>,
    cfg: Config,
    parts: Parts,
) -> (JoinHandle<()>, JoinHandle<()>) {
    let cfg = Arc::new(cfg);
    let mirror = Arc::new(Mutex::new(Mirror {
        sess: snap.into_iter().map(|s| (s.sid, s)).collect(),
        open: HashMap::new(),
        last: parts.last.clone(),
    }));
    let (tx, lines) = mpsc::unbounded_channel();
    let a = tokio::spawn(intake(rx, Arc::clone(&cfg), Arc::clone(&mirror), tx));
    let b = tokio::spawn(worker(lines, cfg, mirror, parts));
    (a, b)
}

async fn intake(
    mut rx: broadcast::Receiver<Update>,
    cfg: Arc<Config>,
    mirror: Arc<Mutex<Mirror>>,
    tx: mpsc::UnboundedSender<Vec<Item>>,
) {
    let mut batch: Vec<Item> = Vec::new();
    let mut due: Option<Instant> = None;
    loop {
        let got = match due {
            Some(t) => tokio::select! {
                r = rx.recv() => Some(r),
                () = tokio::time::sleep_until(t) => None,
            },
            None => Some(rx.recv().await),
        };
        match got {
            Some(Ok(u)) => {
                let Some(it) = lock(&mirror).observe(&u) else {
                    continue;
                };
                if if it.kind().needs() {
                    cfg.needs
                } else {
                    cfg.done
                } {
                    add(&mut batch, it);
                    due.get_or_insert_with(|| Instant::now() + cfg.window);
                }
            }
            Some(Err(broadcast::error::RecvError::Lagged(n))) => {
                tracing::debug!("narrator: missed {n} updates");
            }
            Some(Err(broadcast::error::RecvError::Closed)) => return,
            None => {
                due = None;
                let m = lock(&mirror);
                let items: Vec<Item> = std::mem::take(&mut batch)
                    .into_iter()
                    .filter(|it| !m.settled(it))
                    .map(|it| m.facts(it))
                    .collect();
                drop(m);
                if !items.is_empty() && tx.send(items).is_err() {
                    return;
                }
            }
        }
    }
}

/// The items still unanswered.
fn live(mirror: &Mutex<Mirror>, items: &[Item]) -> Vec<Item> {
    let m = lock(mirror);
    items.iter().filter(|it| !m.settled(it)).cloned().collect()
}

/// The single consumer: one line at a time, so two never overlap.
async fn worker(
    mut rx: mpsc::UnboundedReceiver<Vec<Item>>,
    cfg: Arc<Config>,
    mirror: Arc<Mutex<Mirror>>,
    parts: Parts,
) {
    while let Some(items) = rx.recv().await {
        let items = live(&mirror, &items);
        if items.is_empty() || cfg.speak_to.is_empty() {
            continue;
        }
        let t0 = Instant::now();
        let (mut text, mut source) = compose(&cfg, parts.writer.as_deref(), &items).await;
        let mut clip = synth(&*parts.voice, &text).await;
        let left = live(&mirror, &items);
        if left.is_empty() {
            tracing::info!(
                "narrator: dropped a line, its {} events settled",
                items.len()
            );
            continue;
        }
        if left.len() < items.len() {
            text = template(&left, cfg.private);
            source = Source::Template;
            clip = synth(&*parts.voice, &text).await;
        }
        let line = Line {
            text,
            clip,
            items: left
                .iter()
                .map(|it| Said {
                    sid: it.sid,
                    rid: it.rid,
                    kind: it.kind(),
                })
                .collect(),
            source,
            to: cfg.speak_to.clone(),
        };
        tracing::info!(
            "narrator: {} events, {:?} line, clip {}, ready in {} ms",
            line.items.len(),
            line.source,
            line.clip.is_some(),
            t0.elapsed().as_millis()
        );
        let rids: Vec<u64> = line.items.iter().filter_map(|s| s.rid).collect();
        let m = Arc::clone(&mirror);
        // stale once every request it names was answered; a line with none never is
        let stale = move || !rids.is_empty() && rids.iter().all(|r| !lock(&m).open.contains_key(r));
        if let Err(e) = parts.sink.play(&line, &stale).await {
            tracing::warn!("narrator: could not play a line: {e:#}");
        }
    }
}

async fn synth(voice: &dyn Voice, text: &str) -> Option<Vec<u8>> {
    match voice.synth(text).await {
        Ok(w) => Some(w),
        Err(e) => {
            tracing::warn!("narrator: no clip: {e:#}");
            None
        }
    }
}

/// The LLM's line if it is in time and grounded, else the template's.
async fn compose(cfg: &Config, writer: Option<&dyn Writer>, items: &[Item]) -> (String, Source) {
    if let Some(w) = writer {
        let f = facts(items, cfg.private);
        match timeout(cfg.llm_timeout, w.write(SYSTEM, &f)).await {
            Ok(Ok(raw)) => {
                let t = tidy(&raw);
                match grounded(&t, &f, items.len()) {
                    Ok(()) => return (t, Source::Llm),
                    Err(why) => tracing::info!("narrator: LLM line rejected ({why})"),
                }
            }
            Ok(Err(e)) => tracing::info!("narrator: LLM failed: {e:#}"),
            Err(_) => tracing::info!("narrator: LLM took over {:?}", cfg.llm_timeout),
        }
    }
    (template(items, cfg.private), Source::Template)
}

/// The events as the LLM reads them: one line each.
pub fn facts(items: &[Item], private: bool) -> String {
    let mut out = String::from("Events:\n");
    for it in items {
        let detail = it
            .detail
            .as_deref()
            .filter(|_| !private)
            .map(|d| clip(d, 160));
        out.push_str("- ");
        out.push_str(&it.name);
        match (it.kind(), detail) {
            (Kind::Question, Some(d)) => {
                let _ = write!(out, ": has a question: {d}");
            }
            (Kind::Question, None) => out.push_str(": has a question"),
            (Kind::Approval, Some(d)) => {
                let _ = write!(out, ": needs approval for: {d}");
            }
            (Kind::Approval, None) => out.push_str(": needs approval"),
            (Kind::Error, Some(d)) => {
                let _ = write!(out, ": hit an error: {d}");
            }
            (Kind::Error, None) => out.push_str(": hit an error"),
            (Kind::Done, _) => {
                out.push_str(": finished its turn");
                if let Some(n) = it.fc {
                    let _ = write!(out, ". files changed: {n}");
                }
                if let (Some(a), Some(r)) = (it.la, it.lr) {
                    let _ = write!(out, ". lines added: {a}, removed: {r}");
                }
                if let Some(p) = it.tp {
                    out.push_str(if p {
                        ". tests: passed"
                    } else {
                        ". tests: failed"
                    });
                }
                if let Some(m) = it.dur.map(|d| d / 60).filter(|&m| m > 0) {
                    let _ = write!(out, ". took: {m} minutes");
                }
                if let Some(s) = it.summary.as_deref().filter(|_| !private) {
                    let _ = write!(out, ". summary: {}", clip(s, SUMMARY_MAX));
                }
            }
        }
        out.push('\n');
    }
    out
}

/// The prose of a cleaned last message (LAST-MESSAGE.md §2.2) as running sentences: code, tables
/// and "… more lines" left out, list markers dropped, each line ended as a sentence. Words that are
/// paths or code go later, in [`clip`].
fn speakable(cleaned: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    for line in cleaned.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('…') || t.contains(" · ") || codeish(t) {
            continue;
        }
        let t = t.strip_prefix("• ").unwrap_or(t);
        let digits = t.chars().take_while(char::is_ascii_digit).count();
        let t = match t[digits..]
            .strip_prefix(". ")
            .or(t[digits..].strip_prefix(") "))
        {
            Some(rest) if digits > 0 => rest,
            _ => t,
        };
        let t = t.trim();
        if t.is_empty() {
            continue;
        }
        if t.ends_with(['.', '!', '?', ':', ';', ',']) {
            out.push(t.to_owned());
        } else {
            out.push(format!("{t}."));
        }
    }
    out.join(" ")
}

/// A line of code more than of prose: ends like a statement, or most of its words are code.
fn codeish(t: &str) -> bool {
    if t.ends_with(['{', '}', ';', '(', ')', '=']) && !t.ends_with(" )") {
        let words = t.split_whitespace().count();
        if words < 4 || t.ends_with(['{', '}', ';', '=']) {
            return true;
        }
    }
    let words: Vec<&str> = t.split_whitespace().collect();
    let code = words
        .iter()
        .filter(|w| w.contains(['/', '\\', '`', '{', '}', '<', '>', '=', '(', '_']))
        .count();
    words.len() >= 2 && code * 2 > words.len()
}

/// Agent text made speakable and cut to `max` chars: words that are file names, paths or code
/// ("usb.rs", "src/x", "`f()`") are left out.
fn clip(s: &str, max: usize) -> String {
    let s = s
        .split_whitespace()
        .filter(|w| {
            let w = w.trim_end_matches(['.', ',', '!', '?', ':', ';', ')']);
            !w.contains(['/', '\\', '`', '{', '}', '<', '>', '*', '#', '|', '_', '.'])
        })
        .collect::<Vec<_>>()
        .join(" ");
    if s.chars().count() <= max {
        return s;
    }
    let mut out: String = s.chars().take(max - 1).collect();
    out.push('…');
    out
}

/// The line the template writes; never fails.
pub fn template(items: &[Item], private: bool) -> String {
    let (needs, done): (Vec<&Item>, Vec<&Item>) = items.iter().partition(|it| it.kind().needs());
    let mut out = Vec::new();
    match needs.as_slice() {
        [] => {}
        [one] => out.push(single(one, private)),
        many => out.push(format!("{} need you.", names(many))),
    }
    match done.as_slice() {
        [] => {}
        [one] => out.push(single(one, private)),
        many => out.push(format!("{} finished.", names(many))),
    }
    out.join(" ")
}

fn single(it: &Item, private: bool) -> String {
    let n = &it.name;
    let d = it
        .detail
        .as_deref()
        .filter(|_| !private)
        .map(|d| clip(d, 120));
    match (it.kind(), d) {
        (Kind::Question, Some(q)) => format!("{n} asks: {q}"),
        (Kind::Question, None) => format!("{n} has a question."),
        (Kind::Approval, Some(t)) => format!("{n} needs approval for {t}."),
        (Kind::Approval, None) => format!("{n} needs approval."),
        (Kind::Error, _) => format!("{n} hit an error."),
        (Kind::Done, _) => {
            let mut stats = Vec::new();
            match it.fc {
                Some(1) => stats.push("1 file changed".to_owned()),
                Some(f) if f > 0 => stats.push(format!("{f} files changed")),
                _ => {}
            }
            match it.tp {
                Some(true) => stats.push("tests passed".to_owned()),
                Some(false) => stats.push("tests failed".to_owned()),
                None => {}
            }
            let head = if stats.is_empty() {
                format!("{n} finished.")
            } else {
                format!("{n} finished: {}.", stats.join(", "))
            };
            match it.summary.as_deref().filter(|_| !private).map(said) {
                Some(s) if !s.is_empty() => format!("{head} {s}"),
                _ => head,
            }
        }
    }
}

/// The start of what the agent returned, for the template: its first sentences up to
/// [`SAID_MAX`] chars, else the first [`SAID_MAX`] cut between words.
fn said(summary: &str) -> String {
    let s = clip(summary, SUMMARY_MAX);
    let mut end = 0;
    for (i, c) in s.char_indices() {
        if s[..i].chars().count() >= SAID_MAX {
            break;
        }
        if matches!(c, '.' | '!' | '?') && s[i + 1..].starts_with(' ')
            || i + c.len_utf8() == s.len()
        {
            end = i + c.len_utf8();
        }
    }
    if end > 0 {
        let t = s[..end].trim().trim_end_matches([',', ';', ':']);
        return if t.ends_with(['.', '!', '?', '…']) {
            t.to_owned()
        } else {
            format!("{t}.")
        };
    }
    let mut out = String::new();
    for w in s.split_whitespace() {
        if out.chars().count() + w.chars().count() + 1 > SAID_MAX {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    if out.is_empty() {
        out
    } else {
        format!("{}.", out.trim_end_matches([',', ';', ':']))
    }
}

/// "a", "a and b", "a, b and c", "a, b and 2 more"; each session once.
fn names(items: &[&Item]) -> String {
    let mut ns: Vec<&str> = Vec::new();
    for it in items {
        if !ns.contains(&it.name.as_str()) {
            ns.push(&it.name);
        }
    }
    match ns.as_slice() {
        [] => String::new(),
        [a] => (*a).to_owned(),
        [a, b] => format!("{a} and {b}"),
        [a, b, c] => format!("{a}, {b} and {c}"),
        [a, b, rest @ ..] => format!("{a}, {b} and {} more", rest.len()),
    }
}

/// The LLM's text without its reasoning, quotes or extra spaces.
fn tidy(raw: &str) -> String {
    let mut s = raw.to_owned();
    while let Some(a) = s.find("<think>") {
        match s[a..].find("</think>") {
            Some(b) => s.replace_range(a..a + b + "</think>".len(), ""),
            None => s.truncate(a),
        }
    }
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    s.trim_matches(|c| matches!(c, '"' | '\'' | '“' | '”'))
        .trim()
        .to_owned()
}

const NUMBER_WORDS: [&str; 21] = [
    "zero",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
    "thirteen",
    "fourteen",
    "fifteen",
    "sixteen",
    "seventeen",
    "eighteen",
    "nineteen",
    "twenty",
];

/// Checks the LLM's line against its facts: every number (digits or a word) and every capitalized
/// word inside a sentence must come from them (or be the count of events); no markup, nothing long.
pub fn grounded(text: &str, facts: &str, count: usize) -> Result<(), &'static str> {
    if text.is_empty() {
        return Err("empty");
    }
    if text.len() > MAX_LEN || text.split_whitespace().count() > MAX_WORDS {
        return Err("too long");
    }
    if text.contains([
        '/', '\\', '`', '{', '}', '<', '>', '*', '#', '[', ']', '|', '_',
    ]) {
        return Err("markup");
    }
    // a file name or a version ("usb.rs", "v1.2") reads badly aloud
    if text.split_whitespace().any(|w| {
        w.trim_end_matches(['.', ',', '!', '?', ':', ';'])
            .contains('.')
    }) {
        return Err("file name");
    }
    let words: std::collections::HashSet<String> = tokens(facts).map(str::to_lowercase).collect();
    let mut nums: Vec<u64> = words.iter().filter_map(|w| w.parse().ok()).collect();
    nums.extend(1..=count as u64);
    let mut start = true;
    for raw in text.split_whitespace() {
        for (i, t) in tokens(raw).enumerate() {
            let low = t.to_lowercase();
            if t.chars().all(|c| c.is_ascii_digit()) {
                if !t.parse().is_ok_and(|n: u64| nums.contains(&n)) {
                    return Err("number not in the facts");
                }
            } else if let Some(n) = NUMBER_WORDS.iter().position(|w| *w == low) {
                if !nums.contains(&(n as u64)) && n > 1 {
                    return Err("number not in the facts");
                }
            } else if (low.chars().any(|c| c.is_ascii_digit())
                || (t.chars().next().is_some_and(char::is_uppercase)
                    && !(start && i == 0)
                    && t != "I"))
                && !words.contains(&low)
            {
                return Err("name not in the facts");
            }
        }
        start = raw.ends_with(['.', '!', '?', ':']);
    }
    Ok(())
}

fn tokens(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
}

/// An OpenAI-compatible chat completions client on loopback (Ollama, llama.cpp, LM Studio).
#[derive(Debug)]
pub struct HttpWriter {
    addr: std::net::SocketAddr,
    host: String,
    path: String,
    model: String,
}

impl HttpWriter {
    /// `url` is `http://<loopback>[:port][/base]`; any other host is refused (local only).
    ///
    /// # Errors
    ///
    /// When the URL is not plain http or its host is not loopback.
    pub fn new(url: &str, model: &str) -> Result<HttpWriter> {
        let Some(rest) = url.strip_prefix("http://") else {
            bail!("the LLM URL must be http:// on loopback");
        };
        let (hostport, path) = rest.split_once('/').unwrap_or((rest, ""));
        let (host, port) = match hostport.rsplit_once(':') {
            Some((h, p)) if !h.ends_with(':') && p.chars().all(|c| c.is_ascii_digit()) => {
                (h, p.parse::<u16>().context("bad port in the LLM URL")?)
            }
            _ => (hostport, 80),
        };
        let ip: std::net::IpAddr = match host.trim_start_matches('[').trim_end_matches(']') {
            "localhost" => std::net::Ipv4Addr::LOCALHOST.into(),
            h => h
                .parse()
                .context("the LLM URL's host must be a loopback address")?,
        };
        if !ip.is_loopback() {
            bail!("the LLM URL's host is not loopback; the narrator stays local");
        }
        Ok(HttpWriter {
            addr: (ip, port).into(),
            host: hostport.to_owned(),
            path: format!("/{}", path.trim_end_matches('/')).replace("//", "/"),
            model: model.to_owned(),
        })
    }
}

#[async_trait]
impl Writer for HttpWriter {
    async fn write(&self, system: &str, facts: &str) -> Result<String> {
        let body = serde_json::json!({
            "model": self.model,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": facts},
            ],
            "stream": false,
            "temperature": 0.2,
            "max_tokens": 80,
        })
        .to_string();
        let path = format!("{}/chat/completions", self.path.trim_end_matches('/'));
        let req = format!(
            "POST {path} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.host,
            body.len()
        );
        let mut s = tokio::net::TcpStream::connect(self.addr).await?;
        s.write_all(req.as_bytes()).await?;
        let mut buf = Vec::new();
        s.take(1 << 20).read_to_end(&mut buf).await?;
        reply(&buf)
    }
}

/// The assistant's text from an HTTP/1.1 chat completions response.
fn reply(buf: &[u8]) -> Result<String> {
    let split = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .context("no end of headers")?;
    let head = String::from_utf8_lossy(&buf[..split]).to_ascii_lowercase();
    let mut body = buf[split + 4..].to_vec();
    let status = head.split_whitespace().nth(1).unwrap_or_default();
    if status != "200" {
        bail!("LLM answered HTTP {status}");
    }
    if head.contains("transfer-encoding: chunked") {
        body = unchunk(&body)?;
    }
    let v: serde_json::Value = serde_json::from_slice(&body).context("LLM reply is not JSON")?;
    v.pointer("/choices/0/message/content")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .context("LLM reply has no message")
}

fn unchunk(mut b: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let eol = b
            .windows(2)
            .position(|w| w == b"\r\n")
            .context("bad chunk")?;
        let size = std::str::from_utf8(&b[..eol])?
            .split(';')
            .next()
            .unwrap_or_default();
        let n = usize::from_str_radix(size.trim(), 16).context("bad chunk size")?;
        if n == 0 {
            return Ok(out);
        }
        let data = b.get(eol + 2..eol + 2 + n).context("short chunk")?;
        out.extend_from_slice(data);
        b = b.get(eol + 4 + n..).context("short chunk")?;
    }
}

static SEQ: AtomicU64 = AtomicU64::new(0);

fn scratch(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "agentlink-narrator-{}-{n}-{tag}.wav",
        std::process::id()
    ))
}

/// Runs `argv` with `path` appended and `input` on stdin; killed at `limit`.
async fn run(argv: &[String], path: &Path, input: Option<&str>, limit: Duration) -> Result<()> {
    let (cmd, args) = argv.split_first().context("no command")?;
    let mut child = tokio::process::Command::new(cmd)
        .args(args)
        .arg(path)
        .stdin(if input.is_some() {
            std::process::Stdio::piped()
        } else {
            std::process::Stdio::null()
        })
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("cannot run {cmd}"))?;
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        stdin.write_all(text.as_bytes()).await?;
    }
    let st = timeout(limit, child.wait())
        .await
        .with_context(|| format!("{cmd} took over {limit:?}"))??;
    if !st.success() {
        bail!("{cmd} failed: {st}");
    }
    Ok(())
}

/// TTS through a command (the Kokoro helper), else macOS `say`.
#[derive(Debug)]
struct CmdVoice {
    argv: Vec<String>,
    limit: Duration,
}

#[async_trait]
impl Voice for CmdVoice {
    async fn synth(&self, text: &str) -> Result<Vec<u8>> {
        let say: Vec<String> = [
            "say",
            "--file-format=WAVE",
            "--data-format=LEI16@22050",
            "-o",
        ]
        .map(str::to_owned)
        .into();
        let argv = if self.argv.is_empty() {
            &say
        } else {
            &self.argv
        };
        let path = scratch("tts");
        let r = run(argv, &path, Some(text), self.limit).await;
        let wav = r.and_then(|()| Ok(std::fs::read(&path)?));
        let _ = std::fs::remove_file(&path);
        let wav = wav?;
        if !wav.starts_with(b"RIFF") {
            bail!("the TTS did not write a WAV");
        }
        Ok(wav)
    }
}

/// Speaks a line on the devices it is routed to (say.rs); when none is linked, on `fallback`.
pub struct DeviceSink {
    pub hub: Arc<SayHub>,
    pub fallback: Option<Arc<dyn Sink>>,
}

impl std::fmt::Debug for DeviceSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceSink")
            .field("fallback", &self.fallback.is_some())
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl Sink for DeviceSink {
    async fn play(&self, line: &Line, stale: &(dyn Fn() -> bool + Send + Sync)) -> Result<()> {
        let outs = self.hub.speak(line, stale).await;
        if outs.is_empty() {
            if let Some(f) = &self.fallback {
                return f.play(line, stale).await;
            }
            tracing::info!("narrator: no device takes the line, and no fallback");
        } else {
            tracing::info!("narrator: line on {} devices: {outs:?}", outs.len());
        }
        Ok(())
    }
}

/// The PC's speakers: the fallback when no routed device is linked.
#[derive(Debug)]
struct Speaker {
    argv: Vec<String>,
}

#[async_trait]
impl Sink for Speaker {
    async fn play(&self, line: &Line, _: &(dyn Fn() -> bool + Send + Sync)) -> Result<()> {
        let Some(clip) = &line.clip else {
            return Ok(());
        };
        let path = scratch("play");
        std::fs::write(&path, clip)?;
        let r = run(&self.argv, &path, None, Duration::from_secs(120)).await;
        let _ = std::fs::remove_file(&path);
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentlink_proto::{AskQ, Attention, Clear, ClearWhy};
    use std::sync::atomic::AtomicUsize;

    fn up(sid: u64, repo: Option<&str>, st: SessState) -> Update {
        let mut s = Session::delta(sid);
        s.repo = repo.map(str::to_owned);
        s.st = Some(st);
        Update::Upsert(s)
    }

    fn att(rid: u64, sid: u64, kind: AttKind, title: &str) -> Update {
        Update::Attention(Attention {
            rid,
            sid,
            kind,
            title: Some(title.into()),
            text: None,
            opts: None,
            acts: vec![],
            exp: None,
            grant_mask: None,
            left: None,
            win: None,
            len: None,
            hush: None,
            rule: None,
            scope: None,
            wide: None,
            qs: None,
            rv: None,
            rl: None,
            note: None,
            la: None,
            lr: None,
        })
    }

    fn clear(rid: u64) -> Update {
        Update::Clear(Clear {
            rid,
            why: ClearWhy::AnsweredDev,
        })
    }

    struct FakeWriter {
        reply: Result<String, String>,
        delay: Duration,
        calls: AtomicUsize,
        seen: Mutex<Vec<(String, String)>>,
    }

    #[async_trait]
    impl Writer for FakeWriter {
        async fn write(&self, system: &str, facts: &str) -> Result<String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.seen
                .lock()
                .unwrap()
                .push((system.to_owned(), facts.to_owned()));
            tokio::time::sleep(self.delay).await;
            self.reply.clone().map_err(|e| anyhow::anyhow!(e))
        }
    }

    struct FakeVoice {
        delay: Duration,
    }

    #[async_trait]
    impl Voice for FakeVoice {
        async fn synth(&self, text: &str) -> Result<Vec<u8>> {
            tokio::time::sleep(self.delay).await;
            Ok(format!("RIFF{text}").into_bytes())
        }
    }

    #[derive(Default)]
    struct FakeSink {
        lines: Mutex<Vec<(Instant, Line)>>,
        busy: AtomicUsize,
        most: AtomicUsize,
        /// `stale()` as each line started and as it ended.
        stale: Mutex<Vec<(bool, bool)>>,
    }

    #[async_trait]
    impl Sink for FakeSink {
        async fn play(&self, line: &Line, stale: &(dyn Fn() -> bool + Send + Sync)) -> Result<()> {
            let at_start = stale();
            let n = self.busy.fetch_add(1, Ordering::SeqCst) + 1;
            self.most.fetch_max(n, Ordering::SeqCst);
            self.lines
                .lock()
                .unwrap()
                .push((Instant::now(), line.clone()));
            tokio::time::sleep(Duration::from_secs(4)).await;
            self.stale.lock().unwrap().push((at_start, stale()));
            self.busy.fetch_sub(1, Ordering::SeqCst);
            Ok(())
        }
    }

    struct Rig {
        tx: broadcast::Sender<Update>,
        sink: Arc<FakeSink>,
        writer: Option<Arc<FakeWriter>>,
        t0: Instant,
    }

    impl Rig {
        fn new(writer: Option<FakeWriter>, voice_delay: Duration, cfg: Config) -> Rig {
            Rig::with_last(writer, voice_delay, cfg, None)
        }

        fn with_last(
            writer: Option<FakeWriter>,
            voice_delay: Duration,
            cfg: Config,
            last: Option<LastFn>,
        ) -> Rig {
            let (tx, rx) = broadcast::channel(256);
            let sink = Arc::new(FakeSink::default());
            let writer = writer.map(Arc::new);
            let parts = Parts {
                writer: writer.clone().map(|w| w as Arc<dyn Writer>),
                last,
                voice: Arc::new(FakeVoice { delay: voice_delay }),
                sink: Arc::clone(&sink) as Arc<dyn Sink>,
            };
            start(Vec::new(), rx, cfg, parts);
            Rig {
                tx,
                sink,
                writer,
                t0: Instant::now(),
            }
        }

        fn send(&self, u: Update) {
            self.tx.send(u).unwrap();
        }

        fn lines(&self) -> Vec<(Duration, Line)> {
            let l = self.sink.lines.lock().unwrap();
            l.iter().map(|(t, l)| (*t - self.t0, l.clone())).collect()
        }
    }

    fn cfg() -> Config {
        Config {
            enabled: true,
            ..Config::default()
        }
    }

    fn llm(reply: &str) -> FakeWriter {
        FakeWriter {
            reply: Ok(reply.into()),
            delay: Duration::from_millis(300),
            calls: AtomicUsize::new(0),
            seen: Mutex::default(),
        }
    }

    async fn wait(s: u64) {
        tokio::time::sleep(Duration::from_secs(s)).await;
    }

    #[test]
    fn config_is_off_by_default_and_parsed() {
        assert!(!Config::parse("").enabled);
        let c = Config::parse(
            "# narrator\nenabled = true\nwindow_s = 99\nllm_model = qwen3:4b-instruct\n\
             llm_timeout_ms = 1500\ntts_cmd = uv run x.py\nspeak_to = watch, pi\n\
             speak = needs\nprivate = yes\nbogus = 1\n",
        );
        assert!(c.enabled && c.private && c.needs && !c.done);
        assert_eq!(c.window, Duration::from_secs(20)); // clamped to 10-20
        assert_eq!(c.llm_timeout, Duration::from_millis(1500));
        assert_eq!(c.tts_cmd, ["uv", "run", "x.py"]);
        assert_eq!(c.speak_to, ["watch", "pi"]);
        assert_eq!(Config::parse("speak_to = none").speak_to.len(), 0);
        assert!(!Config::parse("llm_url = off").llm_on());
    }

    #[test]
    fn llm_url_must_be_loopback() {
        HttpWriter::new("http://127.0.0.1:11434/v1", "m").unwrap();
        HttpWriter::new("http://localhost:11434/v1/", "m").unwrap();
        HttpWriter::new("http://[::1]:8080/v1", "m").unwrap();
        for bad in [
            "http://10.0.0.5:11434/v1",
            "http://127.0.0.1.example.com/v1",
            "https://127.0.0.1:11434/v1",
            "http://example.com/v1",
            "http://0.0.0.0:11434/v1",
        ] {
            assert!(HttpWriter::new(bad, "m").is_err(), "{bad}");
        }
        let w = HttpWriter::new("http://localhost:11434/v1/", "m").unwrap();
        assert_eq!((w.addr.port(), w.path.as_str()), (11434, "/v1"));
    }

    #[test]
    fn reply_reads_length_and_chunked_bodies() {
        let json = r#"{"choices":[{"message":{"role":"assistant","content":"hi there"}}]}"#;
        let plain = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{json}",
            json.len()
        );
        assert_eq!(reply(plain.as_bytes()).unwrap(), "hi there");
        let (a, b) = json.split_at(10);
        let chunked = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{a}\r\n{:x}\r\n{b}\r\n0\r\n\r\n",
            a.len(),
            b.len()
        );
        assert_eq!(reply(chunked.as_bytes()).unwrap(), "hi there");
        reply(b"HTTP/1.1 404 Not Found\r\n\r\n{}").unwrap_err();
    }

    #[tokio::test]
    async fn http_writer_talks_to_a_local_server() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = s.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let json = r#"{"choices":[{"message":{"content":"ok"}}]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{json}",
                json.len()
            );
            s.write_all(resp.as_bytes()).await.unwrap();
            req
        });
        let w = HttpWriter::new(&format!("http://127.0.0.1:{port}/v1"), "tiny").unwrap();
        assert_eq!(w.write("sys", "facts").await.unwrap(), "ok");
        let req = server.await.unwrap();
        assert!(req.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"));
        assert!(req.contains(r#""model":"tiny""#));
    }

    fn done_item() -> Item {
        Item {
            sid: 1,
            kind: Some(Kind::Done),
            name: "agentlink".into(),
            fc: Some(3),
            tp: Some(true),
            summary: Some("Fixed the USB timeout in usb.rs".into()),
            ..Item::default()
        }
    }

    #[test]
    fn grounding_keeps_names_and_numbers_to_the_facts() {
        let f = facts(&[done_item()], false);
        assert_eq!(
            grounded(
                "Agentlink finished, 3 files changed and tests passed.",
                &f,
                1
            ),
            Ok(())
        );
        assert_eq!(grounded("Agentlink fixed the USB timeout.", &f, 1), Ok(()));
        assert!(grounded("Agentlink changed 4 files.", &f, 1).is_err());
        assert!(grounded("Agentlink changed five files.", &f, 1).is_err());
        assert!(grounded("Done in agentlink, Bob says hi.", &f, 1).is_err());
        assert!(grounded("Agentlink edited src/usb.rs.", &f, 1).is_err());
        assert!(grounded("Agentlink fixed usb.rs today.", &f, 1).is_err());
        assert!(grounded("Agentlink **finished**.", &f, 1).is_err());
        assert!(grounded(&"word ".repeat(50), &f, 1).is_err());
        assert_eq!(
            tidy("<think>hmm</think>\n \"Agentlink finished.\" "),
            "Agentlink finished."
        );
        // private: no summary in the facts, so its words are no longer grounded
        assert!(f.contains("summary: Fixed the USB timeout in\n"), "{f}");
        let p = facts(&[done_item()], true);
        assert!(!p.contains("USB"));
        assert!(grounded("Agentlink fixed the USB timeout.", &p, 1).is_err());
    }

    #[test]
    fn templates_say_one_event_or_a_count() {
        assert_eq!(
            template(&[done_item()], false),
            "agentlink finished: 3 files changed, tests passed. Fixed the USB timeout in."
        );
        assert_eq!(
            template(&[done_item()], true),
            "agentlink finished: 3 files changed, tests passed."
        );
        let q = |sid, name: &str| Item {
            sid,
            kind: Some(Kind::Question),
            name: name.into(),
            detail: Some("Which port?".into()),
            ..Item::default()
        };
        assert_eq!(
            template(&[q(2, "smarti pi")], false),
            "smarti pi asks: Which port?"
        );
        assert_eq!(
            template(&[q(2, "smarti pi")], true),
            "smarti pi has a question."
        );
        assert_eq!(
            template(&[q(2, "pi"), q(3, "core"), done_item()], false),
            "pi and core need you. agentlink finished: 3 files changed, tests passed. Fixed the USB \
             timeout in."
        );
        assert_eq!(
            name(7, Some("m5-stopwatch_agentlink")),
            "m5 stopwatch agentlink"
        );
        assert_eq!(name(7, None), "session 7");
    }

    #[tokio::test(start_paused = true)]
    async fn events_in_one_window_make_one_line() {
        let r = Rig::new(
            Some(llm("Smarti pi needs approval and core finished.")),
            Duration::ZERO,
            cfg(),
        );
        r.send(up(1, Some("core"), SessState::Work)); // progress: not spoken
        r.send(att(10, 2, AttKind::Approval, "Run tests"));
        wait(5).await;
        r.send(up(1, None, SessState::Done));
        wait(30).await;
        let lines = r.lines();
        assert_eq!(lines.len(), 1, "{lines:?}");
        let (at, l) = &lines[0];
        assert_eq!(l.items.len(), 2);
        assert!(
            *at >= Duration::from_secs(15) && *at < Duration::from_secs(16),
            "{at:?}"
        );
        assert_eq!(l.to, ["watch"]);
        assert!(l.clip.is_some());
        // a later event opens a new window
        r.send(att(11, 2, AttKind::Question, "Which?"));
        wait(30).await;
        assert_eq!(r.lines().len(), 2);
    }

    /// The user's report: a computer-use session's finished line named its tools, not what it
    /// returned. A finished turn is told from its last message, never from its last tool step.
    #[tokio::test(start_paused = true)]
    async fn a_finished_turn_is_told_from_its_last_message_not_its_last_tool() {
        let msg = crate::lastmsg::clean(
            "## Result\n\nThe Settings window now shows Dark mode, and the Wi-Fi toggle is back \
             on. I left Bluetooth off as you asked.\n\n- Opened `System Settings.app`\n\
             - Checked the display panel\n\n```js\nawait cua.click({x: 10, y: 20});\n```\n\n\
             | Item | State |\n|---|---|\n| Wi-Fi | on |\n",
        );
        let last: LastFn = Arc::new(move |sid| (sid == 1).then(|| msg.clone()));
        let reply = "Desk finished: Dark mode is on and Wi-Fi is back on.";
        let r = Rig::with_last(
            Some(llm(reply)),
            Duration::ZERO,
            cfg(),
            Some(Arc::clone(&last)),
        );
        let mut d = Session::delta(1);
        (d.repo, d.st) = (Some("desk".into()), Some(SessState::Work));
        d.sum = Some("exec_js: cua.screenshot() computer use".into());
        d.lp = Some("Result".into());
        r.send(Update::Upsert(d));
        r.send(up(1, None, SessState::Done));
        wait(40).await;
        let lines = r.lines();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0].1.text, reply);
        assert_eq!(lines[0].1.source, Source::Llm);
        let seen = r.writer.as_ref().unwrap().seen.lock().unwrap().clone();
        let (system, f) = &seen[0];
        assert!(
            system.contains("concluded or returned") && system.contains("Never list the tools")
        );
        assert!(
            f.contains(
                "summary: Result. The Settings window now shows Dark mode, and the Wi-Fi toggle is \
                 back on. I left Bluetooth off as you asked. Opened System Checked the display panel."
            ),
            "{f}"
        );
        for tool in ["exec_js", "screenshot", "computer use", "cua", "click", "·"] {
            assert!(!f.contains(tool), "{tool} in {f}");
        }
        // the template, when the LLM is off or wrong, says it too
        let mut m = Mirror {
            last: Some(last),
            ..Mirror::default()
        };
        let mut d = Session::delta(1);
        (d.repo, d.sum) = (Some("desk".into()), Some("exec_js computer use".into()));
        m.observe(&Update::Upsert(d));
        let it = m.facts(Item {
            sid: 1,
            kind: Some(Kind::Done),
            ..Item::default()
        });
        assert_eq!(
            template(&[it], false),
            "desk finished. Result. The Settings window now shows Dark mode, and the Wi-Fi toggle \
             is back on. I left Bluetooth off as you asked. Opened System Checked the display panel."
        );
        // a question still says its question, and no message at all leaves the stats
        let q = m.facts(Item {
            sid: 1,
            kind: Some(Kind::Question),
            ..Item::default()
        });
        assert_eq!(q.summary, None);
        m.last = None;
        let it = m.facts(Item {
            sid: 1,
            kind: Some(Kind::Done),
            ..Item::default()
        });
        assert_eq!(template(&[it], false), "desk finished.");
    }

    #[test]
    fn grounding_accepts_the_words_of_the_last_message() {
        let it = Item {
            summary: Some(speakable(&crate::lastmsg::clean(
                "Merged the Kokoro voice into Narrator; latency is now 340 ms.",
            ))),
            ..done_item()
        };
        let f = facts(&[it], false);
        assert_eq!(
            grounded("Agentlink merged the Kokoro voice, latency 340 ms.", &f, 1),
            Ok(())
        );
        assert!(grounded("Agentlink merged the Piper voice.", &f, 1).is_err());
    }

    #[test]
    fn speakable_keeps_the_prose_of_a_final_message() {
        let msg = crate::lastmsg::clean(
            "I pushed the fix and the tests pass.\n\nWhat changed:\n1. The timeout now counts \
             from the last said\n2. A held line gets 30 s more\n\n```rust\nlet due = now + ms;\n\
             if x { y(); }\n```\n\nNext, install it",
        );
        assert_eq!(
            speakable(&msg),
            "I pushed the fix and the tests pass. What changed: The timeout now counts from the \
             last said. A held line gets 30 s more. Next, install it."
        );
        assert_eq!(
            said(&"word ".repeat(80)).split_whitespace().count(),
            32,
            "a long sentence is cut between words"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn progress_alone_is_never_spoken() {
        let r = Rig::new(None, Duration::ZERO, cfg());
        r.send(up(1, Some("core"), SessState::Start));
        r.send(up(1, None, SessState::Work));
        r.send(up(1, None, SessState::Idle));
        wait(60).await;
        assert_eq!(r.lines().len(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn input_and_its_request_are_one_event() {
        let r = Rig::new(None, Duration::ZERO, cfg());
        r.send(up(3, Some("pi"), SessState::Work));
        r.send(up(3, None, SessState::Input));
        r.send(att(30, 3, AttKind::Question, "Port?"));
        r.send(att(30, 3, AttKind::Question, "Port?")); // re-sent
        wait(30).await;
        let l = r.lines();
        assert_eq!(l.len(), 1);
        assert_eq!(
            l[0].1.items,
            [Said {
                sid: 3,
                rid: Some(30),
                kind: Kind::Question
            }]
        );
        assert_eq!(l[0].1.source, Source::Template);
        assert_eq!(l[0].1.text, "pi asks: Port?");
    }

    #[tokio::test(start_paused = true)]
    async fn an_ungrounded_slow_or_failed_llm_falls_back_to_the_template() {
        for w in [
            Some(llm("Core changed 42 files.")), // a number not in the facts
            Some(FakeWriter {
                reply: Ok("Core finished.".into()),
                delay: Duration::from_secs(30), // over llm_timeout
                calls: AtomicUsize::new(0),
                seen: Mutex::default(),
            }),
            Some(FakeWriter {
                reply: Err("connection refused".into()),
                delay: Duration::ZERO,
                calls: AtomicUsize::new(0),
                seen: Mutex::default(),
            }),
        ] {
            let r = Rig::new(w, Duration::ZERO, cfg());
            r.send(up(1, Some("core"), SessState::Work));
            r.send(up(1, None, SessState::Done));
            wait(40).await;
            let l = r.lines();
            assert_eq!(l.len(), 1);
            assert_eq!(l[0].1.source, Source::Template);
            assert_eq!(l[0].1.text, "core finished.");
            assert_eq!(r.writer.as_ref().unwrap().calls.load(Ordering::SeqCst), 1);
            // the fallback does not wait for the slow LLM
            assert!(l[0].0 < Duration::from_secs(20), "{:?}", l[0].0);
        }
        let r = Rig::new(Some(llm("Core finished its turn.")), Duration::ZERO, cfg());
        r.send(up(1, Some("core"), SessState::Done));
        wait(40).await;
        assert_eq!(r.lines()[0].1.source, Source::Llm);
        assert_eq!(r.lines()[0].1.text, "Core finished its turn.");
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_answered_before_it_is_spoken_is_dropped() {
        // answered inside the window
        let r = Rig::new(None, Duration::from_secs(3), cfg());
        r.send(att(10, 2, AttKind::Approval, "Run tests"));
        wait(5).await;
        r.send(clear(10));
        wait(30).await;
        assert_eq!(r.lines().len(), 0);
        // answered while its clip was being made
        r.send(att(11, 2, AttKind::Approval, "Run tests"));
        wait(16).await; // the window closed; synthesis takes 3 s
        r.send(clear(11));
        wait(30).await;
        assert_eq!(r.lines().len(), 0);
        // one of two answered: the rest is spoken from the template
        let r = Rig::new(
            Some(llm("pi and core need approval.")),
            Duration::from_secs(3),
            cfg(),
        );
        r.send(up(2, Some("pi"), SessState::Work));
        r.send(up(4, Some("core"), SessState::Work));
        r.send(att(12, 2, AttKind::Approval, "Run tests"));
        r.send(att(13, 4, AttKind::Approval, "Push"));
        wait(16).await;
        r.send(clear(12));
        wait(30).await;
        let l = r.lines();
        assert_eq!(l.len(), 1);
        assert_eq!(
            l[0].1.items,
            [Said {
                sid: 4,
                rid: Some(13),
                kind: Kind::Approval
            }]
        );
        assert_eq!(
            (l[0].1.source, l[0].1.text.as_str()),
            (Source::Template, "core needs approval for Push.")
        );
        // a session that left input or error without a request settles too
        let r = Rig::new(None, Duration::ZERO, cfg());
        r.send(up(5, Some("x"), SessState::Error));
        wait(5).await;
        r.send(up(5, None, SessState::Work));
        wait(30).await;
        assert_eq!(r.lines().len(), 0);
    }

    /// A line already playing is told once its requests settle, so a device can withdraw it; a
    /// line that names no request never goes stale.
    #[tokio::test(start_paused = true)]
    async fn a_playing_line_goes_stale_when_its_requests_settle() {
        let r = Rig::new(None, Duration::ZERO, cfg());
        r.send(att(20, 2, AttKind::Approval, "Run tests"));
        while r.lines().is_empty() {
            wait(1).await;
        }
        r.send(clear(20));
        wait(10).await;
        r.send(up(3, Some("core"), SessState::Work));
        r.send(up(3, None, SessState::Done));
        wait(30).await;
        assert_eq!(r.lines().len(), 2);
        assert_eq!(
            *r.sink.stale.lock().unwrap(),
            [(false, true), (false, false)]
        );
    }

    /// No device in the route: the line plays on the fallback, unless there is none.
    #[tokio::test]
    async fn with_no_device_linked_the_line_plays_on_the_fallback() {
        let line = Line {
            text: "Core finished.".into(),
            clip: None,
            items: vec![],
            source: Source::Template,
            to: vec!["watch".into()],
        };
        let pc = Arc::new(FakeSink::default());
        let hub = Arc::new(SayHub::default());
        let sink = DeviceSink {
            hub: Arc::clone(&hub),
            fallback: Some(Arc::clone(&pc) as Arc<dyn Sink>),
        };
        sink.play(&line, &|| false).await.unwrap();
        assert_eq!(pc.lines.lock().unwrap().len(), 1);
        let quiet = DeviceSink {
            hub,
            fallback: None,
        };
        quiet.play(&line, &|| false).await.unwrap();
        assert_eq!(pc.lines.lock().unwrap().len(), 1);
        assert!(!Config::parse("fallback = none").fallback);
        assert!(Config::parse("fallback = pc").fallback && Config::default().fallback);
    }

    #[tokio::test(start_paused = true)]
    async fn lines_never_overlap() {
        let r = Rig::new(
            Some(llm("Core needs you.")),
            Duration::from_millis(500),
            cfg(),
        );
        for i in 0..6u64 {
            r.send(up(100 + i, Some("core"), SessState::Work));
            r.send(att(i + 1, 100 + i, AttKind::Question, "Go?"));
            wait(16).await; // each its own window; the sink takes 4 s, so they queue
        }
        wait(120).await;
        let l = r.lines();
        assert_eq!(l.len(), 6);
        assert_eq!(r.sink.most.load(Ordering::SeqCst), 1);
        for w in l.windows(2) {
            assert!(w[1].0.checked_sub(w[0].0).unwrap() >= Duration::from_secs(4));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn speak_filters_kinds_and_an_empty_route_is_silent() {
        let mut c = cfg();
        c.done = false;
        let r = Rig::new(None, Duration::ZERO, c);
        r.send(up(1, Some("core"), SessState::Done));
        wait(30).await;
        assert_eq!(r.lines().len(), 0);
        r.send(up(1, None, SessState::Error));
        wait(30).await;
        assert_eq!(r.lines().len(), 1);
        let mut c = cfg();
        c.speak_to.clear();
        let r = Rig::new(None, Duration::ZERO, c);
        r.send(up(1, Some("core"), SessState::Done));
        wait(30).await;
        assert_eq!(r.lines().len(), 0);
    }

    /// Issue 20261218-cda4: a coordinator shown busy for its child and back to its own done has not
    /// finished a turn; its own turn ending under the roll-up has.
    #[test]
    fn a_coordinator_back_to_its_own_done_is_no_finished_turn() {
        use crate::registry::{HostCtx, Registry, SessionEvent, SessionPatch, Via};
        let reg = Registry::new(crate::trace::Trace::null());
        let put = |key: &str, st: SessState, parent: Option<&str>| {
            let mut p = SessionPatch::new(agentlink_proto::Agent::Copilot);
            (p.state, p.parent) = (Some(st), parent.map(str::to_owned));
            p.nested = parent.is_some();
            reg.apply(SessionEvent::Update {
                key: key.into(),
                via: Via::Local,
                patch: p,
                ctx: HostCtx::default(),
            });
        };
        let (snap, mut rx) = reg.subscribe();
        assert!(snap.is_empty());
        let mut m = Mirror::default();
        let mut said = |rx: &mut broadcast::Receiver<Update>| {
            let mut out = Vec::new();
            while let Ok(u) = rx.try_recv() {
                out.extend(m.observe(&u).map(|it| (it.sid, it.kind())));
            }
            out
        };
        put("coord", SessState::Done, None);
        let coord = reg.sid_of("coord").unwrap();
        assert_eq!(said(&mut rx), [(coord, Kind::Done)], "its own end");
        put("kid", SessState::Work, Some("coord"));
        put("kid", SessState::Idle, Some("coord"));
        assert!(said(&mut rx).is_empty(), "back to done: nothing to say");
        put("kid", SessState::Work, Some("coord"));
        put("coord", SessState::Work, None);
        put("coord", SessState::Done, None);
        put("kid", SessState::Idle, Some("coord"));
        assert_eq!(
            said(&mut rx),
            [(coord, Kind::Done)],
            "its own turn ended meanwhile"
        );
    }

    #[test]
    fn questions_take_the_first_asked_question() {
        let mut m = Mirror::default();
        let Update::Attention(mut a) = att(5, 1, AttKind::Question, "Ask") else {
            unreachable!()
        };
        a.qs = Some(vec![AskQ {
            h: "Port".into(),
            q: "Which port?".into(),
            o: vec![],
            m: None,
            qk: None,
            df: None,
            dt: None,
            ot: None,
        }]);
        let it = m.observe(&Update::Attention(a)).unwrap();
        assert_eq!(it.detail.as_deref(), Some("Which port?"));
    }

    /// The real LLM and TTS from `~/.agentlink/narrator`, without the daemon: `cargo test -p
    /// agentlink-core narrator_setup -- --ignored --nocapture` (NARRATOR.md). Plays the line when
    /// `NARRATOR_PLAY=1`.
    #[tokio::test]
    #[ignore = "needs the local LLM and TTS"]
    async fn narrator_setup() {
        let cfg = Config::load();
        let w = HttpWriter::new(&cfg.llm_url, &cfg.llm_model).unwrap();
        let items = [
            done_item(),
            Item {
                sid: 2,
                rid: Some(9),
                kind: Some(Kind::Question),
                name: "smarti pi".into(),
                detail: Some("Which port should the dashboard use?".into()),
                ..Item::default()
            },
        ];
        let t0 = std::time::Instant::now();
        let (text, source) = compose(&cfg, Some(&w), &items).await;
        println!("{source:?} in {} ms: {text}", t0.elapsed().as_millis());
        let v = CmdVoice {
            argv: cfg.tts_cmd.clone(),
            limit: cfg.tts_timeout,
        };
        let t0 = std::time::Instant::now();
        let wav = v.synth(&text).await.unwrap();
        println!(
            "clip {} bytes in {} ms",
            wav.len(),
            t0.elapsed().as_millis()
        );
        if std::env::var("NARRATOR_PLAY").is_ok_and(|v| v == "1") {
            let line = Line {
                text,
                clip: Some(wav),
                items: vec![],
                source,
                to: cfg.speak_to.clone(),
            };
            Speaker {
                argv: cfg.play_cmd.clone(),
            }
            .play(&line, &|| false)
            .await
            .unwrap();
        }
    }
}
