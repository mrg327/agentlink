//! `agentlink devices`: the watches agentlinkd serves over Bluetooth (PROTOCOL.md §8). The list is
//! `trusted-watches.txt` in the agentlink home, one device uid (hex) per line; the daemon reads it on
//! every connection (agentlinkd trust.rs), so a change applies when the watch next connects.

use anyhow::{bail, Result};

fn path() -> std::path::PathBuf {
    crate::ipc::home().join("trusted-watches.txt")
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

/// Lists the trusted watches.
pub fn list(json: bool) {
    let text = std::fs::read_to_string(path()).unwrap_or_default();
    let uids = parse(&text);
    if json {
        println!("{}", serde_json::json!({ "trusted": uids, "file": path() }));
    } else if uids.is_empty() {
        println!(
            "no trusted watches yet: the first watch over Bluetooth, or any watch on USB, is added"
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

/// Adds a watch to the list.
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
    add_to(&path(), uid, note)
}

fn add_to(p: &std::path::Path, uid: &str, note: &str) -> Result<bool> {
    use std::io::Write;
    let u = check_uid(uid)?;
    let text = std::fs::read_to_string(p).unwrap_or_default();
    if parse(&text).contains(&u) {
        return Ok(false);
    }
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
            "# Watches agentlinkd serves over Bluetooth (PROTOCOL.md §8); one uid per line."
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
/// watch's into its line's comment.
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

/// The addresses the daemon links watch `uid` on now (`peer` is `name [addr]`).
fn linked_addresses(status: &serde_json::Value, uid: &str) -> Vec<String> {
    status["devices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|d| d["transport"] == "ble" && d["dev"]["uid"].as_str() == Some(uid))
        .flat_map(|d| addresses(d["peer"].as_str().unwrap_or("")))
        .collect()
}

/// Removes a watch from the list.
pub fn forget(uid: &str) -> Result<()> {
    let u = check_uid(uid)?;
    let p = path();
    let text = std::fs::read_to_string(&p).unwrap_or_default();
    if !parse(&text).contains(&u) {
        bail!("{u} is not in {}", p.display());
    }
    let (gone, kept): (Vec<&str>, Vec<&str>) =
        text.lines().partition(|l| parse(l).first() == Some(&u));
    std::fs::write(&p, kept.join("\n") + "\n")?;
    println!("{u} forgotten: it is not served from its next connection");
    let mut addrs: Vec<String> = gone.iter().flat_map(|l| addresses(l)).collect();
    if let Ok(status) = crate::ipc::ctl(&serde_json::json!({"ctl": "status"})) {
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

    #[test]
    fn add_appends_once() {
        let dir = std::env::temp_dir().join(format!("al-devices-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = dir.join("trusted-watches.txt");
        assert!(add_to(
            &p,
            "0102AB",
            "agentlink pair AgentLink-3F2A [AA:BB:CC:DD:3F:2A]"
        )
        .unwrap());
        assert!(!add_to(&p, "0102ab", "again").unwrap());
        let text = std::fs::read_to_string(&p).unwrap();
        assert_eq!(parse(&text), ["0102ab"]);
        assert_eq!(addresses(&text), ["AA:BB:CC:DD:3F:2A"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
