//! `agentlink status`: one control request over the hook socket.

use anyhow::Result;

/// One control request (`{"ctl": ...}`) over the hook socket, and the daemon's one-line reply.
pub(crate) fn ctl(req: &serde_json::Value) -> Result<serde_json::Value> {
    hold(req).map(|(reply, _conn)| reply)
}

/// The connection a [`hold`] keeps open; the daemon sees it close when it is dropped or the
/// process ends, however it ends.
#[derive(Debug)]
pub(crate) struct Held(
    #[cfg(unix)]
    #[expect(dead_code, reason = "never read: held so the connection stays open")]
    std::os::unix::net::UnixStream,
    #[cfg(windows)]
    #[expect(dead_code, reason = "never read: held so the pipe stays open")]
    std::fs::File,
);

/// [`ctl`], keeping the connection open: what the request opened in the daemon (a `ble_pair`
/// window) lasts until the returned [`Held`] is dropped or this process exits or is killed.
#[cfg(unix)]
pub(crate) fn hold(req: &serde_json::Value) -> Result<(serde_json::Value, Held)> {
    use anyhow::Context;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    let path = crate::home().join("hook.sock");
    let mut s = UnixStream::connect(&path).with_context(|| {
        format!(
            "agentlinkd is not running (cannot connect to {})",
            path.display()
        )
    })?;
    s.set_read_timeout(Some(Duration::from_secs(3)))?;
    s.write_all(format!("{req}\n").as_bytes())?;
    let mut line = String::new();
    BufReader::new(&s)
        .read_line(&mut line)
        .context("no reply from daemon")?;
    Ok((serde_json::from_str(&line)?, Held(s)))
}

/// Windows: the same request over the daemon's named pipe (agentlinkd ipc.rs). The reply is read
/// on a helper thread, so a silent daemon cannot hold the CLI.
#[cfg(windows)]
pub(crate) fn hold(req: &serde_json::Value) -> Result<(serde_json::Value, Held)> {
    use anyhow::Context;
    use std::io::{BufRead, BufReader, Write};
    use std::time::Duration;

    const ERROR_PIPE_BUSY: i32 = 231;
    let name = pipe_name(&crate::home().join("hook.sock"));
    let mut tries = 0;
    let mut pipe = loop {
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&name)
        {
            Ok(f) => break f,
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && tries < 5 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                return Err(e)
                    .with_context(|| format!("agentlinkd is not running (cannot open {name})"))
            }
        }
    };
    pipe.write_all(format!("{req}\n").as_bytes())?;
    let kept = pipe.try_clone()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let r = BufReader::new(pipe).read_line(&mut line).map(|_| line);
        let _ = tx.send(r); // the caller may have timed out
    });
    let line = rx
        .recv_timeout(Duration::from_secs(3))
        .context("no reply from daemon")??;
    Ok((serde_json::from_str(&line)?, Held(kept)))
}

/// The daemon's pipe; must match `paths::hook_pipe_name` in agentlinkd and `pipe_name` in
/// agentlink-hook. `AGENTLINK_PIPE` overrides it.
#[cfg(windows)]
fn pipe_name(socket: &std::path::Path) -> String {
    if let Some(n) = std::env::var_os("AGENTLINK_PIPE") {
        return n.to_string_lossy().into_owned();
    }
    let user: String = std::env::var("USERNAME")
        .unwrap_or_default()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let key = socket.to_string_lossy().to_lowercase();
    let hash = key.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    });
    format!(r"\\.\pipe\agentlink-{user}-{hash:016x}")
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn hold(_req: &serde_json::Value) -> Result<(serde_json::Value, Held)> {
    anyhow::bail!("control requests are not implemented on this platform yet")
}

