//! Core's state shared by every link task and source ([`CoreCtx`]), the device modules registered
//! with it ([`Modules`]), the module or generic path that owns one link ([`Owner`]), and what core
//! gives a module ([`CoreHost`]).

use crate::broker::Broker;
use crate::focus::{FocusDriver, ScrollDriver, SystemTerminal, Terminal};
use crate::module::{Admit, Ctl, Device, DeviceModule, Host, LinkInfo, LinkTx, PreHello};
use crate::registry::Registry;
use crate::trace::{Dir, Trace};
use crate::transport::Transport;
use crate::trust;
use agentlink_proto::{Hello, HostInfo, HostOs, Message};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

/// State shared by every link task.
pub struct CoreCtx {
    pub registry: Arc<Registry>,
    pub broker: Arc<Broker>,
    pub trace: Trace,
    pub focus: Arc<dyn FocusDriver>,
    pub scroll: Arc<dyn ScrollDriver>,
    /// The agent's terminal as a keyboard, for quick replies and interrupt (typing.rs).
    pub term: Arc<dyn Terminal>,
    /// Quick replies offered in the welcome; `CmdOp::Type` names one by index.
    pub replies: Vec<String>,
    /// Speech to text for voice dictation (voice.rs); None when whisper.cpp is not installed.
    pub stt: Option<crate::voice::Stt>,
    /// Transcripts waiting for the user's hold (`CmdOp::Dictate`), by recording id.
    pub transcripts: Mutex<crate::voice::Transcripts>,
    /// Messages queued for sessions that cannot take input yet (queue.rs).
    pub queue: crate::queue::Queue,
    pub host: HostInfo,
    /// Terminal commands shown as sessions (jobs.rs).
    pub jobs: Arc<crate::jobs::Jobs>,
    /// Connected, handshaken devices keyed by device uid, for `agentlink status`.
    pub devices: Mutex<BTreeMap<String, Value>>,
    /// Every live link's entry per device uid, oldest first; `devices` shows the newest, so a
    /// device on USB and BLE at once stays listed when one of them ends (device.rs `list`).
    pub device_links: Mutex<BTreeMap<String, Vec<(u64, Value)>>>,
    /// The machine's pointer, driven by the watch's trackpad (pointer.rs, EXPERIMENTS.md).
    pub pointer: Arc<dyn crate::pointer::Pointer>,
    /// Trackpad failures answer at most once a second.
    pub pointer_err: crate::pointer::ErrGate,
    pub next_link: AtomicU64,
    /// BLE devices that link but are not paired, for `agentlink status` (ble/pairing.rs).
    pub pairing: Arc<crate::ble::pairing::Pairing>,
    /// Where the trusted-devices list is (trust.rs); `None` judges against an empty list and
    /// records nothing (tests).
    pub trust_home: Option<PathBuf>,
    /// The devices served on USB, so core serves a device on USB and BLE once (arbiter.rs).
    pub usb: crate::arbiter::UsbUids,
    /// Firmware updates: the devices that take one, and the update running (ota.rs).
    pub ota: Arc<crate::ota::Ota>,
    /// The links that take the narrator's spoken lines (proto 0.37, say.rs).
    pub say: Arc<crate::say::SayHub>,
    /// The power report log (power.rs); `None` writes nothing (tests).
    pub power: Option<crate::power::PowerLog>,
    /// The sessions each device has tidied away (proto 0.36, tidy.rs).
    pub tidy: crate::tidy::Tidy,
    /// Which devices show nested sessions, and the ones each was shown (nested.rs).
    pub nested: crate::nested::Nested,
    /// The device modules, registered before the first link is served.
    modules: RwLock<Modules>,
}

