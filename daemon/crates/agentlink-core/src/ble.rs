//! Core's BLE transport (protocol/transport/ble.md): one GATT service with `rx` and `tx`
//! characteristics, messages cut into 1-byte-header fragments. The daemon is the central; it lists
//! every device that advertises the agentlink service, or a name starting `AgentLink-` or
//! `CrossPoint-` ([`BleConfig`]), connects only to those it has linked before and to the one
//! `agentlink pair` is pairing, and hands each link to the module whose
//! [`crate::DeviceModule::claims`] takes its hello's device class, or serves it itself.
//!
//! - `central.rs` (feature `ble`): scanning, connecting and reconnecting, the write size.
//! - `frag.rs`: fragmentation and reassembly.
//! - `known.rs` (feature `ble`): the devices linked before, the only ones connected to on their own.
//! - `seen.rs`: the devices seen and the pairing window, for `agentlink pair`.
//! - `pairing.rs`: devices that link but are not paired, for `agentlink status`.
//!
//! The trust list that decides who is served is `trust.rs`.
//!
//! Environment: `AGENTLINK_BLE=0` turns the transport off; `AGENTLINK_BLE_NAME` links only the
//! device with that advertised name; `AGENTLINK_BLE_WRITE_LEN` pins the write size.

#[cfg(feature = "ble")]
mod central;
#[cfg(feature = "ble")]
pub(crate) mod frag;
#[cfg(feature = "ble")]
mod known;
#[cfg_attr(
    not(feature = "ble"),
    expect(
        dead_code,
        reason = "without the transport nothing is flagged; status still asks"
    )
)]
pub(crate) mod pairing;
#[cfg_attr(
    not(feature = "ble"),
    expect(
        dead_code,
        reason = "without the transport nothing is seen; `ble_seen` still answers"
    )
)]
pub(crate) mod seen;

#[cfg(feature = "ble")]
pub(crate) use central::BleTransport;
#[cfg(feature = "ble")]
pub use central::{BleConfig, NAME_PREFIXES, RX_UUID, SERVICE_UUID, TX_UUID};

/// Whether core runs its BLE transport: on unless `AGENTLINK_BLE` is `0`, `false` or `off`.
#[cfg(feature = "ble")]
pub(crate) fn enabled() -> bool {
    !matches!(
        std::env::var("AGENTLINK_BLE").as_deref(),
        Ok("0" | "false" | "off")
    )
}

/// Core's own work before a link's hello, for a link judged as BLE (`trust::judged`): one that
/// stays silent past the hello timeout, or ends before its hello, is not paired (pairing.rs).
pub(crate) fn pre_hello(pairing: &pairing::Pairing, link: &crate::LinkInfo, ev: crate::PreHello) {
    use crate::PreHello;
    if crate::trust::judged(link) != "ble" {
        return;
    }
    match ev {
        PreHello::Late => pairing.flag(&link.peer, link.transport, pairing::Why::NoHello),
        PreHello::Hello => pairing.hello(&link.peer),
        PreHello::Ended => {
            pairing.flag(&link.peer, link.transport, pairing::Why::Dropped);
            pairing.ended(&link.peer);
        }
    }
}
