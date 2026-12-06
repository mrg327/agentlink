//! `agentlink devices`: the devices agentlinkd serves over Bluetooth (PROTOCOL.md §8). The list is
//! `trusted-devices.txt` in the agentlink home, one device uid (hex) per line; the daemon reads it on
//! every connection (agentlink-core trust.rs), so a change applies when the device next connects.
//! The list's old name, `trusted-watches.txt`, is still read (both files count), never added to,
//! and a uid is forgotten from both. Forgetting also drops the device from `known-ble-devices.txt`
//! (agentlink-core ble/known.rs), so the daemon no longer connects to it on its own.

use anyhow::{bail, Result};
use std::path::{Path, PathBuf};

/// The list (written to) and its old name (read), as agentlink-core trust.rs names them.
const FILE: &str = "trusted-devices.txt";
const LEGACY_FILE: &str = "trusted-watches.txt";
/// The BLE devices the daemon connects to on its own (agentlink-core ble/known.rs): `uid<TAB>…`.
const KNOWN_FILE: &str = "known-ble-devices.txt";

fn files(home: &Path) -> [PathBuf; 2] {
    [home.join(FILE), home.join(LEGACY_FILE)]
}

/// Both files' text, the current one first.
fn read_all(home: &Path) -> String {
    files(home)
        .iter()
        .map(|p| std::fs::read_to_string(p).unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The file's uids, lower case (as agentlinkd trust.rs parses them).
fn parse(text: &str) -> Vec<String> {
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

fn check_uid(uid: &str) -> Result<String> {
    let u = uid.trim().to_ascii_lowercase();
    if u.is_empty() || u.len() > 32 || !u.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("not a device uid: {uid:?} (hex, as `agentlink status` shows it)");
    }
    Ok(u)
}

/// Lists the trusted devices.
pub fn list(json: bool) {
    let home = crate::home();
    let text = read_all(&home);
    let mut uids = parse(&text);
    uids.dedup();
    if json {
        let [file, legacy] = files(&home);
        println!(
            "{}",
            serde_json::json!({ "trusted": uids, "file": file, "legacy_file": legacy })
        );
    } else if uids.is_empty() {
        println!(
            "no trusted devices yet: the first device over Bluetooth, or any device on USB, is added"
        );
    } else {
        for line in text
            .lines()
            .filter(|l| !l.trim_start().starts_with('#') && !l.trim().is_empty())
        {
            println!("{}", line.trim());
        }
    }
}

/// Adds a device to the list.
pub fn trust(uid: &str) -> Result<()> {
    let u = check_uid(uid)?;
    if add(&u, "agentlink devices trust")? {
        println!("{u} trusted: it is served when it next connects");
    } else {
        println!("{u} is already trusted");
    }
    Ok(())
}

/// Appends `uid` to the list with `note` (and the date) as its comment; `false` when it was
/// listed already. A refused link notices within seconds (agentlinkd device.rs `refuse`).
pub(crate) fn add(uid: &str, note: &str) -> Result<bool> {
    add_to(&crate::home(), uid, note)
}

fn add_to(home: &Path, uid: &str, note: &str) -> Result<bool> {
    use std::io::Write;
    let u = check_uid(uid)?;
    if parse(&read_all(home)).contains(&u) {
        return Ok(false);
    }
    let p = &home.join(FILE);
    let text = std::fs::read_to_string(p).unwrap_or_default();
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(p)?;
    if text.is_empty() {
        writeln!(
            f,
            "# Devices agentlinkd serves over Bluetooth (PROTOCOL.md §8); one uid per line."
        )?;
    }
    writeln!(
        f,
        "{u} # {note}, {}",
        chrono::Local::now().format("%Y-%m-%d")
    )?;
    Ok(true)
}

/// Bluetooth addresses (`AA:BB:CC:DD:EE:FF`) in `text`, upper case; `agentlink pair` writes the
/// device's into its line's comment.
fn addresses(text: &str) -> Vec<String> {
    text.split(|c: char| c.is_whitespace() || matches!(c, '[' | ']' | ',' | '(' | ')'))
        .filter(|w| {
            let parts: Vec<&str> = w.split(':').collect();
            parts.len() == 6
                && parts
                    .iter()
                    .all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_hexdigit()))
        })
        .map(str::to_ascii_uppercase)
        .collect()
}

