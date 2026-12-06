//! `agentlink pair`: bonds an agentlink BLE device with the passkey on its screen (PROTOCOL.md §8,
//! LE Secure Connections: the device shows six digits, the user types them here), adds its uid to
//! `trusted-devices.txt` and waits for agentlinkd's welcome. Any device that advertises the agentlink
//! service, or a name starting `AgentLink-` or `CrossPoint-`, can be paired. The daemon says which
//! devices it sees (`{"ctl":"ble_seen"}`), so the CLI does not scan beside it. Linux drives `BlueZ`
//! over D-Bus with its own passkey agent (pair/bluez.rs); macOS and Windows show their own passkey
//! prompt. The welcome makes the device known, so the daemon connects to it on its own from then on
//! (agentlink-core ble/known.rs); a device bonded already keeps its bond, so it needs no passkey.

#[cfg(target_os = "linux")]
mod bluez;
#[cfg(any(target_os = "linux", test))]
mod bond;

use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::fmt;
use std::time::{Duration, Instant};

/// How long to wait for the welcome once the bond exists (the daemon relinks within seconds).
const WELCOME_WAIT: Duration = Duration::from_secs(45);
/// macOS / Windows: the user also has to find and answer the OS prompt.
const OS_PROMPT_WAIT: Duration = Duration::from_secs(150);
const POLL: Duration = Duration::from_secs(1);

/// What `agentlink pair` was asked.
#[derive(Debug, Default)]
pub struct Opts {
    /// The device's advertised name (`AgentLink-XXXX`, `CrossPoint-XXXX`).
    pub name: Option<String>,
    /// The device's Bluetooth address.
    pub address: Option<String>,
}

/// A device that can be paired, as the daemon or the OS sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    pub name: String,
    /// `00:00:00:00:00:00` on macOS, which hides addresses.
    pub addr: String,
}

impl fmt::Display for Found {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if has_addr(&self.addr) {
            write!(f, "{} [{}]", self.name, self.addr)
        } else {
            f.write_str(&self.name)
        }
    }
}

fn has_addr(addr: &str) -> bool {
    !addr.is_empty() && addr.chars().any(|c| c.is_ascii_hexdigit() && c != '0')
}

/// The real terminal. With `--json` the running commentary goes to stderr, and stdout holds only
/// the result.
#[derive(Debug, Clone, Copy)]
struct Term {
    json: bool,
}

impl Term {
    fn say(&mut self, line: &str) {
        if self.json {
            eprintln!("{line}");
        } else {
            println!("{line}");
        }
    }
}

/// Why no single device could be chosen.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SelectError {
    NoneSeen,
    NoMatch,
    Several(Vec<Found>),
}

