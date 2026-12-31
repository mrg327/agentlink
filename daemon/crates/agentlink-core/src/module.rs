//! The seam between the agentlink daemon (core) and a device module (docs/design/SPLIT.md §3.2).
//!
//! Core's protocol host speaks to every link: handshake, privacy and version filtering, deltas and
//! the closed command set. A device module adds what one device needs through [`DeviceModule`]: its
//! transports, which devices are its own, who is admitted, messages of its own, an edit of
//! everything sent, control requests and status. A module never writes to a link itself; it hands
//! messages to the host ([`ToLink`]), so filtering and tracing apply to all of them.
//!
//! **Claiming** (SPLIT.md §3.13). When a link's hello arrives, the host gives the link to the first
//! module, in registration order, whose [`DeviceModule::claims`] is true. That module's per-link
//! hooks (`admit`, `readmit`, `on_hello`, `firmware`, `on_link`, `on_message`, `outbound`,
//! `link_down`, the hold) run for that link only; no other module sees it. A link no module claims is served by core
//! itself with the base protocol: admitted on `usb` (a cable is physical, like the watch's
//! USB-first rule), `ws` (loopback only) and `ble` when the device is trusted ([`crate::trust`]),
//! refused on any other transport.
//!
//! ```
//! use agentlink_core::{Admit, DeviceModule, LinkInfo};
//! use agentlink_proto::{DeviceClass, Hello};
//!
//! /// Owns pads, and serves them only on its own transport.
//! struct Picky;
//! impl DeviceModule for Picky {
//!     fn name(&self) -> &'static str {
//!         "picky"
//!     }
//!     fn claims(&self, _link: &LinkInfo, hello: &Hello) -> bool {
//!         hello.dev.class == DeviceClass::Pad
//!     }
//!     fn admit(&self, link: &LinkInfo, _hello: &Hello) -> Admit {
//!         if link.transport == "picky" { Admit::Serve } else { Admit::Refuse }
//!     }
//! }
//! let module: Box<dyn DeviceModule> = Box::new(Picky);
//! assert_eq!(module.name(), "picky");
//! assert!(module.transports().is_empty(), "no transports of its own: core's only");
//! ```

use crate::ota::FwPolicy;
use crate::transport::Transport;
use agentlink_proto::{Feature, Hello, Message};
use serde_json::{Map, Value};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

/// The protocol minor from which a device's optional groups follow its feature flags.
///
/// From it (`caps.feats`, PROTOCOL.md §1): a device at this minor or later that does not claim a group gets
/// nothing of it. An older device is taken to have every group its minor knows, as before.
pub const CAPS_MINOR: u64 = 26;

/// Whether the device that sent `hello` claims the optional group `f` (see [`CAPS_MINOR`]). The
/// group's own minor is checked apart.
pub(crate) fn claims(hello: &Hello, f: Feature) -> bool {
    hello.proto.1 < CAPS_MINOR || hello.caps.feats.contains(&f)
}

/// A link as the host knows it before the device is admitted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkInfo {
    /// The transport's name: `usb`, `ble`, `ws`, …
    pub transport: &'static str,
    /// The peer, for logs and status.
    pub peer: String,
}

/// An admitted, handshaken device on a link.
#[derive(Debug, Clone, Copy)]
pub struct Device<'a> {
    /// The host's id for the link, unique while the daemon runs.
    pub id: u64,
    /// The link it came in on.
    pub link: &'a LinkInfo,
    /// Its last hello.
    pub hello: &'a Hello,
    /// A module holds the link ([`ToLink::Hold`]): commands go to the module, not to core.
    pub held: bool,
}

impl Device<'_> {
    /// Whether the device claims the optional group `f`: from [`CAPS_MINOR`] by its feature flags;
    /// an older device is taken to have every group (its minor still gates each one).
    pub fn claims(&self, f: Feature) -> bool {
        claims(self.hello, f)
    }
}

/// What happens before a link's hello, for a module that watches silent links.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreHello {
    /// [`DeviceModule::hello_timeout`] passed with no hello; the host keeps waiting.
    Late,
    /// The hello arrived.
    Hello,
    /// The link ended, or failed, before its hello.
    Ended,
}

/// Whether the host serves a device that sent its hello.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admit {
    /// Welcome, snapshot and everything after.
    Serve,
    /// Nothing: the host keeps the link open and silent, lists it as not trusted, and asks
    /// [`DeviceModule::readmit`] every few seconds.
    Refuse,
}

/// From a module to one link's host task.
#[derive(Debug)]
pub enum ToLink {
    /// Send a message (filtered and traced like any other).
    Send(Box<Message>),
    /// Hold the link (true): registry updates are dropped and commands go to the module. Giving it
    /// back (false) sends the device a full replacement.
    Hold(bool),
}

/// A link task's inbox for a module.
pub type LinkTx = UnboundedSender<ToLink>;

/// A control request that runs while the client's connection stays open.
pub type Stream = Pin<Box<dyn Future<Output = ()> + Send>>;

/// A module's answer to a control request from the CLI (`{"ctl": name, …}`).
pub enum Ctl {
    /// One line.
    Reply(Value),
    /// A run that writes one line per value it sends; the client closing its end drops the receiver,
    /// which the run takes as a cancel.
    Stream(Box<dyn FnOnce(UnboundedSender<Value>) -> Stream + Send>),
}

