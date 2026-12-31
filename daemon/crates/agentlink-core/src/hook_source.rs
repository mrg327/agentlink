//! `AgentSource` fed by `agentlink-hook` over the IPC socket. Also answers control
//! requests (`{"ctl":"status"}`) from the CLI on the same socket.
//!
//! Hook line: `{"agent","event","ts","cwd","env":{..},"ppid","tty","pids":[..],"payload":{..}}`.
//! `cwd` is the hook process's; the agent's own cwd, when sent, is `payload.cwd`.
//!
//! A line with `"await": {"wait_ms": N}` is a blocking permission or question hook: it is
//! opened on the approval broker and the connection stays up until a device answers or the
//! window runs out, then one reply line goes back (`{"decision": "allow"|"deny"|"none", ..}`).
//! The window is the daemon's (`window::answer_window`, ANSWER-WINDOW.md). A hook that says
//! `"window": true` (agentlink-hook 0.11 and later) first gets `{"window_ms": N}` and then a blank
//! keepalive line every second, so a hook that Claude Code killed is noticed and its card leaves
//! the watch; an older hook gets the decision line only, never later than its own `wait_ms`.
//! Any other event from the same session, except a notification, settles what was pending
//! there ("first answer wins": the terminal got there first).
//!
//! In a terminal, Copilot's prompts are opened as cards by `prompt`, which types a device answer into
//! the terminal. A Copilot session with no terminal (the desktop app) is answered through its blocking
//! `permissionRequest` hook instead, held only for the calls `copilot_desktop` expects to prompt.
//!
//! The same line protocol is spoken on the remote sockets (see `remote`), after an auth line.

use crate::broker::{request_of, Broker, Outcome};
use crate::copilot_state;
use crate::ipc;
use crate::jobs::Jobs;
use crate::module::Ctl;
use crate::presence::Here;
use crate::prompt;
use crate::registry::{
    clip, HostCtx, LastMsg, Registry, SessionEvent, SessionPatch, Step, Turn, Via,
};
use crate::remote;
use crate::source::AgentSource;
use crate::trace::{Dir, Trace};
use agentlink_proto::{Agent, ClearWhy, InputSub, SessState};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, Lines,
};

pub type StatusFn = Arc<dyn Fn() -> Value + Send + Sync>;

/// How often a waiting hook that understands it gets a blank keepalive line.
const KEEPALIVE: Duration = Duration::from_secs(1);

/// How often sessions nobody will end are looked for, and how long one may rest first (issue 14).
const PRUNE_EVERY: Duration = Duration::from_secs(60);
const MAX_IDLE_S: u64 = 12 * 3600;

/// Whether Copilot dropped (archived or deleted) the session behind `ctx`: the session-state
/// directory its record was read from is gone, or the process that held it died (so a session
/// killed mid-turn is not shown working for ever).
fn copilot_gone(ctx: &HostCtx) -> bool {
    ctx.state.as_deref().is_some_and(|d| {
        copilot_state::gone(d) || copilot_state::abandoned(d, copilot_state::pid_alive)
    })
}

/// Puts back the Copilot app sessions that are open (issue 14): they lost their place when the
/// daemon restarted and come back on their own only at their next hook. Each is shown as the end
/// of its `events.jsonl` leaves it (working mid-turn, else idle), with its app name and inbox, as
/// its hooks would show it; a session already known is left alone.
pub(crate) fn rediscover(registry: &Registry, root: &std::path::Path, alive: impl Fn(u32) -> bool) {
    let max_idle = Duration::from_secs(MAX_IDLE_S);
    let open =
        copilot_state::open_app_sessions(root, std::time::SystemTime::now(), max_idle, alive);
    // the least recent first, so the most recent gets the highest sid
    for o in open.into_iter().rev() {
        let key = format!("copilot:{}", o.id);
        if registry.sid_of(&key).is_some() {
            continue;
        }
        let mut p = SessionPatch::new(Agent::Copilot);
        let a = copilot_state::activity(&o.dir);
        p.state = Some(match a.doing {
            copilot_state::Doing::Resting => SessState::Idle,
            copilot_state::Doing::Working => SessState::Work,
            copilot_state::Doing::Approval | copilot_state::Doing::Question => SessState::Input,
        });
        p.sub = match a.doing {
            copilot_state::Doing::Approval => Some(InputSub::Approval),
            copilot_state::Doing::Question => Some(InputSub::Question),
            _ => None,
        };
        if let Some(tool) = a.tool {
            p.summary = Some(step_summary(&tool, &json!({ "toolArgs": a.args })));
            p.tool = Some(tool);
        }
        // seen since its last turn ended, as kept across the restart (a later turn is unread)
        p.seen =
            Some(a.doing == copilot_state::Doing::Resting && registry.seen_since(&key, a.ended_ms));
        let fallback = o.cwd.as_deref().and_then(repo_of);
        p.repo = o.ws.name.or_else(|| o.ws.repo.clone()).or(fallback);
        p.branch = o.ws.repo;
        copilot_gauges(&mut p, &o.dir, chrono::Utc::now().timestamp_millis());
        let first = copilot_state::first_prompt(&o.dir);
        p.nested = first.as_deref().is_some_and(marked);
        p.parent = first
            .as_deref()
            .and_then(coordinator)
            .map(|id| format!("copilot:{id}"));
        let ctx = HostCtx {
            cwd: o.cwd,
            inbox: Some(key.clone()),
            state: Some(o.dir),
            ..HostCtx::default()
        };
        tracing::info!("hooks: found open Copilot app session {key} again");
        registry.apply(SessionEvent::Update {
            key,
            via: Via::Local,
            patch: p,
            ctx,
        });
    }
}

/// How often sessions not yet seen are checked against the window the user is looking at.
const SEEN_EVERY: Duration = Duration::from_secs(5);

/// Marks session `sid` seen when presence says its window is in front of the user (presence.rs:
/// on macOS that is a kitty terminal only; a Copilot app chat cannot be told apart).
async fn mark_if_focused(registry: Arc<Registry>, sid: u64) {
    let Some(ctx) = registry.host_ctx(sid) else {
        return;
    };
    let (here, ..) = crate::presence::global().here_async(Some(ctx)).await;
    if here == crate::presence::Here::Focused {
        registry.mark_seen(sid);
    }
}

/// Whether a prompt is the user's own: the Copilot app also submits messages from other sessions,
/// notifications and reminders as prompts, and Claude Code those of its background tasks. A message
/// sent from a device to an idle Claude session (`rewake`) is the user's, but does not mean that they
/// are at the computer. A hook without the prompt text counts as the user's.
fn typed_by_user(payload: &Value) -> bool {
    if payload["rewake"] == true {
        return false;
    }
    let Some(text) = payload["prompt"].as_str() else {
        return true;
    };
    let text = text.trim_start();
    let text = text.strip_prefix("[[PLAN]]").unwrap_or(text).trim_start();
    ![
        "<cross_session_message",
        "<system_notification",
        "<system_reminder",
        "<task-notification>",
    ]
    .iter()
    .any(|tag| text.starts_with(tag))
}

/// Whether a prompt is the one the Copilot app starts a Project's child session with, or a message
/// a coordinator forwards to it: the session is nested (nested.rs). The app adds a
/// `<copilot_coordinated_child>` block (from app 1.0.119); before that, only a forwarded
/// `<cross_session_message>` with `forwarded_from_coordinator: true` told it. The markers must start
/// a line, so a prompt that only talks about them does not count. The prompt in `events.jsonl`
/// (`transformedContent`) leads with one-line blocks such as `<current_datetime>`, which are skipped.
pub(crate) fn marked(prompt: &str) -> bool {
    let one_line_block = |l: &str| l.starts_with('<') && l.ends_with('>') && l.contains("</");
    let mut lines = prompt.lines().map(str::trim);
    let forwarded = lines
        .clone()
        .find(|l| !l.is_empty() && !one_line_block(l))
        .is_some_and(|l| l.starts_with("<cross_session_message"));
    lines.any(|l| {
        l.starts_with("<copilot_coordinated_child>")
            || (forwarded && l == "forwarded_from_coordinator: true")
    })
}

/// The Copilot session id of the coordinator that sent a nested session's prompt: the
/// `from_session_id` (else `from_project_session_id`; the app sets both to its Copilot session id)
/// of its `<cross_session_message>`. `None` for a prompt that is not [`marked`].
pub(crate) fn coordinator(prompt: &str) -> Option<String> {
    if !marked(prompt) {
        return None;
    }
    let block = prompt
        .lines()
        .map(str::trim)
        .skip_while(|l| !l.starts_with("<cross_session_message"))
        .take_while(|l| *l != "</cross_session_message>");
    let mut ids = (None, None);
    for l in block {
        if let Some(id) = l.strip_prefix("from_session_id:") {
            ids.0.get_or_insert(id.trim());
        } else if let Some(id) = l.strip_prefix("from_project_session_id:") {
            ids.1.get_or_insert(id.trim());
        }
    }
    let id = ids.0.or(ids.1)?;
    (!id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        .then(|| id.to_owned())
}

pub struct HookSource {
    pub socket: PathBuf,
    pub remote_socket: PathBuf,
    pub token_file: PathBuf,
    /// Directory of the attach sockets.
    pub home: PathBuf,
    pub trace: Trace,
    pub status: StatusFn,
    pub broker: Arc<Broker>,
    pub jobs: Arc<Jobs>,
    /// The device modules: control requests core does not know go to them (bench, …).
    pub modules: crate::ctx::Modules,
    /// Firmware updates (`{"ctl":"ota"}`).
    pub ota: Arc<crate::ota::Ota>,
}

/// What every connection handler needs.
pub struct ConnEnv {
    pub registry: Arc<Registry>,
    pub broker: Arc<Broker>,
    pub trace: Trace,
    pub status: StatusFn,
    pub token_file: PathBuf,
    pub home: PathBuf,
    pub jobs: Arc<Jobs>,
    /// The device modules: control requests core does not know go to them (bench, …).
    pub modules: crate::ctx::Modules,
    /// Firmware updates (`{"ctl":"ota"}`).
    pub ota: Arc<crate::ota::Ota>,
}

/// Which socket a connection came in on.
#[derive(Clone, Copy)]
pub enum Peer {
    Local,
    /// `attach` is the attach socket's id; `None` for `remote.sock`.
    Remote {
        attach: Option<u64>,
    },
}

#[async_trait]
impl AgentSource for HookSource {
    fn name(&self) -> &'static str {
        "hooks"
    }

    async fn run(self: Box<Self>, registry: Arc<Registry>) -> anyhow::Result<()> {
        let listener = ipc::bind(&self.socket)?;
        tracing::info!("hook socket listening on {}", self.socket.display());
        let env = Arc::new(ConnEnv {
            registry,
            broker: self.broker,
            trace: self.trace,
            status: self.status,
            token_file: self.token_file,
            home: self.home,
            jobs: self.jobs,
            modules: self.modules,
            ota: self.ota,
        });
        if let Some(root) = copilot_state::root(&std::collections::BTreeMap::new()) {
            rediscover(&env.registry, &root, copilot_state::pid_alive);
        }
        remote::spawn_remote_socket(&self.remote_socket, env.clone());
        let reg = Arc::clone(&env.registry);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(SEEN_EVERY);
            loop {
                tick.tick().await;
                for (sid, _) in reg.unseen() {
                    mark_if_focused(Arc::clone(&reg), sid).await;
                }
            }
        });
        let reg = Arc::clone(&env.registry);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(PRUNE_EVERY);
            loop {
                tick.tick().await;
                reg.prune(crate::registry::now_unix(), MAX_IDLE_S, copilot_gone);
            }
        });
        loop {
            let stream = listener.accept().await?;
            tokio::spawn(handle_conn(stream, env.clone(), Peer::Local));
        }
    }
}

pub async fn handle_conn<S>(stream: S, env: Arc<ConnEnv>, peer: Peer)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let ConnEnv {
        registry,
        broker,
        trace,
        status,
        jobs,
        ..
    } = &*env;
    let (r, mut w) = tokio::io::split(stream);
    let mut lines = BufReader::new(r).lines();
    let via = match peer {
        Peer::Local => Via::Local,
        Peer::Remote { attach } => match remote::authenticate(&mut lines, &env, attach).await {
            Some(via) => via,
            None => return,
        },
    };
    let src = if via == Via::Local { "hook" } else { "remote" };
    let prompts = prompt::Env::system(registry.clone(), broker.clone(), trace.clone());
    let mut attach_guard = None;
    let mut pair_guard = None;
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            // a malformed shell line may still hold the command line, a Stop line the agent's message
            let line = if line.contains("\"shell\"")
                || line.contains("last_assistant_message")
                || line.contains("agentlink_atts")
            {
                "<private>".into()
            } else {
                line
            };
            trace.record(
                src,
                Dir::In,
                "invalid_json",
                None,
                None,
                Value::String(line),
                None,
            );
            continue;
        };
        if v["ack"] == true && v.get("event").is_none() {
            continue; // a confirmation that came after ACK_WAIT: its line is back in the inbox
        }
        if v.get("ctl").is_some() && via != Via::Local {
            trace.record(src, Dir::Internal, "ctl_ignored", None, None, v, None);
            continue;
        }
        let reply = match v.get("ctl").and_then(Value::as_str) {
            Some("status") => Some(status()),
            Some("graph") => Some(graph_reply(registry, &v)),
            Some("remote_attach") => {
                let (reply, guard) = remote::open_attach(&env, &v);
                attach_guard = guard.or(attach_guard); // dropping the old guard closes it
                Some(reply)
            }
            // core's BLE transport: the devices it sees, and the pairing window (ble/seen.rs)
            Some("ble_seen") => Some(crate::ble::seen::json()),
            Some("ble_pair") => {
                let (reply, guard) = crate::ble::seen::want(
                    crate::ble::seen::Want {
                        name: v["name"].as_str().map(str::to_owned),
                        addr: v["addr"].as_str().map(str::to_owned),
                    },
                    v["bonding"] == true,
                );
                // the window lasts while this connection stays open: a CLI that exits, is
                // stopped or is killed closes it
                pair_guard = Some(guard);
                Some(reply)
            }
            // a firmware update (ota.rs, `agentlink ota`): runs while the connection stays open,
            // one progress line per event; closing it stops the update
            Some("ota") => match crate::ota::Request::from_json(&v) {
                Some(r) => {
                    let ota = Arc::clone(&env.ota);
                    stream_run(
                        move |tx| async move { ota.run(r, tx).await },
                        &mut lines,
                        &mut w,
                    )
                    .await;
                    continue;
                }
                None => Some(json!({"ota": "error", "msg": "missing path"})),
            },
            // a device module's request (`bench`, …)
            Some(name) => match env.modules.ctl(name, &v) {
                Some(Ctl::Reply(reply)) => Some(reply),
                Some(Ctl::Stream(start)) => {
                    stream_run(start, &mut lines, &mut w).await;
                    continue;
                }
                None => None,
            },
            None => None,
        };
        if let Some(reply) = reply {
            let _ = w.write_all(format!("{reply}\n").as_bytes()).await;
            continue;
        }
        let event = v["event"].as_str().unwrap_or("?").to_owned();
        let mut traced = v.clone();
        crate::trace::redact_hook(&mut traced);
        trace.record(src, Dir::In, &event, None, None, traced, None);
        if v["agent"].as_str() == Some("shell") {
            // Jobs (jobs.rs) are this machine's own shells; a remote host's are not offered.
            if via == Via::Local {
                jobs.on_line(&v);
            }
            continue;
        }
        if event.eq_ignore_ascii_case("statusline") {
            on_statusline(registry, &v, &via);
            continue;
        }
        let key = session_key(&v, &via);
        registry.graph_line(&v, &via);
        let copilot = v["agent"].as_str() == Some("copilot");
        let lower = event.to_ascii_lowercase();
        if let (Some(key), "idle", Some("claude")) = (&key, lower.as_str(), v["agent"].as_str()) {
            // the background hook of an idle desktop session: it waits for a message. News only to a
            // daemon that started since the session's last turn
            if claude_desktop(&v, &via) {
                if registry.sid_of(key).is_none() {
                    if let Some(ev) = to_session_event(&v, &via) {
                        registry.apply(ev);
                    }
                }
                idle_reply(&env, &v, key, &mut w, &mut lines).await;
            }
            continue;
        }
        // Copilot's permissionRequest fires for every tool call: held or let through at once
        let verdict = match &key {
            Some(key) if copilot && lower == "permissionrequest" => {
                let verdict = crate::copilot_desktop::global().request(
                    key,
                    &v["payload"],
                    !v["tty"].is_null(),
                    broker.devices(),
                );
                trace.record(
                    src,
                    Dir::Internal,
                    "copilot_permission",
                    None,
                    None,
                    json!({"verdict": format!("{verdict:?}")}),
                    None,
                );
                Some(verdict)
            }
            Some(key) if copilot => {
                if let Some(lesson) =
                    crate::copilot_desktop::global().on_line(key, &lower, &v["payload"])
                {
                    trace.record(
                        src,
                        Dir::Internal,
                        "copilot_lesson",
                        None,
                        None,
                        json!({"lesson": format!("{lesson:?}")}),
                        None,
                    );
                }
                None
            }
            _ => None,
        };
        let held = verdict == Some(crate::copilot_desktop::Verdict::Hold);
        let ev = if held {
            let mut v = v.clone();
            v["held"] = json!(true);
            to_session_event(&v, &via)
        } else {
            to_session_event(&v, &via)
        };
        if let Some(ev) = ev {
            let finished = match &ev {
                SessionEvent::Update { key, patch, .. }
                    if via == Via::Local
                        && matches!(patch.state, Some(SessState::Done | SessState::Error)) =>
                {
                    Some(key.clone())
                }
                _ => None,
            };
            registry.apply(ev);
            // a turn that ends in front of the user is read as it ends
            if let Some(sid) = finished.and_then(|k| registry.sid_of(&k)) {
                tokio::spawn(mark_if_focused(Arc::clone(registry), sid));
            }
        }
        if let Some(crate::copilot_desktop::Verdict::Pass(_)) = verdict {
            if v["await"]["wait_ms"].as_u64().is_some() {
                let reply = format!(
                    "{}\n",
                    serde_json::to_string(&Outcome::NONE).unwrap_or_default()
                );
                let _ = w.write_all(reply.as_bytes()).await;
            }
            continue;
        }
        if event.eq_ignore_ascii_case("subagentstop") {
            continue; // a sub-agent ended: only the graph cares, the parent's cards stay
        }
        // Copilot's ask_user waits on its preToolUse: held for the watch with no terminal to type
        // the answer into (LAST-MESSAGE.md §3.4), or when the terminal cannot type a field of the
        // form (a multi-select); otherwise released at once and typed as before
        let ask_user = copilot
            && lower == "pretooluse"
            && v["payload"]["toolName"].as_str() == Some("ask_user");
        let mut wait = v["await"]["wait_ms"].as_u64();
        let untyped_form =
            ask_user && !v["tty"].is_null() && !prompt::typed_form(&v["payload"]["toolArgs"]);
        if ask_user
            && wait.is_some()
            && !((v["tty"].is_null() || untyped_form) && broker.devices() > 0)
        {
            let reply = format!(
                "{}\n",
                serde_json::to_string(&Outcome::NONE).unwrap_or_default()
            );
            let _ = w.write_all(reply.as_bytes()).await;
            wait = None;
        }
        let Some(wait) = wait else {
            // The terminal moved on: whatever this session had pending was answered there.
            // A notification is not a move: it may be the very prompt the card is about.
            if let Some(key) = &key {
                // Claude names the tool `tool_name`, Copilot `toolName`
                let tool = v["payload"]["tool_name"]
                    .as_str()
                    .or_else(|| v["payload"]["toolName"].as_str());
                if parent_of(&v).is_some() {
                    // A sub-agent moving on says nothing about the parent's open cards; its own
                    // tool ending answers only a card for that tool.
                    if event.to_ascii_lowercase().starts_with("posttooluse") && tool.is_some() {
                        broker.cancel_session(key, tool);
                    }
                    continue;
                }
                if !event.eq_ignore_ascii_case("notification") {
                    broker.cancel_session(
                        key,
                        if event.eq_ignore_ascii_case("posttooluse") {
                            tool
                        } else {
                            None
                        },
                    );
                }
                prompt::on_event(&prompts, &v, key);
                if lower == "sessionend" {
                    crate::inbox::global().remove(key);
                }
                if lower == "userpromptsubmitted" {
                    // a new turn: a Stop for the last one is spent
                    crate::inbox::global().clear_stop(key);
                }
                let desktop = copilot && v["tty"].is_null() && via == Via::Local;
                if desktop
                    && ["userpromptsubmitted", "pretooluse", "posttooluse"]
                        .contains(&lower.as_str())
                {
                    crate::inbox::global().turn(key, true);
                }
                if claude_desktop(&v, &via) {
                    claude_turn(key, &lower, &v);
                    if v["inbox"] == true {
                        let reply = inbox_reply(&env, &v, key, &lower, &mut w).await;
                        if reply["stop"] == true {
                            let line = format!("{reply}\n");
                            let written = w.write_all(line.as_bytes()).await.is_ok()
                                && w.flush().await.is_ok();
                            // it ends the turn, unless a sub-agent's: no `Stop` hook tells
                            if written && v["payload"]["agent_id"].is_null() {
                                let mut idle = v.clone();
                                idle["event"] = json!("Idle");
                                if let Some(ev) = to_session_event(&idle, &via) {
                                    registry.apply(ev);
                                }
                                crate::inbox::global().halt(key);
                            }
                        } else {
                            hand_over(&env, &v, key, &lower, reply, &mut w, &mut lines).await;
                        }
                    }
                }
                if copilot && v["inbox"] == true && via == Via::Local {
                    let reply = inbox_reply(&env, &v, key, &lower, &mut w).await;
                    let delivered =
                        hand_over(&env, &v, key, &lower, reply, &mut w, &mut lines).await;
                    if desktop && lower == "agentstop" {
                        // a reply starts the next turn; without one the session is idle, and a line
                        // that came back wakes it
                        crate::inbox::global().turn(key, delivered);
                    }
                }
            }
            continue;
        };
        let outcome = await_decision(
            Ctx {
                registry,
                broker,
                trace,
            },
            &v,
            key.clone(),
            Duration::from_millis(wait),
            &via,
            &mut w,
        )
        .await;
        if held && outcome.decision == "none" {
            if let Some(key) = &key {
                crate::copilot_desktop::global().released(key, &v["payload"]);
            }
        }
        let reply = format!("{}\n", serde_json::to_string(&outcome).unwrap_or_default());
        let _ = w.write_all(reply.as_bytes()).await;
        if untyped_form && outcome.decision == "none" {
            // no device answer: the terminal draws the form, the card says to answer there
            if let Some(key) = &key {
                prompt::on_event(&prompts, &v, key);
            }
        }
    }
    drop(attach_guard);
    drop(pair_guard); // ends the pairing window this connection opened
}