impl fmt::Display for SelectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoneSeen => f.write_str(
                "no agentlink device in range: wake it (press a button), keep it near, and try again",
            ),
            Self::NoMatch => f.write_str("no agentlink device with that name or address in range"),
            Self::Several(ws) => {
                f.write_str("several devices in range; pick one with --name or --address:")?;
                for w in ws {
                    write!(f, "\n  {w}")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for SelectError {}

/// The one device to pair: the only one seen, or the one `name` / `addr` names.
pub(crate) fn select(
    seen: &[Found],
    name: Option<&str>,
    addr: Option<&str>,
) -> Result<Found, SelectError> {
    if seen.is_empty() {
        return Err(SelectError::NoneSeen);
    }
    let picked: Vec<Found> = seen
        .iter()
        .filter(|w| name.is_none_or(|n| w.name.eq_ignore_ascii_case(n)))
        .filter(|w| addr.is_none_or(|a| w.addr.eq_ignore_ascii_case(a)))
        .cloned()
        .collect();
    match picked.as_slice() {
        [] => Err(SelectError::NoMatch),
        [one] => Ok(one.clone()),
        _ => Err(SelectError::Several(picked)),
    }
}

/// What the daemon's status says about the device being paired.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Link {
    Absent,
    /// Linked and said hello, but its uid is not trusted yet.
    Refused(String),
    Welcomed(String),
}

/// Finds `w` among the status reply's devices (`peer` is `name [addr]`).
pub(crate) fn link_of(status: &Value, w: &Found) -> Link {
    let ours = |d: &&Value| {
        let peer = d["peer"].as_str().unwrap_or("");
        d["transport"] == "ble"
            && (peer.starts_with(&format!("{} [", w.name))
                || (has_addr(&w.addr)
                    && peer
                        .to_ascii_lowercase()
                        .ends_with(&format!("[{}]", w.addr.to_ascii_lowercase()))))
    };
    let Some(d) = status["devices"]
        .as_array()
        .and_then(|ds| ds.iter().find(ours))
    else {
        return Link::Absent;
    };
    let uid = d["dev"]["uid"].as_str().unwrap_or("").to_owned();
    if d["trusted"] == false {
        Link::Refused(uid)
    } else {
        Link::Welcomed(uid)
    }
}

/// The `ble_seen` reply's list: `devices`, or `watches` from a daemon whose BLE was the watch
/// module's.
fn listed(reply: &Value) -> &Value {
    if reply["devices"].is_array() {
        &reply["devices"]
    } else {
        &reply["watches"]
    }
}

/// The devices the daemon's BLE transport sees (`{"ctl":"ble_seen"}`).
pub(crate) fn seen_by_daemon(reply: &Value) -> Vec<Found> {
    listed(reply)
        .as_array()
        .map(|ws| {
            ws.iter()
                .map(|w| Found {
                    name: w["name"].as_str().unwrap_or("").to_owned(),
                    addr: w["addr"].as_str().unwrap_or("").to_owned(),
                })
                .filter(|w| !w.name.is_empty() || has_addr(&w.addr))
                .collect()
        })
        .unwrap_or_default()
}

/// Why the daemon thinks each device it sees is not paired (agentlinkd pairing.rs), in words.
pub(crate) fn unpaired_lines(reply: &Value) -> Vec<String> {
    listed(reply)
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|w| {
            let why = match w["unpaired"].as_str()? {
                "no_hello" => "it links but stays silent, as an unpaired device does",
                "auth" => "the device refused the link for missing pairing",
                "dropped" => "the device dropped the link before saying hello",
                "unknown" => {
                    "this computer has not linked it yet, so does not connect to it on its own"
                }
                other => other,
            };
            Some(format!(
                "{} is not paired with this computer: {why}.",
                w["name"].as_str().unwrap_or("The device")
            ))
        })
        .collect()
}

/// `agentlink pair`.
///
/// # Errors
/// When no device can be chosen, the bond fails, or the daemon never welcomes the device.
pub fn run(json: bool, opts: &Opts) -> Result<()> {
    let mut ui = Term { json };
    ui.say("Looking for the device…");
    let daemon = crate::status::ctl(&json!({"ctl": "ble_seen"}));
    let mut seen = Vec::new();
    match &daemon {
        Ok(r) if r["ok"] == true => {
            if r["ble"] == false {
                ui.say("agentlinkd runs without Bluetooth (AGENTLINK_BLE=0): it will not link the device.");
            }
            if let Some(e) = r["error"].as_str() {
                ui.say(&format!("agentlinkd cannot use Bluetooth: {e}"));
            }
            seen = seen_by_daemon(r);
            for line in unpaired_lines(r) {
                ui.say(&line);
            }
        }
        Ok(_) => ui.say("agentlinkd is too old to list devices; restart it after updating."),
        Err(e) => ui.say(&format!("{e:#}; pairing without it.")),
    }
    let (w, bonding) = os_pair(&mut ui, opts, &seen)?;
    if daemon.is_err() {
        ui.say(
            "Bonded. Start agentlinkd, then run agentlink pair again (Enter keeps the bond) to trust and link the device.",
        );
        finish(json, &w, None);
        return Ok(());
    }
    // The window lasts while this connection is open, so it ends when this command does, also on
    // Ctrl-C or a kill (agentlink-core ble/seen.rs). Best effort: an older daemon ignores it (and
    // keeps the window for its 3 minutes), and pairing works without it, only slower. It replaces
    // the bonding window, which then closes without effect.
    let _window = window(&w, false);
    drop(bonding);
    let wait = if cfg!(target_os = "linux") {
        WELCOME_WAIT
    } else {
        OS_PROMPT_WAIT
    };
    let Some(uid) = wait_welcome(&mut ui, &w, wait)? else {
        ui.say(&format!(
            "agentlinkd has not linked {w} within {} s.",
            wait.as_secs()
        ));
        ui.say(manual_steps());
        bail!("the device was not welcomed");
    };
    ui.say(&format!(
        "✓ {w} is paired, trusted and linked to agentlinkd (uid {uid})."
    ));
    finish(json, &w, Some(&uid));
    Ok(())
}

