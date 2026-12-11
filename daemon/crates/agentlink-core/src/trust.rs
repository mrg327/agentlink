//! Trusted devices (PROTOCOL.md §8): who is served over BLE.
//!
//! Any device can advertise an agentlink name, so a BLE link is served only for a device this PC
//! trusts; anything else gets no welcome, no snapshot and no commands. The list is `trusted-devices.txt` in the agentlink home: one device uid (hex) per line,
//! `#` starts a comment. `agentlink devices` shows and edits it, and `agentlink pair` adds to it.
//!
//! The list used to be `trusted-watches.txt`, when only the watch spoke BLE. That file is still
//! read (the uids of both files count), so a watch paired before keeps working without a new
//! pairing; new uids go into `trusted-devices.txt`, and `agentlink devices forget` removes a uid from
//! both.
//!
//! - USB: a device on the cable is trusted, and recorded.
//! - WebSocket: the loopback WebSocket (the simulator, a bridge), trusted.
//! - BLE: trusted when listed. While the list is empty, the first BLE device is recorded and
//!   trusted (so a device that worked before this list existed keeps working); after that, a new
//!   device needs a USB connection, `agentlink pair` or `agentlink devices trust UID`.
//!
//! **Test only:** `AGENTLINK_TRUST_WS_AS_BLE` judges WebSocket links like BLE ones ([`judged`]).

use crate::module::LinkInfo;
use std::path::{Path, PathBuf};

/// The trusted-devices list, in the agentlink home.
pub const FILE: &str = "trusted-devices.txt";
/// The list's name before BLE moved into core; still read, never written.
pub const LEGACY_FILE: &str = "trusted-watches.txt";

/// What to do with a device that said hello.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Listed, or on a transport that is trusted by nature.
    Trusted,
    /// Trusted and now recorded (`why` goes into the file).
    Added(&'static str),
    /// Not served.
    Refused,
}

/// The list's path in `home` (the one written to).
pub fn file(home: &Path) -> PathBuf {
    home.join(FILE)
}

/// The uids in a list's text, lower case.
pub fn parse(text: &str) -> Vec<String> {
    text.lines()
        .map(|l| {
            l.split('#')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        })
        .filter(|l| !l.is_empty())
        .collect()
}

/// The trusted uids in `home`: both files, the current one first; a file that cannot be read
/// lists nothing.
pub fn uids(home: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for name in [FILE, LEGACY_FILE] {
        let text = std::fs::read_to_string(home.join(name)).unwrap_or_default();
        for u in parse(&text) {
            if !out.contains(&u) {
                out.push(u);
            }
        }
    }
    out
}

/// What to do with device `uid` (hex) on `transport`, given the listed uids. Only BLE is judged:
/// USB records the device, and every other transport (the loopback WebSocket, tests) is served.
pub fn decide(listed: &[String], uid: &str, transport: &str) -> Verdict {
    let uid = uid.to_ascii_lowercase();
    let known = listed.contains(&uid);
    match transport {
        _ if known => Verdict::Trusted,
        "usb" => Verdict::Added("usb"),
        "ble" if listed.is_empty() => Verdict::Added("first ble device"),
        "ble" => Verdict::Refused,
        _ => Verdict::Trusted,
    }
}

/// Whether `uid` is listed in `home`.
pub fn listed(home: &Path, uid: &str) -> bool {
    uids(home).contains(&uid.to_ascii_lowercase())
}

/// Decides for `uid` with the lists in `home`, and records it when the verdict adds it. A record
/// that cannot be written still trusts this link.
pub fn check(home: &Path, uid: &str, transport: &str) -> Verdict {
    let v = decide(&uids(home), uid, transport);
    if let Verdict::Added(why) = v {
        if let Err(e) = append(&file(home), uid, why) {
            tracing::warn!("trusted devices: cannot record {uid}: {e}");
        }
    }
    v
}

