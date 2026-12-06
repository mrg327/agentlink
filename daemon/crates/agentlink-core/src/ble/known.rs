//! The BLE devices this daemon has linked before: the only ones it connects to on its own
//! (protocol/transport/ble.md, Discovery). Connecting to an unbonded device makes it start pairing
//! and show a passkey, so a device joins the list only once a link to it was admitted after its
//! hello (an encrypted, trusted link), which `agentlink pair` arranges once per device.
//!
//! The list is `known-ble-devices.txt` in the agentlink home, beside `trusted-devices.txt`: one
//! device per line, `uid<TAB>address<TAB>peripheral id`, `#` starts a comment. The peripheral id is
//! btleplug's (the stable id on macOS and Windows, which hide or rotate addresses); the address
//! also matches on Linux. `agentlink devices forget UID` drops the uid's lines.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The list, in the agentlink home.
pub const FILE: &str = "known-ble-devices.txt";

const HEADER: &str =
    "# BLE devices agentlinkd connects to on its own (protocol/transport/ble.md); \
                      uid<TAB>address<TAB>peripheral id.";

/// One device on the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    /// The device uid from its hello, hex, lower case.
    pub uid: String,
    /// The Bluetooth address (`00:00:00:00:00:00` where the OS hides it).
    pub addr: String,
    /// btleplug's peripheral id, as `format!("{:?}", p.id())` prints it.
    pub key: String,
}

/// The peers in a list's text; malformed lines are skipped.
pub fn parse(text: &str) -> Vec<Peer> {
    text.lines()
        .filter_map(|l| {
            let l = l.split('#').next().unwrap_or("");
            let mut f = l.split('\t').map(str::trim);
            let uid = f.next().filter(|s| !s.is_empty())?.to_ascii_lowercase();
            let addr = f.next()?.to_ascii_uppercase();
            let key = f.next().filter(|s| !s.is_empty())?.to_owned();
            Some(Peer { uid, addr, key })
        })
        .collect()
}

/// Whether `addr` is a real address, not the zeros macOS reports.
fn has_addr(addr: &str) -> bool {
    addr.chars().any(|c| c.is_ascii_hexdigit() && c != '0')
}

/// The list in memory, read again when its file changes (`agentlink devices forget` edits it).
#[derive(Debug, Default)]
pub struct Known {
    /// `None`: kept in memory only (`Core::untraced`).
    path: Option<PathBuf>,
    stamp: Option<SystemTime>,
    peers: Vec<Peer>,
}

impl Known {
    /// The list in `home`, or an empty in-memory one without a home.
    pub fn new(home: Option<&Path>) -> Self {
        let mut k = Self {
            path: home.map(|h| h.join(FILE)),
            ..Self::default()
        };
        k.refresh();
        k
    }

    /// Reads the file again if it changed since the last read; a missing file lists nothing.
    pub fn refresh(&mut self) {
        let Some(path) = &self.path else {
            return;
        };
        let stamp = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        if stamp.is_some() && stamp == self.stamp {
            return;
        }
        self.stamp = stamp;
        self.peers = parse(&std::fs::read_to_string(path).unwrap_or_default());
    }

    /// Whether nothing is listed.
    pub fn is_empty(&self) -> bool {
        self.peers.is_empty()
    }

    /// Whether the device with peripheral id `key` at `addr` is listed: by id, or by a real
    /// address (the same device behind another adapter).
    pub fn contains(&self, key: &str, addr: &str) -> bool {
        self.peers
            .iter()
            .any(|p| p.key == key || (has_addr(addr) && p.addr.eq_ignore_ascii_case(addr)))
    }

