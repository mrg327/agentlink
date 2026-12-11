//! BLE devices that link but are not paired with this PC (PROTOCOL.md §8, issue 20261127-f77e). A
//! device talks only over an encrypted, authenticated link (protocol/transport/ble.md), so an
//! unpaired one connects and then says nothing. `agentlink status` lists it under `unpaired` with the
//! hint to run `agentlink pair` instead of 0 devices.
//!
//! A link is flagged when it sends no hello within [`HELLO_TIMEOUT`], when a GATT step fails for
//! missing authentication or encryption, or when it ends before its hello. A hello clears it.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long a linked device has to send its hello. A bonded device sends it within a second.
pub const HELLO_TIMEOUT: Duration = Duration::from_secs(8);
/// How long a flag outlives its link; the BLE transport retries well within it.
pub const LINGER: Duration = Duration::from_secs(90);
/// What `agentlink status` tells the user to run.
pub const HINT: &str = "agentlink pair";

/// Why a device counts as not paired.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// Linked, but no hello within [`HELLO_TIMEOUT`].
    NoHello,
    /// A GATT step failed with insufficient authentication or encryption.
    Auth,
    /// The link ended before its hello.
    Dropped,
}

impl Why {
    pub fn name(self) -> &'static str {
        match self {
            Why::NoHello => "no_hello",
            Why::Auth => "auth",
            Why::Dropped => "dropped",
        }
    }
}

#[derive(Debug)]
struct Entry {
    transport: &'static str,
    why: Why,
    since: Instant,
    /// When the link ended; `None` while it is open.
    ended: Option<Instant>,
    /// Shown until then even after [`LINGER`]: the transport does not retry the device before.
    hold: Option<Instant>,
}

/// The not-paired devices, keyed by link peer (`name [address]` on BLE).
#[derive(Debug)]
pub struct Pairing {
    hello_timeout: Duration,
    entries: Mutex<HashMap<String, Entry>>,
}

impl Default for Pairing {
    fn default() -> Self {
        Self::new(HELLO_TIMEOUT)
    }
}

impl Pairing {
    pub fn new(hello_timeout: Duration) -> Self {
        Self {
            hello_timeout,
            entries: Mutex::default(),
        }
    }

    /// How long a link may stay silent before it is flagged.
    pub fn hello_timeout(&self) -> Duration {
        self.hello_timeout
    }

    /// Flags `peer` as not paired, its link open. Logs only the first time, until a hello clears it.
    pub fn flag(&self, peer: &str, transport: &'static str, why: Why) {
        if self.flag_at(peer, transport, why, Instant::now()) {
            tracing::warn!(
                "{peer}: the device linked over {transport} but is not paired with this PC ({}); run `{HINT}`",
                why.name()
            );
        }
    }

    /// [`Pairing::flag`] at `now`; true when `peer` was not flagged before.
    fn flag_at(&self, peer: &str, transport: &'static str, why: Why, now: Instant) -> bool {
        let mut e = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = e.get_mut(peer) {
            // A retry: the first reason stays unless a later one is more telling than a drop.
            if why != Why::Dropped {
                entry.why = why;
            }
            if entry.ended.is_some_and(|t| now.duration_since(t) >= LINGER) {
                entry.since = now;
            }
            entry.ended = None;
            return false;
        }
        e.insert(
            peer.to_owned(),
            Entry {
                transport,
                why,
                since: now,
                ended: None,
                hold: None,
            },
        );
        true
    }

    /// The flagged link to `peer` is gone; the flag shows for [`LINGER`] more.
    pub fn ended(&self, peer: &str) {
        self.ended_at(peer, Instant::now());
    }

    fn ended_at(&self, peer: &str, now: Instant) {
        let mut e = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = e.get_mut(peer) {
            entry.ended.get_or_insert(now);
        }
    }

    /// The device refused `peer`'s link for missing pairing, and the transport will not try it again
    /// for `retry`: the flag shows that long, not just for [`LINGER`].
    pub fn refused(&self, peer: &str, transport: &'static str, retry: Duration) {
        self.held(peer, transport, Why::Auth, retry);
    }

