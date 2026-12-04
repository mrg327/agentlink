//! The daemon's control socket and home directory, as core's `agentlink` CLI reaches them. The
//! device's commands are separate binaries, so they keep their own copy of this small client; the
//! contract it follows is core's control socket (one JSON line each way).

use anyhow::Result;

/// `~/.agentlink` (or `$AGENTLINK_HOME`), matching the daemon.
pub(crate) fn home() -> std::path::PathBuf {
    if let Some(h) = std::env::var_os("AGENTLINK_HOME") {
        return h.into();
    }
    let user = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .unwrap_or_default();
    std::path::PathBuf::from(user).join(".agentlink")
}

/// One control request (`{"ctl": ...}`) over the hook socket, and the daemon's one-line reply.
#[cfg(unix)]
pub(crate) fn ctl(req: &serde_json::Value) -> Result<serde_json::Value> {
    use anyhow::Context;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    let path = home().join("hook.sock");
    let mut s = UnixStream::connect(&path).with_context(|| {
        format!(
            "agentlinkd is not running (cannot connect to {})",
            path.display()
        )
    })?;
    s.set_read_timeout(Some(Duration::from_secs(3)))?;
    s.write_all(format!("{req}\n").as_bytes())?;
    let mut line = String::new();
    BufReader::new(s)
        .read_line(&mut line)
        .context("no reply from daemon")?;
    Ok(serde_json::from_str(&line)?)
}

/// Windows: the same request over the daemon's named pipe. The reply is read on a helper thread,
/// so a silent daemon cannot hold the command.
#[cfg(windows)]
pub(crate) fn ctl(req: &serde_json::Value) -> Result<serde_json::Value> {
    use anyhow::Context;
    use std::io::{BufRead, BufReader, Write};
    use std::time::Duration;

    const ERROR_PIPE_BUSY: i32 = 231;
    let name = pipe_name(&home().join("hook.sock"));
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
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let r = BufReader::new(pipe).read_line(&mut line).map(|_| line);
        let _ = tx.send(r); // the caller may have timed out
    });
    let line = rx
        .recv_timeout(Duration::from_secs(3))
        .context("no reply from daemon")??;
    Ok(serde_json::from_str(&line)?)
}

/// The daemon's pipe; must match `paths::hook_pipe_name` in agentlink-core and `pipe_name` in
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
pub(crate) fn ctl(_req: &serde_json::Value) -> Result<serde_json::Value> {
    anyhow::bail!("control requests are not implemented on this platform yet")
}
