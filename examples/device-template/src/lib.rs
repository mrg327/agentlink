//! A device template for agentlink (docs/guide/build-a-device.md, path 2): a [`DeviceModule`] on
//! core's public API, with a fake transport in place of your device's.
//!
//! Copy this crate into your device's repository, rename it, and replace the fake transport with
//! your own. Core's protocol host does the rest: the handshake, sessions, attentions, commands,
//! privacy filtering and the trace. Each hook below has a default that does nothing; keep the ones
//! your device needs. `claims` decides which links are this module's: the others never reach its
//! hooks. A device that speaks only the base protocol over USB or the loopback WebSocket needs no
//! module at all: core serves a link nobody claims. The StopWatch's module (`m5-stopwatch-agentlink`, `agentlink-stopwatch`) is a
//! full worked example: USB and BLE, pairing, trust, firmware updates.
#![warn(missing_docs)]

pub mod fake;

use agentlink_core::{Admit, Ctl, Device, DeviceModule, Host, LinkInfo, Transport};
use agentlink_proto::Hello;
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// The template's module: one transport whose links it claims, devices that say who they are
/// admitted, a count of devices that said hello, and one control request.
pub struct Template {
    host: Arc<dyn Host>,
    transport: Mutex<Option<fake::FakeTransport>>,
    hellos: AtomicU64,
}

impl std::fmt::Debug for Template {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Template")
            .field("hellos", &self.hellos)
            .finish_non_exhaustive()
    }
}

impl Template {
    /// The module with its transport, and the plug that opens links on that transport.
    pub fn new(host: Arc<dyn Host>) -> (Self, fake::Plug) {
        let (transport, plug) = fake::transport();
        let module = Template {
            host,
            transport: Mutex::new(Some(transport)),
            hellos: AtomicU64::new(0),
        };
        (module, plug)
    }
}

impl DeviceModule for Template {
    fn name(&self) -> &'static str {
        "template"
    }

    /// Core asks once, at start: the transports whose links this module brings.
    fn transports(&self) -> Vec<Box<dyn Transport>> {
        let mut slot = self
            .transport
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        slot.take()
            .map(|t| vec![Box::new(t) as Box<dyn Transport>])
            .unwrap_or_default()
    }

    /// Which links are this module's: here every link on its own transport. A device on core's
    /// USB or WebSocket transport is usually claimed by its class instead
    /// (`hello.dev.class == DeviceClass::Pad`). Only a claimed link reaches the hooks below.
    fn claims(&self, link: &LinkInfo, _hello: &Hello) -> bool {
        link.transport == fake::NAME
    }

    /// Who is served, among the devices this module claimed.
    fn admit(&self, _link: &LinkInfo, hello: &Hello) -> Admit {
        if hello.dev.uid == [0; 8] {
            Admit::Refuse // a device of ours must say who it is (a uid of zeros says nothing)
        } else {
            Admit::Serve
        }
    }

    fn on_hello(&self, dev: &Device<'_>) {
        self.hellos.fetch_add(1, Ordering::Relaxed);
        self.host.note(
            "template",
            "hello",
            json!({ "id": dev.id, "transport": dev.link.transport }),
        );
    }

    /// `{"ctl": "template"}` on core's socket, as a device's CLI command would send it.
    fn ctl(&self, name: &str, _req: &Value) -> Option<Ctl> {
        (name == "template").then(|| Ctl::Reply(json!({ "ok": true, "hellos": self.hellos() })))
    }

    /// Keys added to `agentlink status`, after `devices`.
    fn status(&self) -> Map<String, Value> {
        let mut out = Map::new();
        out.insert("template".into(), json!({ "hellos": self.hellos() }));
        out
    }
}

impl Template {
    /// How many devices said hello since the daemon started.
    pub fn hellos(&self) -> u64 {
        self.hellos.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests;