impl std::fmt::Debug for Ctl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Ctl::Reply(v) => f.debug_tuple("Reply").field(v).finish(),
            Ctl::Stream(_) => f.write_str("Stream"),
        }
    }
}

/// What core gives a module: where its files go, the trace, and how many requests wait.
pub trait Host: Send + Sync {
    /// The daemon's home (`~/.agentlink`, or `AGENTLINK_HOME`).
    fn home(&self) -> PathBuf;
    /// One line in the audit log (and the trace).
    fn audit(&self, kind: &str, sid: Option<u64>, rid: Option<u64>, msg: Value);
    /// One internal event in the trace, from `src` (a transport's name).
    fn note(&self, src: &str, kind: &str, msg: Value);
    /// Requests waiting for an answer from a device.
    fn pending(&self) -> usize;
    /// The key of the session `sid` on this machine: `agent:SESSION_ID`, as the agent itself names
    /// it. For a module in the daemon's process that reads what the agent keeps of the session.
    /// `None` for an unknown session and for one on another machine.
    fn session_key(&self, _sid: u64) -> Option<String> {
        None
    }
}

/// One device's part of the daemon, registered at start-up. Every hook has a default, so a module
/// implements only what its device needs; by default it claims no link ([`DeviceModule::claims`]).
///
/// Hooks that take a link or a device run only for links the module claimed. `transports`, `ctl`
/// and `status` belong to the module as a whole; `hello_timeout` and `pre_hello` come before any
/// hello, so every module hears them for every link.
pub trait DeviceModule: Send + Sync {
    /// A short name for logs.
    fn name(&self) -> &'static str;

    /// The transports the host accepts links on, beside core's own (WebSocket, USB with the `usb`
    /// feature, BLE with the `ble` feature).
    fn transports(&self) -> Vec<Box<dyn Transport>> {
        Vec::new()
    }

    /// Whether the device that sent `hello` on `link` is this module's: usually by
    /// `hello.dev.class` (the watch's module claims `watch` and `sim`), or by the module's own transport.
    ///
    /// Asked on each hello. The first module, in registration order, that claims a link owns it,
    /// and its per-link hooks run for that link only. A link no module claims is served by core's
    /// generic path (base protocol; admitted on `usb` and `ws`, on `ble` when trusted, refused
    /// elsewhere). A new hello on
    /// a live link that would change its owner ends the link. By default a module claims nothing.
    fn claims(&self, _link: &LinkInfo, _hello: &Hello) -> bool {
        false
    }

    /// How long a link may stay silent before [`PreHello::Late`], or `None` to not watch it. Asked
    /// of every module for every link: no module owns a link before its hello.
    fn hello_timeout(&self, _link: &LinkInfo) -> Option<Duration> {
        None
    }

    /// Before the hello: it arrived, is late, or never came. Every module hears it for every link.
    fn pre_hello(&self, _link: &LinkInfo, _ev: PreHello) {}

    /// Whether to serve the device that sent `hello` on a link this module claimed, asked before
    /// any session data reaches the link, and again on each new hello on a live link.
    fn admit(&self, _link: &LinkInfo, _hello: &Hello) -> Admit {
        Admit::Serve
    }

    /// Whether a device this module refused may be served now; asked every few seconds while the
    /// link stays open. By default a refused device stays refused.
    fn readmit(&self, _link: &LinkInfo, _hello: &Hello) -> bool {
        false
    }

    /// After each handshake (welcome and snapshot sent).
    fn on_hello(&self, _dev: &Device<'_>) {}

    /// Once a link is served: the inbox a module sends its messages to.
    fn on_link(&self, _id: u64, _tx: LinkTx) {}

    /// A message from the device. Return it to let core handle it, or `None` when the module took
    /// it. While the link is held, every command comes here first and core only acknowledges it.
    fn on_message(&self, _dev: &Device<'_>, msg: Message) -> Option<Message> {
        Some(msg)
    }

    /// The link is gone.
    fn link_down(&self, _id: u64) {}

    /// How core updates the firmware of `dev`, a device on a link this module claimed, when it
    /// claims the `ota` feature (PROTOCOL.md §6c, `agentlink ota`): which images it takes, whether a
    /// patch may go, where sent images are kept. Asked after each handshake. By default the generic
    /// ESP32 policy ([`FwPolicy::default`]); `None`: core does not update this device.
    fn firmware(&self, _dev: &Device<'_>) -> Option<FwPolicy> {
        Some(FwPolicy::default())
    }

    /// Every message on its way to `dev`, a device on a link this module claimed, after core's own
    /// filtering: what the device can show.
    fn outbound(&self, _dev: &Device<'_>, _msg: &mut Message) {}

    /// A control request named `name` (`req` is the whole line), or `None` when it is not this
    /// module's.
    fn ctl(&self, _name: &str, _req: &Value) -> Option<Ctl> {
        None
    }

    /// Keys for `agentlink status`, after `devices`.
    fn status(&self) -> Map<String, Value> {
        Map::new()
    }
}