pub fn run(json: bool) -> Result<()> {
    let v = ctl(&serde_json::json!({"ctl": "status"}))?;
    if json {
        println!("{v}");
        return Ok(());
    }
    println!(
        "agentlinkd {} (pid {}, up {}s)",
        v["version"].as_str().unwrap_or("?"),
        v["pid"],
        v["uptime_s"]
    );
    print_presence(&v["presence"]);
    if let Some(n) = v["notify"].as_str() {
        println!("notify: {}", crate::notify::parse(n).describe());
    }
    print_keep_awake(&v["keep_awake"]);
    for line in device_lines(&v) {
        println!("{line}");
    }
    print_power(&v["power"]);
    let sessions = v["sessions"].as_array().cloned().unwrap_or_default();
    println!("sessions: {}", sessions.len());
    for s in &sessions {
        println!(
            "  #{} {} {} {} {}{}",
            s["sid"],
            s["ag"].as_str().unwrap_or("?"),
            s["st"].as_str().unwrap_or("?"),
            s["repo"].as_str().unwrap_or(""),
            s["tool"].as_str().unwrap_or(""),
            match s["hn"].as_str() {
                Some(hn) if s["host"].as_u64().unwrap_or(0) != 0 => format!(" @{hn}"),
                _ => String::new(),
            }
        );
    }
    if let Some(sid) = v["selected"]["sid"].as_u64() {
        println!(
            "selected: #{sid} by {} {}",
            v["selected"]["by"].as_str().unwrap_or("?"),
            v["selected"]["uid"].as_str().unwrap_or("")
        );
    }
    if let Some(remotes) = v["remotes"].as_array() {
        println!("remotes: {}", remotes.len());
        for r in remotes {
            println!(
                "  [{}] {} ({}) sessions: {}",
                r["idx"],
                r["name"].as_str().unwrap_or("?"),
                r["os"].as_str().unwrap_or("?"),
                r["sessions"]
            );
        }
    }
    if let Some(attaches) = v["attaches"].as_array() {
        println!("attached windows: {}", attaches.len());
        for a in attaches {
            println!(
                "  #{} {} window {}",
                a["id"],
                a["socket"].as_str().unwrap_or("?"),
                a["window"]
            );
        }
    }
    Ok(())
}

/// `devices: N` (the devices served), one line each, then a line with the fix for each device that
/// links but is not served: untrusted (PROTOCOL.md §8) or not paired (agentlink-core `ble/pairing.rs`).
fn device_lines(v: &serde_json::Value) -> Vec<String> {
    let devices = v["devices"].as_array().cloned().unwrap_or_default();
    let (served, untrusted): (Vec<_>, Vec<_>) = devices
        .iter()
        .partition(|d| d["trusted"].as_bool() != Some(false));
    let mut out = vec![format!("devices: {}", served.len())];
    for d in served {
        out.push(format!(
            "  {} {} {}",
            d["transport"].as_str().unwrap_or("?"),
            d["peer"].as_str().unwrap_or("?"),
            d["dev"]["board"].as_str().unwrap_or("")
        ));
    }
    for d in untrusted {
        out.push(format!(
            "  device {} ({}) not trusted: run agentlink devices trust {}",
            device_name(d["peer"].as_str().unwrap_or("?")),
            d["transport"].as_str().unwrap_or("?").to_ascii_uppercase(),
            d["dev"]["uid"].as_str().unwrap_or("UID")
        ));
    }
    for u in v["unpaired"].as_array().into_iter().flatten() {
        let name = u["name"].as_str().filter(|n| !n.is_empty());
        let what = if u["pairing"] == true {
            "pairing (agentlink pair is waiting for the passkey)".to_owned()
        } else {
            format!(
                "not paired: run {}",
                u["hint"].as_str().unwrap_or("agentlink pair")
            )
        };
        out.push(format!(
            "  device {} ({}) {what}",
            name.or(u["addr"].as_str()).unwrap_or("?"),
            u["transport"].as_str().unwrap_or("?").to_ascii_uppercase(),
        ));
    }
    out
}

/// A link peer without its address: `AgentLink-1234 [AA:BB:…]` is `AgentLink-1234`.
fn device_name(peer: &str) -> &str {
    peer.strip_suffix(']')
        .and_then(|p| p.rsplit_once(" ["))
        .map_or(peer, |(name, _)| name)
}

/// What the daemon believes about the user (docs/design/PRESENCE.md), so the user can see why the
/// watch did or did not buzz.
fn print_presence(p: &serde_json::Value) {
    if p.is_null() {
        return;
    }
    let state = p["state"].as_str().unwrap_or("unknown");
    let how = match (p["enabled"].as_bool(), p["source"].as_str()) {
        (Some(false), _) => " (presence rules are off: alerts as usual)".to_string(),
        (_, Some(src)) if src != "none" => {
            let idle = p["idle_s"]
                .as_u64()
                .map(|s| format!(", idle {s}s of {}s", p["idle_limit_s"]))
                .unwrap_or_default();
            format!(" (via {src}{idle})")
        }
        _ => " (no source works here: treated as away)".to_string(),
    };
    println!("presence: {state}{how}");
    for s in p["sessions"].as_array().into_iter().flatten() {
        let f = s["focus"].as_str().unwrap_or("unknown");
        if f != "unknown" {
            println!(
                "  #{} terminal focused: {f} (via {})",
                s["sid"],
                s["source"].as_str().unwrap_or("?")
            );
        }
    }
}