/// `{"ctl":"graph","sid":N}` (`agentlink graph`): the session's agent graph as the `graph` message's body.
fn graph_reply(registry: &Registry, v: &Value) -> Value {
    match v["sid"].as_u64().and_then(|sid| registry.graph(sid)) {
        Some(g) => serde_json::to_value(g).unwrap_or_default(),
        None => json!({"error": "unknown session"}),
    }
}

/// Runs `start`'s future while the connection stays open, writing each line it sends; the client's EOF
/// drops the receiver, which the run takes as a cancel.
async fn stream_run<F, Fut, R, W>(start: F, lines: &mut tokio::io::Lines<R>, w: &mut W)
where
    F: FnOnce(tokio::sync::mpsc::UnboundedSender<Value>) -> Fut,
    Fut: std::future::Future<Output = ()>,
    R: tokio::io::AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let mut rx = Some(rx);
    let mut run = std::pin::pin!(start(tx));
    let mut eof = false;
    loop {
        tokio::select! {
            _ = &mut run => break,
            line = async {
                match rx.as_mut() {
                    Some(r) => r.recv().await,
                    None => std::future::pending().await,
                }
            }, if rx.is_some() => {
                let Some(line) = line else { rx = None; continue };
                if w.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                    rx = None;
                }
            }
            l = lines.next_line(), if !eof && rx.is_some() => {
                if !matches!(l, Ok(Some(_))) {
                    eof = true;
                    rx = None;
                }
            }
        }
    }
    // the run's last lines are already queued
    if let Some(mut rx) = rx {
        while let Ok(line) = rx.try_recv() {
            let _ = w.write_all(format!("{line}\n").as_bytes()).await;
        }
    }
}

/// A status-line run (`agentlink-hook statusline`, usage.rs): readouts for its session, and the plan's
/// rate limits when it runs on this machine (a remote host may be another account). It never creates a
/// session and never answers or cancels anything.
fn on_statusline(registry: &Registry, v: &Value, via: &Via) {
    let payload = &v["payload"];
    if payload["session_id"].as_str().is_none_or(str::is_empty) {
        return;
    }
    if let Some(key) = session_key(v, via) {
        registry.readout(&key, &crate::usage::readout_of(payload));
    }
    if *via == Via::Local {
        registry.record_usage(crate::usage::rates_of(payload));
    }
}

struct Ctx<'a> {
    registry: &'a Registry,
    broker: &'a Broker,
    trace: &'a Trace,
}

/// How a wait for an answer ended.
enum Ended {
    Answer(Box<Outcome>),
    /// The request was settled elsewhere (terminal answer, hand-back): no decision.
    Cancelled,
    Timeout,
    /// The hook stopped listening (Claude Code killed it at its own timeout, or the user acted in the
    /// terminal): the terminal has the prompt now.
    HookGone,
    /// The user brought the session to the front (presence.rs): it is handed back, as Open on PC.
    Focused,
}

/// A held session and the presence that is asked, every [`KEEPALIVE`], whether it is in front now.
type Watch = (&'static crate::presence::Presence, crate::registry::HostCtx);

/// Whether the watched session is in the front window now.
async fn in_front(watch: Option<&Watch>) -> bool {
    match watch {
        Some((p, ctx)) => p.here_async(Some(ctx.clone())).await.0 == Here::Focused,
        None => false,
    }
}

/// Opens the request and waits for the device, the terminal, or the clock. Never returns
/// `allow` without a device decision.
async fn await_decision<W: AsyncWrite + Unpin>(
    ctx: Ctx<'_>,
    v: &Value,
    key: Option<String>,
    hook_wait: Duration,
    via: &Via,
    w: &mut W,
) -> Outcome {
    let Ctx {
        registry,
        broker,
        trace,
    } = ctx;
    let agent = v["agent"].as_str().unwrap_or("");
    let event = v["event"].as_str().unwrap_or("");
    let Some(key) = key else {
        return Outcome::NONE;
    };
    let Some(sid) = registry.sid_of(&key) else {
        return Outcome::NONE;
    };
    let host = registry.host_of(sid);
    // A hook that asks for the window is told it and kept alive; an older one stops listening after
    // its own wait, so the window may not outlast that.
    let talks = v["await"]["window"].as_bool() == Some(true);
    let pinned = v["await"]["pinned"].as_bool() == Some(true);
    // Where the user is (presence.rs): shortens the window and hushes the buzz, nothing else.
    let (here, reading, focus) = crate::presence::global()
        .here_async(registry.host_ctx(sid))
        .await;
    let hush = crate::presence::hush(crate::presence::Event::Needs, here);
    let seen = json!({"here": here.name(), "presence": reading.state.name(),
        "source": reading.source, "focus": focus.name(), "hush": hush});
    let window = crate::window::answer_window(&crate::window::Ask {
        event,
        cwd: v["payload"]["cwd"].as_str(),
        remote: *via != Via::Local,
        pinned: pinned.then_some(hook_wait),
        devices: broker.devices(),
        here,
    });
    let window = if talks { window } else { window.min(hook_wait) };
    // a form no linked device can show (proto 0.32 limits) is left to the agent
    let req = request_of(sid, key, agent, event, &v["payload"], window).filter(|r| broker.shows(r));
    let Some(req) = req else {
        trace.record(
            "hook",
            Dir::Internal,
            "not_askable",
            Some(sid),
            None,
            json!({"event": event}),
            None,
        );
        return Outcome::NONE;
    };
    if req.notice {
        // shown on the watch until the session moves on; the terminal takes the prompt now
        let (rid, _rx) = broker.open_with(req, hush);
        trace.record(
            "hook",
            Dir::Internal,
            "notice",
            Some(sid),
            Some(rid),
            json!({"event": event, "seen": seen}),
            None,
        );
        return Outcome::NONE;
    }
    if window.is_zero() {
        // the session is in front of the user, or the user set the window to 0: the agent asks at
        // once, the devices are not offered it
        let why = if here == Here::Focused {
            "focused"
        } else {
            "window 0"
        };
        trace.record(
            "hook",
            Dir::Internal,
            "no_window",
            Some(sid),
            None,
            json!({"event": event, "why": why, "seen": seen}),
            None,
        );
        return Outcome::NONE;
    }
    let (rid, rx) = broker.open_with(req, hush);
    trace.record(
        "hook",
        Dir::Internal,
        "window",
        Some(sid),
        Some(rid),
        json!({"event": event, "window_ms": window.as_millis() as u64, "devices": broker.devices(), "seen": seen}),
        None,
    );
    let watch = registry
        .host_ctx(sid)
        .map(|c| (crate::presence::global(), c));
    let ended = wait_for(rx, window, talks, watch, w).await;
    let (from, why, outcome) = match ended {
        Ended::Answer(o) => ("device", None, *o),
        Ended::Cancelled => ("none", Some("cancelled"), Outcome::NONE),
        Ended::Timeout => {
            broker.cancel(rid, ClearWhy::Expired);
            ("none", Some("timeout"), Outcome::NONE)
        }
        Ended::HookGone => {
            broker.cancel(rid, ClearWhy::Expired);
            ("none", Some("hook_gone"), Outcome::NONE)
        }
        Ended::Focused => {
            // as Open on PC: the agent shows its own prompt now
            broker.cancel(rid, ClearWhy::HandedBack);
            ("none", Some("focused"), Outcome::NONE)
        }
    };
    // an answer's labels and dictated words are the user's content: the audit line says only that
    // there was one
    let mut said = serde_json::to_value(&outcome).unwrap_or_default();
    for k in ["answer", "answers"] {
        if let Some(x) = said.get_mut(k) {
            *x = Value::String("<private>".into());
        }
    }
    let detail = match why {
        None => json!({"from": from, "outcome": said, "host": host}),
        Some(why) => json!({"from": from, "why": why, "host": host}),
    };
    trace.audit("decision", Some(sid), Some(rid), detail);
    outcome
}

/// Waits for the device's answer until `window` ends. With `talks`, the hook first gets the window
/// and then a keepalive line every [`KEEPALIVE`]; a failed write means the hook is gone. With a
/// `watch`, the session coming to the front ends the wait as well.
async fn wait_for<W: AsyncWrite + Unpin>(
    mut rx: tokio::sync::oneshot::Receiver<Outcome>,
    window: Duration,
    talks: bool,
    watch: Option<Watch>,
    w: &mut W,
) -> Ended {
    let deadline = tokio::time::Instant::now() + window;
    if talks {
        let line = format!("{}\n", json!({"window_ms": window.as_millis() as u64}));
        if w.write_all(line.as_bytes()).await.is_err() || w.flush().await.is_err() {
            return Ended::HookGone;
        }
    }
    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + KEEPALIVE, KEEPALIVE);
    loop {
        tokio::select! {
            r = &mut rx => return match r {
                Ok(o) => Ended::Answer(Box::new(o)),
                Err(_) => Ended::Cancelled,
            },
            _ = tokio::time::sleep_until(deadline) => return Ended::Timeout,
            _ = tick.tick(), if talks || watch.is_some() => {
                if talks && (w.write_all(b"\n").await.is_err() || w.flush().await.is_err()) {
                    return Ended::HookGone;
                }
                if in_front(watch.as_ref()).await {
                    return Ended::Focused;
                }
            }
        }
    }
}

/// The reply line for a Copilot hook that reads a session's inbox (`"inbox": true`; inbox.rs):
/// `{"decision":"none"}`, plus `"reply"` with what the watch sent. A finished turn (`agentStop`) of a
/// session with no terminal waits for one for the answer window while a device is linked, telling
/// the hook the window and keeping it alive as `wait_for` does; a dismissed card or a Stop ends that
/// wait. After a Stop from the device, `preToolUse` and `postToolUse` get `"stop": true` until the
/// turn ends.
async fn inbox_reply<W: AsyncWrite + Unpin>(
    env: &ConnEnv,
    v: &Value,
    key: &str,
    event: &str,
    w: &mut W,
) -> Value {
    let inbox = crate::inbox::global();
    if event == "agentstop" && inbox.clear_stop(key) {
        // the turn stopped as asked; what was typed waits for the next hook
        hold_log(env, key, "skipped", json!({"why": "stop"}));
        return json!({"decision": "none"});
    }
    if event == "agentstop" {
        let p = &v["payload"];
        let reentry = p["stop_hook_active"] == true || p["stopHookActive"] == true;
        if !inbox.may_block(key, reentry) {
            // Copilot would end the turn anyway; the reply wakes the idle session instead
            hold_log(env, key, "skipped", json!({"why": "block cap"}));
            return json!({"decision": "none"});
        }
    }
    if event == "pretooluse" {
        // typed lines go in after the tool (`postToolUse`); this hook only carries a Stop
        return if inbox.stopping(key) {
            json!({"decision": "none", "stop": true})
        } else {
            json!({"decision": "none"})
        };
    }
    if inbox.stopping(key) {
        // the hook prints only the Stop, so what was typed stays queued for the turn's end
        return json!({"decision": "none", "stop": true});
    }
    let mut text = inbox.take(key);
    let held = event == "agentstop" && text.is_none();
    if held && !v["tty"].is_null() {
        hold_log(env, key, "skipped", json!({"why": "terminal"}));
    } else if held && env.broker.devices() == 0 {
        hold_log(env, key, "skipped", json!({"why": "no device"}));
    } else if held {
        let watch = env
            .registry
            .sid_of(key)
            .and_then(|sid| env.registry.host_ctx(sid))
            .map(|c| (crate::presence::global(), c));
        let here = if in_front(watch.as_ref()).await {
            Here::Focused
        } else {
            Here::Away
        };
        let window = crate::window::answer_window(&crate::window::Ask {
            event: crate::window::COPILOT_STOP,
            cwd: v["payload"]["cwd"].as_str(),
            devices: env.broker.devices(),
            here,
            ..Default::default()
        });
        if here == Here::Focused {
            hold_log(env, key, "skipped", json!({"why": "focused"}));
        } else if window.is_zero() {
            hold_log(env, key, "skipped", json!({"why": "window 0"}));
        } else {
            let window_ms = window.as_millis() as u64;
            hold_log(env, key, "armed", json!({"window_ms": window_ms}));
            let started = tokio::time::Instant::now();
            let line = format!("{}\n", json!({"window_ms": window.as_millis() as u64}));
            if w.write_all(line.as_bytes()).await.is_err() || w.flush().await.is_err() {
                return Value::Null;
            }
            let wait = inbox.wait(key, window);
            tokio::pin!(wait);
            let mut tick =
                tokio::time::interval_at(tokio::time::Instant::now() + KEEPALIVE, KEEPALIVE);
            let mut focused = false;
            text = loop {
                tokio::select! {
                    t = &mut wait => break t,
                    _ = tick.tick() => {
                        if w.write_all(b"\n").await.is_err() || w.flush().await.is_err() {
                            hold_log(env, key, "hook gone", json!({"after_ms": started.elapsed().as_millis() as u64}));
                            return Value::Null;
                        }
                        if in_front(watch.as_ref()).await {
                            // the user is at the session now: the app has it, nothing is waited for
                            focused = true;
                            break None;
                        }
                    }
                }
            };
            let after_ms = started.elapsed().as_millis() as u64;
            let outcome = if focused {
                "focused"
            } else if text.is_some() {
                "reply"
            } else if after_ms >= window_ms {
                "expired"
            } else {
                // a dismissed card (Ack) or a Stop
                "released"
            };
            hold_log(
                env,
                key,
                outcome,
                json!({"after_ms": after_ms, "window_ms": window_ms}),
            );
        }
    }
    if event == "agentstop" {
        // a Stop that ended the wait is spent with the turn
        inbox.clear_stop(key);
    }
    match text {
        Some(text) => json!({"decision": "none", "reply": text}),
        None => json!({"decision": "none"}),
    }
}