/// The addresses the daemon links device `uid` on now (`peer` is `name [addr]`).
fn linked_addresses(status: &serde_json::Value, uid: &str) -> Vec<String> {
    status["devices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|d| d["transport"] == "ble" && d["dev"]["uid"].as_str() == Some(uid))
        .flat_map(|d| addresses(d["peer"].as_str().unwrap_or("")))
        .collect()
}

/// Removes `uid`'s lines from both files; the lines removed. A file without it is left alone.
fn remove_from(home: &Path, u: &str) -> Result<Vec<String>> {
    let mut gone = Vec::new();
    for p in files(home) {
        let text = std::fs::read_to_string(&p).unwrap_or_default();
        let (out, kept): (Vec<&str>, Vec<&str>) = text
            .lines()
            .partition(|l| parse(l).first().map(String::as_str) == Some(u));
        if !out.is_empty() {
            std::fs::write(&p, kept.join("\n") + "\n")?;
            gone.extend(out.into_iter().map(str::to_owned));
        }
    }
    Ok(gone)
}

/// Removes `uid`'s lines from the known BLE devices; the lines removed.
fn drop_known(home: &Path, u: &str) -> Result<Vec<String>> {
    let p = home.join(KNOWN_FILE);
    let text = std::fs::read_to_string(&p).unwrap_or_default();
    let (out, kept): (Vec<&str>, Vec<&str>) = text.lines().partition(|l| {
        let uid = l.split('#').next().unwrap_or("").split('\t').next();
        uid.is_some_and(|x| x.trim().eq_ignore_ascii_case(u))
    });
    if !out.is_empty() {
        std::fs::write(&p, kept.join("\n") + "\n")?;
    }
    Ok(out.into_iter().map(str::to_owned).collect())
}

/// Removes a device from the list.
pub fn forget(uid: &str) -> Result<()> {
    let u = check_uid(uid)?;
    let home = crate::home();
    let mut gone = remove_from(&home, &u)?;
    gone.extend(drop_known(&home, &u)?);
    if gone.is_empty() {
        bail!("{u} is not in {}", home.join(FILE).display());
    }
    println!("{u} forgotten: it is not served from its next connection");
    let mut addrs: Vec<String> = gone.iter().flat_map(|l| addresses(l)).collect();
    if let Ok(status) = crate::status::ctl(&serde_json::json!({"ctl": "status"})) {
        addrs.extend(linked_addresses(&status, &u));
    }
    addrs.sort();
    addrs.dedup();
    crate::pair::unbond(&addrs);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uids_are_hex_and_lower_case() {
        assert_eq!(check_uid(" 0102AbCd ").unwrap(), "0102abcd");
        check_uid("").unwrap_err();
        check_uid("zz").unwrap_err();
        assert_eq!(parse("# c\nAA # x\n\nbb\n"), vec!["aa", "bb"]);
    }

    #[test]
    fn addresses_come_from_comments_and_peers() {
        let line =
            "0102030405065357 # agentlink pair AgentLink-3F2A [aa:bb:cc:dd:3f:2a], 2026-11-30";
        assert_eq!(addresses(line), ["AA:BB:CC:DD:3F:2A"]);
        assert!(addresses("0102 # usb, 2026-11-25").is_empty());
        assert!(addresses("12:30:00 not:an:address:at:all:x").is_empty());
        let status = serde_json::json!({"devices": [
            {"transport": "ble", "peer": "AgentLink-3F2A [AA:BB:CC:DD:3F:2A]", "dev": {"uid": "0102"}},
            {"transport": "ble", "peer": "AgentLink-0001 [AA:BB:CC:DD:00:01]", "dev": {"uid": "ffff"}},
            {"transport": "usb", "peer": "/dev/ttyACM0", "dev": {"uid": "0102"}},
        ]});
        assert_eq!(linked_addresses(&status, "0102"), ["AA:BB:CC:DD:3F:2A"]);
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("al-devices-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn add_appends_once() {
        let home = scratch("add");
        assert!(add_to(
            &home,
            "0102AB",
            "agentlink pair AgentLink-3F2A [AA:BB:CC:DD:3F:2A]"
        )
        .unwrap());
        assert!(!add_to(&home, "0102ab", "again").unwrap());
        let text = std::fs::read_to_string(home.join(FILE)).unwrap();
        assert_eq!(parse(&text), ["0102ab"]);
        assert_eq!(addresses(&text), ["AA:BB:CC:DD:3F:2A"]);
        let _ = std::fs::remove_dir_all(&home);
    }

    /// A watch trusted under the old file name stays trusted, is not added twice, and is
    /// forgotten from the old file.
    #[test]
    fn the_old_list_counts_and_forgets() {
        let home = scratch("legacy");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join(LEGACY_FILE),
            "# Watches\n2884854462820000 # agentlink pair AgentLink-6282 [28:84:85:44:62:82]\n",
        )
        .unwrap();
        assert!(!add_to(&home, "2884854462820000", "again").unwrap());
        assert!(!home.join(FILE).exists());
        assert!(add_to(&home, "c0ffee", "agentlink pair CrossPoint-00A2").unwrap());
        assert_eq!(parse(&read_all(&home)), ["c0ffee", "2884854462820000"]);
        let gone = remove_from(&home, "2884854462820000").unwrap();
        assert_eq!(addresses(&gone.join("\n")), ["28:84:85:44:62:82"]);
        assert_eq!(parse(&read_all(&home)), ["c0ffee"]);
        assert!(remove_from(&home, "2884854462820000").unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }

    /// Forgetting a device stops the daemon connecting to it on its own: its known line goes.
    #[test]
    fn forget_drops_the_known_ble_device() {
        let home = scratch("known");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join(KNOWN_FILE),
            "# BLE devices\n\
             2884854462820000\t28:84:85:44:62:82\tPeripheralId(watch) # AgentLink-6282, 2026-12-06\n\
             c0ffee\tAA:BB:CC:DD:EC:FD\tPeripheralId(reader) # AgentLink-ECFD, 2026-12-06\n",
        )
        .unwrap();
        let gone = drop_known(&home, "C0FFEE").unwrap();
        assert_eq!(addresses(&gone.join("\n")), ["AA:BB:CC:DD:EC:FD"]);
        let left = std::fs::read_to_string(home.join(KNOWN_FILE)).unwrap();
        assert!(
            left.starts_with("# BLE devices\n2884854462820000\t"),
            "{left}"
        );
        assert!(!left.contains("c0ffee"));
        assert!(drop_known(&home, "c0ffee").unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }
}
