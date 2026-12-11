//! The agentlink devices the BLE transport sees, and the pairing window `agentlink pair` opens
//! (`{"ctl":"ble_seen"}` and `{"ctl":"ble_pair"}`, `hook_source.rs`). The CLI asks the daemon instead
//! of scanning itself, so two scanners never fight over the adapter. Each device carries the
//! not-paired reason `pairing.rs` holds for it, so `agentlink pair` can say why it pairs.
//!
//! The pairing window lasts while the CLI that opened it keeps its connection open ([`PairGuard`]),
//! and at most `PAIR_WINDOW`: a CLI stopped with Ctrl-C or killed closes it, so the device is not
//! left asking for a passkey nobody types. On Linux the CLI bonds the device itself (`BlueZ`
//! `Pair()`), and opens a *bonding* window first: the transport keeps its hands off the device
//! meanwhile ([`bonding`]). After a window closes the device is left alone for `QUIET` ([`quiet`]),
//! so an `agentlink pair` run again at once does not meet an auto-connect (issue 20261206-0b3d).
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
/// How long a device is not auto-connected after its window closed: its link drops then, and an
/// `agentlink pair` run again at once must find the radio free.
const QUIET: Duration = Duration::from_secs(10);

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
    pair: Option<Window>,
    /// The device of the last window closed by its CLI going away: a silent link to it ends.
    abandoned: Option<Want>,
    /// When that window closed.
    closed: Option<Instant>,
    /// The id of the last window opened.
    windows: u64,
}

/// An open pairing window: the device, until when, and its id (one per `ble_pair`); `bonding` while
/// the CLI bonds the device through the OS itself.
#[derive(Debug)]
struct Window {
    want: Want,
    until: Instant,
    id: u64,
    bonding: bool,
}

/// Holds a pairing window open; dropping it (the CLI's connection closed) ends the window unless a
/// later `ble_pair` replaced it.
#[derive(Debug)]
#[must_use = "the pairing window ends when the guard is dropped"]
pub struct PairGuard {
    id: u64,
}

