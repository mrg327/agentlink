//! The agentlink devices the BLE transport sees, and the pairing window `agentlink pair` opens
//! (`{"ctl":"ble_seen"}` and `{"ctl":"ble_pair"}`, `hook_source.rs`). The CLI asks the daemon instead
//! of scanning itself, so two scanners never fight over the adapter. Each device carries the
//! not-paired reason `pairing.rs` holds for it, so `agentlink pair` can say why it pairs.
//!
//! The reply lists them under `devices`, and again under `watches` for an `agentlink-pair` from
//! before BLE moved into core.

use super::pairing::Pairing;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// A device not heard from for this long is no longer listed.
#[expect(
    clippy::duration_suboptimal_units,
    reason = "Duration::from_mins needs Rust 1.91, the MSRV is 1.88"
)]
const FORGET_AFTER: Duration = Duration::from_secs(60);
/// How long a `ble_pair` request lasts: time to read six digits off the device and type them.
#[expect(
    clippy::duration_suboptimal_units,
    reason = "Duration::from_mins needs Rust 1.91, the MSRV is 1.88"
)]
const PAIR_WINDOW: Duration = Duration::from_secs(180);

#[derive(Debug, Clone)]
struct Seen {
    name: String,
    addr: String,
    rssi: Option<i16>,
    last: Instant,
    linked: bool,
    /// On the known list (known.rs): the transport connects to it on its own.
    known: bool,
}

/// The device `agentlink pair` is pairing, by name or address (either may be absent).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Want {
    pub name: Option<String>,
    pub addr: Option<String>,
}

impl Want {
    /// Whether a device called `name` at `addr` is the one wanted. Addresses compare without case;
    /// a want with neither field matches any device.
    pub fn matches(&self, name: &str, addr: &str) -> bool {
        self.name.as_deref().is_none_or(|n| n == name)
            && self
                .addr
                .as_deref()
                .is_none_or(|a| a.eq_ignore_ascii_case(addr))
    }
}

#[derive(Debug, Default)]
struct State {
    running: bool,
    /// The not-paired flags (the BLE transport's, shared with device.rs).
    unpaired: Option<Arc<Pairing>>,
    error: Option<String>,
    devices: BTreeMap<String, Seen>,
    pair: Option<(Want, Instant)>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);
/// Bumped by each `ble_pair`: a link that has not heard a frame yet ends and reconnects, so the
/// device sends a fresh Security Request while the user is looking (central.rs `BleLink::recv`).
static RELINK: LazyLock<watch::Sender<u64>> = LazyLock::new(|| watch::Sender::new(0));

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    f(&mut STATE.lock().unwrap_or_else(PoisonError::into_inner))
}

/// The BLE transport is on (`AGENTLINK_BLE` not off), flagging unpaired devices in `pairing`.
pub fn started(pairing: Arc<Pairing>) {
    with(|s| {
        s.running = true;
        s.unpaired = Some(pairing);
    });
}

/// Why the adapter cannot be used, or `None` once it can.
pub fn unavailable(error: Option<String>) {
    with(|s| s.error = error);
}

/// A device advertising our service, seen in a scan poll; `known` when the transport connects to it
/// on its own (known.rs).
pub fn note(id: &str, name: &str, addr: &str, rssi: Option<i16>, known: bool) {
    with(|s| {
        let linked = s.devices.get(id).is_some_and(|w| w.linked);
        s.devices.insert(
            id.to_owned(),
            Seen {
                name: name.to_owned(),
                addr: addr.to_owned(),
                rssi,
                last: Instant::now(),
                linked,
                known,
            },
        );
    });
}

/// The transport holds (or no longer holds) a link to device `id`.
pub fn linked(id: &str, on: bool) {
    with(|s| {
        if let Some(w) = s.devices.get_mut(id) {
            w.linked = on;
            w.last = Instant::now();
        }
    });
}

/// `{"ctl":"ble_pair"}`: opens the pairing window for the wanted device and relinks a silent link.
pub fn want(want: Want) -> Value {
    with(|s| s.pair = Some((want, Instant::now() + PAIR_WINDOW)));
    RELINK.send_modify(|n| *n += 1);
    json!({"ok": true, "window_s": PAIR_WINDOW.as_secs()})
}

/// Whether the device `name` at `addr` is being paired now: it then skips the reconnect cooldown and
/// gets the longer connect timeout.
pub fn pairing(name: &str, addr: &str) -> bool {
    with(|s| {
        s.pair
            .as_ref()
            .is_some_and(|(w, until)| Instant::now() < *until && w.matches(name, addr))
    })
}

/// A receiver whose change means "relink if silent".
pub fn relink() -> watch::Receiver<u64> {
    let mut rx = RELINK.subscribe();
    rx.borrow_and_update();
    rx
}

/// The devices in range that the transport does not connect to, because this PC has never linked
/// them (known.rs), as `agentlink status` lists not-paired devices (pairing.rs `Pairing::status`);
/// a peer in `flagged` already is left out.
pub fn unknown(flagged: &[Value]) -> Vec<Value> {
    let v = with(|s| view(s, Instant::now()));
    // Outside the lock: `pairing` takes it.
    let mut out = unknown_in(&v, flagged);
    for u in &mut out {
        u["pairing"] = json!(pairing(
            u["name"].as_str().unwrap_or(""),
            u["addr"].as_str().unwrap_or("")
        ));
    }
    out
}