impl CoreCtx {
    pub fn new(
        registry: Arc<Registry>,
        broker: Arc<Broker>,
        trace: Trace,
        focus: Arc<dyn FocusDriver>,
        scroll: Arc<dyn ScrollDriver>,
    ) -> Self {
        let ota = Arc::new(crate::ota::Ota::new(Arc::new(CoreHost {
            trace: trace.clone(),
            broker: Arc::clone(&broker),
            registry: Arc::clone(&registry),
        })));
        CoreCtx {
            ota,
            jobs: Arc::new(crate::jobs::Jobs::new(
                Arc::clone(&registry),
                crate::jobs::Config::from_env(),
            )),
            registry,
            broker,
            trace,
            focus,
            scroll,
            term: Arc::new(SystemTerminal),
            replies: crate::typing::load_replies(&crate::paths::home()),
            stt: crate::voice::Stt::find(),
            transcripts: Mutex::default(),
            queue: crate::queue::Queue::default(),
            host: host_info(),
            devices: Mutex::default(),
            device_links: Mutex::default(),
            pointer: crate::pointer::system(),
            pointer_err: crate::pointer::ErrGate::default(),
            next_link: AtomicU64::new(1),
            pairing: Arc::default(),
            trust_home: None,
            usb: crate::arbiter::UsbUids::default(),
            power: None,
            say: Arc::default(),
            tidy: crate::tidy::Tidy::default(),
            nested: crate::nested::Nested::default(),
            modules: RwLock::default(),
        }
    }

    /// The device modules, as registered so far.
    pub fn modules(&self) -> Modules {
        self.modules
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Registers a device module.
    pub fn add_module(&self, module: Arc<dyn DeviceModule>) {
        self.modules
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .0
            .push(module);
    }
}

pub fn host_info() -> HostInfo {
    let name = std::process::Command::new("hostname")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into());
    // FNV-1a over the hostname: stable 8-byte host id without extra dependencies.
    let h = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    let os = if cfg!(target_os = "macos") {
        HostOs::Mac
    } else if cfg!(windows) {
        HostOs::Win
    } else {
        HostOs::Linux
    };
    HostInfo {
        id: h.to_be_bytes(),
        name,
        os,
    }
}

/// The registered device modules, in registration order.
#[derive(Clone, Default)]
pub struct Modules(Vec<Arc<dyn DeviceModule>>);

impl Modules {
    pub fn transports(&self) -> Vec<Box<dyn Transport>> {
        self.0.iter().flat_map(|m| m.transports()).collect()
    }

    /// The shortest wait any module asks for.
    pub fn hello_timeout(&self, link: &LinkInfo) -> Option<Duration> {
        self.0.iter().filter_map(|m| m.hello_timeout(link)).min()
    }

    pub fn pre_hello(&self, link: &LinkInfo, ev: PreHello) {
        for m in &self.0 {
            m.pre_hello(link, ev);
        }
    }

    /// Who serves the device that sent `hello`: the first module that claims it, or core.
    pub fn claim(&self, link: &LinkInfo, hello: &Hello) -> Owner {
        Owner(self.0.iter().find(|m| m.claims(link, hello)).cloned())
    }

    /// The first module that knows the request.
    pub fn ctl(&self, name: &str, req: &Value) -> Option<Ctl> {
        self.0.iter().find_map(|m| m.ctl(name, req))
    }

    pub fn status(&self) -> Map<String, Value> {
        let mut out = Map::new();
        for m in &self.0 {
            out.extend(m.status());
        }
        out
    }
}

/// Who serves one link: the module that claimed its device ([`DeviceModule::claims`]), whose
/// per-link hooks then run for this link only, or core's generic path (`None`): the base protocol,
/// with no device-specific filtering, admitted on `usb` (a cable is physical, PROTOCOL.md §8; the
/// device is recorded as trusted), on `ws` (loopback only, §8.4), and on `ble` when the device is
/// trusted (trust.rs). Anything else needs a module that judges it.
#[derive(Clone, Default)]
pub struct Owner(Option<Arc<dyn DeviceModule>>);

