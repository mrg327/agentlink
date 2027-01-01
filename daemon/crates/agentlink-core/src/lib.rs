//! Core agentlink: the daemon's logic as a library (docs/design/SPLIT.md §3.2).
//!
//! sources (hooks, …) → registry → device links (USB, BLE, WebSocket), with everything traced to
//! `~/.agentlink/trace/`. A device plugs in as a [`DeviceModule`]; core's protocol host speaks to
//! every link, so admission, privacy filtering and tracing apply to whatever a module sends. Core
//! has three transports of its own: the WebSocket (loopback only), USB serial (feature `usb`) and
//! BLE (feature `ble`), both features on by default. A device that speaks the base protocol over
//! any of them needs no module: a link no module claims ([`DeviceModule::claims`]) is served by
//! core, on BLE only when the device is trusted ([`trust`]).
//!
//! A daemon with a device is a few lines (the `agentlinkd` binary is this, with the StopWatch):
//!
//! ```no_run
//! use agentlink_core::{Core, DeviceModule, Host};
//! use std::sync::Arc;
//!
//! struct MyDevice(Arc<dyn Host>);
//! impl DeviceModule for MyDevice {
//!     fn name(&self) -> &'static str {
//!         "my-device"
//!     }
//! }
//!
//! #[tokio::main]
//! async fn main() -> anyhow::Result<()> {
//!     let core = Core::new();
//!     core.add(Arc::new(MyDevice(core.host())));
//!     core.run().await
//! }
//! ```

#![warn(missing_docs)]

mod arbiter;
mod ask;
mod ble;
mod broker;
mod cloud_sessions;
mod copilot_desktop;
mod copilot_log;
mod copilot_state;
mod ctx;
mod deltas;
mod device;
mod focus;
mod graph;
mod hook_source;
mod inbox;
mod ipc;
mod jobs;
mod keepawake;
mod keys;
mod lastmsg;
mod module;
mod narrator;
mod nested;
mod notify;
mod paths;
mod pointer;
mod power;
mod presence;
mod prompt;
mod queue;
mod registry;
mod remote;
mod review;
mod rich;
mod say;
mod scroll;
mod seen;
mod sel;
mod source;
mod standing;
mod tidy;
mod tiles;
mod trace;
mod turn;
mod typing;
mod usage;
#[cfg(feature = "usb")]
mod usb;
mod voice;
mod window;
mod ws;

pub mod ota;
pub mod text;
mod transport;
pub mod trust;

#[cfg(feature = "ble")]
pub use ble::{BleConfig, NAME_PREFIXES, RX_UUID, SERVICE_UUID, TX_UUID};
pub use module::{
    Admit, Ctl, Device, DeviceModule, Host, LinkInfo, LinkTx, PreHello, Stream, ToLink, CAPS_MINOR,
};
pub use ota::FwPolicy;
pub use transport::{Link, Transport};
#[cfg(feature = "usb")]
pub use usb::{UsbId, ESP_USB_JTAG};
/// The UUID type of [`BleConfig`].
#[cfg(feature = "ble")]
pub use uuid::Uuid;

use anyhow::Result;
use ctx::CoreCtx;
use serde_json::{json, Map, Value};
use source::AgentSource;
use std::sync::{Arc, PoisonError};

const DEFAULT_WS_ADDR: &str = "127.0.0.1:7878";

/// The daemon's core: the session registry, the broker, the hook socket and the protocol host, with
/// the device modules registered on it. Cheap to clone (one shared state).
#[derive(Clone)]
pub struct Core {
    ctx: Arc<CoreCtx>,
    started: u64,
    /// The USB ids core's USB transport opens ports for.
    #[cfg(feature = "usb")]
    usb_ids: Arc<std::sync::Mutex<Vec<UsbId>>>,
    /// What core's BLE transport looks for.
    #[cfg(feature = "ble")]
    ble: Arc<std::sync::Mutex<BleConfig>>,
}

impl std::fmt::Debug for Core {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Core")
            .field("started", &self.started)
            .finish_non_exhaustive()
    }
}

impl Default for Core {
    fn default() -> Self {
        Self::new()
    }
}

impl Core {
    /// Core state from the environment (`AGENTLINK_HOME`, …), tracing to its home. Nothing listens
    /// until [`Core::run`].
    pub fn new() -> Self {
        Self::with_trace(
            trace::Trace::new(paths::trace_dir(), paths::audit_log()),
            Some(paths::home()),
        )
    }

    /// Like [`Core::new`], but writes no trace, no audit log and no trusted-devices list (a device
    /// core serves on BLE is judged against an empty list): for tests and tools.
    pub fn untraced() -> Self {
        Self::with_trace(trace::Trace::null(), None)
    }