/// The transport a link is judged as. Test only: `AGENTLINK_TRUST_WS_AS_BLE` treats WebSocket links
/// like BLE ones, for pairing and trust (the watch's `tools/trust_e2e.py`).
pub fn judged(link: &LinkInfo) -> &'static str {
    if link.transport == "ws" && std::env::var_os("AGENTLINK_TRUST_WS_AS_BLE").is_some() {
        "ble"
    } else {
        link.transport
    }
}

fn append(path: &Path, uid: &str, why: &str) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let new = !path.exists();
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    if new {
        writeln!(
            f,
            "# Devices agentlinkd serves over Bluetooth (PROTOCOL.md §8); one uid per line."
        )?;
    }
    let date = chrono::Local::now().format("%Y-%m-%d");
    writeln!(f, "{} # {why}, {date}", uid.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l(v: &[&str]) -> Vec<String> {
        v.iter().map(ToString::to_string).collect()
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("al-trust-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn parse_skips_comments_and_case() {
        let t = "# header\n0102AABB # usb, 2026-11-25\n\n  ccdd  \n";
        assert_eq!(parse(t), l(&["0102aabb", "ccdd"]));
    }

    #[test]
    fn transports_and_the_first_ble_device() {
        assert_eq!(decide(&[], "aa", "ws"), Verdict::Trusted);
        assert_eq!(decide(&l(&["bb"]), "aa", "test"), Verdict::Trusted);
        assert_eq!(decide(&[], "aa", "usb"), Verdict::Added("usb"));
        assert_eq!(decide(&[], "aa", "ble"), Verdict::Added("first ble device"));
        let one = l(&["aa"]);
        assert_eq!(decide(&one, "AA", "ble"), Verdict::Trusted);
        assert_eq!(decide(&one, "bb", "ble"), Verdict::Refused);
        assert_eq!(decide(&one, "bb", "usb"), Verdict::Added("usb"));
    }

    #[test]
    fn check_records_and_then_refuses_a_stranger() {
        let home = scratch("check");
        assert_eq!(
            check(&home, "AA01", "ble"),
            Verdict::Added("first ble device")
        );
        assert_eq!(check(&home, "aa01", "ble"), Verdict::Trusted);
        assert_eq!(check(&home, "bb02", "ble"), Verdict::Refused);
        assert_eq!(check(&home, "bb02", "usb"), Verdict::Added("usb"));
        assert_eq!(check(&home, "bb02", "ble"), Verdict::Trusted);
        let text = std::fs::read_to_string(file(&home)).unwrap();
        assert_eq!(parse(&text), l(&["aa01", "bb02"]));
        assert!(listed(&home, "BB02"));
        assert!(!listed(&home, "cc03"));
        let _ = std::fs::remove_dir_all(&home);
    }

    /// The owner's watch, paired when the list was `trusted-watches.txt`, stays trusted, and the
    /// old file is left as it was.
    #[test]
    fn the_old_watch_list_still_counts() {
        let home = scratch("legacy");
        std::fs::create_dir_all(&home).unwrap();
        let old =
            "# Watches agentlinkd serves over Bluetooth\n2884854462820000 # usb, 2026-11-25\n";
        std::fs::write(home.join(LEGACY_FILE), old).unwrap();
        assert_eq!(check(&home, "2884854462820000", "ble"), Verdict::Trusted);
        assert_eq!(
            check(&home, "c0ffee", "ble"),
            Verdict::Refused,
            "the list is not empty"
        );
        assert_eq!(check(&home, "c0ffee", "usb"), Verdict::Added("usb"));
        assert_eq!(uids(&home), l(&["c0ffee", "2884854462820000"]));
        assert_eq!(
            std::fs::read_to_string(home.join(LEGACY_FILE)).unwrap(),
            old
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn websocket_is_judged_as_itself_by_default() {
        let link = LinkInfo {
            transport: "usb",
            peer: "p".into(),
        };
        assert_eq!(judged(&link), "usb");
    }
}