impl Owner {
    /// The owning module's name, or `core` for the generic path.
    pub fn name(&self) -> &'static str {
        self.0.as_ref().map_or("core", |m| m.name())
    }

    /// Whether `other` is the same module (or both are core).
    pub fn same(&self, other: &Owner) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }

    /// Whether core's generic path serves the link (no module claimed it).
    pub fn is_core(&self) -> bool {
        self.0.is_none()
    }

    pub fn admit(&self, ctx: &CoreCtx, link: &LinkInfo, hello: &Hello) -> Admit {
        let Some(m) = &self.0 else {
            return generic_admit(ctx, link, hello);
        };
        m.admit(link, hello)
    }

    /// A generic device refused on BLE is served once it is listed (`agentlink pair` or
    /// `agentlink devices trust`); on any other transport it stays refused.
    pub fn readmit(&self, ctx: &CoreCtx, link: &LinkInfo, hello: &Hello) -> bool {
        match &self.0 {
            Some(m) => m.readmit(link, hello),
            None if trust::judged(link) == "ble" => {
                let uid = hex::encode(hello.dev.uid);
                let ok = ctx
                    .trust_home
                    .as_deref()
                    .is_some_and(|h| trust::listed(h, &uid));
                if ok {
                    tracing::info!("{}: device {uid} is trusted now, serving it", link.peer);
                }
                ok
            }
            None => false,
        }
    }

    pub fn on_hello(&self, dev: &Device<'_>) {
        if let Some(m) = &self.0 {
            m.on_hello(dev);
        }
    }

    pub fn on_link(&self, id: u64, tx: &LinkTx) {
        if let Some(m) = &self.0 {
            m.on_link(id, tx.clone());
        }
    }

    /// `None` once the module took the message.
    pub fn on_message(&self, dev: &Device<'_>, msg: Message) -> Option<Message> {
        match &self.0 {
            Some(m) => m.on_message(dev, msg),
            None => Some(msg),
        }
    }

    /// How core updates the device's firmware: the module's policy, or the generic one.
    pub fn firmware(&self, dev: &Device<'_>) -> Option<crate::ota::FwPolicy> {
        match &self.0 {
            Some(m) => m.firmware(dev),
            None => Some(crate::ota::FwPolicy::default()),
        }
    }

    pub fn link_down(&self, id: u64) {
        if let Some(m) = &self.0 {
            m.link_down(id);
        }
    }

    pub fn outbound(&self, dev: &Device<'_>, msg: &mut Message) {
        if let Some(m) = &self.0 {
            m.outbound(dev, msg);
        }
    }
}

/// Core's own admission, for a link no module claimed (see [`Owner`]).
fn generic_admit(ctx: &CoreCtx, link: &LinkInfo, hello: &Hello) -> Admit {
    let transport = trust::judged(link);
    if !matches!(transport, "usb" | "ble") {
        return if transport == "ws" {
            Admit::Serve
        } else {
            Admit::Refuse
        };
    }
    let uid = hex::encode(hello.dev.uid);
    let peer = &link.peer;
    let v = match ctx.trust_home.as_deref() {
        Some(home) => trust::check(home, &uid, transport),
        None => trust::decide(&[], &uid, transport),
    };
    match v {
        trust::Verdict::Added(why) => {
            tracing::info!("{peer}: device {uid} is now trusted ({why})");
            Admit::Serve
        }
        trust::Verdict::Trusted => Admit::Serve,
        trust::Verdict::Refused => {
            tracing::warn!(
                "{peer}: device {uid} is not trusted on this PC, not served (`agentlink pair`, `agentlink devices trust {uid}`, or connect it by USB once)"
            );
            ctx.trace.record(
                link.transport,
                Dir::Internal,
                "untrusted",
                None,
                None,
                serde_json::json!({"uid": uid, "peer": peer}),
                None,
            );
            Admit::Refuse
        }
    }
}

/// What core gives a module ([`Host`]).
pub struct CoreHost {
    trace: Trace,
    broker: Arc<Broker>,
    registry: Arc<Registry>,
}

impl CoreHost {
    pub fn new(ctx: &CoreCtx) -> Self {
        CoreHost {
            trace: ctx.trace.clone(),
            broker: Arc::clone(&ctx.broker),
            registry: Arc::clone(&ctx.registry),
        }
    }
}

impl Host for CoreHost {
    fn home(&self) -> PathBuf {
        crate::paths::home()
    }

    fn audit(&self, kind: &str, sid: Option<u64>, rid: Option<u64>, msg: Value) {
        self.trace.audit(kind, sid, rid, msg);
    }

    fn note(&self, src: &str, kind: &str, msg: Value) {
        self.trace
            .record(src, Dir::Internal, kind, None, None, msg, None);
    }

    fn pending(&self) -> usize {
        self.broker.pending().len()
    }

    fn session_key(&self, sid: u64) -> Option<String> {
        self.registry.key_of(sid)
    }
}