/// The `ble_pair` request for `w`; `bonding` while this CLI bonds it through the OS itself, so the
/// daemon keeps its hands off the device (issue 20261206-0b3d).
fn pair_request(w: &Found, bonding: bool) -> Value {
    let mut req = json!({"ctl": "ble_pair", "name": w.name, "addr": w.addr});
    if bonding {
        req["bonding"] = json!(true);
    }
    req
}

/// Opens a pairing window for `w` in the daemon, held until the returned connection is dropped.
fn window(w: &Found, bonding: bool) -> Option<crate::status::Held> {
    crate::status::hold(&pair_request(w, bonding))
        .ok()
        .map(|(_, held)| held)
}

/// With `--json`, the result on stdout.
fn finish(json: bool, w: &Found, uid: Option<&str>) {
    if json {
        println!(
            "{}",
            json!({"ok": true, "name": w.name, "addr": w.addr, "uid": uid, "welcomed": uid.is_some()})
        );
    }
}

/// Linux: chooses the device with `BlueZ`'s help and bonds it with our own agent, in a bonding
/// window (returned, held): the daemon starts no connection to the device and drops no link to it
/// meanwhile, so an auto-connect cannot bring the link up before our agent answers, or cut it.
#[cfg(target_os = "linux")]
fn os_pair(
    ui: &mut Term,
    opts: &Opts,
    seen: &[Found],
) -> Result<(Found, Option<crate::status::Held>)> {
    use bond::{Bonded, Stack, StackError};
    let mut seen = seen.to_vec();
    let mut stack = bluez::Bluez::connect()?;
    match stack.ready() {
        Ok(()) | Err(StackError::Off) => {} // `bond` offers to turn it on
        Err(e) => return Err(e.into()),
    }
    let search = if seen.is_empty() {
        Duration::from_secs(15)
    } else {
        Duration::ZERO
    };
    match stack.devices(search) {
        Ok(more) => bond::merge(&mut seen, more),
        Err(e) => ui.say(&format!("BlueZ did not list devices: {e:#}")),
    }
    let w = select(&seen, opts.name.as_deref(), opts.address.as_deref())?;
    if !has_addr(&w.addr) {
        bail!("BlueZ does not know {w}'s address; give it with --address");
    }
    ui.say(&format!("Found {w}."));
    let bonding = window(&w, true);
    if bond::bond(&mut stack, ui, &w)? == Bonded::New {
        ui.say("Bonded with the device.");
    }
    Ok((w, bonding))
}

/// macOS / Windows: the OS shows its own passkey prompt when the daemon's link asks for
/// encryption (the device sends a Security Request on connect).
#[cfg(not(target_os = "linux"))]
fn os_pair(
    ui: &mut Term,
    opts: &Opts,
    seen: &[Found],
) -> Result<(Found, Option<crate::status::Held>)> {
    if crate::status::ctl(&json!({"ctl": "status"})).is_err() {
        bail!(
            "start agentlinkd first: it finds the device, and your computer asks for the passkey when it connects"
        );
    }
    let w = select(seen, opts.name.as_deref(), opts.address.as_deref())?;
    ui.say(&format!("Found {w}."));
    ui.say("Your computer will ask for the 6 digits shown on the device.");
    ui.say(if cfg!(target_os = "macos") {
        "  (a \"Bluetooth Pairing Request\" dialog; it may sit behind other windows)"
    } else {
        "  (a \"Pair device?\" notification at the bottom right: select it, then type the digits)"
    });
    Ok((w, None))
}

