//! The watch's part of the daemon (docs/design/SPLIT.md §3.3): a [`DeviceModule`] for core
//! agentlink with the watch's transports (USB, BLE), pairing and trust, firmware updates, the bench,
//! the power log and the text the watch can draw. It uses only `agentlink_core`'s public API.
//!
//! ```no_run
//! use agentlink_core::Core;
//! use agentlink_stopwatch::StopWatch;
//! use std::sync::Arc;
//!
//! # async fn f() -> anyhow::Result<()> {
//! let core = Core::new();
//! core.add(Arc::new(StopWatch::new(core.host())));
//! core.run().await
//! # }
//! ```

#![warn(missing_docs)]

mod bench;
mod ble;
mod fwcache;
mod ota;
mod pairing;
mod power;
mod trust;
mod usb;
mod watchtext;

use agentlink_core::{
    Admit, Ctl, Device, DeviceModule, Host, LinkInfo, LinkTx, PreHello, Transport,
};
use agentlink_proto::{Feature, Hello, Message};
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// The watch's module: register it on a [`agentlink_core::Core`] with [`agentlink_core::Core::add`].
pub struct StopWatch {
    host: Arc<dyn Host>,
    /// BLE watches that link but are not paired, for `agentlink status` (pairing.rs).
    pairing: Arc<pairing::Pairing>,
    /// The firmware update in progress, and the links it can reach (ota.rs).
    ota: Arc<ota::Ota>,
    /// The bench run holding a link, if any (bench.rs, BENCH.md).
    bench: Arc<bench::Bench>,
    /// Power reports: the CSV log and the last report per device (power.rs, POWER.md).
    power: power::PowerLog,
}

impl std::fmt::Debug for StopWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StopWatch").finish_non_exhaustive()
    }
}

impl StopWatch {
    /// The module, keeping its files (trusted watches, firmware cache, power log) in the host's home.
    pub fn new(host: Arc<dyn Host>) -> Self {
        Self::with_pairing(host, pairing::Pairing::default())
    }

    fn with_pairing(host: Arc<dyn Host>, pairing: pairing::Pairing) -> Self {
        let home = host.home();
        StopWatch {
            pairing: Arc::new(pairing),
            ota: Arc::new(ota::Ota::new(Arc::clone(&host))),
            bench: Arc::new(bench::Bench::new(Arc::clone(&host))),
            power: power::PowerLog::new(&home),
            host,
        }
    }

    fn trusted_watches(&self) -> PathBuf {
        self.host.home().join("trusted-watches.txt")
    }
}

/// Transports are on unless the env var is set to `0`/`false`/`off`.
fn env_enabled(var: &str) -> bool {
    !matches!(std::env::var(var).as_deref(), Ok("0" | "false" | "off"))
}

/// The transport a link is judged as. Test only: `AGENTLINK_TRUST_WS_AS_BLE` treats WebSocket links
/// like BLE ones, for pairing and trust (`tools/trust_e2e.py`).
fn judged(link: &LinkInfo) -> &'static str {
    if link.transport == "ws" && std::env::var_os("AGENTLINK_TRUST_WS_AS_BLE").is_some() {
        "ble"
    } else {
        link.transport
    }
}