    fn with_trace(trace: trace::Trace, trust_home: Option<std::path::PathBuf>) -> Self {
        let registry = Arc::new(registry::Registry::new(trace.clone()));
        if let Some(home) = &trust_home {
            registry.persist_seen(home.join("seen.json"));
        }
        // a desktop session's queued reply shows on its card like a terminal's (`qd`); one daemon,
        // one core: the first one built observes the global inbox
        let reg = Arc::downgrade(&registry);
        inbox::global().observe(Box::new(move |key, queued| {
            if let Some(r) = reg.upgrade() {
                if let Some(sid) = r.sid_of(key) {
                    r.set_qd(sid, &queue::preview(queued));
                }
            }
        }));
        let broker = Arc::new(broker::Broker::new(Arc::clone(&registry)));
        let mut ctx = CoreCtx::new(
            registry,
            broker,
            trace,
            focus::default_driver(),
            focus::default_scroll_driver(),
        );
        ctx.power = trust_home.as_deref().map(power::PowerLog::new);
        ctx.trust_home = trust_home;
        Core {
            ctx: Arc::new(ctx),
            started: registry::now_unix(),
            #[cfg(feature = "usb")]
            usb_ids: Arc::new(std::sync::Mutex::new(vec![ESP_USB_JTAG])),
            #[cfg(feature = "ble")]
            ble: Arc::default(),
        }
    }

    /// Adds a USB vendor and product id whose serial ports core's USB transport opens, beside the
    /// ESP USB-JTAG ([`ESP_USB_JTAG`]). Call it before [`Core::run`]. `AGENTLINK_USB_IDS` replaces
    /// the whole list.
    #[cfg(feature = "usb")]
    pub fn usb_id(&self, id: UsbId) {
        let mut ids = self.usb_ids.lock().unwrap_or_else(PoisonError::into_inner);
        if !ids.contains(&id) {
            ids.push(id);
        }
    }

    /// Replaces what core's BLE transport looks for: by default the agentlink service and
    /// characteristics ([`SERVICE_UUID`], [`RX_UUID`], [`TX_UUID`]) and the names in
    /// [`NAME_PREFIXES`]. For a device with UUIDs of its own; call it before [`Core::run`].
    #[cfg(feature = "ble")]
    pub fn ble(&self, cfg: BleConfig) {
        *self.ble.lock().unwrap_or_else(PoisonError::into_inner) = cfg;
    }

    /// What a module gets from core: its home, the trace, the requests waiting.
    pub fn host(&self) -> Arc<dyn Host> {
        Arc::new(ctx::CoreHost::new(&self.ctx))
    }

    /// Registers a device module. Register every module before [`Core::run`] or the first
    /// [`Core::serve`]: a link uses the modules registered when it opened.
    pub fn add(&self, module: Arc<dyn DeviceModule>) {
        self.ctx.add_module(module);
    }

    /// Serves one device link through the protocol host until it ends: admission, handshake,
    /// deltas, commands. [`Core::run`] does this for every transport's links; a test or a custom
    /// transport calls it directly.
    ///
    /// # Errors
    ///
    /// When the link fails, or the device speaks another protocol major.
    pub async fn serve(&self, link: Box<dyn Link>, transport: &'static str) -> Result<()> {
        device::run_link(Arc::clone(&self.ctx), link, transport).await
    }

    /// What `agentlink status` prints: the daemon, its devices, each module's keys, sessions.
    pub fn status(&self) -> Value {
        let ctx = &self.ctx;
        let devices: Vec<Value> = ctx
            .devices
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        let mut out = Map::new();
        out.insert("ok".into(), json!(true));
        out.insert("version".into(), json!(env!("CARGO_PKG_VERSION")));
        out.insert("pid".into(), json!(std::process::id()));
        out.insert(
            "uptime_s".into(),
            json!(registry::now_unix().saturating_sub(self.started)),
        );
        out.insert("host".into(), json!(ctx.host));
        out.insert("devices".into(), json!(devices));
        // BLE devices that link but are not paired (ble/pairing.rs)
        // and those in range it has never linked, so does not connect to (ble/known.rs)
        let mut unpaired = ctx.pairing.status();
        let unknown = ble::seen::unknown(&unpaired);
        unpaired.extend(unknown);
        out.insert("unpaired".into(), json!(unpaired));
        out.extend(ctx.modules().status());
        // the last power report of each device core logged, beside a module's own (power.rs)
        let reports = ctx
            .power
            .as_ref()
            .map(power::PowerLog::status)
            .unwrap_or_default();
        match out.get_mut("power") {
            _ if reports.is_empty() => {}
            Some(Value::Array(theirs)) => theirs.extend(reports),
            _ => {
                out.insert("power".into(), Value::Array(reports));
            }
        }
        out.insert("sessions".into(), json!(ctx.registry.snapshot()));
        out.insert("selected".into(), json!(ctx.registry.selection()));
        out.insert("remotes".into(), json!(ctx.registry.remotes()));
        out.insert("attaches".into(), json!(ctx.registry.attaches()));
        out.insert("presence".into(), presence_status(&ctx.registry));
        out.insert("notify".into(), json!(notify::name(notify::mode())));
        out.insert("keep_awake".into(), keepawake::status_json());
        Value::Object(out)
    }