    /// Lists `peer` (named `name` in its comment), replacing an older line for the same peripheral
    /// id; `false` when it was listed as it is already.
    ///
    /// # Errors
    /// When the file cannot be written; the peer is listed in memory all the same.
    pub fn record(&mut self, peer: Peer, name: &str) -> std::io::Result<bool> {
        self.refresh();
        if self.peers.contains(&peer) {
            return Ok(false);
        }
        self.peers.retain(|p| p.key != peer.key);
        self.peers.push(peer);
        let Some(path) = &self.path else {
            return Ok(true);
        };
        let old = std::fs::read_to_string(path).unwrap_or_default();
        let date = chrono::Local::now().format("%Y-%m-%d");
        let mut text = String::new();
        // Keep the comments (each line's name and date) of the lines that stay.
        for l in old.lines() {
            match parse(l).first() {
                Some(p) if !self.peers.contains(p) => {}
                Some(p) if self.peers.last() == Some(p) => {}
                _ if l.trim().is_empty() => {}
                _ => {
                    text.push_str(l);
                    text.push('\n');
                }
            }
        }
        if text.is_empty() {
            text.push_str(HEADER);
            text.push('\n');
        }
        if let Some(p) = self.peers.last() {
            let line = format!("{}\t{}\t{} # {name}, {date}\n", p.uid, p.addr, p.key);
            text.push_str(&line);
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, text)?;
        self.stamp = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("al-known-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn peer(uid: &str, addr: &str, key: &str) -> Peer {
        Peer {
            uid: uid.into(),
            addr: addr.into(),
            key: key.into(),
        }
    }

    const WATCH_KEY: &str =
        "PeripheralId(DeviceId { object_path: Path(\"/org/bluez/hci0/dev_28_84_85_44_62_82\") })";

    #[test]
    fn parse_skips_comments_and_bad_lines() {
        let t = format!(
            "# header\n2884854462820000\t28:84:85:44:62:82\t{WATCH_KEY} # AgentLink-6282, 2026-12-06\n\
             \nonly-a-uid\nC0FFEE\t00:00:00:00:00:00\tPeripheralId(5f0c…)\n"
        );
        assert_eq!(
            parse(&t),
            [
                peer("2884854462820000", "28:84:85:44:62:82", WATCH_KEY),
                peer("c0ffee", "00:00:00:00:00:00", "PeripheralId(5f0c…)"),
            ]
        );
    }

    #[test]
    fn a_device_is_known_by_id_or_real_address() {
        let mut k = Known::new(None);
        assert!(k.is_empty());
        k.record(peer("aa", "28:84:85:44:62:82", "id-watch"), "w")
            .unwrap();
        k.record(peer("bb", "00:00:00:00:00:00", "id-mac"), "m")
            .unwrap();
        assert!(k.contains("id-watch", "11:22:33:44:55:66"));
        assert!(k.contains("id-other-adapter", "28:84:85:44:62:82"));
        assert!(k.contains("id-mac", "00:00:00:00:00:00"));
        assert!(
            !k.contains("id-stranger", "00:00:00:00:00:00"),
            "hidden addresses never match each other"
        );
        assert!(!k.contains("id-reader", "AA:BB:CC:DD:EC:FD"));
    }

    #[test]
    fn record_saves_and_a_new_load_reads_it_back() {
        let home = scratch("save");
        let mut k = Known::new(Some(&home));
        assert!(k.is_empty());
        let w = peer("2884854462820000", "28:84:85:44:62:82", WATCH_KEY);
        assert!(k.record(w.clone(), "AgentLink-6282").unwrap());
        assert!(!k.record(w.clone(), "AgentLink-6282").unwrap(), "once");
        let r = peer("c0ffee", "AA:BB:CC:DD:EC:FD", "id-reader");
        assert!(k.record(r.clone(), "AgentLink-ECFD").unwrap());
        let text = std::fs::read_to_string(home.join(FILE)).unwrap();
        assert!(text.starts_with("# BLE devices"), "{text}");
        assert!(text.contains("# AgentLink-6282, "), "{text}");
        let again = Known::new(Some(&home));
        assert_eq!(again.peers, [w.clone(), r.clone()]);
        // The same peripheral with a new uid (the device was reflashed) replaces its line.
        let r2 = peer("d00d", "AA:BB:CC:DD:EC:FD", "id-reader");
        assert!(k.record(r2.clone(), "AgentLink-ECFD").unwrap());
        assert_eq!(Known::new(Some(&home)).peers, [w, r2]);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn an_edited_file_is_read_again() {
        let home = scratch("edit");
        let mut k = Known::new(Some(&home));
        k.record(peer("aa", "28:84:85:44:62:82", "id-watch"), "w")
            .unwrap();
        assert!(k.contains("id-watch", ""));
        // `agentlink devices forget` rewrites the file; move the stamp past any clock granularity.
        std::fs::write(home.join(FILE), format!("{HEADER}\n")).unwrap();
        let later = SystemTime::now() + std::time::Duration::from_secs(5);
        let f = std::fs::File::options()
            .write(true)
            .open(home.join(FILE))
            .unwrap();
        f.set_modified(later).unwrap();
        k.refresh();
        assert!(k.is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }
}