impl DeviceModule for StopWatch {
    fn name(&self) -> &'static str {
        "stopwatch"
    }

    fn transports(&self) -> Vec<Box<dyn Transport>> {
        let mut t: Vec<Box<dyn Transport>> = Vec::new();
        if env_enabled("AGENTLINK_USB") {
            t.push(Box::new(usb::UsbTransport::new()));
        }
        if env_enabled("AGENTLINK_BLE") {
            t.push(Box::new(ble::BleTransport::new(Arc::clone(&self.pairing))));
        }
        t
    }

    /// A BLE watch that stays silent past the pairing timeout is not paired (pairing.rs).
    fn hello_timeout(&self, link: &LinkInfo) -> Option<Duration> {
        (judged(link) == "ble").then(|| self.pairing.hello_timeout())
    }

    fn pre_hello(&self, link: &LinkInfo, ev: PreHello) {
        let watched = judged(link) == "ble";
        match ev {
            PreHello::Late => self
                .pairing
                .flag(&link.peer, link.transport, pairing::Why::NoHello),
            PreHello::Hello => self.pairing.hello(&link.peer),
            PreHello::Ended if watched => {
                self.pairing
                    .flag(&link.peer, link.transport, pairing::Why::Dropped);
                self.pairing.ended(&link.peer);
            }
            PreHello::Ended => {}
        }
    }

    /// PROTOCOL.md §8: whether this PC serves the watch that sent `hello` (trust.rs).
    fn admit(&self, link: &LinkInfo, hello: &Hello) -> Admit {
        let uid = hex::encode(hello.dev.uid);
        let peer = &link.peer;
        let v = trust::check(&self.trusted_watches(), &uid, judged(link));
        if let trust::Verdict::Added(why) = v {
            tracing::info!("{peer}: watch {uid} is now trusted ({why})");
        }
        if v == trust::Verdict::Refused {
            tracing::warn!(
                "{peer}: watch {uid} is not trusted on this PC, not served (`agentlink devices trust {uid}`, or connect it by USB once)"
            );
            self.host.note(
                link.transport,
                "untrusted",
                json!({"uid": uid, "peer": peer}),
            );
            return Admit::Refuse;
        }
        Admit::Serve
    }

    /// Listed after all (`agentlink pair` or `agentlink devices trust`).
    fn readmit(&self, link: &LinkInfo, hello: &Hello) -> bool {
        let uid = hex::encode(hello.dev.uid);
        let ok = trust::listed(&self.trusted_watches(), &uid);
        if ok {
            tracing::info!("{}: watch {uid} is trusted now, serving it", link.peer);
        }
        ok
    }

    fn on_hello(&self, dev: &Device<'_>) {
        let key = hex::encode(dev.hello.dev.uid);
        let minor = dev.hello.proto.1;
        let fw = &dev.hello.dev.fw;
        let transport = dev.link.transport;
        // a device that does not claim firmware updates is not offered one (CAPS_MINOR)
        if dev.claims(Feature::Ota) {
            self.ota.hello(&key, dev.id, minor, fw, transport == "usb");
        }
        let debug = dev.hello.caps.feats.contains(&Feature::Debug);
        self.bench.hello(dev.id, &key, minor, debug, fw, transport);
    }

    fn on_link(&self, id: u64, tx: LinkTx) {
        self.ota.attach(id, tx.clone());
        // a bench run holds the link (BENCH.md §4): no registry or broker traffic, its commands go to the run
        self.bench.attach(id, tx);
    }

    fn on_message(&self, dev: &Device<'_>, msg: Message) -> Option<Message> {
        let key = hex::encode(dev.hello.dev.uid);
        match msg {
            Message::FwAck(a) => self.ota.on_ack(&key, a),
            // a report from a device that does not claim power reports is dropped
            Message::Power(_) if !dev.claims(Feature::Power) => {}
            Message::Power(p) => {
                // POWER.md: one CSV row per report, and the last one for `agentlink status`
                let src = power::Source {
                    uid: &key,
                    board: &dev.hello.dev.board,
                    fw: &dev.hello.dev.fw,
                    transport: dev.link.transport,
                };
                self.power.record(&src, &p, now_unix());
            }
            Message::DbgFrames(f) => {
                self.bench.on_event(dev.id, bench::Event::Frames(f));
            }
            Message::DbgUiState(s) => {
                self.bench.on_event(dev.id, bench::Event::UiState(s));
            }
            // held: the run answers every command, nothing reaches an agent or a terminal
            Message::Cmd(cmd) if dev.held => {
                self.bench.on_event(dev.id, bench::Event::Cmd(cmd));
            }
            other => return Some(other),
        }
        None
    }

    fn link_down(&self, id: u64) {
        self.ota.link_down(id);
        self.bench.link_down(id);
    }

    /// PROTOCOL.md §2a: only what the watch's font can draw, cut to its buffers.
    fn outbound(&self, msg: &mut Message) {
        watchtext::for_watch(msg);
    }

    fn ctl(&self, name: &str, req: &Value) -> Option<Ctl> {
        Some(match name {
            // the update runs while the connection stays open, one progress line per event; closing
            // it stops the update (which sends the stop itself before it ends)
            "ota" => match ota::Request::from_json(req) {
                Some(r) => {
                    let ota = Arc::clone(&self.ota);
                    Ctl::Stream(Box::new(move |tx| {
                        Box::pin(async move { ota.run(r, tx).await })
                    }))
                }
                None => Ctl::Reply(json!({"ota": "error", "msg": "missing path"})),
            },
            // BENCH.md §4: one task run on the watch; closing the connection stops it and gives
            // the link back
            "bench" => match bench::Request::from_json(req) {
                Some(r) => {
                    let (bench, pending) = (Arc::clone(&self.bench), self.host.pending());
                    Ctl::Stream(Box::new(move |tx| {
                        Box::pin(async move { bench.run(r, pending, tx).await })
                    }))
                }
                None => Ctl::Reply(json!({"bench": "error", "msg": "missing script"})),
            },
            "ble_seen" => Ctl::Reply(ble::seen::json()),
            "ble_pair" => Ctl::Reply(ble::seen::want(ble::seen::Want {
                name: req["name"].as_str().map(str::to_owned),
                addr: req["addr"].as_str().map(str::to_owned),
            })),
            _ => return None,
        })
    }

    fn status(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("unpaired".into(), json!(self.pairing.status()));
        m.insert("power".into(), self.power.status());
        m
    }
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests;