impl Drop for PairGuard {
    fn drop(&mut self) {
        if end(self.id) {
            RELINK.send_modify(|n| *n += 1);
        }
    }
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

/// `{"ctl":"ble_pair"}`: opens the pairing window for the wanted device and relinks a silent link;
/// with `bonding` (`"bonding": true`) the CLI bonds it through the OS first, and the transport
/// leaves it alone until a plain `ble_pair` replaces the window. The window lasts while the returned
/// guard is held: the caller keeps it for as long as the connection that asked stays open.
pub fn want(want: Want, bonding: bool) -> (Value, PairGuard) {
    let id = with(|s| open(s, want, bonding, Instant::now()));
    RELINK.send_modify(|n| *n += 1);
    (
        json!({"ok": true, "window_s": PAIR_WINDOW.as_secs(), "held": true, "bonding": bonding}),
        PairGuard { id },
    )
}

/// Opens a window in `s` from `now`, replacing any other; returns its id.
fn open(s: &mut State, want: Want, bonding: bool, now: Instant) -> u64 {
    s.windows += 1;
    s.abandoned = None;
    s.closed = None;
    s.pair = Some(Window {
        want,
        until: now + PAIR_WINDOW,
        id: s.windows,
        bonding,
    });
    s.windows
}

/// Ends window `id` if it is still the open one; true when it was (and had not run out).
fn end(id: u64) -> bool {
    with(|s| close(s, id, Instant::now()))
}

fn close(s: &mut State, id: u64, now: Instant) -> bool {
    let Some(w) = s.pair.take_if(|w| w.id == id) else {
        return false;
    };
    let open = now < w.until;
    s.abandoned = Some(w.want);
    s.closed = Some(now);
    open
}

/// Whether the device `name` at `addr` is being paired now: it then skips the reconnect cooldown and
/// gets the longer connect timeout.
pub fn pairing(name: &str, addr: &str) -> bool {
    with(|s| in_window(s, name, addr, Instant::now()))
}

fn in_window(s: &State, name: &str, addr: &str, now: Instant) -> bool {
    s.pair
        .as_ref()
        .is_some_and(|w| now < w.until && w.want.matches(name, addr))
}

/// Whether the CLI bonds the device `name` at `addr` through the OS now (`BlueZ` `Pair()` on Linux):
/// the transport starts no connection to it and disconnects no link to it, since the OS link is the
/// one being paired; an attempt already under way runs on as in any window.
pub fn bonding(name: &str, addr: &str) -> bool {
    with(|s| in_bonding(s, name, addr, Instant::now()))
}

fn in_bonding(s: &State, name: &str, addr: &str, now: Instant) -> bool {
    in_window(s, name, addr, now) && s.pair.as_ref().is_some_and(|w| w.bonding)
}

/// Whether the device `name` at `addr` is not to be auto-connected yet because its window closed
/// less than `QUIET` ago: a cancelled `agentlink pair` run again at once finds the radio free.
pub fn quiet(name: &str, addr: &str) -> bool {
    with(|s| quiet_at(s, name, addr, Instant::now()))
}

fn quiet_at(s: &State, name: &str, addr: &str, now: Instant) -> bool {
    s.pair.is_none()
        && s.abandoned.as_ref().is_some_and(|w| w.matches(name, addr))
        && s.closed.is_some_and(|c| now < c + QUIET)
}

/// Whether the device `name` at `addr` was being paired by a CLI that has gone away: a link to it
/// that never said hello is waiting on a passkey nobody will type, so it ends.
pub fn abandoned(name: &str, addr: &str) -> bool {
    with(|s| s.pair.is_none() && s.abandoned.as_ref().is_some_and(|w| w.matches(name, addr)))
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

    const NAME: &str = "AgentLink-3F2A";
    const ADDR: &str = "AA:BB:CC:DD:EE:FF";

    fn wanted() -> Want {
        Want {
            name: Some(NAME.into()),
            addr: Some(ADDR.into()),
        }
    }

    #[test]
    fn closing_the_window_ends_pairing_and_abandons_the_device() {
        let now = Instant::now();
        let mut s = State::default();
        let id = open(&mut s, wanted(), false, now);
        assert!(in_window(&s, NAME, ADDR, now));
        assert!(!in_window(&s, "AgentLink-0001", ADDR, now));
        assert!(close(&mut s, id, now));
        assert!(!in_window(&s, NAME, ADDR, now));
        assert_eq!(s.abandoned, Some(wanted()));
        // a second close of the same window changes nothing
        assert!(!close(&mut s, id, now));
    }

    #[test]
    fn an_older_connection_closing_leaves_a_newer_window_open() {
        let now = Instant::now();
        let mut s = State::default();
        let first = open(&mut s, wanted(), false, now);
        let second = open(&mut s, wanted(), false, now);
        assert!(!close(&mut s, first, now));
        assert!(in_window(&s, NAME, ADDR, now));
        assert_eq!(s.abandoned, None);
        assert!(close(&mut s, second, now));
        // a new window forgets the abandoned device
        open(&mut s, wanted(), false, now);
        assert_eq!(s.abandoned, None);
    }

    #[test]
    fn a_bonding_window_keeps_the_transport_off_until_a_plain_one_replaces_it() {
        let now = Instant::now();
        let mut s = State::default();
        open(&mut s, wanted(), true, now);
        assert!(
            in_window(&s, NAME, ADDR, now),
            "still a window: long timeout"
        );
        assert!(in_bonding(&s, NAME, ADDR, now));
        assert!(!in_bonding(&s, "AgentLink-0001", ADDR, now));
        // bonded: the CLI opens a plain window, and the transport links the device
        let id = open(&mut s, wanted(), false, now);
        assert!(in_window(&s, NAME, ADDR, now));
        assert!(!in_bonding(&s, NAME, ADDR, now));
        assert!(close(&mut s, id, now));
        assert!(!in_bonding(&s, NAME, ADDR, now));
    }

    /// The race found on hardware: `agentlink pair` stopped with Ctrl-C and run again at once met an
    /// auto-connect that started as the cancelled link dropped.
    #[test]
    fn a_closed_window_leaves_its_device_alone_for_a_while() {
        let now = Instant::now();
        let mut s = State::default();
        assert!(!quiet_at(&s, NAME, ADDR, now));
        let id = open(&mut s, wanted(), true, now);
        assert!(!quiet_at(&s, NAME, ADDR, now), "a window is not quiet");
        close(&mut s, id, now);
        assert!(quiet_at(&s, NAME, ADDR, now + QUIET / 2));
        assert!(!quiet_at(&s, "AgentLink-0001", ADDR, now));
        assert!(!quiet_at(&s, NAME, ADDR, now + QUIET));
        // the CLI run again opens a window at once
        open(&mut s, wanted(), true, now + Duration::from_secs(1));
        assert!(!quiet_at(&s, NAME, ADDR, now + Duration::from_secs(1)));
        assert!(in_bonding(&s, NAME, ADDR, now + Duration::from_secs(1)));
    }

    #[test]
    fn the_window_still_runs_out_while_held() {
        let now = Instant::now();
        let mut s = State::default();
        let id = open(&mut s, wanted(), false, now);
        let later = now + PAIR_WINDOW + Duration::from_secs(1);
        assert!(!in_window(&s, NAME, ADDR, later));
        // closing a window that ran out does not relink anything
        assert!(!close(&mut s, id, later));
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
