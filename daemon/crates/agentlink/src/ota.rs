//! `agentlink ota <image.bin>`: asks the daemon to send a firmware image to a device and shows its
//! progress lines (PROTOCOL.md §6c; the transfer is agentlink-core's ota.rs). Closing this process
//! (Ctrl-C) closes the socket, which stops the transfer.

use anyhow::Result;

#[cfg(unix)]
pub fn run(
    json: bool,
    image: &std::path::Path,
    unsigned: bool,
    device: Option<&str>,
) -> Result<()> {
    use anyhow::{bail, Context};
    use std::io::{BufRead, BufReader, IsTerminal, Write};
    use std::os::unix::net::UnixStream;
    use std::time::Instant;

    let path = std::fs::canonicalize(image).with_context(|| format!("{}", image.display()))?;
    let sock = crate::home().join("hook.sock");
    let mut s = UnixStream::connect(&sock).with_context(|| {
        format!(
            "agentlinkd is not running (cannot connect to {})",
            sock.display()
        )
    })?;
    let req =
        serde_json::json!({"ctl": "ota", "path": path, "unsigned": unsigned, "device": device});
    writeln!(s, "{req}")?;

    let tty = std::io::stderr().is_terminal() && !json;
    let mut t0 = Instant::now();
    let (mut size, mut line_open) = (0u64, false);
    let mut next_decile = 0;
    let close_line = |open: &mut bool| {
        if *open {
            eprintln!();
            *open = false;
        }
    };
    for line in BufReader::new(s).lines() {
        let line = line.context("lost the connection to the daemon")?;
        let v: serde_json::Value = serde_json::from_str(&line)?;
        if json {
            println!("{v}");
        }
        match v["ota"].as_str().unwrap_or("") {
            "begin" => {
                size = v["size"].as_u64().unwrap_or(0);
                let patch = v["patch"]["size"].as_u64();
                if !json {
                    eprintln!(
                        "sending {} ({} KB) to {}, replacing {}",
                        v["ver"].as_str().unwrap_or("?"),
                        size.div_ceil(1024),
                        v["device"].as_str().unwrap_or("the device"),
                        v["from"].as_str().unwrap_or("?")
                    );
                    if let Some(p) = patch {
                        eprintln!(
                            "  as a delta: {} KB against {}",
                            p.div_ceil(1024),
                            v["patch"]["base"].as_str().unwrap_or("?")
                        );
                    }
                }
                size = patch.unwrap_or(size);
            }
            "fallback" => {
                close_line(&mut line_open);
                size = v["size"].as_u64().unwrap_or(size);
                t0 = Instant::now();
                next_decile = 0;
                if !json {
                    eprintln!(
                        "{}; sending the whole image ({} KB)",
                        v["msg"]
                            .as_str()
                            .unwrap_or("the device did not take the delta"),
                        size.div_ceil(1024)
                    );
                }
            }
            "progress" if !json => {
                // the bytes being sent: the image, or the patch that rebuilds it
                size = v["size"].as_u64().unwrap_or(size);
                let next = v["next"].as_u64().unwrap_or(0);
                let pct = next * 100 / size.max(1);
                let kbs = next as f64 / 1024.0 / t0.elapsed().as_secs_f64().max(0.001);
                if tty {
                    eprint!(
                        "\r  {pct:3}%  {} / {} KB  {kbs:.1} KB/s ",
                        next / 1024,
                        size / 1024
                    );
                    line_open = true;
                } else if pct / 10 >= next_decile {
                    eprintln!("  {pct}%");
                    next_decile = pct / 10 + 1;
                }
            }
            "done" if !json => {
                close_line(&mut line_open);
                eprintln!("sent and verified; the device restarts");
            }
            "stalled" if !json => {
                close_line(&mut line_open);
                eprintln!(
                    "no answer from the device; the link is still up, waiting up to {} s",
                    v["secs"].as_u64().unwrap_or(0)
                );
            }
            "restarting" if !json => eprintln!("waiting for the device to come back..."),
            "waiting" if !json => eprintln!(
                "not back yet: if the new image cannot link, the device rolls back by itself; \
                 waiting up to {} s more",
                v["secs"].as_u64().unwrap_or(0)
            ),
            "ok" => {
                if !json {
                    println!(
                        "updated: the device now runs {}",
                        v["fw"].as_str().unwrap_or("?")
                    );
                }
                return Ok(());
            }
            "rolled_back" => {
                close_line(&mut line_open);
                bail!(
                    "the device came back running {}: the new image was refused or rolled back",
                    v["fw"].as_str().unwrap_or("?")
                );
            }
            "error" => {
                close_line(&mut line_open);
                bail!("{}", v["msg"].as_str().unwrap_or("update failed"));
            }
            _ => {}
        }
    }
    bail!("the daemon closed the connection before the update ended")
}

#[cfg(not(unix))]
pub fn run(
    _json: bool,
    _image: &std::path::Path,
    _unsigned: bool,
    _device: Option<&str>,
) -> Result<()> {
    anyhow::bail!("ota is not implemented on this platform yet")
}