/// [`unknown`] from a [`view`].
fn unknown_in(view: &Value, flagged: &[Value]) -> Vec<Value> {
    view["devices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|d| d["known"] == false && d["linked"] == false)
        .filter_map(|d| {
            let (name, addr) = (d["name"].as_str()?, d["addr"].as_str()?);
            let peer = format!("{name} [{addr}]");
            if flagged.iter().any(|f| f["peer"] == peer.as_str()) {
                return None;
            }
            Some(json!({
                "transport": "ble",
                "peer": peer,
                "name": name,
                "addr": addr,
                "why": UNKNOWN,
                "for_s": d["seen_s"],
                "linked": false,
                "hint": super::pairing::HINT,
            }))
        })
        .collect()
}

/// The not-paired reason of a device in range that this PC has never linked.
const UNKNOWN: &str = "unknown";

/// `{"ctl":"ble_seen"}`.
pub fn json() -> Value {
    let (mut v, unpaired) = with(|s| (view(s, Instant::now()), s.unpaired.clone()));
    // Outside the lock: `Pairing::status` asks `pairing` above, which takes it.
    let flags = unpaired.map(|p| p.status()).unwrap_or_default();
    if let Some(ws) = v["devices"].as_array_mut() {
        for w in ws {
            let peer = format!(
                "{} [{}]",
                w["name"].as_str().unwrap_or(""),
                w["addr"].as_str().unwrap_or("")
            );
            w["unpaired"] = match unpaired_why(&flags, &peer) {
                Value::Null if w["known"] == false && w["linked"] == false => json!(UNKNOWN),
                why => why,
            };
        }
    }
    v["watches"] = v["devices"].clone();
    v
}

/// The not-paired reason (`no_hello`, `auth`, `dropped`) `pairing.rs` holds for `peer`, or null.
fn unpaired_why(flags: &[Value], peer: &str) -> Value {
    flags
        .iter()
        .find(|f| f["peer"] == peer)
        .map_or(Value::Null, |f| f["why"].clone())
}

fn view(s: &State, now: Instant) -> Value {
    let devices: Vec<Value> = s
        .devices
        .iter()
        .filter(|(_, w)| w.linked || now.saturating_duration_since(w.last) < FORGET_AFTER)
        .map(|(id, w)| {
            json!({
                "id": id,
                "name": w.name,
                "addr": w.addr,
                "rssi": w.rssi,
                "linked": w.linked,
                "known": w.known,
                "seen_s": now.saturating_duration_since(w.last).as_secs(),
            })
        })
        .collect();
    json!({"ok": true, "ble": s.running, "error": s.error, "devices": devices})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn want_matches_by_name_and_address() {
        let any = Want::default();
        assert!(any.matches("AgentLink-3F2A", "AA:BB:CC:DD:EE:FF"));
        let by_addr = Want {
            name: None,
            addr: Some("aa:bb:cc:dd:ee:ff".into()),
        };
        assert!(by_addr.matches("AgentLink-3F2A", "AA:BB:CC:DD:EE:FF"));
        assert!(!by_addr.matches("AgentLink-3F2A", "AA:BB:CC:DD:EE:00"));
        let by_name = Want {
            name: Some("AgentLink-3F2A".into()),
            addr: None,
        };
        assert!(!by_name.matches("AgentLink-0000", "AA:BB:CC:DD:EE:FF"));
    }

    #[test]
    fn view_drops_stale_devices_but_keeps_linked_ones() {
        let now = Instant::now();
        let w = |linked, age| Seen {
            name: "AgentLink-3F2A".into(),
            addr: "AA:BB:CC:DD:EE:FF".into(),
            rssi: Some(-60),
            last: now.checked_sub(Duration::from_secs(age)).unwrap(),
            linked,
            known: true,
        };
        let mut s = State {
            running: true,
            ..State::default()
        };
        s.devices.insert("fresh".into(), w(false, 5));
        s.devices.insert("stale".into(), w(false, 120));
        s.devices.insert("held".into(), w(true, 120));
        let v = view(&s, now);
        let ids: Vec<&str> = v["devices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["fresh", "held"]);
        assert_eq!(v["ble"], true);
        assert_eq!(v["devices"][0]["seen_s"], 5);
    }

    #[test]
    fn devices_never_linked_are_listed_as_unknown() {
        let now = Instant::now();
        let d = |name: &str, known, linked| Seen {
            name: name.into(),
            addr: "AA:BB:CC:DD:EE:FF".into(),
            rssi: None,
            last: now,
            linked,
            known,
        };
        let mut s = State::default();
        s.devices
            .insert("watch".into(), d("AgentLink-6282", true, false));
        s.devices
            .insert("reader".into(), d("AgentLink-ECFD", false, false));
        s.devices
            .insert("held".into(), d("AgentLink-0001", false, true));
        s.devices
            .insert("flagged".into(), d("AgentLink-0002", false, false));
        let flagged = vec![json!({"peer": "AgentLink-0002 [AA:BB:CC:DD:EE:FF]", "why": "auth"})];
        let u = unknown_in(&view(&s, now), &flagged);
        assert_eq!(u.len(), 1);
        assert_eq!(u[0]["name"], "AgentLink-ECFD");
        assert_eq!(u[0]["peer"], "AgentLink-ECFD [AA:BB:CC:DD:EE:FF]");
        assert_eq!(u[0]["why"], "unknown");
        assert_eq!(u[0]["hint"], "agentlink pair");
        assert_eq!(u[0]["linked"], false);
    }

    #[test]
    fn a_device_carries_its_not_paired_reason() {
        let flags = vec![json!({"peer": "AgentLink-3F2A [AA:BB:CC:DD:EE:FF]", "why": "auth"})];
        assert_eq!(
            unpaired_why(&flags, "AgentLink-3F2A [AA:BB:CC:DD:EE:FF]"),
            "auth"
        );
        assert_eq!(
            unpaired_why(&flags, "AgentLink-0001 [AA:BB:CC:DD:00:01]"),
            Value::Null
        );
    }
}