/// Polls the daemon until `w` is welcomed, trusting its uid when the daemon refuses it.
fn wait_welcome(ui: &mut Term, w: &Found, wait: Duration) -> Result<Option<String>> {
    ui.say("Waiting for agentlinkd to link the device…");
    let start = Instant::now();
    let mut trusted = false;
    while start.elapsed() < wait {
        if let Ok(status) = crate::status::ctl(&json!({"ctl": "status"})) {
            match link_of(&status, w) {
                Link::Welcomed(uid) => return Ok(Some(uid)),
                Link::Refused(uid) if !trusted => {
                    crate::devices::add(&uid, &format!("agentlink pair {w}"))?;
                    ui.say(&format!("Added {uid} to the trusted devices."));
                    trusted = true;
                }
                Link::Refused(_) | Link::Absent => {}
            }
        }
        std::thread::sleep(POLL);
    }
    Ok(None)
}

/// What to do by hand when the automatic way did not finish.
fn manual_steps() -> &'static str {
    if cfg!(target_os = "macos") {
        "By hand: keep the device awake and near; allow Bluetooth for agentlinkd (System Settings › \
         Privacy & Security › Bluetooth); when the \"Bluetooth Pairing Request\" dialog shows, type \
         the 6 digits from the device. If an old bond is in the way, remove the device in System \
         Settings › Bluetooth (ⓘ › Forget This Device) and run agentlink pair again."
    } else if cfg!(windows) {
        "By hand: Settings › Bluetooth & devices › Add device › Bluetooth, pick the agentlink device \
         and type the 6 digits it shows. If it is listed already, Remove device first. Then run \
         agentlink pair again (or agentlink devices trust UID with the uid agentlink status shows)."
    } else {
        "By hand: bluetoothctl, then: agent KeyboardOnly, default-agent, pair ADDRESS (type the 6 \
         digits from the device), trust ADDRESS. Then run agentlink pair again (or agentlink devices \
         trust UID with the uid agentlink status shows)."
    }
}