    /// `peer`'s link failed as a lost bond does (`why`), and the transport will not try it again for
    /// `retry`: the flag shows that long, not just for [`LINGER`].
    pub fn held(&self, peer: &str, transport: &'static str, why: Why, retry: Duration) {
        self.flag(peer, transport, why);
        self.held_at(peer, Instant::now(), retry);
    }

    fn held_at(&self, peer: &str, now: Instant, retry: Duration) {
        let mut e = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = e.get_mut(peer) {
            entry.ended.get_or_insert(now);
            entry.hold = Some(now + retry);
        }
    }

    /// `peer` sent a hello: its link is encrypted, so it is paired.
    pub fn hello(&self, peer: &str) {
        let mut e = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        if e.remove(peer).is_some() {
            tracing::info!("{peer}: the device is paired now");
        }
    }

    /// The flagged devices for `agentlink status`, oldest first. `pairing` is true while
    /// `agentlink pair` waits on that device (ble/seen.rs): its silence is the pairing under way.
    pub fn status(&self) -> Vec<Value> {
        let mut shown = self.status_at(Instant::now());
        for u in &mut shown {
            let now = super::seen::pairing(
                u["name"].as_str().unwrap_or(""),
                u["addr"].as_str().unwrap_or(""),
            );
            u["pairing"] = json!(now);
        }
        shown
    }

    fn status_at(&self, now: Instant) -> Vec<Value> {
        let e = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        let mut shown: Vec<_> = e
            .iter()
            .filter(|(_, x)| {
                x.ended.is_none_or(|t| now.duration_since(t) < LINGER)
                    || x.hold.is_some_and(|h| now < h)
            })
            .collect();
        shown.sort_by_key(|(_, x)| x.since);
        shown
            .into_iter()
            .map(|(peer, x)| {
                let (name, addr) = split_peer(peer);
                json!({
                    "transport": x.transport,
                    "peer": peer,
                    "name": name,
                    "addr": addr,
                    "why": x.why.name(),
                    "for_s": now.duration_since(x.since).as_secs(),
                    "linked": x.ended.is_none(),
                    "hint": HINT,
                })
            })
            .collect()
    }
}

/// `name [address]` into its parts; another peer string is all name.
fn split_peer(peer: &str) -> (&str, &str) {
    match peer.strip_suffix(']').and_then(|p| p.rsplit_once(" [")) {
        Some((name, addr)) => (name, addr),
        None => (peer, ""),
    }
}