/// How long a hook has to confirm a line it was handed. A hook that dies closes the connection, which
/// ends the wait at once; this only bounds one that hangs.
const ACK_WAIT: Duration = Duration::from_secs(5);

/// Writes [`inbox_reply`]'s line and returns whether the hook got the user's text in it. A hook that
/// can (`"ack": true`) confirms the text once it has printed it; an older one has it when the write
/// succeeds. Text that did not arrive goes back to the inbox (issue 20261230-af7b).
async fn hand_over<R: AsyncBufRead + Unpin, W: AsyncWrite + Unpin>(
    env: &ConnEnv,
    v: &Value,
    key: &str,
    event: &str,
    mut reply: Value,
    w: &mut W,
    lines: &mut Lines<R>,
) -> bool {
    let text = reply["reply"].as_str().map(str::to_owned);
    let confirms = text.is_some() && v["ack"] == true;
    if confirms {
        reply["ack"] = json!(true);
    }
    let line = format!("{reply}\n");
    let written = w.write_all(line.as_bytes()).await.is_ok() && w.flush().await.is_ok();
    let Some(text) = text else {
        return false;
    };
    let delivered = written
        && (!confirms
            || match tokio::time::timeout(ACK_WAIT, lines.next_line()).await {
                Ok(Ok(Some(l))) => {
                    serde_json::from_str::<Value>(&l).is_ok_and(|a| a["ack"] == true)
                }
                _ => false,
            });
    let inbox = crate::inbox::global();
    let kind = if delivered {
        if event == "agentstop" {
            inbox.blocked(key);
        }
        tracing::info!("inbox: delivered to {key} on {event}");
        "inbox_deliver"
    } else {
        tracing::warn!("inbox: the {event} hook of {key} went away: its line is queued again");
        inbox.requeue(key, text);
        "inbox_requeue"
    };
    env.trace.record(
        "hook",
        Dir::Internal,
        kind,
        None,
        None,
        json!({"event": event}),
        None,
    );
    delivered
}

/// Whether a hook line is from a Claude Code session of the Claude desktop app on this machine: it has
/// no terminal to type into, so it gets an inbox. The hook says so (`desktop`): the environment alone
/// looks the same in a `claude -p` that such a session's tool started.
fn claude_desktop(v: &Value, via: &Via) -> bool {
    v["agent"].as_str() == Some("claude")
        && *via == Via::Local
        && v["tty"].is_null()
        && v["desktop"] == true
}

/// Follows a Claude desktop session's turns for its inbox. A sub-agent's tools (`agent_id`) may run on
/// while the session itself is idle.
fn claude_turn(key: &str, event: &str, v: &Value) {
    if !v["payload"]["agent_id"].is_null() {
        return;
    }
    let inbox = crate::inbox::global();
    match event {
        "userpromptsubmit" => {
            inbox.clear_stop(key);
            inbox.turn(key, true);
        }
        "pretooluse" | "posttooluse" | "posttoolusefailure" if !inbox.halted(key) => {
            inbox.turn(key, true);
        }
        "stop" | "stopfailure" => {
            inbox.clear_stop(key);
            inbox.turn(key, false);
        }
        _ => {}
    }
}

/// Holds an idle Claude desktop session's background hook until a message is sent to the session, and
/// hands it over: Claude Code then starts a turn with it, which its `UserPromptSubmit` reports.
/// The hook goes without one when a newer one waits or the session ends.
async fn idle_reply<R: AsyncBufRead + Unpin, W: AsyncWrite + Unpin>(
    env: &ConnEnv,
    v: &Value,
    key: &str,
    w: &mut W,
    lines: &mut Lines<R>,
) {
    let inbox = crate::inbox::global();
    let text = {
        let wait = inbox.idle(key);
        tokio::pin!(wait);
        loop {
            tokio::select! {
                biased;
                t = &mut wait => break t,
                // it says no more until it confirms: the end of its lines is the end of the hook
                l = lines.next_line() => if !matches!(l, Ok(Some(_))) {
                    return; // what is sent now waits for the next one
                }
            }
        }
    };
    let Some(text) = text else {
        let _ = w.write_all(b"{\"decision\":\"none\"}\n").await;
        return;
    };
    let reply = json!({"decision": "none", "reply": text});
    // unconfirmed, the line is back in the inbox and wakes the next hook that waits
    if hand_over(env, v, key, "idle", reply, w, lines).await {
        inbox.turn(key, true);
    }
}

/// The turn-end hold's decision for `key` (armed, skipped and why, reply, expired, released), in
/// the log and the trace.
fn hold_log(env: &ConnEnv, key: &str, outcome: &str, mut detail: Value) {
    tracing::info!("inbox: hold {outcome} for {key} {detail}");
    detail["outcome"] = json!(outcome);
    env.trace.record(
        "hook",
        Dir::Internal,
        "inbox_hold",
        None,
        None,
        detail,
        None,
    );
}

/// A Copilot sub-agent's (the `task` tool) parent session id. Its hooks carry their own
/// `sessionId` plus `parentAgentId`; it runs inside the parent's process and terminal, so the
/// watch shows it as part of the parent, never as a session of its own (issue 1210).
fn parent_of(v: &Value) -> Option<&str> {
    let p = &v["payload"];
    let parent = p["parentAgentId"].as_str().filter(|s| !s.is_empty())?;
    (p["sessionId"].as_str() != Some(parent)).then_some(parent)
}

/// `agent:session` key of a hook line (prefixed for remote ones), as `to_session_event` derives it.
/// A sub-agent's lines get its parent's key.
pub fn session_key(v: &Value, via: &Via) -> Option<String> {
    let agent_name = v["agent"].as_str()?;
    let payload = &v["payload"];
    let cwd = payload["cwd"]
        .as_str()
        .or_else(|| v["cwd"].as_str())
        .filter(|c| !c.is_empty());
    let sid = parent_of(v)
        .or_else(|| payload["sessionId"].as_str())
        .or_else(|| payload["session_id"].as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{}#{}", cwd.unwrap_or("?"), v["ppid"].as_u64().unwrap_or(0)));
    Some(via.key(&format!("{agent_name}:{sid}")))
}

fn agent_of(name: &str) -> Agent {
    match name {
        "copilot" => Agent::Copilot,
        "claude" => Agent::Claude,
        "pi" => Agent::Pi,
        "cloud" => Agent::Cloud,
        _ => Agent::Other,
    }
}

pub(crate) fn branch_of(cwd: &str) -> Option<String> {
    let head = std::path::Path::new(cwd)
        .ancestors()
        .find_map(|d| std::fs::read_to_string(d.join(".git/HEAD")).ok())?;
    head.trim()
        .strip_prefix("ref: refs/heads/")
        .map(str::to_owned)
}

/// Maps a hook line to a registry event. Pure apart from reading `.git/HEAD`.
pub fn to_session_event(v: &Value, via: &Via) -> Option<SessionEvent> {
    let agent_name = v["agent"].as_str()?;
    let event = v["event"].as_str()?.to_ascii_lowercase();
    let payload = &v["payload"];
    // The payload's cwd is the agent's; the top-level one is the hook process's own.
    let cwd = payload["cwd"]
        .as_str()
        .or_else(|| v["cwd"].as_str())
        .filter(|c| !c.is_empty())
        .map(str::to_owned);
    let key = session_key(v, via)?;
    // A sub-agent's own lifecycle (prompt, stop, idle, end, error) is not its parent's: only its
    // tool steps and anything that needs the user reach the parent.
    let sub_agent = parent_of(v).map(|_| payload["agentType"].as_str().unwrap_or("agent"));
    if sub_agent.is_some()
        && !matches!(
            event.as_str(),
            "pretooluse"
                | "posttooluse"
                | "posttoolusefailure"
                | "permissionrequest"
                | "notification"
        )
    {
        return None;
    }
    if event == "sessionend" {
        if agent_name == "copilot" && *via == Via::Local {
            let ctx = host_ctx(v, cwd);
            let sid = payload["sessionId"].as_str();
            if let Some(dir) =
                sid.and_then(|sid| copilot_state::dir(&copilot_state::root(&ctx.env)?, sid))
            {
                crate::copilot_log::forget(&dir);
            }
        }
        return Some(SessionEvent::End { key });
    }

    let mut p = SessionPatch::new(agent_of(agent_name));
    // Claude Code's permission mode rides on most hook payloads (GAUGES.md); not every event has it
    p.pm = payload["permission_mode"]
        .as_str()
        .and_then(agentlink_proto::PermMode::from_claude);
    let tool = payload["toolName"]
        .as_str()
        .or_else(|| payload["tool_name"].as_str());
    match event.as_str() {
        "sessionstart" => {
            p.state = Some(SessState::Start);
            p.nested = payload["initialPrompt"].as_str().is_some_and(marked);
            p.parent = payload["initialPrompt"].as_str().and_then(coordinator);
        }
        "userpromptsubmitted" | "userpromptsubmit" => {
            p.state = Some(SessState::Work);
            p.nested = payload["prompt"].as_str().is_some_and(marked);
            p.parent = payload["prompt"].as_str().and_then(coordinator);
            p.step = Step::Reset;
            p.ask = Some(Default::default()); /* the question was answered (or moved past) */
            p.turn = Turn::Prompt;
            p.last = LastMsg::Clear; /* it described a turn that is over */
            p.error = Some(String::new()); /* so did the last turn's error */
            if typed_by_user(payload) {
                p.seen = Some(true); /* they were there to type it */
            }
        }
        "posttooluse" | "posttoolusefailure" => {
            p.state = Some(SessState::Work);
            p.step = Step::Result(tool_ok(&event, payload));
            let fx = match agent_name {
                "claude" => crate::turn::effect_of(&event, payload),
                "pi" => crate::turn::effect_of_pi(&event, payload),
                _ => None,
            };
            if let Some(fx) = fx {
                p.turn = Turn::Tool(fx);
            }
        }
        "pretooluse"
            if matches!(
                tool,
                Some("AskUserQuestion" | "ask_user" | "ask_user_question")
            ) =>
        {
            p.state = Some(SessState::Input);
            p.sub = Some(InputSub::Question);
            p.tool = tool.map(str::to_owned);
        }
        "pretooluse" => {
            p.state = Some(SessState::Work);
            p.ask = Some(Default::default());
            p.tool = tool.map(str::to_owned);
            p.summary = tool.map(|t| step_summary(t, payload));
            p.step = Step::Start;
        }
        "agentstop" | "stop" => {
            p.state = Some(SessState::Done);
            // Claude Code hands the turn's last message to Stop, and so does pi's agentlink extension; for
            // Copilot's agentStop, agentlink-hook reads it from the session transcript. Its closing
            // question feeds Reply
            if let Some(text) = payload["last_assistant_message"].as_str() {
                p.ask = Some(crate::ask::ask_of(text));
                // the message itself, for the watch's reader (LAST-MESSAGE.md)
                if matches!(
                    (event.as_str(), agent_name),
                    ("stop", "claude" | "pi") | ("agentstop", "copilot")
                ) {
                    let clean = crate::lastmsg::clean(text);
                    p.last = if clean.is_empty() {
                        LastMsg::Clear
                    } else {
                        LastMsg::Set(clean)
                    };
                }
            }
        }
        // a desktop session's background hook, or a turn that a Stop on the device ended
        "idle" if agent_name == "claude" => p.state = Some(SessState::Idle),
        "erroroccurred" | "stopfailure" => {
            p.state = Some(SessState::Error);
            p.error = error_text(payload);
        }
        // Copilot's fires before every tool call: it needs the user only when the watch holds it
        "permissionrequest" if agent_name == "copilot" && v["held"].as_bool() != Some(true) => {
            return None
        }
        "permissionrequest" => {
            p.state = Some(SessState::Input);
            // the permission to show a question (AskUserQuestion) means the question is on screen
            p.sub = Some(if tool == Some("AskUserQuestion") {
                InputSub::Question
            } else {
                InputSub::Approval
            });
            p.tool = tool.map(str::to_owned);
        }
        "notification" => {
            let kind = payload["notification_type"].as_str().unwrap_or("");
            match kind {
                "permission_prompt" => {
                    p.state = Some(SessState::Input);
                    p.sub = Some(InputSub::Approval);
                }
                "elicitation_dialog" => {
                    p.state = Some(SessState::Input);
                    p.sub = Some(InputSub::Question);
                }
                "agent_idle" => p.state = Some(SessState::Idle),
                "agent_completed" => p.state = Some(SessState::Done),
                _ => return None,
            }
        }
        // Copilot's own log moves the gauges on (copilot_log.rs): a compaction empties the context,
        // a sub-agent's run fills it
        "precompact" | "subagentstart" | "subagentstop" if agent_name == "copilot" => {}
        _ => return None,
    }
    if let Some(name) = sub_agent {
        match p.state {
            // the parent's own state and closing question stay as they are
            Some(SessState::Work) => {
                p.state = None;
                p.ask = None;
            }
            Some(SessState::Idle | SessState::Done) => return None,
            _ => {}
        }
        p.summary = p.summary.map(|s| format!("{name}: {s}"));
    }
    if let Some(c) = &cwd {
        p.repo = repo_of(c);
        // A remote path means nothing on this machine: trust the hook's own branch instead.
        p.branch = match via {
            Via::Local => branch_of(c),
            Via::Remote { .. } => v["branch"]
                .as_str()
                .map(|b| clip(b, crate::text::Field::Branch.ceiling())),
        };
    }
    let mut ctx = host_ctx(v, cwd);
    // A Copilot session is named as the app's sidebar names it, under its repository (issue 14):
    // its cwd is a generated worktree or chat folder.
    if agent_name == "copilot" && *via == Via::Local {
        let sid = parent_of(v).or_else(|| payload["sessionId"].as_str());
        let dir = sid.and_then(|sid| copilot_state::dir(&copilot_state::root(&ctx.env)?, sid));
        if let Some((dir, ws)) = dir
            .as_ref()
            .and_then(|d| Some((d.clone(), copilot_state::read(d)?)))
        {
            p.repo = ws.name.or_else(|| ws.repo.clone()).or(p.repo);
            p.branch = ws.repo.or(p.branch);
            ctx.state = Some(dir);
        }
        // the gauges and the done summary, from Copilot's own log (issue 22)
        if let Some(dir) = &dir {
            copilot_gauges(&mut p, dir, chrono::Utc::now().timestamp_millis());
        }
    }
    if (agent_name == "copilot" && *via == Via::Local && v["tty"].is_null())
        || claude_desktop(v, via)
    {
        ctx.inbox = Some(key.clone());
    }
    if let (LastMsg::Set(_), Some(text)) = (&p.last, payload["last_assistant_message"].as_str()) {
        p.rich = Some(std::sync::Arc::new(rich_of(text, payload, via, &ctx)));
    }
    // the coordinator is a session of the same agent, met through the same attach
    p.parent = p
        .parent
        .take()
        .map(|id| via.key(&format!("{agent_name}:{id}")));
    Some(SessionEvent::Update {
        key,
        via: via.clone(),
        patch: p,
        ctx,
    })
}

/// Fills a Copilot session's permission mode, context fill and model from its `events.jsonl`
/// (`copilot_log.rs`), and a turn that ends (done, error) with its done summary as of `now_ms`.
fn copilot_gauges(p: &mut SessionPatch, dir: &std::path::Path, now_ms: i64) {
    let Some(g) = crate::copilot_log::gauges(dir) else {
        return;
    };
    p.pm = p.pm.or(g.pm);
    p.gauges = Some(g.readout);
    if matches!(p.state, Some(SessState::Done | SessState::Error)) {
        p.done = crate::copilot_log::summary(dir, now_ms);
    }
}

/// The last message as markdown with its images (rich.rs, LAST-MESSAGE.md §5). A local session's
/// files may come from its directory and its Copilot files folder; a remote one's paths mean
/// nothing here, so only the images its hook sent inline stay.
fn rich_of(text: &str, payload: &Value, via: &Via, ctx: &HostCtx) -> crate::rich::Rich {
    use crate::rich::{PubSrc, Published};
    let local = *via == Via::Local;
    let cwd = ctx.cwd.as_deref().map(Path::new).filter(|_| local);
    let state = ctx.state.as_deref().filter(|_| local);
    let roots = crate::rich::roots(cwd, state);
    // agentlink-hook's: the turn's images Copilot published beside the message
    let published = payload["agentlink_atts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| {
            let alt = a["alt"].as_str().unwrap_or("").to_owned();
            let src = if let Some(b) = a["b64"].as_str() {
                PubSrc::Bytes(crate::rich::base64(b)?)
            } else {
                let path = Path::new(a["path"].as_str()?);
                let dir = match a["loc"].as_str()? {
                    "session" => state?.join("files"),
                    "workspace" => cwd?.to_path_buf(),
                    _ => return None,
                };
                PubSrc::Path(if path.is_absolute() {
                    path.to_path_buf()
                } else {
                    dir.join(path)
                })
            };
            Some(Published { alt, src })
        })
        .take(crate::rich::N_CEIL)
        .collect();
    crate::rich::Rich::build(text, cwd, &roots, published)
}

