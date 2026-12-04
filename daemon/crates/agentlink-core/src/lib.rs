//! Core agentlink: the daemon's logic as a library (docs/design/SPLIT.md §3.2).
//!
//! sources (hooks, …) → registry → device links (USB, BLE, WebSocket), with everything traced to
//! `~/.agentlink/trace/`. The `agentlinkd` binary is a thin main around [`run`].

#![warn(missing_docs)]

mod ask;
mod bench;
mod ble;
mod broker;
mod copilot_desktop;
mod deltas;
mod device;
mod focus;
mod fwcache;
mod graph;
mod hook_source;
mod ipc;
mod jobs;
mod keepawake;
mod keys;
mod lastmsg;
mod notify;
mod ota;
mod pairing;
mod paths;
mod pointer;
mod power;
mod presence;
mod prompt;
mod queue;
mod registry;
mod remote;
mod scroll;
mod source;
mod standing;
mod trace;
mod trust;
mod turn;
mod typing;
mod usage;
mod usb;
mod voice;
mod watchtext;
mod window;
mod ws;

pub mod text;
mod transport;

pub use transport::{Link, Transport};

use anyhow::Result;
use device::Shared;
use serde_json::json;
use source::AgentSource;
use std::sync::Arc;

const DEFAULT_WS_ADDR: &str = "127.0.0.1:7878";

/// Runs the daemon until Ctrl-C or SIGTERM: the hook socket, the WebSocket and device transports,
/// and the protocol host on every link. The caller sets up logging (`tracing`).
///
/// # Errors
///
/// When the WebSocket address cannot be bound, or the stop signal cannot be awaited.
///
/// # Panics
///
/// `agentlink status` panics its request (not the daemon) if a link task panicked holding the
/// device list.
pub async fn run() -> Result<()> {
    let trace = trace::Trace::new(paths::trace_dir(), paths::audit_log());
    let registry = Arc::new(registry::Registry::new(trace.clone()));
    let broker = Arc::new(broker::Broker::new(registry.clone()));
    let shared = Arc::new(Shared::new(
        registry.clone(),
        broker.clone(),
        trace.clone(),
        focus::default_driver(),
        focus::default_scroll_driver(),
    ));
    if let Some(stt) = &shared.stt {
        stt.warm();
    }
    shared.jobs.spawn_ticker();
    queue::spawn_delivery(shared.clone(), queue::SETTLE);
    let awake = keepawake::spawn(
        registry.clone(),
        Box::new(keepawake::ChildInhibitor::system()),
    );
    let started = registry::now_unix();

    let status: hook_source::StatusFn = {
        let shared = shared.clone();
        Arc::new(move || {
            json!({
                "ok": true,
                "version": env!("CARGO_PKG_VERSION"),
                "pid": std::process::id(),
                "uptime_s": registry::now_unix().saturating_sub(started),
                "host": shared.host,
                "devices": shared.devices.lock().unwrap().values().collect::<Vec<_>>(),
                "unpaired": shared.pairing.status(),
                "power": shared.power.status(),
                "sessions": shared.registry.snapshot(),
                "remotes": shared.registry.remotes(),
                "attaches": shared.registry.attaches(),
                "presence": presence_status(&shared.registry),
                "notify": notify::name(notify::mode()),
                "keep_awake": keepawake::status_json(),
            })
        })
    };

    let sources: Vec<Box<dyn AgentSource>> = vec![Box::new(hook_source::HookSource {
        socket: paths::hook_socket(),
        remote_socket: paths::remote_socket(),
        token_file: paths::remote_token(),
        home: paths::home(),
        trace: trace.clone(),
        status,
        broker,
        jobs: shared.jobs.clone(),
        ota: shared.ota.clone(),
        bench: shared.bench.clone(),
    })];
    for s in sources {
        let reg = registry.clone();
        tokio::spawn(async move {
            let name = s.name();
            if let Err(e) = s.run(reg).await {
                tracing::error!("source {name} stopped: {e:#}");
            }
        });
    }

    let addr = std::env::var("AGENTLINK_WS_ADDR").unwrap_or_else(|_| DEFAULT_WS_ADDR.into());
    let ws = ws::WsTransport::bind(&addr).await?;
    tracing::info!("websocket transport listening on ws://{}", ws.local_addr()?);
    tokio::spawn(accept_loop(Box::new(ws), shared.clone()));
    if env_enabled("AGENTLINK_USB") {
        tokio::spawn(accept_loop(
            Box::new(usb::UsbTransport::new()),
            shared.clone(),
        ));
    }
    if env_enabled("AGENTLINK_BLE") {
        tokio::spawn(accept_loop(
            Box::new(ble::BleTransport::new(Arc::clone(&shared.pairing))),
            shared.clone(),
        ));
    }

    wait_for_stop().await?;
    tracing::info!("shutting down");
    awake.shutdown();
    let _ = std::fs::remove_file(paths::hook_socket());
    let _ = std::fs::remove_file(paths::remote_socket());
    for socket in registry.attach_sockets() {
        let _ = std::fs::remove_file(socket);
    }
    Ok(())
}

/// Ctrl-C, or SIGTERM (what `systemctl stop` sends) on Unix.
async fn wait_for_stop() -> Result<()> {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            r = tokio::signal::ctrl_c() => r?,
            _ = term.recv() => {}
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c().await?;
        Ok(())
    }
}

/// What the daemon believes about the user, for `agentlink status`. Asks the system (a few small
/// processes), off the async threads.
fn presence_status(registry: &registry::Registry) -> serde_json::Value {
    let sessions: Vec<(u64, Option<registry::HostCtx>)> = registry
        .snapshot()
        .iter()
        .filter(|s| !matches!(s.st, Some(agentlink_proto::SessState::Ended)))
        .map(|s| (s.sid, registry.host_ctx(s.sid)))
        .collect();
    tokio::task::block_in_place(|| presence::global().status(&sessions))
}

/// Transports are on unless the env var is set to `0`/`false`/`off`.
fn env_enabled(var: &str) -> bool {
    !matches!(std::env::var(var).as_deref(), Ok("0" | "false" | "off"))
}

async fn accept_loop(mut transport: Box<dyn Transport>, shared: Arc<Shared>) {
    let name = transport.name();
    loop {
        match transport.accept().await {
            Ok(link) => {
                let shared = shared.clone();
                tokio::spawn(async move {
                    if let Err(e) = device::run_link(shared, link, name).await {
                        tracing::warn!("{name} link ended: {e:#}");
                    }
                });
            }
            Err(e) => {
                tracing::error!("{name} accept failed: {e:#}");
                return;
            }
        }
    }
}