/// Whether a BLE error says the link lacks pairing: `BlueZ`, `CoreBluetooth` and `WinRT` each word
/// ATT's Insufficient Authentication / Encryption (0x05 / 0x0F) and a failed pairing their own way.
pub fn is_auth_error(msg: &str) -> bool {
    const SIGNS: [&str; 8] = [
        "insufficient authentication",
        "insufficient encryption",
        "authentication is insufficient",
        "encryption is insufficient",
        "insufficientauthentication",
        "insufficientencryption",
        "authenticationfailed",
        "authentication failed",
    ];
    let m = msg.to_ascii_lowercase();
    SIGNS.iter().any(|s| m.contains(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PEER: &str = "AgentLink-1234 [AA:BB:CC:DD:EE:FF]";

    fn shown(p: &Pairing, now: Instant) -> Vec<(String, String)> {
        p.status_at(now)
            .iter()
            .map(|v| {
                (
                    v["name"].as_str().unwrap().to_owned(),
                    v["why"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }

    #[test]
    fn no_hello_in_time_is_not_paired_until_a_hello() {
        let p = Pairing::default();
        let t = Instant::now();
        assert!(shown(&p, t).is_empty());
        assert!(p.flag_at(PEER, "ble", Why::NoHello, t));
        let s = p.status_at(t + Duration::from_secs(3));
        assert_eq!(s.len(), 1);
        assert_eq!(s[0]["name"], "AgentLink-1234");
        assert_eq!(s[0]["addr"], "AA:BB:CC:DD:EE:FF");
        assert_eq!(s[0]["transport"], "ble");
        assert_eq!(s[0]["why"], "no_hello");
        assert_eq!(s[0]["for_s"], 3);
        assert_eq!(s[0]["linked"], true);
        assert_eq!(s[0]["hint"], "agentlink pair");
        p.hello(PEER);
        assert!(shown(&p, t).is_empty());
    }

    #[test]
    fn an_auth_error_is_not_paired_and_lingers_after_the_link() {
        let p = Pairing::default();
        let t = Instant::now();
        assert!(p.flag_at(PEER, "ble", Why::Auth, t));
        p.ended_at(PEER, t);
        assert_eq!(
            shown(&p, t + Duration::from_secs(89)),
            vec![("AgentLink-1234".into(), "auth".into())]
        );
        assert!(shown(&p, t + LINGER).is_empty());
    }

    #[test]
    fn retries_log_once_and_keep_the_telling_reason() {
        let p = Pairing::default();
        let t = Instant::now();
        assert!(p.flag_at(PEER, "ble", Why::Auth, t));
        p.ended_at(PEER, t);
        // The transport retries: the device drops it again, then a later try times out.
        assert!(!p.flag_at(PEER, "ble", Why::Dropped, t + Duration::from_secs(6)));
        assert_eq!(shown(&p, t)[0].1, "auth");
        assert!(!p.flag_at(PEER, "ble", Why::NoHello, t + Duration::from_secs(20)));
        assert_eq!(shown(&p, t)[0].1, "no_hello");
        // Long after the last link, the flag no longer shows, and a new try starts its clock again.
        p.ended_at(PEER, t + Duration::from_secs(30));
        let later = t + Duration::from_secs(30) + LINGER;
        assert!(shown(&p, later).is_empty());
        assert!(!p.flag_at(PEER, "ble", Why::Dropped, later));
        assert_eq!(p.status_at(later)[0]["for_s"], 0);
        p.hello(PEER);
        assert!(p.flag_at(PEER, "ble", Why::Dropped, later));
    }

    #[test]
    fn a_refused_device_stays_flagged_while_it_is_not_retried() {
        let p = Pairing::default();
        let t = Instant::now();
        let retry = LINGER * 7;
        p.flag_at(PEER, "ble", Why::Auth, t);
        p.held_at(PEER, t, retry);
        let s = p.status_at(t + LINGER * 3);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0]["why"], "auth");
        assert_eq!(s[0]["linked"], false);
        assert!(shown(&p, t + retry).is_empty());
        p.hello(PEER);
        assert!(shown(&p, t).is_empty());
    }

    #[test]
    fn a_hello_for_another_peer_leaves_the_flag() {
        let p = Pairing::default();
        let t = Instant::now();
        p.flag_at(PEER, "ble", Why::NoHello, t);
        p.hello("AgentLink-9999 [11:22:33:44:55:66]");
        p.ended_at("unknown", t);
        assert_eq!(shown(&p, t).len(), 1);
    }

    #[test]
    fn peers_split_into_name_and_address() {
        assert_eq!(split_peer(PEER), ("AgentLink-1234", "AA:BB:CC:DD:EE:FF"));
        assert_eq!(split_peer("127.0.0.1:5000"), ("127.0.0.1:5000", ""));
        assert_eq!(split_peer(" [x]"), ("", "x"));
    }

    #[test]
    fn auth_errors_from_each_backend() {
        // BlueZ (D-Bus), CoreBluetooth (CBATTError), WinRT (GattProtocolError), and a failed pairing.
        assert!(is_auth_error(
            "subscribe tx: Other(\"org.bluez.Error.Failed: Operation failed with ATT error: 0x05 (Insufficient Authentication)\")"
        ));
        assert!(is_auth_error("Insufficient Encryption"));
        assert!(is_auth_error("Authentication is insufficient."));
        assert!(is_auth_error("Encryption is insufficient."));
        assert!(is_auth_error("ProtocolError(InsufficientAuthentication)"));
        assert!(is_auth_error("org.bluez.Error.AuthenticationFailed"));
        assert!(!is_auth_error("connect: le-connection-abort-by-local"));
        assert!(!is_auth_error("rx characteristic missing"));
    }
}