    /// Runs the daemon until Ctrl-C or SIGTERM: the hook socket, the WebSocket transport, the USB
    /// transport (feature `usb`, unless `AGENTLINK_USB=0`), the BLE transport (feature `ble`, unless
    /// `AGENTLINK_BLE=0`) and every module's transports, and the protocol host on every link. The
    /// caller sets up logging (`tracing`).
    ///
    /// # Errors
    ///
    /// When the WebSocket address cannot be bound or is not loopback (PROTOCOL.md §8.4), or the stop
    /// signal cannot be awaited.
    pub async fn run(self) -> Result<()> {
        let ctx = Arc::clone(&self.ctx);
        let modules = ctx.modules();
        if let Some(stt) = &ctx.stt {
            stt.warm();
        }
        ctx.jobs.spawn_ticker();
        if let Some(cli) = focus::copilot_app_cli() {
            // a reply for an idle Copilot desktop session starts its next turn through the app
            tracing::info!(
                "inbox: idle desktop sessions are woken via {}",
                cli.display()
            );
            inbox::global().wake_with(Box::new(move |key, text| {
                let (cli, key) = (cli.clone(), key.to_owned());
                std::thread::spawn(
                    move || match focus::send_to_copilot_app(&cli, &key, &text) {
                        Ok(()) => tracing::info!("inbox: woke {key} through the Copilot app"),
                        Err(e) => {
                            tracing::warn!(
                                "inbox: could not wake {key} through the Copilot app: {e}"
                            );
                            inbox::global().requeue(&key, text);
                        }
                    },
                );
            }));
        }
        queue::spawn_delivery(Arc::clone(&ctx), queue::SETTLE);
        let narr = narrator::Config::load();
        if narr.enabled {
            narrator::spawn(&ctx.registry, narr, Arc::clone(&ctx.say));
        }
        let awake = keepawake::spawn(
            Arc::clone(&ctx.registry),
            Box::new(keepawake::ChildInhibitor::system()),
        );

        let status: hook_source::StatusFn = {
            let core = self.clone();
            Arc::new(move || core.status())
        };
        let sources: Vec<Box<dyn AgentSource>> = vec![Box::new(hook_source::HookSource {
            socket: paths::hook_socket(),
            remote_socket: paths::remote_socket(),
            token_file: paths::remote_token(),
            home: paths::home(),
            trace: ctx.trace.clone(),
            status,
            broker: Arc::clone(&ctx.broker),
            jobs: Arc::clone(&ctx.jobs),
            modules: modules.clone(),
            ota: Arc::clone(&ctx.ota),
        })];
        for s in sources {
            let reg = Arc::clone(&ctx.registry);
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
        tokio::spawn(accept_loop(Box::new(ws), Arc::clone(&ctx)));
        #[cfg(feature = "usb")]
        if usb::enabled() {
            let ids = self
                .usb_ids
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            let ids = usb::UsbId::from_env(ids);
            tracing::info!("usb transport looking for {ids:04x?}");
            let t = usb::UsbTransport::new(ids);
            tokio::spawn(accept_loop(Box::new(t), Arc::clone(&ctx)));
        }
        #[cfg(feature = "ble")]
        if ble::enabled() {
            let cfg = self
                .ble
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            tracing::info!(
                "ble transport looking for service {} or names {:?}",
                cfg.service,
                cfg.name_prefixes
            );
            let t =
                ble::BleTransport::new(cfg, Arc::clone(&ctx.pairing), ctx.trust_home.as_deref());
            tokio::spawn(accept_loop(Box::new(t), Arc::clone(&ctx)));
        } else {
            tracing::info!("ble transport off (AGENTLINK_BLE)");
        }
        for t in modules.transports() {
            tokio::spawn(accept_loop(t, Arc::clone(&ctx)));
        }

        wait_for_stop().await?;
        tracing::info!("shutting down");
        awake.shutdown();
        let _ = std::fs::remove_file(paths::hook_socket());
        let _ = std::fs::remove_file(paths::remote_socket());
        for socket in ctx.registry.attach_sockets() {
            let _ = std::fs::remove_file(socket);
        }
        Ok(())
    }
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

async fn accept_loop(mut transport: Box<dyn Transport>, shared: Arc<CoreCtx>) {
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