/// `agentlink devices forget`: removes the OS bond with the device at `addrs` where the OS lets us,
/// and says how to do it by hand elsewhere.
pub(crate) fn unbond(addrs: &[String]) {
    #[cfg(target_os = "linux")]
    {
        let addrs: Vec<&String> = addrs.iter().filter(|a| has_addr(a)).collect();
        if addrs.is_empty() {
            println!(
                "remove the Bluetooth bond by hand too: bluetoothctl devices Paired, then bluetoothctl remove ADDRESS"
            );
            return;
        }
        let mut stack = match bluez::Bluez::connect() {
            Ok(s) => s,
            Err(e) => {
                println!("could not reach BlueZ ({e:#}): remove the bond with bluetoothctl remove ADDRESS");
                return;
            }
        };
        for a in addrs {
            match bluez::unbond(&mut stack, a) {
                Ok(true) => println!("removed the Bluetooth bond with {a}"),
                Ok(false) => println!("{a} has no Bluetooth bond on this computer"),
                Err(e) => println!(
                    "could not remove the Bluetooth bond with {a} ({e:#}): bluetoothctl remove {a}"
                ),
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = addrs; // macOS hides addresses; the user picks the device by name
        println!(
            "remove the Bluetooth bond too: System Settings › Bluetooth, the agentlink device, ⓘ › Forget This Device"
        );
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = addrs; // the OS removes the bond by device, not address
        println!(
            "remove the Bluetooth bond too: Settings › Bluetooth & devices › Devices, the agentlink device, Remove device"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(name: &str, addr: &str) -> Found {
        Found {
            name: name.into(),
            addr: addr.into(),
        }
    }

    #[test]
    fn a_bonding_window_is_asked_for_only_while_the_os_bonds() {
        let d = w("AgentLink-ECFD", "AA:BB:CC:DD:EC:FD");
        let plain = pair_request(&d, false);
        assert_eq!(
            plain,
            json!({"ctl": "ble_pair", "name": "AgentLink-ECFD", "addr": "AA:BB:CC:DD:EC:FD"})
        );
        let bonding = pair_request(&d, true);
        assert_eq!(bonding["bonding"], true);
        assert_eq!(bonding["name"], "AgentLink-ECFD");
    }

    #[test]
    fn select_takes_the_only_device_or_the_named_one() {
        let a = w("AgentLink-3F2A", "AA:BB:CC:DD:3F:2A");
        let b = w("AgentLink-0001", "AA:BB:CC:DD:00:01");
        assert_eq!(select(&[], None, None), Err(SelectError::NoneSeen));
        assert_eq!(select(std::slice::from_ref(&a), None, None), Ok(a.clone()));
        let both = [a.clone(), b.clone()];
        assert_eq!(
            select(&both, None, None),
            Err(SelectError::Several(both.to_vec()))
        );
        assert_eq!(select(&both, Some("agentlink-0001"), None), Ok(b.clone()));
        assert_eq!(
            select(&both, None, Some("aa:bb:cc:dd:3f:2a")),
            Ok(a.clone())
        );
        assert_eq!(
            select(&both, Some("AgentLink-0001"), Some("AA:BB:CC:DD:3F:2A")),
            Err(SelectError::NoMatch)
        );
        let msg = SelectError::Several(both.to_vec()).to_string();
        assert!(msg.contains("AgentLink-0001 [AA:BB:CC:DD:00:01]"), "{msg}");
    }

    #[test]
    fn daemon_reply_lists_devices() {
        let r = json!({"ok": true, "ble": true, "devices": [
            {"id": "x", "name": "AgentLink-3F2A", "addr": "AA:BB:CC:DD:3F:2A", "linked": true},
            {"id": "y", "name": "", "addr": "00:00:00:00:00:00"},
        ]});
        assert_eq!(
            seen_by_daemon(&r),
            vec![w("AgentLink-3F2A", "AA:BB:CC:DD:3F:2A")]
        );
        assert!(seen_by_daemon(&json!({"ok": true})).is_empty());
        let r = json!({"ok": true, "watches": [
            {"name": "AgentLink-3F2A", "addr": "AA:BB:CC:DD:3F:2A", "unpaired": "auth"},
            {"name": "AgentLink-0001", "addr": "AA:BB:CC:DD:00:01", "unpaired": null},
        ]});
        assert_eq!(
            unpaired_lines(&r),
            ["AgentLink-3F2A is not paired with this computer: the device refused the link for missing pairing."]
        );
        assert_eq!(
            w("AgentLink-3F2A", "00:00:00:00:00:00").to_string(),
            "AgentLink-3F2A"
        );
    }

    #[test]
    fn status_tells_refused_from_welcomed() {
        let a = w("AgentLink-3F2A", "AA:BB:CC:DD:3F:2A");
        let dev = |trusted: Option<bool>, peer: &str| {
            let mut d =
                json!({"transport": "ble", "peer": peer, "dev": {"uid": "0102030405065357"}});
            if let Some(t) = trusted {
                d["trusted"] = json!(t);
            }
            json!({"devices": [{"transport": "usb", "peer": "/dev/ttyACM0", "dev": {"uid": "ff"}}, d]})
        };
        assert_eq!(link_of(&json!({"devices": []}), &a), Link::Absent);
        assert_eq!(
            link_of(&dev(Some(false), "AgentLink-3F2A [AA:BB:CC:DD:3F:2A]"), &a),
            Link::Refused("0102030405065357".into())
        );
        assert_eq!(
            link_of(&dev(None, "AgentLink-3F2A [AA:BB:CC:DD:3F:2A]"), &a),
            Link::Welcomed("0102030405065357".into())
        );
        // the daemon may know the device by address only
        assert_eq!(
            link_of(&dev(None, " [aa:bb:cc:dd:3f:2a]"), &a),
            Link::Welcomed("0102030405065357".into())
        );
        assert_eq!(
            link_of(&dev(None, "AgentLink-0001 [AA:BB:CC:DD:00:01]"), &a),
            Link::Absent
        );
    }
}