/// The text of the error that ended a turn: Claude Code's `StopFailure` carries the API error string
/// as `last_assistant_message` (and its type in `error`), Copilot's `errorOccurred` `error.message`,
/// pi's `StopFailure` `error`. Runs of whitespace fold to one space. `None` when there is none.
fn error_text(payload: &Value) -> Option<String> {
    [
        &payload["last_assistant_message"],
        &payload["error"]["message"],
        &payload["error_details"],
        &payload["error"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
    .find(|t| !t.is_empty())
}

/// Whether the tool that just ended succeeded.
pub(crate) fn tool_ok(event: &str, payload: &Value) -> bool {
    if event == "posttoolusefailure" {
        return false;
    }
    !matches!(
        payload["toolResult"]["resultType"].as_str(),
        Some("failure" | "denied" | "rejected" | "error")
    )
}

/// The tool's arguments: Copilot sends `toolArgs` as an object or a JSON-encoded string,
/// Claude `tool_input` as an object.
pub(crate) fn tool_args(payload: &Value) -> Value {
    let raw = if payload.get("toolArgs").is_some() {
        &payload["toolArgs"]
    } else {
        &payload["tool_input"]
    };
    match raw {
        Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
        v => v.clone(),
    }
}

fn first_line(s: &str) -> Option<&str> {
    s.lines().map(str::trim).find(|l| !l.is_empty())
}

/// `"<tool> · <argument>"` (≤ 320 chars): the command's first line, a file's last two path
/// components, a URL or a pattern; the bare tool name when there is none.
fn step_summary(tool: &str, payload: &Value) -> String {
    // as long as a device may show it (proto 0.33 `caps.tc`); device.rs cuts it per device
    const SUMMARY: usize = crate::text::Field::Summary.ceiling();
    let args = tool_args(payload);
    let text = |k: &str| args[k].as_str();
    let arg = text("command")
        .and_then(first_line)
        .map(str::to_owned)
        .or_else(|| {
            ["file_path", "path", "filePath"]
                .iter()
                .find_map(|k| text(k))
                .and_then(|p| {
                    let parts: Vec<&str> = p.split(['/', '\\']).filter(|c| !c.is_empty()).collect();
                    let tail = parts.len().saturating_sub(2);
                    (!parts.is_empty()).then(|| parts[tail..].join("/"))
                })
        })
        .or_else(|| text("url").and_then(first_line).map(str::to_owned))
        .or_else(|| text("pattern").and_then(first_line).map(str::to_owned))
        .or_else(|| text("query").and_then(first_line).map(str::to_owned))
        .or_else(|| text("description").and_then(first_line).map(str::to_owned))
        .or_else(|| text("prompt").and_then(first_line).map(str::to_owned));
    match arg {
        Some(a) => clip(&format!("{tool} · {a}"), SUMMARY),
        None => clip(tool, SUMMARY),
    }
}

/// Last path component, splitting on both separators (remote paths may be Windows ones).
pub(crate) fn repo_of(cwd: &str) -> Option<String> {
    let name = cwd.rsplit(['/', '\\']).find(|c| !c.is_empty())?;
    Some(name.to_owned())
}

/// `env`, `tty` and `pids` of a hook line or an attach request's `ctx`.
pub fn host_ctx(v: &Value, cwd: Option<String>) -> HostCtx {
    HostCtx {
        cwd,
        env: v["env"]
            .as_object()
            .map(|m| {
                m.iter()
                    .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                    .collect()
            })
            .unwrap_or_default(),
        tty: v["tty"].as_str().map(str::to_owned),
        pids: v["pids"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|p| u32::try_from(p.as_u64()?).ok())
                    .collect()
            })
            .unwrap_or_default(),
        inbox: None,
        state: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_child_is_marked_by_its_first_prompt_not_by_talk_of_it() {
        let kick = "<cross_session_message>\nforwarded_from_coordinator: true\nbody\n</cross_session_message>";
        assert!(marked(kick));
        assert!(
            marked(&format!(
                "<current_datetime>2026-12-18T10:02:19-08:00</current_datetime>\n\n{kick}"
            )),
            "the transformed prompt a restart reads from events.jsonl"
        );
        assert!(!marked(
            "<current_datetime>x</current_datetime>\nsee\n<cross_session_message>\nforwarded_from_coordinator: true"
        ));
        assert!(marked(
            "do it\n\n<copilot_coordinated_child>\nx\n</copilot_coordinated_child>"
        ));
        assert!(!marked(
            "<cross_session_message>\nfrom: kid\n</cross_session_message>"
        ));
        assert!(!marked(
            "why does forwarded_from_coordinator: true hide <copilot_coordinated_child>?"
        ));
        assert!(
            !marked("forwarded_from_coordinator: true"),
            "only in a forwarded message"
        );

        let ev = |event: &str, field: &str, text: &str| {
            let v = json!({"agent": "copilot", "event": event,
                "payload": {"sessionId": "s1", field: text}});
            match to_session_event(&v, &Via::Local) {
                Some(SessionEvent::Update { patch, .. }) => patch.nested,
                _ => panic!("an update"),
            }
        };
        assert!(ev("sessionStart", "initialPrompt", kick));
        assert!(ev("userPromptSubmitted", "prompt", kick));
        assert!(!ev("userPromptSubmitted", "prompt", "hello"));
    }
    use serde_json::json;

    use crate::broker::Decision;
    use agentlink_proto::ResultErr;
    use tokio::io::AsyncReadExt;

    /// The window tests never read the real user's Claude Code settings or daemon setting.
    fn isolate() {
        std::env::set_var("CLAUDE_CONFIG_DIR", "/nonexistent/agentlink-test-claude");
        std::env::set_var("AGENTLINK_ANSWER_WINDOW_S", "60");
    }

    struct Rig {
        registry: Arc<Registry>,
        broker: Arc<Broker>,
        trace: Trace,
    }

    fn rig() -> Rig {
        isolate();
        let trace = Trace::null();
        let registry = Arc::new(Registry::new(trace.clone()));
        let broker = Arc::new(Broker::new(registry.clone()));
        Rig {
            registry,
            broker,
            trace,
        }
    }

    /// A PermissionRequest line from a hook that `talks` (agentlink-hook 0.11) or not, with `wait_ms`.
    fn perm_line(rig: &Rig, wait_ms: u64, talks: bool, pinned: bool) -> (Value, Option<String>) {
        let mut v = json!({"agent": "claude", "event": "PermissionRequest", "cwd": "/nonexistent/p",
            "payload": {"session_id": "s1", "cwd": "/nonexistent/p", "tool_name": "Bash",
                        "tool_input": {"command": "npm test"}},
            "await": {"wait_ms": wait_ms}});
        if talks {
            v["await"]["window"] = json!(true);
            v["await"]["pinned"] = json!(pinned);
        }
        if let Some(ev) = to_session_event(&v, &Via::Local) {
            rig.registry.apply(ev);
        }
        let key = session_key(&v, &Via::Local);
        (v, key)
    }

    async fn run(
        rig: &Rig,
        v: &Value,
        key: Option<String>,
        w: &mut tokio::io::DuplexStream,
    ) -> Outcome {
        let wait = Duration::from_millis(v["await"]["wait_ms"].as_u64().unwrap());
        await_decision(
            Ctx {
                registry: &rig.registry,
                broker: &rig.broker,
                trace: &rig.trace,
            },
            v,
            key,
            wait,
            &Via::Local,
            w,
        )
        .await
    }

    async fn read_all(mut r: tokio::io::DuplexStream) -> String {
        let mut s = String::new();
        let _ = r.read_to_string(&mut s).await;
        s
    }

    #[tokio::test]
    async fn a_talking_hook_hears_the_window_then_keepalives_and_silence_decides_nothing() {
        let rig = rig();
        let _dev = rig.broker.link();
        // a pinned 1.5 s is raised to the shortest window there is
        let (v, key) = perm_line(&rig, 1500, true, true);
        let (mut w, r) = tokio::io::duplex(4096);
        let reader = tokio::spawn(read_all(r));
        let t0 = std::time::Instant::now();
        let out = run(&rig, &v, key, &mut w).await;
        assert_eq!(
            out,
            Outcome::NONE,
            "the window ran out: no decision, the terminal asks"
        );
        assert!(t0.elapsed() >= crate::window::MIN);
        drop(w);
        let said = reader.await.unwrap();
        let mut lines = said.lines();
        assert_eq!(lines.next(), Some("{\"window_ms\":5000}"));
        assert!(
            lines.all(str::is_empty),
            "only keepalives after the window line: {said:?}"
        );
        assert!(said.matches('\n').count() >= 5, "a keepalive every second");
        // the expired request cannot be answered any more
        assert!(rig.broker.pending().is_empty());
    }

    #[tokio::test]
    async fn a_held_copilot_permission_is_answered_from_the_watch() {
        let rig = rig();
        let _dev = rig.broker.link();
        let v = json!({"agent": "copilot", "event": "permissionRequest", "cwd": "/nonexistent/p",
            "tty": null, "held": true,
            "payload": {"sessionId": "c1", "cwd": "/nonexistent/p", "toolName": "bash",
                        "toolInput": {"command": "ls /tmp"}, "permissionSuggestions": []},
            "await": {"wait_ms": 30_000, "window": true, "pinned": true}});
        rig.registry
            .apply(to_session_event(&v, &Via::Local).expect("held: Input"));
        let key = session_key(&v, &Via::Local);
        let (mut w, _r) = tokio::io::duplex(4096);
        let broker = Arc::clone(&rig.broker);
        let answer = tokio::spawn(async move {
            loop {
                if let Some(a) = broker.pending().pop() {
                    assert_eq!(a.title.as_deref(), Some("Run shell command"));
                    assert_eq!(a.text.as_deref(), Some("ls /tmp"));
                    return broker.answer(a.rid, Decision::Approve).map(|o| o.decision);
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
        let out = run(&rig, &v, key, &mut w).await;
        assert_eq!(out.decision, "allow");
        assert!(out.permissions.is_none(), "Copilot gets no standing rule");
        assert_eq!(answer.await.unwrap(), Ok("allow"));
    }

    /// The user at the keyboard; the session comes to the front when `front` is set.
    struct Toggle(Arc<std::sync::atomic::AtomicBool>);
    impl crate::presence::Probe for Toggle {
        fn user(&self, _: Duration) -> crate::presence::Reading {
            crate::presence::Reading {
                state: crate::presence::State::Present,
                source: "test",
                idle_ms: None,
            }
        }
        fn focus(&self, _: &HostCtx) -> (crate::presence::Focus, &'static str) {
            let on = self.0.load(std::sync::atomic::Ordering::SeqCst);
            (crate::presence::Focus::from(Some(on)), "test")
        }
    }

    #[tokio::test]
    async fn focusing_a_held_session_ends_its_hold_at_the_next_tick() {
        let front = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let p: &'static crate::presence::Presence = Box::leak(Box::new(
            crate::presence::Presence::with_probe(Box::new(Toggle(Arc::clone(&front)))),
        ));
        let (_tx, rx) = tokio::sync::oneshot::channel::<Outcome>();
        let (mut w, _r) = tokio::io::duplex(4096);
        let flip = Arc::clone(&front);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            flip.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        let t0 = std::time::Instant::now();
        let watch = Some((p, HostCtx::default()));
        let ended = wait_for(rx, Duration::from_secs(30), true, watch, &mut w).await;
        assert!(matches!(ended, Ended::Focused));
        assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
        // an old hook that does not talk is watched all the same
        let (_tx, rx) = tokio::sync::oneshot::channel::<Outcome>();
        let watch = Some((p, HostCtx::default()));
        let ended = wait_for(rx, Duration::from_secs(30), false, watch, &mut w).await;
        assert!(matches!(ended, Ended::Focused));
    }

    #[tokio::test]
    async fn a_session_kept_out_of_the_front_waits_out_its_window() {
        let front = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let p: &'static crate::presence::Presence = Box::leak(Box::new(
            crate::presence::Presence::with_probe(Box::new(Toggle(front))),
        ));
        let (_tx, rx) = tokio::sync::oneshot::channel::<Outcome>();
        let (mut w, _r) = tokio::io::duplex(4096);
        let watch = Some((p, HostCtx::default()));
        let ended = wait_for(rx, Duration::from_millis(2500), true, watch, &mut w).await;
        assert!(matches!(ended, Ended::Timeout));
    }

    #[tokio::test]
    async fn an_answer_inside_the_window_is_the_decision() {
        let rig = rig();
        let _dev = rig.broker.link();
        let (v, key) = perm_line(&rig, 30_000, true, true);
        let (mut w, r) = tokio::io::duplex(4096);
        let reader = tokio::spawn(read_all(r));
        let broker = rig.broker.clone();
        let answer = tokio::spawn(async move {
            loop {
                if let Some(a) = broker.pending().pop() {
                    assert_eq!(a.win, Some(30_000));
                    return broker.answer(a.rid, Decision::Deny).map(|o| o.decision);
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
        let out = run(&rig, &v, key, &mut w).await;
        assert_eq!(out.decision, "deny");
        assert_eq!(answer.await.unwrap(), Ok("deny"));
        drop(w);
        assert!(reader.await.unwrap().starts_with("{\"window_ms\":30000}"));
    }

    #[tokio::test]
    async fn a_hook_that_stopped_listening_takes_its_card_off_the_watch() {
        let rig = rig();
        let _dev = rig.broker.link();
        let (v, key) = perm_line(&rig, 60_000, true, true);
        let (mut w, r) = tokio::io::duplex(4096);
        let broker = rig.broker.clone();
        // Claude Code kills the hook a moment after the card went out
        let killer = tokio::spawn(async move {
            while broker.pending().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let rid = broker.pending()[0].rid;
            tokio::time::sleep(Duration::from_millis(100)).await;
            drop(r);
            rid
        });
        let t0 = std::time::Instant::now();
        let out = run(&rig, &v, key, &mut w).await;
        let rid = killer.await.unwrap();
        assert_eq!(out, Outcome::NONE);
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "noticed at the next keepalive, not at the window's end"
        );
        assert!(rig.broker.pending().is_empty());
        assert_eq!(
            rig.broker.answer(rid, Decision::Approve).unwrap_err().0,
            ResultErr::Stale,
            "a hold that lands after the hook died answers nothing"
        );
    }

    #[tokio::test]
    async fn an_older_hook_is_never_held_past_its_own_wait() {
        let rig = rig();
        let _dev = rig.broker.link();
        let (v, key) = perm_line(&rig, 700, false, false);
        let (mut w, r) = tokio::io::duplex(4096);
        let reader = tokio::spawn(read_all(r));
        let broker = rig.broker.clone();
        let seen = tokio::spawn(async move {
            loop {
                if let Some(a) = broker.pending().pop() {
                    return a.win;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        let t0 = std::time::Instant::now();
        assert_eq!(run(&rig, &v, key, &mut w).await, Outcome::NONE);
        assert!(
            t0.elapsed() < Duration::from_millis(1500),
            "the daemon's 60 s would outlast its read"
        );
        assert_eq!(seen.await.unwrap(), Some(700));
        drop(w);
        assert_eq!(
            reader.await.unwrap(),
            "",
            "no window line, no keepalives: it reads one line only"
        );
    }

    #[tokio::test]
    async fn no_watch_linked_means_a_short_hold_and_zero_means_none() {
        let rig = rig();
        let (v, key) = perm_line(&rig, 120_000, true, true);
        let broker = rig.broker.clone();
        let seen = tokio::spawn(async move {
            loop {
                if let Some(a) = broker.pending().pop() {
                    broker.cancel(a.rid, ClearWhy::AnsweredPc);
                    return a.win;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        let (mut w, _r) = tokio::io::duplex(4096);
        assert_eq!(run(&rig, &v, key, &mut w).await, Outcome::NONE);
        assert_eq!(
            seen.await.unwrap(),
            Some(crate::window::NO_DEVICE.as_millis() as u64)
        );
        // AGENTLINK_WAIT_MS=0 on the hook: no card, no hold
        let _dev = rig.broker.link();
        let (v, key) = perm_line(&rig, 0, true, true);
        let (mut w, _r) = tokio::io::duplex(4096);
        assert_eq!(run(&rig, &v, key, &mut w).await, Outcome::NONE);
        assert!(rig.broker.pending().is_empty());
    }

    #[test]
    fn copilot_permission_notification_is_input_approval() {
        let v = json!({"agent":"copilot","event":"notification","cwd":"/nonexistent/proj",
                       "payload":{"sessionId":"s1","notification_type":"permission_prompt"}});
        let Some(SessionEvent::Update { key, patch, .. }) = to_session_event(&v, &Via::Local)
        else {
            panic!()
        };
        assert_eq!(key, "copilot:s1");
        assert_eq!(
            (patch.state, patch.sub),
            (Some(SessState::Input), Some(InputSub::Approval))
        );
        assert_eq!(patch.repo.as_deref(), Some("proj"));
    }

    /// Issue 20261218-cda4: a child names its coordinator, which shows busy while the child works,
    /// from its hooks and, after a restart, from its `events.jsonl`.
    #[test]
    fn a_child_names_its_coordinator_which_shows_busy_while_it_works_even_after_a_restart() {
        let kick = "<current_datetime>2026-12-18T10:02:19-08:00</current_datetime>\n\n\
            <cross_session_message>\nfrom_session_id: coord-1\nforwarded_from_coordinator: true\n\
            </cross_session_message>\n\n<copilot_coordinated_child>\nx\n</copilot_coordinated_child>";
        assert_eq!(coordinator(kick).as_deref(), Some("coord-1"));
        assert_eq!(
            coordinator(
                "<cross_session_message>\nfrom_project_session_id: p-2\n\
                forwarded_from_coordinator: true\n</cross_session_message>"
            )
            .as_deref(),
            Some("p-2")
        );
        assert_eq!(
            coordinator("<cross_session_message>\nfrom_session_id: peer\n</cross_session_message>"),
            None,
            "a peer's message names no coordinator"
        );
        assert_eq!(
            coordinator("<copilot_coordinated_child>\nx\n</copilot_coordinated_child>"),
            None,
            "nested, its coordinator unknown"
        );

        let hook = |id: &str, event: &str, prompt: Option<&str>| {
            let mut payload = json!({"sessionId": id});
            if let Some(p) = prompt {
                payload["prompt"] = p.into();
            }
            to_session_event(
                &json!({"agent": "copilot", "event": event, "payload": payload}),
                &Via::Local,
            )
            .unwrap()
        };
        let reg = Registry::new(Trace::null());
        let st = |reg: &Registry, key: &str| {
            let sid = reg.sid_of(key)?;
            reg.sessions().into_iter().find(|s| s.sid == sid)?.st
        };
        reg.apply(hook("coord-1", "userPromptSubmitted", Some("go")));
        reg.apply(hook("coord-1", "agentStop", None));
        assert_eq!(st(&reg, "copilot:coord-1"), Some(SessState::Done));
        reg.apply(hook("kid", "userPromptSubmitted", Some(kick)));
        assert_eq!(st(&reg, "copilot:coord-1"), Some(SessState::Work));
        reg.apply(hook("kid", "agentStop", None));
        assert_eq!(st(&reg, "copilot:coord-1"), Some(SessState::Done));

        // the daemon restarts with the child mid-turn and its coordinator resting
        let state = std::env::temp_dir()
            .join(format!("agentlink-coord-{}", std::process::id()))
            .join("session-state");
        let me = std::process::id();
        let first =
            json!({"type": "user.message", "data": {"content": "x", "transformedContent": kick}});
        for (id, log) in [
            (
                "coord-1",
                "{\"type\":\"assistant.turn_end\",\"data\":{}}\n".to_owned(),
            ),
            (
                "kid",
                format!("{first}\n{{\"type\":\"assistant.turn_start\",\"data\":{{}}}}\n"),
            ),
        ] {
            let d = state.join(id);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("events.jsonl"), log).unwrap();
            std::fs::write(
                d.join("workspace.yaml"),
                "cwd: /w\nlast_client_name: github/autopilot\n",
            )
            .unwrap();
            std::fs::write(d.join(format!("inuse.{me}.lock")), "").unwrap();
        }
        let reg = Registry::new(Trace::null());
        rediscover(&reg, &state, |pid| pid == me);
        assert_eq!(st(&reg, "copilot:kid"), Some(SessState::Work));
        assert!(reg.nested(reg.sid_of("copilot:kid").unwrap()));
        assert_eq!(
            st(&reg, "copilot:coord-1"),
            Some(SessState::Work),
            "busy for its child"
        );
        reg.apply(hook("kid", "agentStop", None));
        assert_eq!(st(&reg, "copilot:coord-1"), Some(SessState::Idle));
        std::fs::remove_dir_all(state.parent().unwrap()).unwrap();
    }

    #[test]
    fn open_app_sessions_are_found_again_and_a_known_one_is_left_alone() {
        let state = std::env::temp_dir()
            .join(format!("agentlink-rd-{}", std::process::id()))
            .join("session-state");
        // a lock held by this (running) test process
        let me = std::process::id();
        for id in ["app1", "app2", "app3"] {
            let d = state.join(id);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(
                d.join("workspace.yaml"),
                format!(
                    "cwd: /w/{id}\nname: Name {id}\nrepository: o/crosspoint-agentlink\n\
                     last_client_name: github/autopilot\n"
                ),
            )
            .unwrap();
            std::fs::write(d.join("events.jsonl"), "{}\n").unwrap();
            std::fs::write(d.join(format!("inuse.{me}.lock")), "").unwrap();
        }
        // app3 was mid-turn in a long tool call when the daemon restarted
        std::fs::write(
            state.join("app3/events.jsonl"),
            "{\"type\":\"assistant.turn_start\",\"data\":{}}\n\
             {\"type\":\"tool.execution_start\",\"data\":{\"toolName\":\"bash\",\
             \"arguments\":{\"command\":\"make sil\"}}}\n",
        )
        .unwrap();
        let reg = Registry::new(Trace::null());
        // app2 fired a hook first: it is working, and stays so
        let hook = |id: &str| {
            json!({"agent": "copilot", "event": "preToolUse",
                   "payload": {"sessionId": id, "cwd": format!("/w/{id}"), "toolName": "bash"}})
        };
        reg.apply(to_session_event(&hook("app2"), &Via::Local).unwrap());
        rediscover(&reg, &state, |pid| pid == me);

        let app1 = reg.sid_of("copilot:app1").expect("found again");
        let app2 = reg.sid_of("copilot:app2").unwrap();
        let snap = reg.snapshot();
        let s = |sid: u64| snap.iter().find(|s| s.sid == sid).unwrap();
        assert_eq!(s(app1).st, Some(SessState::Idle));
        assert_eq!(s(app1).repo.as_deref(), Some("Name app1"));
        assert_eq!(s(app1).br.as_deref(), Some("crosspoint-agentlink"));
        assert_eq!(s(app2).st, Some(SessState::Work));
        let app3 = reg.sid_of("copilot:app3").unwrap();
        assert_eq!(s(app3).st, Some(SessState::Work), "still working");
        assert_eq!(s(app3).tool.as_deref(), Some("bash"));
        assert_eq!(s(app3).sum.as_deref(), Some("bash · make sil"));
        let ctx = reg.host_ctx(app1).unwrap();
        assert_eq!(ctx.inbox.as_deref(), Some("copilot:app1"));
        assert_eq!(ctx.state.as_deref(), Some(state.join("app1").as_path()));

        // its next hook updates the same session
        reg.apply(to_session_event(&hook("app1"), &Via::Local).unwrap());
        assert_eq!(reg.sid_of("copilot:app1"), Some(app1));
        assert_eq!(reg.snapshot().len(), 3);

        // the app died mid-turn: the session does not stay working for ever
        std::fs::remove_file(state.join(format!("app3/inuse.{me}.lock"))).unwrap();
        std::fs::write(state.join("app3/inuse.999999999.lock"), "").unwrap();
        reg.prune(crate::registry::now_unix(), MAX_IDLE_S, copilot_gone);
        assert_eq!(reg.sid_of("copilot:app3"), None);
        assert_eq!(reg.snapshot().len(), 2);
        std::fs::remove_dir_all(state.parent().unwrap()).unwrap();
    }

    #[test]
    fn seen_follows_the_users_prompts_and_outlives_a_restart() {
        let home = std::env::temp_dir().join(format!("agentlink-seen-{}", std::process::id()));
        let state = home.join("session-state");
        let file = home.join("seen.json");
        std::fs::create_dir_all(&home).unwrap();
        let me = std::process::id();
        let hook = |id: &str, event: &str, prompt: Option<&str>| {
            let mut payload = json!({"sessionId": id, "cwd": "/w"});
            if let Some(p) = prompt {
                payload["prompt"] = json!(p);
            }
            to_session_event(
                &json!({"agent": "copilot", "event": event, "payload": payload}),
                &Via::Local,
            )
            .unwrap()
        };
        let seen = |reg: &Registry, key: &str| {
            let sid = reg.sid_of(key).unwrap();
            reg.snapshot()
                .into_iter()
                .find(|s| s.sid == sid)
                .unwrap()
                .seen
        };

        let reg = Registry::new(Trace::null());
        reg.persist_seen(file.clone());
        reg.apply(hook(
            "typed",
            "userPromptSubmitted",
            Some("[[PLAN]] fix it"),
        ));
        assert_eq!(seen(&reg, "copilot:typed"), Some(true), "they typed it");
        let relayed = "\n<cross_session_message>\nfrom_session_id: x";
        reg.apply(hook("relayed", "userPromptSubmitted", Some(relayed)));
        assert_eq!(
            seen(&reg, "copilot:relayed"),
            Some(false),
            "another session sent it"
        );
        reg.apply(hook("typed", "agentStop", None));
        assert_eq!(
            seen(&reg, "copilot:typed"),
            Some(false),
            "the reply is unread"
        );
        reg.mark_seen(reg.sid_of("copilot:typed").unwrap()).unwrap();
        assert_eq!(seen(&reg, "copilot:typed"), Some(true));
        reg.apply(hook("relayed", "agentStop", None));
        let unseen: Vec<u64> = reg.unseen().into_iter().map(|(sid, _)| sid).collect();
        assert_eq!(unseen, [reg.sid_of("copilot:relayed").unwrap()]);

        // the daemon restarts: "typed" rests after the turn its mark covers, "relayed" was never
        // seen, and "later" was seen before a turn that ended after the mark
        reg.apply(hook("later", "userPromptSubmitted", Some("go")));
        drop(reg);
        let end = |at: &str| {
            format!("{{\"type\":\"assistant.turn_end\",\"data\":{{}},\"timestamp\":\"{at}\"}}\n")
        };
        for (id, at) in [
            ("typed", "2020-01-01T00:00:00Z"),
            ("relayed", "2020-01-01T00:00:00Z"),
            ("later", "2999-01-01T00:00:00Z"),
        ] {
            let d = state.join(id);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("events.jsonl"), end(at)).unwrap();
            std::fs::write(
                d.join("workspace.yaml"),
                "cwd: /w\nlast_client_name: github/autopilot\n",
            )
            .unwrap();
            std::fs::write(d.join(format!("inuse.{me}.lock")), "").unwrap();
        }
        let reg = Registry::new(Trace::null());
        reg.persist_seen(file.clone());
        rediscover(&reg, &state, |pid| pid == me);
        assert_eq!(seen(&reg, "copilot:typed"), Some(true), "still read");
        assert_eq!(seen(&reg, "copilot:relayed"), Some(false));
        assert_eq!(
            seen(&reg, "copilot:later"),
            Some(false),
            "a later turn is unread"
        );

        // a session not found again takes its mark at its first hook
        let reg = Registry::new(Trace::null());
        reg.persist_seen(file);
        reg.apply(hook("typed", "preToolUse", None));
        assert_eq!(seen(&reg, "copilot:typed"), Some(true));
        reg.apply(hook("typed", "sessionEnd", None));
        reg.apply(hook("typed", "preToolUse", None));
        assert_eq!(
            seen(&reg, "copilot:typed"),
            Some(false),
            "an ended session forgets it"
        );
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_copilot_session_fills_its_gauges_and_done_summary_from_its_log() {
        let home = std::env::temp_dir().join(format!("agentlink-hs-log-{}", std::process::id()));
        let dir = home.join("session-state/cs1");
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("events.jsonl");
        let lines = [
            json!({"type": "session.start", "data": {"selectedModel": "claude-opus-5.5"}}),
            json!({"type": "session.permissions_changed", "data": {"allowAllPermissions": true}}),
            json!({"type": "user.message", "data": {"content": "go"},
                "timestamp": "2026-12-15T20:00:00.000Z"}),
            json!({"type": "session.usage_record", "data": {"usage": {"model": "claude-opus-5.5",
                "modelDisplayName": "Claude Opus 5.5", "inputTokens": 50_000,
                "maxPromptTokens": 200_000, "interactionType": "conversation-agent"}}}),
            json!({"type": "tool.execution_complete", "data": {"toolCallId": "t1",
                "success": true, "fileEdits": [{"path": "/r/a.rs", "kind": "edit"}],
                "result": {"detailedContent": "--- a\n+++ b\n@@ -1,2 +1,3 @@\n+x\n-y\n+z\n w\n"}}}),
        ];
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(&log, text).unwrap();
        let env = json!({"COPILOT_HOME": home.to_str().unwrap()});
        let line = |event: &str| {
            json!({"agent": "copilot", "event": event, "env": env, "tty": "/dev/ttys001",
                "payload": {"sessionId": "cs1", "cwd": "/nonexistent/r"}})
        };
        let reg = Registry::new(Trace::null());
        let apply = |event: &str| reg.apply(to_session_event(&line(event), &Via::Local).unwrap());
        apply("userPromptSubmitted");
        let s = &reg.snapshot()[0];
        assert_eq!((s.ctx, s.mdl.as_deref()), (Some(25), Some("Opus 5.5")));
        assert_eq!(
            s.pm,
            Some(agentlink_proto::PermMode::Bypass),
            "allow-all asks for nothing"
        );
        assert_eq!(s.fc, None, "no summary while the turn runs");
        // a compaction hook reads the emptied context
        let mut more = std::fs::read_to_string(&log).unwrap();
        more += &format!(
            "{}\n",
            json!({"type": "session.compaction_complete", "data": {"success": true}})
        );
        std::fs::write(&log, &more).unwrap();
        apply("preCompact");
        assert_eq!(reg.snapshot()[0].ctx, Some(agentlink_proto::CTX_UNKNOWN));
        apply("agentStop");
        let s = &reg.snapshot()[0];
        assert_eq!(s.st, Some(SessState::Done));
        assert_eq!((s.fc, s.la, s.lr), (Some(1), Some(2), Some(1)));
        assert!(s.dur.is_some());
        // the next prompt clears it
        apply("userPromptSubmitted");
        assert_eq!(reg.snapshot()[0].fc, None);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_copilot_session_takes_the_apps_name_and_repository() {
        let home = std::env::temp_dir().join(format!("agentlink-hs-{}", std::process::id()));
        let state = home.join("session-state");
        std::fs::create_dir_all(state.join("app1")).unwrap();
        let yaml = state.join("app1/workspace.yaml");
        std::fs::write(
            &yaml,
            "name: Capture agent screens\nrepository: mrg327/crosspoint-agentlink\n",
        )
        .unwrap();
        let env = json!({"COPILOT_HOME": home.to_str().unwrap()});
        let line = |agent: &str, payload: Value| {
            let mut payload = payload;
            payload["cwd"] = json!("/nonexistent/w/matthew-ghere-vwusa-legendary-eureka");
            json!({"agent": agent, "event": "preToolUse", "env": env, "payload": payload})
        };
        let label = |v: Value| {
            let p = patch_of(v);
            (p.repo, p.branch)
        };
        let named = (
            Some("Capture agent screens".to_owned()),
            Some("crosspoint-agentlink".to_owned()),
        );
        assert_eq!(label(line("copilot", json!({"sessionId": "app1"}))), named);
        // a sub-agent is labelled as its parent
        let sub = json!({"sessionId": "child", "parentAgentId": "app1", "agentType": "explore"});
        assert_eq!(label(line("copilot", sub)), named);
        // a rename, or no name yet: the next hook reads it again
        std::fs::write(&yaml, "repository: mrg327/crosspoint-agentlink\n").unwrap();
        assert_eq!(
            label(line("copilot", json!({"sessionId": "app1"})))
                .0
                .as_deref(),
            Some("crosspoint-agentlink")
        );
        // no record, another agent, or a remote line: the cwd's last component as before
        let slug = Some("matthew-ghere-vwusa-legendary-eureka");
        assert_eq!(
            label(line("copilot", json!({"sessionId": "nope"})))
                .0
                .as_deref(),
            slug
        );
        assert_eq!(
            label(line("claude", json!({"session_id": "app1"})))
                .0
                .as_deref(),
            slug
        );
        let remote = Via::Remote {
            host: "h".into(),
            os: "mac".into(),
            attach: None,
        };
        let Some(SessionEvent::Update { patch, .. }) =
            to_session_event(&line("copilot", json!({"sessionId": "app1"})), &remote)
        else {
            panic!()
        };
        assert_eq!(patch.repo.as_deref(), slug);
        // the sweep drops it once Copilot drops its directory, and never one it found no record of
        let ctx_of = |sid: &str| {
            let v = line("copilot", json!({"sessionId": sid}));
            let Some(SessionEvent::Update { ctx, .. }) = to_session_event(&v, &Via::Local) else {
                panic!()
            };
            ctx
        };
        let (live, unknown) = (ctx_of("app1"), ctx_of("nope"));
        assert!(!copilot_gone(&live) && !copilot_gone(&unknown));
        std::fs::remove_dir_all(state.join("app1")).unwrap();
        assert!(copilot_gone(&live) && !copilot_gone(&unknown));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn payload_cwd_beats_hook_process_cwd_and_ctx_is_captured() {
        let v = json!({"agent":"claude","event":"Stop","cwd":"/hook/proc/dir","tty":"/dev/ttys004",
                       "pids":[10,20],"env":{"TERM_PROGRAM":"kitty"},
                       "payload":{"session_id":"s","cwd":"/nonexistent/agent-proj"}});
        let Some(SessionEvent::Update { patch, ctx, .. }) = to_session_event(&v, &Via::Local)
        else {
            panic!()
        };
        assert_eq!(patch.repo.as_deref(), Some("agent-proj"));
        assert_eq!(ctx.cwd.as_deref(), Some("/nonexistent/agent-proj"));
        assert_eq!(ctx.tty.as_deref(), Some("/dev/ttys004"));
        assert_eq!(ctx.pids, vec![10, 20]);
        assert_eq!(ctx.env["TERM_PROGRAM"], "kitty");
        let v =
            json!({"agent":"claude","event":"Stop","cwd":"/hook/dir","payload":{"session_id":"s"}});
        let Some(SessionEvent::Update { patch, .. }) = to_session_event(&v, &Via::Local) else {
            panic!()
        };
        assert_eq!(patch.repo.as_deref(), Some("dir"));
    }

    fn patch_of(v: Value) -> SessionPatch {
        let Some(SessionEvent::Update { patch, .. }) = to_session_event(&v, &Via::Local) else {
            panic!()
        };
        patch
    }

    /// LAST-MESSAGE.md §5: the images agentlink-hook found in a Copilot turn; files only from the
    /// session's own folders, and none for a remote session (its paths mean nothing here).
    #[test]
    fn a_copilot_turns_published_images_join_its_rich_message() {
        use crate::rich::tests::PNG_1X1;
        let root = std::env::temp_dir().join(format!("al-hs-rich-{}", std::process::id()));
        let (cwd, state) = (root.join("ws"), root.join("state"));
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::create_dir_all(state.join("files")).unwrap();
        std::fs::write(state.join("files/plot.png"), PNG_1X1).unwrap();
        std::fs::write(cwd.join("w.png"), PNG_1X1).unwrap();
        std::fs::write(root.join("out.png"), PNG_1X1).unwrap();
        let payload = json!({"agentlink_atts": [
            {"b64": "iVBORw0KGgoAAAANSUhEUgAAAAIAAAADCAYAAAA=", "alt": "inline"},
            {"loc": "session", "path": "plot.png", "alt": "plot"},
            {"loc": "workspace", "path": "w.png", "alt": "ws"},
            {"loc": "workspace", "path": "../out.png", "alt": "escape"},
            {"loc": "elsewhere", "path": "w.png"},
        ]});
        let ctx = HostCtx {
            cwd: Some(cwd.to_string_lossy().into_owned()),
            state: Some(state.clone()),
            ..HostCtx::default()
        };
        let alts = |r: crate::rich::Rich| {
            r.atts()
                .into_iter()
                .map(|a| a.alt.unwrap_or_default())
                .collect::<Vec<_>>()
        };
        let local = rich_of("Done.", &payload, &Via::Local, &ctx);
        assert_eq!(alts(local), ["inline", "plot", "ws"]);
        let remote = Via::Remote {
            host: "h".into(),
            os: "linux".into(),
            attach: None,
        };
        assert_eq!(alts(rich_of("Done.", &payload, &remote, &ctx)), ["inline"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn copilot_sub_agents_fold_into_their_parent() {
        let sub = |event: &str, extra: Value| {
            let mut payload = json!({"sessionId":"child","parentAgentId":"parent",
                "agentId":"child","agentType":"explore","cwd":"/r"});
            payload
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            json!({"agent":"copilot","event":event,"payload":payload})
        };
        let pre = sub(
            "preToolUse",
            json!({"toolName":"bash","toolArgs":{"command":"ls"}}),
        );
        assert_eq!(
            session_key(&pre, &Via::Local).as_deref(),
            Some("copilot:parent")
        );
        let Some(SessionEvent::Update { key, patch, .. }) = to_session_event(&pre, &Via::Local)
        else {
            panic!()
        };
        assert_eq!(key, "copilot:parent");
        assert_eq!(patch.state, None, "the parent's state is its own");
        assert!(patch.ask.is_none(), "nor is its closing question cleared");
        assert_eq!(patch.step, Step::Start);
        assert_eq!(patch.summary.as_deref(), Some("explore: bash · ls"));
        let post = sub("postToolUse", json!({"toolName":"bash"}));
        assert_eq!(patch_of(post).step, Step::Result(true));
        for e in [
            "sessionStart",
            "userPromptSubmitted",
            "agentStop",
            "sessionEnd",
            "errorOccurred",
        ] {
            assert!(
                to_session_event(&sub(e, json!({})), &Via::Local).is_none(),
                "{e}"
            );
        }
        let idle = sub("notification", json!({"notification_type":"agent_idle"}));
        assert!(to_session_event(&idle, &Via::Local).is_none());
        // Copilot's permissionRequest fires for every call: it is Input only when the watch holds it
        let mut perm = sub("permissionRequest", json!({"toolName":"bash"}));
        assert!(to_session_event(&perm, &Via::Local).is_none());
        perm["held"] = json!(true);
        assert_eq!(patch_of(perm).state, Some(SessState::Input));
        // a parent (no parentAgentId, or one naming itself) keeps its own key
        let own = json!({"agent":"copilot","event":"agentStop",
            "payload":{"sessionId":"parent","parentAgentId":"parent"}});
        assert_eq!(patch_of(own).state, Some(SessState::Done));
    }

    #[test]
    fn stop_carries_the_closing_question_and_a_new_prompt_clears_it() {
        let p = patch_of(json!({"agent":"claude","event":"Stop","cwd":"/r",
            "payload":{"session_id":"s","last_assistant_message":"Built and tested.\n\nShould I flash it now?"}}));
        assert_eq!(p.state, Some(SessState::Done));
        assert_eq!(
            p.ask,
            Some((
                "Should I flash it now?".into(),
                vec!["Yes, go ahead".into(), "No".into()]
            ))
        );
        let p = patch_of(
            json!({"agent":"claude","event":"UserPromptSubmit","cwd":"/r","payload":{"session_id":"s"}}),
        );
        assert_eq!(p.ask, Some((String::new(), vec![])));
        let p = patch_of(
            json!({"agent":"claude","event":"Stop","cwd":"/r","payload":{"session_id":"s"}}),
        );
        assert_eq!(p.ask, None, "no message: leave whatever was there");
    }

    #[test]
    fn a_stop_keeps_the_last_message_and_a_new_prompt_clears_it() {
        let reg = Registry::new(Trace::null());
        let mut rx = reg.subscribe().1;
        feed(&reg, &cl("UserPromptSubmit", json!({"prompt": "go"})));
        let _ = drain(&mut rx);
        assert!(reg.snapshot()[0].lm.is_none(), "nothing to clear: no keys");
        let msg = "## Done\n\nBuilt **it**. 🎉\n\n- tests pass";
        feed(&reg, &cl("Stop", json!({"last_assistant_message": msg})));
        let ds = drain(&mut rx);
        let d = ds.last().unwrap();
        assert_eq!(d.st, Some(SessState::Done), "in the delta that enters done");
        let lm = d.lm.unwrap();
        assert!(lm > 0 && lm <= u64::from(u32::MAX));
        let sid = d.sid;
        let (id, text) = reg.last_message(sid).unwrap();
        assert_eq!(
            (id, text.as_str()),
            (lm, "Done\n\nBuilt it.\n\n• tests pass")
        );
        assert_eq!(
            (d.ll, d.lp.as_deref()),
            (Some(text.len() as u64), Some("Done Built it."))
        );
        let snap = &reg.snapshot()[0];
        assert_eq!((snap.lm, snap.ll), (Some(lm), Some(text.len() as u64)));
        // another stop: another id
        feed(
            &reg,
            &cl("Stop", json!({"last_assistant_message": "Again."})),
        );
        let d = drain(&mut rx).pop().unwrap();
        assert!(d.lm.is_some_and(|n| n != lm && n != 0));
        // the next prompt clears it, once
        feed(&reg, &cl("UserPromptSubmit", json!({"prompt": "more"})));
        let d = drain(&mut rx).pop().unwrap();
        assert_eq!((d.lm, d.ll, d.lp.as_deref()), (Some(0), Some(0), Some("")));
        assert!(reg.last_message(sid).is_none());
        assert_eq!(reg.snapshot()[0].lm, None);
        feed(&reg, &cl("UserPromptSubmit", json!({"prompt": "more"})));
        assert!(drain(&mut rx).iter().all(|d| d.lm.is_none()));
        // a stop with nothing readable leaves no message
        feed(&reg, &cl("Stop", json!({"last_assistant_message": "🎉"})));
        assert!(reg.last_message(sid).is_none());
        // gone with the session
        feed(&reg, &cl("Stop", json!({"last_assistant_message": "kept"})));
        assert!(reg.last_message(sid).is_some());
        feed(&reg, &cl("SessionEnd", json!({})));
        assert!(reg.last_message(sid).is_none());
    }

    #[test]
    fn an_error_or_a_sub_agent_leaves_no_last_message_and_copilot_sets_one() {
        let p = patch_of(cl(
            "StopFailure",
            json!({"last_assistant_message": "API Error: 529"}),
        ));
        assert_eq!(
            p.last,
            LastMsg::Keep,
            "the error text is not the agent's message"
        );
        // agentlink-hook reads Copilot's from the transcript into the same field
        let p = patch_of(json!({"agent":"copilot","event":"agentStop","cwd":"/r",
            "payload":{"sessionId":"c","last_assistant_message":"**Done.**"}}));
        assert_eq!(p.last, LastMsg::Set("Done.".into()));
        let p = patch_of(json!({"agent":"copilot","event":"agentStop","cwd":"/r",
            "payload":{"sessionId":"c"}}));
        assert_eq!(p.last, LastMsg::Keep);
        let p = patch_of(cl("Stop", json!({})));
        assert_eq!(
            p.last,
            LastMsg::Keep,
            "no message: leave whatever was there"
        );
        // a Copilot sub-agent's stop never reaches its parent at all
        let sub = json!({"agent":"copilot","event":"agentStop","payload":{"sessionId":"child",
            "parentAgentId":"parent","last_assistant_message":"x"}});
        assert!(to_session_event(&sub, &Via::Local).is_none());
        // nor does a Claude Code sub-agent's (it only merges its lane of the graph)
        let sub = cl(
            "SubagentStop",
            json!({"agent_id":"x","agent_type":"Explore","last_assistant_message":"x"}),
        );
        assert!(to_session_event(&sub, &Via::Local).is_none());
    }

    #[test]
    fn the_graph_ctl_answers_with_the_graph_body() {
        let reg = Registry::new(Trace::null());
        let pre = cl("PreToolUse", json!({"tool_name":"Read","tool_use_id":"u"}));
        reg.graph_line(&pre, &Via::Local);
        feed(&reg, &pre);
        let sid = reg.sid_of("claude:t").unwrap();
        assert_eq!(
            graph_reply(&reg, &json!({"ctl":"graph","sid":sid})),
            json!({"sid": sid, "nodes": [1], "gen": 1})
        );
        assert_eq!(
            graph_reply(&reg, &json!({"ctl":"graph","sid":sid + 1}))["error"],
            "unknown session"
        );
    }

    #[tokio::test]
    async fn a_question_is_held_and_its_answers_go_to_the_hook_but_not_to_the_audit_log() {
        isolate();
        let dir = std::env::temp_dir().join(format!("al-hq-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let trace = Trace::new(dir.join("trace"), dir.join("audit.jsonl"));
        let registry = Arc::new(Registry::new(trace.clone()));
        let rig = Rig {
            broker: Arc::new(Broker::new(registry.clone())),
            registry,
            trace,
        };
        let _dev = rig.broker.link();
        let v = json!({"agent": "claude", "event": "PermissionRequest", "cwd": "/nonexistent/p",
            "payload": {"session_id": "s1", "cwd": "/nonexistent/p", "tool_name": "AskUserQuestion",
                "tool_input": {"questions": [{"question": "Which framework?", "header": "Framework",
                    "options": [{"label": "React"}, {"label": "Vue"}]}]}},
            "await": {"wait_ms": 30_000, "window": true}});
        rig.registry
            .apply(to_session_event(&v, &Via::Local).unwrap());
        let key = session_key(&v, &Via::Local);
        let broker = rig.broker.clone();
        let answer = tokio::spawn(async move {
            loop {
                if let Some(a) = broker.pending().pop() {
                    return broker
                        .answer_questions(a.rid, &[2], &[None], 0)
                        .map(|o| o.decision);
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
        let (mut w, _r) = tokio::io::duplex(4096);
        let out = run(&rig, &v, key, &mut w).await;
        assert_eq!(answer.await.unwrap(), Ok("allow"));
        assert_eq!(
            serde_json::to_value(&out).unwrap(),
            json!({"decision": "allow", "answers": {"Which framework?": "Vue"}})
        );
        let log = std::fs::read_to_string(dir.join("audit.jsonl")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(log.contains("\"decision\"") && log.contains("<private>"));
        assert!(!log.contains("Vue"), "{log}");
    }

    #[test]
    fn step_summary_from_copilot_and_claude_args() {
        let sum = |v: Value| patch_of(v).summary;
        let c = json!({"agent":"copilot","event":"preToolUse","payload":{"sessionId":"s",
            "toolName":"bash","toolArgs":"{\"command\":\"\\n  npm test\\nnext\"}"}});
        assert_eq!(sum(c).as_deref(), Some("bash · npm test"));
        let c = json!({"agent":"copilot","event":"preToolUse","payload":{"sessionId":"s",
            "toolName":"edit","toolArgs":{"path":"C:\\src\\proj\\lib\\a.rs"}}});
        assert_eq!(sum(c).as_deref(), Some("edit · lib/a.rs"));
        let c = json!({"agent":"claude","event":"PreToolUse","payload":{"session_id":"s",
            "tool_name":"Read","tool_input":{"file_path":"/a/b/c/d.txt"}}});
        let p = patch_of(c);
        assert_eq!(p.summary.as_deref(), Some("Read · c/d.txt"));
        assert_eq!(p.step, Step::Start);
        let c = json!({"agent":"claude","event":"PreToolUse","payload":{"session_id":"s",
            "tool_name":"Task","tool_input":{}}});
        assert_eq!(sum(c).as_deref(), Some("Task"));
        let ask = json!({"agent":"claude","event":"PreToolUse","payload":{"session_id":"s",
            "tool_name":"AskUserQuestion","tool_input":{"prompt":"x"}}});
        assert_eq!(patch_of(ask).step, Step::None);
    }

    #[test]
    fn step_results_and_prompt_reset() {
        let r = |agent: &str, ev: &str, payload: Value| {
            patch_of(json!({"agent":agent,"event":ev,"payload":payload})).step
        };
        assert_eq!(
            r("claude", "PostToolUseFailure", json!({"session_id":"s"})),
            Step::Result(false)
        );
        assert_eq!(
            r("claude", "PostToolUse", json!({"session_id":"s"})),
            Step::Result(true)
        );
        let res = |t: &str| json!({"sessionId":"s","toolResult":{"resultType":t}});
        assert_eq!(
            r("copilot", "postToolUse", res("denied")),
            Step::Result(false)
        );
        assert_eq!(
            r("copilot", "postToolUse", res("success")),
            Step::Result(true)
        );
        assert_eq!(
            r("copilot", "userPromptSubmitted", json!({"sessionId":"s"})),
            Step::Reset
        );
    }

    #[test]
    fn claude_session_end_removes_and_unknown_is_ignored() {
        let end = json!({"agent":"claude","event":"SessionEnd","payload":{"session_id":"c1"}});
        assert!(
            matches!(to_session_event(&end, &Via::Local), Some(SessionEvent::End { key }) if key == "claude:c1")
        );
        assert!(
            to_session_event(&json!({"agent":"claude","event":"Whatever"}), &Via::Local).is_none()
        );
    }

    #[test]
    fn remote_line_uses_its_own_branch_and_windows_repo_name() {
        let via = Via::Remote {
            host: "Win1".into(),
            os: "win".into(),
            attach: None,
        };
        let v = json!({"agent":"copilot","event":"Stop","branch":"feat/x","cwd":"C:\\src\\proj\\",
                       "payload":{"sessionId":"s1"}});
        let Some(SessionEvent::Update { key, patch, .. }) = to_session_event(&v, &via) else {
            panic!()
        };
        assert_eq!(key, "r:win1|copilot:s1");
        assert_eq!(patch.repo.as_deref(), Some("proj"));
        assert_eq!(patch.branch.as_deref(), Some("feat/x"));
        assert_eq!(session_key(&v, &via).as_deref(), Some(key.as_str()));
    }

    #[test]
    fn permission_mode_rides_on_the_hooks() {
        let p = patch_of(json!({"agent":"claude","event":"PreToolUse","cwd":"/r",
            "payload":{"session_id":"s","permission_mode":"acceptEdits","tool_name":"Edit"}}));
        assert_eq!(p.pm, Some(agentlink_proto::PermMode::AcceptEdits));
        let p = patch_of(json!({"agent":"claude","event":"Stop","cwd":"/r",
            "payload":{"session_id":"s","permission_mode":"bypassPermissions"}}));
        assert_eq!(p.pm, Some(agentlink_proto::PermMode::Bypass));
        let p = patch_of(json!({"agent":"claude","event":"Stop","cwd":"/r",
            "payload":{"session_id":"s","permission_mode":"someFutureMode"}}));
        assert_eq!(p.pm, None, "an unknown mode is not guessed");
        let p = patch_of(
            json!({"agent":"claude","event":"Stop","cwd":"/r","payload":{"session_id":"s"}}),
        );
        assert_eq!(p.pm, None);
    }

    #[test]
    fn status_line_feeds_known_sessions_and_local_rate_limits() {
        use crate::registry::Update;
        let reg = Registry::new(Trace::null());
        let mut rx = reg.subscribe().1;
        let now = crate::registry::now_unix();
        let line = |sid: &str| {
            json!({"agent":"claude","event":"statusline","cwd":"/r","payload":{
                "session_id": sid, "model": {"display_name": "Opus"},
                "context_window": {"used_percentage": 71.6},
                "rate_limits": {"five_hour": {"used_percentage": 12.5, "resets_at": now + 3600}},
                "pr": {"number": 9, "review_state": "approved"}}})
        };
        // no card yet: the readout is dropped, the account's figures are kept
        on_statusline(&reg, &line("s"), &Via::Local);
        assert!(
            reg.snapshot().is_empty(),
            "a status line never makes a card"
        );
        assert!(matches!(rx.try_recv(), Ok(Update::Usage(u)) if u.h5 == Some(12)));
        // once the hooks made the session, its readouts arrive as one delta
        reg.apply(
            to_session_event(
                &json!({"agent":"claude","event":"SessionStart","cwd":"/r","payload":{"session_id":"s"}}),
                &Via::Local,
            )
            .unwrap(),
        );
        let _ = rx.try_recv();
        on_statusline(&reg, &line("s"), &Via::Local);
        let Ok(Update::Upsert(d)) = rx.try_recv() else {
            panic!("readout delta")
        };
        assert_eq!(
            (d.ctx, d.mdl.as_deref(), d.pr, d.prs),
            (
                Some(71),
                Some("Opus"),
                Some(9),
                Some(agentlink_proto::PrState::Approved)
            )
        );
        assert!(rx.try_recv().is_err(), "unchanged figures are not re-sent");
        // the same line again: nothing new
        on_statusline(&reg, &line("s"), &Via::Local);
        assert!(rx.try_recv().is_err());
        // a remote host's rate limits are not this account's
        let via = Via::Remote {
            host: "box".into(),
            os: "linux".into(),
            attach: None,
        };
        let mut v = line("r");
        v["payload"]["rate_limits"]["five_hour"]["used_percentage"] = json!(99);
        on_statusline(&reg, &v, &via);
        assert!(rx.try_recv().is_err());
        // a line without a session id is ignored
        on_statusline(
            &reg,
            &json!({"agent":"claude","event":"statusline","payload":{}}),
            &Via::Local,
        );
        assert!(rx.try_recv().is_err());
    }

    /// One hook line of a Claude Code session `t`.
    fn cl(event: &str, payload: Value) -> Value {
        let mut p = payload;
        p["session_id"] = json!("t");
        json!({"agent":"claude","event":event,"cwd":"/nonexistent/proj","payload":p})
    }

    fn feed(reg: &Registry, v: &Value) {
        reg.apply(to_session_event(v, &Via::Local).unwrap());
    }

    fn drain(rx: &mut tokio::sync::broadcast::Receiver<crate::registry::Update>) -> Vec<Session> {
        let mut out = vec![];
        while let Ok(crate::registry::Update::Upsert(d)) = rx.try_recv() {
            out.push(d);
        }
        out
    }

    use agentlink_proto::Session;

    fn edit(path: &str, old: &str, new: &str) -> Value {
        cl(
            "PostToolUse",
            json!({"tool_name":"Edit","tool_input":{"file_path":path,"old_string":old,"new_string":new}}),
        )
    }

    #[test]
    fn a_whole_turn_ends_with_its_summary_and_the_next_prompt_clears_it() {
        let reg = Registry::new(Trace::null());
        let mut rx = reg.subscribe().1;
        feed(&reg, &cl("UserPromptSubmit", json!({"prompt":"go"})));
        feed(&reg, &edit("/p/a.rs", "a", "b\nc"));
        feed(&reg, &edit("/p/a.rs", "x", "y"));
        feed(&reg, &edit("/p/b.rs", "q\nr", "q"));
        feed(
            &reg,
            &cl(
                "PostToolUseFailure",
                json!({"tool_name":"Bash","tool_input":{"command":"cargo test"},
                "error":"Exit code 101\nfailures"}),
            ),
        );
        feed(&reg, &cl("Stop", json!({})));
        let ds = drain(&mut rx);
        // nothing of the summary before the stop
        assert!(ds[..ds.len() - 1]
            .iter()
            .all(|d| d.fc.is_none() && d.dur.is_none()));
        let last = ds.last().unwrap();
        assert_eq!(last.st, Some(SessState::Done));
        assert_eq!(
            (last.fc, last.la, last.lr, last.tp, last.dur),
            (Some(2), Some(3), Some(3), Some(false), Some(0))
        );
        // a reconnecting device is told the same by the snapshot
        let snap = &reg.snapshot()[0];
        assert_eq!((snap.fc, snap.tp), (Some(2), Some(false)));
        // the next prompt: the tally starts over and the stored figures go
        feed(&reg, &cl("UserPromptSubmit", json!({"prompt":"again"})));
        assert_eq!(reg.snapshot()[0].fc, None);
        feed(&reg, &cl("Stop", json!({})));
        let ds = drain(&mut rx);
        let last = ds.last().unwrap();
        assert_eq!(
            (last.fc, last.la, last.lr, last.tp, last.dur),
            (None, None, None, None, Some(0)),
            "unknown stays absent, not zero"
        );
    }

    #[test]
    fn a_pi_turn_shows_its_steps_summary_and_last_message() {
        let reg = Registry::new(Trace::null());
        let mut rx = reg.subscribe().1;
        let pi = |event: &str, payload: Value| {
            let mut p = payload;
            (p["session_id"], p["cwd"]) = (json!("p1"), json!("/nonexistent/proj"));
            json!({"agent":"pi","event":event,"payload":p})
        };
        feed(&reg, &pi("SessionStart", json!({})));
        feed(&reg, &pi("UserPromptSubmit", json!({})));
        let edit = json!({"tool_name":"edit","tool_input":{"path":"src/a.rs",
            "edits":[{"oldText":"a","newText":"b\nc"}]}});
        feed(&reg, &pi("PreToolUse", edit.clone()));
        let ds = drain(&mut rx);
        let d = ds.last().unwrap();
        assert_eq!(d.ag, None, "the agent went with the first upsert");
        assert_eq!(ds[0].ag, Some(agentlink_proto::Agent::Pi));
        assert!(ds.iter().any(|d| d.st == Some(SessState::Work)));
        feed(&reg, &pi("PostToolUse", edit));
        feed(
            &reg,
            &pi(
                "PreToolUse",
                json!({"tool_name":"ask_user_question","tool_input":{}}),
            ),
        );
        assert_eq!(drain(&mut rx).last().unwrap().st, Some(SessState::Input));
        feed(
            &reg,
            &pi(
                "Stop",
                json!({"last_assistant_message":"Done. Shall I also update the docs?"}),
            ),
        );
        let ds = drain(&mut rx);
        let last = ds.last().unwrap().clone();
        assert_eq!(last.st, Some(SessState::Done));
        assert_eq!((last.fc, last.la, last.lr), (Some(1), Some(2), Some(1)));
        assert!(last.lm.is_some_and(|id| id > 0), "the last message is kept");
        feed(&reg, &pi("SessionEnd", json!({})));
        assert!(reg.snapshot().is_empty());
    }

    #[test]
    fn a_session_the_daemon_met_mid_turn_gets_no_summary() {
        let reg = Registry::new(Trace::null());
        let mut rx = reg.subscribe().1;
        feed(&reg, &edit("/p/a.rs", "a", "b"));
        feed(&reg, &cl("Stop", json!({})));
        let ds = drain(&mut rx);
        assert!(ds.iter().all(|d| d.fc.is_none() && d.dur.is_none()));
    }

    #[test]
    fn an_errored_turn_and_a_copilot_session() {
        let reg = Registry::new(Trace::null());
        let mut rx = reg.subscribe().1;
        feed(&reg, &cl("UserPromptSubmit", json!({})));
        feed(&reg, &edit("/p/a.rs", "a", "b"));
        feed(&reg, &cl("StopFailure", json!({"error":"rate_limit"})));
        let last = drain(&mut rx).pop().unwrap();
        assert_eq!(
            (last.st, last.fc, last.la, last.lr),
            (Some(SessState::Error), Some(1), Some(1), Some(1))
        );
        assert_eq!(
            last.er.as_deref(),
            Some("rate_limit"),
            "an error type alone is its text"
        );
        // the error's text rides on the delta that enters error and lasts until the next prompt
        feed(&reg, &cl("UserPromptSubmit", json!({})));
        let msg = "API Error: 529   Overloaded.\n Try again later.";
        feed(
            &reg,
            &cl(
                "StopFailure",
                json!({"error":"server_error","last_assistant_message": msg}),
            ),
        );
        let last = drain(&mut rx).pop().unwrap();
        assert_eq!(
            (last.st, last.er.as_deref()),
            (
                Some(SessState::Error),
                Some("API Error: 529 Overloaded. Try again later.")
            )
        );
        assert_eq!(reg.snapshot()[0].er.as_deref(), last.er.as_deref());
        feed(&reg, &cl("UserPromptSubmit", json!({})));
        assert_eq!(drain(&mut rx).pop().unwrap().er.as_deref(), Some(""));
        assert_eq!(reg.snapshot()[0].er, None);
        // Copilot's errorOccurred and pi's StopFailure name theirs elsewhere
        assert_eq!(
            error_text(&json!({"error": {"message": "boom", "name": "Error"}})).as_deref(),
            Some("boom")
        );
        assert_eq!(
            error_text(&json!({"error": "  no  key "})).as_deref(),
            Some("no key")
        );
        assert_eq!(error_text(&json!({"error": ""})), None);
        // Copilot's payloads are not tallied
        let reg = Registry::new(Trace::null());
        let mut rx = reg.subscribe().1;
        for e in ["userPromptSubmitted", "agentStop"] {
            feed(
                &reg,
                &json!({"agent":"copilot","event":e,"cwd":"/r","payload":{"sessionId":"c"}}),
            );
        }
        assert!(drain(&mut rx).iter().all(|d| d.dur.is_none()));
    }

    #[test]
    fn a_second_stop_with_less_known_replaces_the_summary() {
        let reg = Registry::new(Trace::null());
        let mut rx = reg.subscribe().1;
        feed(&reg, &cl("UserPromptSubmit", json!({})));
        feed(&reg, &edit("/p/a.rs", "a", "b"));
        feed(&reg, &cl("Stop", json!({})));
        let _ = drain(&mut rx);
        // a stop hook sends the agent back to work; this edit's lines cannot be told
        feed(
            &reg,
            &cl(
                "PostToolUse",
                json!({"tool_name":"Write","tool_input":{"file_path":"/p/c","content":"z"},
                "tool_response":{"type":"update"}}),
            ),
        );
        feed(&reg, &cl("Stop", json!({})));
        let last = drain(&mut rx).pop().unwrap();
        assert_eq!((last.fc, last.la, last.lr), (Some(2), None, None));
        assert_eq!(reg.snapshot()[0].la, None);
    }

    /// A `ble_pair` window lasts while the connection that opened it stays open: a CLI stopped with
    /// Ctrl-C or killed closes it.
    #[tokio::test]
    async fn the_pair_window_closes_with_its_connection() {
        use crate::ble::seen;
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let rig = rig();
        let env = Arc::new(ConnEnv {
            jobs: Arc::new(crate::jobs::Jobs::new(
                Arc::clone(&rig.registry),
                crate::jobs::Config::default(),
            )),
            registry: Arc::clone(&rig.registry),
            broker: Arc::clone(&rig.broker),
            trace: rig.trace.clone(),
            status: Arc::new(|| json!({})),
            token_file: "/nonexistent/agentlink-test/remote.token".into(),
            home: "/nonexistent/agentlink-test".into(),
            modules: crate::ctx::Modules::default(),
            ota: Arc::new(crate::ota::Ota::new(Arc::new(crate::ota::TestHost(
                "/nonexistent/agentlink-test".into(),
            )))),
        });
        let (name, addr) = ("AgentLink-7E57", "AA:BB:CC:DD:7E:57");
        let (cli, daemon) = tokio::io::duplex(4096);
        let conn = tokio::spawn(handle_conn(daemon, env, Peer::Local));
        let (r, mut w) = tokio::io::split(cli);
        let req = json!({"ctl": "ble_pair", "name": name, "addr": addr});
        w.write_all(format!("{req}\n").as_bytes()).await.unwrap();
        let mut reply = String::new();
        tokio::io::BufReader::new(r)
            .read_line(&mut reply)
            .await
            .unwrap();
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["held"], true);
        assert!(seen::pairing(name, addr));
        assert!(!seen::abandoned(name, addr));
        // the CLI goes away: its end of the connection closes
        drop(w);
        conn.await.unwrap();
        assert!(!seen::pairing(name, addr));
        assert!(seen::abandoned(name, addr));
    }

    /// A Claude desktop session: what is typed mid-turn goes in after the next tool, a Stop ends the
    /// turn, and a message to the idle session goes to its background hook, once.
    #[tokio::test]
    async fn a_claude_desktop_session_is_written_to_through_its_inbox() {
        use crate::focus::Terminal;
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let rig = rig();
        let _linked = rig.broker.link();
        let tdir = std::env::temp_dir().join(format!("agentlink-claude-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tdir);
        let env = Arc::new(ConnEnv {
            jobs: Arc::new(crate::jobs::Jobs::new(
                Arc::clone(&rig.registry),
                crate::jobs::Config::default(),
            )),
            registry: Arc::clone(&rig.registry),
            broker: Arc::clone(&rig.broker),
            trace: Trace::new(tdir.join("trace"), tdir.join("audit.jsonl")),
            status: Arc::new(|| json!({})),
            token_file: "/nonexistent/agentlink-test/remote.token".into(),
            home: "/nonexistent/agentlink-test".into(),
            modules: crate::ctx::Modules::default(),
            ota: Arc::new(crate::ota::Ota::new(Arc::new(crate::ota::TestHost(
                "/nonexistent/agentlink-test".into(),
            )))),
        });
        let line = |event: &str| {
            json!({"agent": "claude", "event": event, "tty": null, "inbox": true, "desktop": true,
                   "payload": {"session_id": "claude-inbox", "cwd": "/nonexistent/p", "tool_name": "Bash"}})
        };
        // one hook connection: its line, then every reply line until the final one
        let hook = |v: Value| {
            let env = env.clone();
            async move {
                let (cli, daemon) = tokio::io::duplex(4096);
                let conn = tokio::spawn(handle_conn(daemon, env, Peer::Local));
                let (r, mut w) = tokio::io::split(cli);
                w.write_all(format!("{v}\n").as_bytes()).await.unwrap();
                // one that waits keeps its side open, as the hook does; one that dies does not
                let stays = v["event"] == "Idle" && v["ack"] != true;
                if !stays {
                    w.shutdown().await.unwrap();
                }
                let mut got = Vec::new();
                let mut lines = tokio::io::BufReader::new(r).lines();
                while let Ok(Some(l)) = lines.next_line().await {
                    if !l.trim().is_empty() {
                        got.push(serde_json::from_str::<Value>(&l).unwrap());
                        if stays {
                            break; // it has its reply and exits
                        }
                    }
                }
                drop((lines, w));
                conn.await.unwrap();
                got
            }
        };
        let none = || vec![json!({"decision": "none"})];
        let key = "claude:claude-inbox";
        assert_eq!(hook(line("UserPromptSubmit")).await, none());
        let sid = rig.registry.sid_of(key).unwrap();
        let ctx = rig.registry.host_ctx(sid).unwrap();
        assert_eq!(ctx.inbox.as_deref(), Some(key));
        let types = |keys: &str| crate::focus::SystemTerminal.send_keys(&ctx, keys).unwrap();
        let state = || {
            let all = rig.registry.snapshot();
            all.iter().find(|s| s.sid == sid).unwrap().st
        };
        types("keep going\\r");
        // not to a sub-agent, whose hooks carry the same session
        let mut sub = line("PostToolUse");
        sub["payload"]["agent_id"] = json!("a1");
        sub["inbox"] = json!(false);
        assert_eq!(hook(sub).await, Vec::<Value>::new());
        assert_eq!(
            hook(line("PostToolUse")).await,
            vec![json!({"decision": "none", "reply": "keep going"})]
        );
        assert_eq!(hook(line("PostToolUse")).await, none(), "once");
        // Stop, with a message after it: the turn ends first
        types("\\x1b");
        types("then this\\r");
        let stopped = vec![json!({"decision": "none", "stop": true})];
        let mut sub = line("PreToolUse");
        sub["payload"]["agent_id"] = json!("a1");
        assert_eq!(hook(sub).await, stopped);
        assert_eq!(state(), Some(SessState::Work), "only the sub-agent ended");
        assert_eq!(hook(line("PreToolUse")).await, stopped);
        assert_eq!(state(), Some(SessState::Idle), "no Stop hook follows");
        // a tool that ran beside it takes no message with it
        assert_eq!(hook(line("PostToolUse")).await, stopped);
        assert_eq!(state(), Some(SessState::Idle));
        let mut stop = line("Stop");
        stop["inbox"] = json!(false);
        assert_eq!(hook(stop.clone()).await, Vec::<Value>::new());
        assert_eq!(state(), Some(SessState::Done));
        let last = |mut got: Vec<Value>| got.pop().unwrap();
        assert_eq!(
            last(hook(line("Idle")).await),
            json!({"decision": "none", "reply": "then this"})
        );
        assert_eq!(hook(line("UserPromptSubmit")).await, none());
        assert_eq!(state(), Some(SessState::Work));
        // the turn it starts does not say that the user is at the computer
        let seen = |prompt: Value| {
            let mut l = line("UserPromptSubmit");
            l["payload"]["prompt"] = json!("then this");
            for (k, x) in prompt.as_object().unwrap() {
                l["payload"][k] = x.clone();
            }
            match to_session_event(&l, &Via::Local) {
                Some(SessionEvent::Update { patch, .. }) => patch.seen,
                _ => panic!("no update"),
            }
        };
        assert_eq!(seen(json!({})), Some(true));
        assert_eq!(seen(json!({"rewake": true})), None);
        assert_eq!(seen(json!({"prompt": "<task-notification>\nx"})), None);
        // a hook that dies before it confirms leaves the line for the next one
        hook(stop.clone()).await;
        types("not lost\\r");
        let mut dies = line("Idle");
        dies["ack"] = json!(true);
        assert_eq!(
            last(hook(dies).await),
            json!({"decision": "none", "reply": "not lost", "ack": true})
        );
        assert_eq!(state(), Some(SessState::Done), "no turn began");
        assert_eq!(last(hook(line("Idle")).await)["reply"], "not lost");
        // idle: waits on through a turn started in the app, and gives way to the next hook
        hook(stop).await;
        let idle = tokio::spawn(hook(line("Idle")));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!idle.is_finished());
        assert_eq!(hook(line("UserPromptSubmit")).await, none());
        assert!(!idle.is_finished());
        let next = tokio::spawn(hook(line("Idle")));
        assert_eq!(idle.await.unwrap(), none());
        assert_eq!(hook(line("SessionEnd")).await, none());
        assert_eq!(next.await.unwrap(), none());
        // after a restart of the daemon the waiting hook brings its session back, one it knows stays
        assert_eq!(rig.registry.sid_of(key), None);
        let idle = tokio::spawn(hook(line("Idle")));
        tokio::time::sleep(Duration::from_millis(50)).await;
        let sid = rig.registry.sid_of(key).unwrap();
        let ctx = rig.registry.host_ctx(sid).unwrap();
        let st = |sid| {
            rig.registry
                .snapshot()
                .iter()
                .find(|s| s.sid == sid)
                .unwrap()
                .st
        };
        assert_eq!(st(sid), Some(SessState::Idle));
        crate::focus::SystemTerminal
            .send_keys(&ctx, "hello\\r")
            .unwrap();
        assert_eq!(last(idle.await.unwrap())["reply"], "hello");
        assert_eq!(hook(line("UserPromptSubmit")).await, none());
        let idle = tokio::spawn(hook(line("Idle")));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(st(sid), Some(SessState::Work));
        assert_eq!(hook(line("SessionEnd")).await, none());
        assert_eq!(idle.await.unwrap(), none());
        // `claude -p` and terminals have no inbox
        for (k, x) in [("desktop", Value::Null), ("tty", json!("/dev/pts/1"))] {
            let mut l = line("Idle");
            l["ack"] = json!(true); // answered or not, it closes its side
            l[k] = x;
            assert_eq!(hook(l).await, Vec::<Value>::new());
        }
        let _ = std::fs::remove_dir_all(&tdir);
    }

    /// A Copilot desktop session (no tty): what the watch types lands in its inbox; `postToolUse`
    /// hands it over at once, and a finished turn's `agentStop` waits for it (issue 20261207-267f).
    #[tokio::test]
    async fn a_session_without_a_terminal_takes_replies_through_its_inbox() {
        use crate::focus::Terminal;
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let rig = rig();
        let _linked = rig.broker.link();
        let tdir = std::env::temp_dir().join(format!("agentlink-hold-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tdir);
        let env = Arc::new(ConnEnv {
            jobs: Arc::new(crate::jobs::Jobs::new(
                Arc::clone(&rig.registry),
                crate::jobs::Config::default(),
            )),
            registry: Arc::clone(&rig.registry),
            broker: Arc::clone(&rig.broker),
            trace: Trace::new(tdir.join("trace"), tdir.join("audit.jsonl")),
            status: Arc::new(|| json!({})),
            token_file: "/nonexistent/agentlink-test/remote.token".into(),
            home: "/nonexistent/agentlink-test".into(),
            modules: crate::ctx::Modules::default(),
            ota: Arc::new(crate::ota::Ota::new(Arc::new(crate::ota::TestHost(
                "/nonexistent/agentlink-test".into(),
            )))),
        });
        let line = |event: &str| {
            json!({"agent": "copilot", "event": event, "tty": null, "inbox": true,
                   "payload": {"sessionId": "desk-inbox", "cwd": "/nonexistent/p", "toolName": "bash"}})
        };
        // one hook connection: its line, then every reply line until the final one
        let hook = |v: Value| {
            let env = env.clone();
            async move {
                let (cli, daemon) = tokio::io::duplex(4096);
                let conn = tokio::spawn(handle_conn(daemon, env, Peer::Local));
                let (r, mut w) = tokio::io::split(cli);
                w.write_all(format!("{v}\n").as_bytes()).await.unwrap();
                w.shutdown().await.unwrap();
                let mut got = Vec::new();
                let mut lines = tokio::io::BufReader::new(r).lines();
                while let Ok(Some(l)) = lines.next_line().await {
                    if !l.trim().is_empty() {
                        got.push(serde_json::from_str::<Value>(&l).unwrap());
                    }
                }
                conn.await.unwrap();
                got
            }
        };
        assert_eq!(
            hook(line("postToolUse")).await,
            vec![json!({"decision": "none"})]
        );
        let sid = rig.registry.sid_of("copilot:desk-inbox").unwrap();
        let ctx = rig.registry.host_ctx(sid).unwrap();
        assert_eq!(ctx.inbox.as_deref(), Some("copilot:desk-inbox"));
        crate::focus::SystemTerminal
            .send_keys(&ctx, "keep going\\r")
            .unwrap();
        assert_eq!(
            hook(line("postToolUse")).await,
            vec![json!({"decision": "none", "reply": "keep going"})]
        );
        let stop = tokio::spawn(hook(line("agentStop")));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!stop.is_finished(), "the finished turn waits for a reply");
        crate::focus::SystemTerminal
            .send_keys(&ctx, "now the docs\\r")
            .unwrap();
        let got = tokio::time::timeout(Duration::from_secs(5), stop)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(got[0]["window_ms"].as_u64().unwrap() > 0);
        assert_eq!(got[1], json!({"decision": "none", "reply": "now the docs"}));
        // a dismissed card lets the held turn end without a reply
        let held = tokio::spawn(hook(line("agentStop")));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(crate::inbox::global().release("copilot:desk-inbox"));
        let got = tokio::time::timeout(Duration::from_secs(5), held)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.last(), Some(&json!({"decision": "none"})));
        // Stop: every tool hook of the turn carries it, and the turn's end spends it
        crate::focus::SystemTerminal
            .send_keys(&ctx, "\\x1b")
            .unwrap();
        let stopped = json!({"decision": "none", "stop": true});
        assert_eq!(hook(line("preToolUse")).await, vec![stopped.clone()]);
        assert_eq!(hook(line("postToolUse")).await, vec![stopped]);
        assert_eq!(
            hook(line("agentStop")).await,
            vec![json!({"decision": "none"})]
        );
        assert_eq!(
            hook(line("preToolUse")).await,
            vec![json!({"decision": "none"})]
        );
        // a line queued when Stop is pressed stays queued: the tool hook prints only the Stop
        for keys in ["after the stop\\r", "\\x1b"] {
            crate::focus::SystemTerminal.send_keys(&ctx, keys).unwrap();
        }
        assert_eq!(
            hook(line("postToolUse")).await,
            vec![json!({"decision": "none", "stop": true})]
        );
        let mut prompt = line("userPromptSubmitted");
        prompt["inbox"] = json!(false); // only tool and stop hooks read the inbox
        hook(prompt).await;
        assert_eq!(
            hook(line("postToolUse")).await,
            vec![json!({"decision": "none", "reply": "after the stop"})]
        );
        // a hook that can confirm: the line is gone only once it did
        let handed = |confirm: bool| {
            let env = env.clone();
            let mut v = line("postToolUse");
            v["ack"] = json!(true);
            async move {
                let (cli, daemon) = tokio::io::duplex(4096);
                let conn = tokio::spawn(handle_conn(daemon, env, Peer::Local));
                let (r, mut w) = tokio::io::split(cli);
                w.write_all(format!("{v}\n").as_bytes()).await.unwrap();
                let mut lines = tokio::io::BufReader::new(r).lines();
                let got = lines.next_line().await.unwrap().unwrap();
                if confirm {
                    w.write_all(b"{\"ack\":true}\n").await.unwrap();
                }
                drop((lines, w));
                tokio::time::timeout(Duration::from_secs(2), conn)
                    .await
                    .expect("a dead hook ends the wait at once")
                    .unwrap();
                serde_json::from_str::<Value>(&got).unwrap()
            }
        };
        crate::focus::SystemTerminal
            .send_keys(&ctx, "keep me\\r")
            .unwrap();
        let asked = json!({"decision": "none", "reply": "keep me", "ack": true});
        assert_eq!(handed(false).await, asked, "the hook dies unconfirmed");
        assert_eq!(handed(true).await, asked, "so the next one gets it");
        assert_eq!(handed(true).await, json!({"decision": "none"}));
        // an older hook that is already gone: the write fails and the line comes back
        crate::focus::SystemTerminal
            .send_keys(&ctx, "older\\r")
            .unwrap();
        let (mut cli, daemon) = tokio::io::duplex(4096);
        cli.write_all(format!("{}\n", line("postToolUse")).as_bytes())
            .await
            .unwrap();
        drop(cli);
        handle_conn(daemon, env.clone(), Peer::Local).await;
        assert_eq!(
            hook(line("postToolUse")).await,
            vec![json!({"decision": "none", "reply": "older"})]
        );
        // Copilot ends a turn after 8 blocks in a row: the daemon stops short, so no reply is lost
        let stop_line = |reentry: bool| {
            let mut l = line("agentStop");
            l["payload"]["stop_hook_active"] = json!(reentry);
            l
        };
        for n in 0..crate::inbox::STOP_BLOCKS {
            crate::focus::SystemTerminal
                .send_keys(&ctx, "more\\r")
                .unwrap();
            assert_eq!(
                hook(stop_line(n > 0)).await,
                vec![json!({"decision": "none", "reply": "more"})],
                "block {n}"
            );
        }
        crate::focus::SystemTerminal
            .send_keys(&ctx, "one more\\r")
            .unwrap();
        assert_eq!(
            hook(stop_line(true)).await,
            vec![json!({"decision": "none"})],
            "at the cap the turn ends and the reply waits"
        );
        crate::inbox::global().take("copilot:desk-inbox");
        crate::focus::SystemTerminal
            .send_keys(&ctx, "fresh\\r")
            .unwrap();
        assert_eq!(
            hook(stop_line(false)).await,
            vec![json!({"decision": "none", "reply": "fresh"})],
            "a turn that did not come from a block counts again from 0"
        );
        drop(_linked);
        assert_eq!(
            hook(line("agentStop")).await,
            vec![json!({"decision": "none"})],
            "no device: nobody can reply, no wait"
        );
        // every hold decision is traced
        let holds: Vec<Value> = std::fs::read_dir(tdir.join("trace"))
            .unwrap()
            .flat_map(|e| {
                std::fs::read_to_string(e.unwrap().path())
                    .unwrap()
                    .lines()
                    .map(String::from)
                    .collect::<Vec<_>>()
            })
            .map(|l| serde_json::from_str::<Value>(&l).unwrap())
            .filter(|l| l["kind"] == "inbox_hold")
            .map(|l| l["msg"].clone())
            .collect();
        let outcomes: Vec<&str> = holds
            .iter()
            .map(|m| m["outcome"].as_str().unwrap())
            .collect();
        assert_eq!(
            outcomes,
            ["armed", "reply", "armed", "released", "skipped", "skipped", "skipped"],
            "{holds:?}"
        );
        assert!(holds[0]["window_ms"].as_u64().unwrap() > 0);
        assert_eq!(holds[4]["why"], "stop");
        assert_eq!(holds[5]["why"], "block cap");
        assert_eq!(holds[6]["why"], "no device");
        let _ = std::fs::remove_dir_all(&tdir);
    }

    /// A terminal session's `ask_user` is typed at the terminal, unless a field cannot be typed (a
    /// multi-select): then a device that shows the form answers it through the hook.
    #[tokio::test]
    async fn a_terminal_form_with_a_multi_select_is_held_for_a_device_that_shows_it() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let rig = rig();
        let _reader = rig
            .broker
            .link_as(crate::broker::Shows::of(true, Some([6, 6])));
        let tdir = std::env::temp_dir().join(format!("agentlink-tty-ask-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tdir);
        let env = Arc::new(ConnEnv {
            jobs: Arc::new(crate::jobs::Jobs::new(
                Arc::clone(&rig.registry),
                crate::jobs::Config::default(),
            )),
            registry: Arc::clone(&rig.registry),
            broker: Arc::clone(&rig.broker),
            trace: Trace::new(tdir.join("trace"), tdir.join("audit.jsonl")),
            status: Arc::new(|| json!({})),
            token_file: "/nonexistent/agentlink-test/remote.token".into(),
            home: "/nonexistent/agentlink-test".into(),
            modules: crate::ctx::Modules::default(),
            ota: Arc::new(crate::ota::Ota::new(Arc::new(crate::ota::TestHost(
                "/nonexistent/agentlink-test".into(),
            )))),
        });
        let ask = |props: Value| {
            json!({"agent": "copilot", "event": "preToolUse", "tty": "/dev/ttys042",
                "payload": {"sessionId": "tty-ask", "cwd": "/nonexistent/p", "toolName": "ask_user",
                    "toolArgs": {"message": "Setup", "requestedSchema": {"properties": props}}},
                "await": {"wait_ms": 30_000, "window": true}})
        };
        let hook = |v: Value| {
            let env = env.clone();
            async move {
                let (cli, daemon) = tokio::io::duplex(4096);
                let conn = tokio::spawn(handle_conn(daemon, env, Peer::Local));
                let (r, mut w) = tokio::io::split(cli);
                w.write_all(format!("{v}\n").as_bytes()).await.unwrap();
                w.shutdown().await.unwrap();
                let mut got = Vec::new();
                let mut lines = tokio::io::BufReader::new(r).lines();
                while let Ok(Some(l)) = lines.next_line().await {
                    if !l.trim().is_empty() {
                        got.push(serde_json::from_str::<Value>(&l).unwrap());
                    }
                }
                conn.await.unwrap();
                got
            }
        };
        // every field can be typed: released at once, the terminal draws the form
        let typed = ask(json!({"color": {"type": "string", "enum": ["Red", "Blue"]}}));
        assert_eq!(hook(typed).await, vec![json!({"decision": "none"})]);
        assert!(rig.broker.pending().is_empty());
        let multi = ask(json!({"tops": {"type": "array", "title": "Toppings",
            "items": {"enum": ["Cheese", "Olives"]}}}));
        let held = tokio::spawn(hook(multi));
        let broker = rig.broker.clone();
        let rid = tokio::time::timeout(Duration::from_secs(5), async move {
            loop {
                if let Some(a) = broker.pending().pop() {
                    return a.rid;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        rig.broker
            .answer_questions(rid, &[0b11], &[None], 0)
            .unwrap();
        let got = tokio::time::timeout(Duration::from_secs(5), held)
            .await
            .unwrap()
            .unwrap();
        let last = got.last().unwrap();
        assert_eq!(last["decision"], "allow", "{got:?}");
        assert_eq!(
            last["answers"]["Setup"],
            json!(["Cheese", "Olives"]),
            "{last}"
        );
        let _ = std::fs::remove_dir_all(&tdir);
    }
}