/// The last power report of each device (docs/design/POWER.md); `agentlink power` has the analysis.
fn print_power(p: &serde_json::Value) {
    let Some(list) = p.as_array().filter(|l| !l.is_empty()) else {
        return;
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    println!("power (last report):");
    for d in list {
        let r = &d["report"];
        let ms = |k: &str| r[k].as_u64().unwrap_or(0);
        let mins = |k: &str| format!("{:.1}", ms(k) as f64 / 60000.0);
        let ocv = d["ocv_pct"]
            .as_f64()
            .map(|x| format!(" ({x:.0} % by the LiPo curve)"))
            .unwrap_or_default();
        let supply = match (r["usb"].as_bool(), r["chg"].as_bool()) {
            (_, Some(true)) => "charging",
            (Some(true), _) => "on USB",
            _ => "on battery",
        };
        let itvl = match ms("itvl") {
            0 => "no BLE".to_string(),
            us => format!("BLE interval {:.1} ms", us as f64 / 1000.0),
        };
        println!(
            "  {} {}: {} mV{ocv}, {supply}, {itvl}, {}s ago (seq {})",
            d["board"].as_str().unwrap_or("?"),
            d["device"].as_str().unwrap_or("?"),
            ms("mv"),
            now.saturating_sub(d["at"].as_u64().unwrap_or(now)),
            ms("seq")
        );
        println!(
            "    since the report before: on {} min, dim {} min, off {} min, deep {} min ({} deep sleeps)",
            mins("on"),
            mins("dim"),
            mins("off"),
            mins("deep"),
            ms("nd")
        );
    }
}

/// The sleep inhibitor (docs/design/PRESENCE.md section 5).
fn print_keep_awake(k: &serde_json::Value) {
    if k.is_null() {
        return;
    }
    let power = match k["on_ac"].as_bool() {
        Some(true) => "on AC power",
        Some(false) => "on battery",
        None => "power source unknown",
    };
    let detail = k["detail"]
        .as_str()
        .map(|d| format!(": {d}"))
        .unwrap_or_default();
    println!(
        "keep awake: {} (setting {}, {}, {}{}{})",
        k["state"].as_str().unwrap_or("?"),
        k["mode"].as_str().unwrap_or("?"),
        if k["busy"].as_bool() == Some(true) {
            "work running"
        } else {
            "nothing running"
        },
        power,
        k["how"]
            .as_str()
            .map(|h| format!(", via {h}"))
            .unwrap_or_default(),
        detail
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_device_that_is_not_served_says_how_to_fix_it() {
        let v = json!({
            "devices": [
                {"transport": "usb", "peer": "/dev/ttyACM0", "dev": {"board": "m5-dial", "uid": "aa"}, "link": 1},
                {"transport": "ble", "peer": "AgentLink-5678 [11:22:33:44:55:66]",
                 "dev": {"board": "m5-dial", "uid": "0102030405060708"}, "trusted": false},
            ],
            "unpaired": [
                {"transport": "ble", "peer": "AgentLink-1234 [AA:BB:CC:DD:EE:FF]", "name": "AgentLink-1234",
                 "addr": "AA:BB:CC:DD:EE:FF", "why": "no_hello", "for_s": 9, "linked": true,
                 "hint": "agentlink pair"},
            ],
        });
        assert_eq!(
            device_lines(&v),
            vec![
                "devices: 1",
                "  usb /dev/ttyACM0 m5-dial",
                "  device AgentLink-5678 (BLE) not trusted: run agentlink devices trust 0102030405060708",
                "  device AgentLink-1234 (BLE) not paired: run agentlink pair",
            ]
        );
    }

    #[test]
    fn an_older_daemon_without_unpaired_lists_devices_as_before() {
        let v = json!({"devices": []});
        assert_eq!(device_lines(&v), vec!["devices: 0"]);
        let v =
            json!({"devices": [], "unpaired": [{"transport": "ble", "name": "", "addr": "AA:BB"}]});
        assert_eq!(
            device_lines(&v)[1],
            "  device AA:BB (BLE) not paired: run agentlink pair"
        );
    }

    #[test]
    fn a_device_agentlink_pair_waits_on_reads_as_pairing() {
        let v = json!({"devices": [], "unpaired": [
            {"transport": "ble", "name": "AgentLink-1234", "addr": "AA:BB", "pairing": true}]});
        assert_eq!(
            device_lines(&v)[1],
            "  device AgentLink-1234 (BLE) pairing (agentlink pair is waiting for the passkey)"
        );
    }
}
