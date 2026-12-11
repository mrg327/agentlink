//! agentlink: the CLI window into the daemon (DESIGN §0: auditability).
//!
//! A command it does not have runs as `agentlink-<name>` from next to this binary or from `PATH`,
//! as git does, so a device adds its own commands (the watch's `ota`, `power`, ...) without core
//! carrying them (docs/design/SPLIT.md §3.4). `agentlink --help` lists the ones it finds. Pairing
//! over Bluetooth (`pair`, `devices`) and firmware updates (`ota`) are core's, for every device.

#![forbid(unsafe_code)]

mod devices;
mod external;
mod graph;
mod hooks;
mod notify;
mod ota;
mod pair;
mod power;
mod remote;
mod remotes;
mod shell_init;
mod ssh;
mod status;
mod trace;

use anyhow::{Context, Result};
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use std::ffi::OsString;

#[derive(Parser)]
#[command(
    name = "agentlink",
    version,
    about = "Inspect and control the agentlink daemon",
    allow_external_subcommands = true
)]
struct Cli {
    /// Machine-readable JSON output.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Ask the running daemon for its status.
    Status,
    /// Pretty-print today's JSONL trace.
    Trace {
        /// Keep printing new lines as they are written.
        #[arg(long, short)]
        follow: bool,
        /// Only show events for this session id.
        #[arg(long)]
        sid: Option<u64>,
    },
    /// Print a session's agent graph (GRAPH.md), newest call first: one column per lane, a letter per
    /// kind (R read, E edit, $ shell, S search, W web, A agent, ? ask, P plan, G git, T test, M mcp,
    /// . other), `*` running, `!` failed.
    Graph {
        /// Session id, as `agentlink trace` shows it.
        sid: u64,
    },
    /// Decode a hex-encoded CBOR envelope to JSON.
    Decode { hex: String },
    /// Agent hook configuration.
    Hooks {
        #[command(subcommand)]
        cmd: HooksCmd,
    },
    /// Remote sessions: the shared token and saved remotes.
    Remote {
        #[command(subcommand)]
        cmd: RemoteCmd,
    },
    /// Run ssh with a tunnel to this Mac's daemon, so remote agents reach the watch.
    /// DEST is a saved remote's name (agentlink remote list) or any ssh destination.
    Ssh {
        /// Remote loopback port the hook connects to (`AGENTLINK_REMOTE=tcp:127.0.0.1:<port>`).
        /// Default: the saved remote's port, else 47533.
        #[arg(long)]
        port: Option<u16>,
        /// For a saved remote: open a plain shell instead of running its on-connect command.
        #[arg(long)]
        no_cmd: bool,
        dest: String,
        /// Extra arguments passed to ssh unchanged.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Print the shell integration that shows long-running commands on the watch.
    /// Add `eval "$(agentlink shell-init zsh)"` (or bash) to the shell's rc file.
    ShellInit {
        /// zsh or bash.
        shell: String,
    },
    /// Which finished sessions buzz on the watch: `all` (the default: turns of 30 s or more, and every
    /// error) or `armed` (only sessions armed with Notify, jobs and the open session). With no
    /// argument, print the setting.
    Notify {
        #[arg(value_enum)]
        mode: Option<notify::Mode>,
    },
    /// Pair a Bluetooth device: type the 6 digits it shows, and it is bonded, trusted and linked
    /// (PROTOCOL.md §8). Any device advertising the agentlink service, or named `AgentLink-…` or
    /// `CrossPoint-…`.
    Pair {
        /// The device's advertised name (AgentLink-XXXX, CrossPoint-XXXX); needed when several are
        /// near.
        #[arg(long)]
        name: Option<String>,
        /// The device's Bluetooth address (AA:BB:CC:DD:EE:FF).
        #[arg(long)]
        address: Option<String>,
    },
    /// The devices served over Bluetooth (PROTOCOL.md §8); with no subcommand, list them.
    Devices {
        #[command(subcommand)]
        cmd: Option<DevicesCmd>,
    },
    /// Send a firmware image to a connected device over the air (PROTOCOL.md §6c). When
    /// ~/.agentlink/fw holds the image the device runs, only a patch against it is sent.
    Ota {
        /// The app image (an ESP-IDF build's `build/<project>.bin`).
        image: std::path::PathBuf,
        /// Skip the signature check here, for a device that wants signed images (it still refuses
        /// an unsigned one itself).
        #[arg(long)]
        unsigned: bool,
        /// The device: its uid (hex, a prefix will do), its Bluetooth name or its board; needed
        /// when several are connected.
        #[arg(long, value_name = "NAME|UID")]
        device: Option<String>,
    },
    /// What drained a device's battery while it was unplugged, from the daemon's power log
    /// (POWER.md): one line per span, the drain in total and by state, and a fitted cost per state.
    Power {
        /// The spans that ended in the last H hours (default: the last stretch off the charger).
        #[arg(long, value_name = "H", conflicts_with = "all")]
        hours: Option<f64>,
        /// Every span in the log.
        #[arg(long)]
        all: bool,
        /// The device: a uid prefix or a board (default: the one that reported last).
        #[arg(long, value_name = "UID|BOARD")]
        device: Option<String>,
        /// Read this log instead of ~/.agentlink/power-reports.csv.
        #[arg(long, value_name = "FILE")]
        csv: Option<std::path::PathBuf>,
    },
    /// A device's command: runs `agentlink-<name>` with the rest of the arguments.
    #[command(external_subcommand)]
    External(Vec<OsString>),
}

#[derive(Subcommand)]
enum DevicesCmd {
    /// Serve this device over Bluetooth (its uid, as `agentlink status` shows it).
    Trust {
        /// The device's uid (hex).
        uid: String,
    },
    /// Stop serving this device over Bluetooth, and remove its Bluetooth bond where the OS lets us.
    Forget {
        /// The device's uid (hex).
        uid: String,
    },
}

#[derive(Subcommand)]
enum HooksCmd {
    /// Print the config snippets for Copilot CLI and Claude Code (nothing is installed).
    Print,
    /// Print the pi coding agent's extension: `agentlink hooks pi > ~/.pi/agent/extensions/agentlink.ts`.
    Pi,
    /// Show whether each agent's hooks are installed (all agents unless one is named).
    List { agent: Option<hooks::Agent> },
    /// Install an agent's hooks if they are missing or stale; the replaced file is kept as
    /// `<file>.agentlink-bak`. Claude Code's other settings and hooks are kept.
    Install { agent: hooks::Agent },
    /// Print the Claude Code `statusLine` setting that feeds the watch's usage and context gauges.
    /// Your current status-line command (read from ~/.claude/settings.json) is kept and chained.
    Statusline {
        /// Your own status-line command, run after the watch's with the same input.
        #[arg(long)]
        chain: Option<String>,
    },
}

#[derive(Subcommand)]
enum RemoteCmd {
    /// Create ~/.agentlink/remote.token (the secret remote hooks authenticate with).
    Init {
        /// Replace an existing token.
        #[arg(long)]
        rotate: bool,
    },
    /// Save a remote under a name, with an optional start directory and on-connect command.
    Add {
        name: String,
        /// ssh destination: user@host or an ssh config alias.
        dest: String,
        /// Replace an existing remote with this name.
        #[arg(long)]
        force: bool,
        /// Onboard it right away (same as `agentlink remote setup NAME`).
        #[arg(long)]
        setup: bool,
        #[command(flatten)]
        fields: remotes::Fields,
        #[command(flatten)]
        setup_opts: SetupOpts,
    },
    /// Change a saved remote; options not given keep their value, "" clears --dir/--cmd.
    Edit {
        name: String,
        /// New ssh destination.
        #[arg(long)]
        dest: Option<String>,
        #[command(flatten)]
        fields: remotes::Fields,
    },
    /// List saved remotes.
    List,
    /// Forget a saved remote (nothing on the remote is changed).
    Rm { name: String },
    /// Onboard a saved remote (Windows or Linux) over ssh: installs this Mac's key if needed, copies the
    /// token and agentlink-hook, writes the Copilot hooks config, sets AGENTLINK_REMOTE.
    /// Safe to re-run (e.g. after `remote init --rotate` or a new hook build).
    Setup {
        name: String,
        #[command(flatten)]
        opts: SetupOpts,
    },
}

#[derive(clap::Args)]
struct SetupOpts {
    /// Hook binary for the remote (default ~/.agentlink/dist/windows-x64/agentlink-hook.exe, or
    /// dist/linux-<x64|arm64>/agentlink-hook for Unix).
    #[arg(long)]
    hook_exe: Option<std::path::PathBuf>,
    /// Public key to install when key login fails (default ~/.ssh/id_ed25519.pub).
    #[arg(long)]
    key: Option<std::path::PathBuf>,
}

fn main() -> Result<()> {
    // Only help shows the device commands, so only help searches for them.
    let help = std::env::args().count() < 2
        || std::env::args().any(|a| matches!(a.as_str(), "-h" | "--help" | "help"));
    let found = if help { external::list() } else { Vec::new() };
    let mut cmd = Cli::command();
    if !found.is_empty() {
        let names: Vec<String> = found.iter().map(|(n, _)| format!("  {n}")).collect();
        cmd = cmd.after_help(format!(
            "Device commands (agentlink-<name> on PATH):\n{}",
            names.join("\n")
        ));
    }
    let cli = Cli::from_arg_matches(&cmd.get_matches()).unwrap_or_else(|e| e.exit());
    match cli.cmd {
        Cmd::Status => status::run(cli.json),
        Cmd::Trace { follow, sid } => trace::run(cli.json, follow, sid),
        Cmd::Graph { sid } => graph::run(cli.json, sid),
        Cmd::Decode { hex } => decode(&hex, cli.json),
        Cmd::Notify { mode } => notify::run(cli.json, mode),
        Cmd::Hooks { cmd } => match cmd {
            HooksCmd::Print => hooks::print(cli.json),
            HooksCmd::Pi => hooks::pi(),
            HooksCmd::List { agent } => hooks::list(agent, cli.json),
            HooksCmd::Install { agent } => hooks::install(agent, cli.json),
            HooksCmd::Statusline { chain } => hooks::statusline(chain, cli.json),
        },
        Cmd::Remote { cmd } => match cmd {
            RemoteCmd::Init { rotate } => remote::init(cli.json, rotate),
            RemoteCmd::Add {
                name,
                dest,
                force,
                setup,
                fields,
                setup_opts,
            } => {
                remotes::add(cli.json, &name, &dest, force, fields)?;
                if setup {
                    remotes::setup(&name, setup_opts.hook_exe, setup_opts.key)?;
                }
                Ok(())
            }
            RemoteCmd::Edit { name, dest, fields } => remotes::edit(cli.json, &name, dest, fields),
            RemoteCmd::List => remotes::list(cli.json),
            RemoteCmd::Rm { name } => remotes::rm(cli.json, &name),
            RemoteCmd::Setup { name, opts } => remotes::setup(&name, opts.hook_exe, opts.key),
        },
        Cmd::Ssh {
            port,
            no_cmd,
            dest,
            args,
        } => match remotes::lookup(&dest)? {
            Some(p) => {
                let (pre, post) = remotes::connect_args(&p, no_cmd, &args);
                ssh::run(port.unwrap_or(p.port()), &p.dest, &pre, &post)
            }
            None => ssh::run(port.unwrap_or(remotes::DEFAULT_PORT), &dest, &[], &args),
        },
        Cmd::ShellInit { shell } => shell_init::run(&shell),
        Cmd::Pair { name, address } => pair::run(cli.json, &pair::Opts { name, address }),
        Cmd::Devices { cmd } => match cmd {
            None => {
                devices::list(cli.json);
                Ok(())
            }
            Some(DevicesCmd::Trust { uid }) => devices::trust(&uid),
            Some(DevicesCmd::Forget { uid }) => devices::forget(&uid),
        },
        Cmd::Ota {
            image,
            unsigned,
            device,
        } => ota::run(cli.json, &image, unsigned, device.as_deref()),
        Cmd::Power {
            hours,
            all,
            device,
            csv,
        } => {
            let window = match (hours, all) {
                (_, true) => power::Window::All,
                (Some(h), false) => power::Window::Hours(h),
                (None, false) => power::Window::Unplugged,
            };
            power::run(cli.json, window, device.as_deref(), csv)
        }
        Cmd::External(args) => external::run(&args, cli.json),
    }
}

fn decode(hex_str: &str, compact: bool) -> Result<()> {
    let clean: String = hex_str
        .trim()
        .trim_start_matches("0x")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let bytes = hex::decode(clean).context("invalid hex")?;
    let env =
        agentlink_proto::Envelope::from_bytes(&bytes).context("not a valid agentlink envelope")?;
    let v = serde_json::to_value(&env)?;
    println!(
        "{}",
        if compact {
            v.to_string()
        } else {
            serde_json::to_string_pretty(&v)?
        }
    );
    Ok(())
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_command_is_a_device_command() {
        let c = Cli::try_parse_from(["agentlink", "--json", "bench", "report", "a.bin"]).unwrap();
        assert!(c.json);
        let Cmd::External(args) = c.cmd else {
            panic!("not external")
        };
        assert_eq!(args, ["bench", "report", "a.bin"]);
    }

    /// Firmware updates are core's (issue 20261207-df9a), for any device: not a device command.
    #[test]
    fn ota_is_cores() {
        let c = Cli::try_parse_from([
            "agentlink",
            "ota",
            "--json",
            "build/x.bin",
            "--device",
            "CrossPoint-00A2",
        ])
        .unwrap();
        assert!(c.json);
        let Cmd::Ota { image, device, .. } = c.cmd else {
            panic!("not ota")
        };
        assert_eq!(image, std::path::Path::new("build/x.bin"));
        assert_eq!(device.as_deref(), Some("CrossPoint-00A2"));
    }

    /// Pairing is core's (issue 20261205-8702), for any BLE device: not a device command.
    #[test]
    fn pair_and_devices_are_cores() {
        let c = Cli::try_parse_from(["agentlink", "--json", "pair", "--name", "CrossPoint-00A2"])
            .unwrap();
        assert!(c.json);
        let Cmd::Pair { name, address } = c.cmd else {
            panic!("not pair")
        };
        assert_eq!((name.as_deref(), address), (Some("CrossPoint-00A2"), None));
        let c = Cli::try_parse_from(["agentlink", "devices", "--json", "trust", "ab12"]).unwrap();
        assert!(c.json);
        assert!(matches!(
            c.cmd,
            Cmd::Devices {
                cmd: Some(DevicesCmd::Trust { .. })
            }
        ));
    }

    #[test]
    fn ssh_passes_hyphenated_args_through() {
        let c = Cli::try_parse_from([
            "agentlink",
            "ssh",
            "--port",
            "1234",
            "win",
            "-p",
            "22",
            "-v",
        ])
        .unwrap();
        let Cmd::Ssh {
            port, dest, args, ..
        } = c.cmd
        else {
            panic!("not ssh")
        };
        assert_eq!(
            (port, dest.as_str(), args),
            (
                Some(1234),
                "win",
                vec!["-p".to_owned(), "22".into(), "-v".into()]
            )
        );
    }
}
