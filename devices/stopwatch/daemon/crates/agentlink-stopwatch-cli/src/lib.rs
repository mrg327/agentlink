//! The watch's `agentlink` commands: `pair`, `devices`, `ota`, `power`, `bench` and `device`.
//!
//! Each is a binary of its own, `agentlink-<name>`, sharing this library. Core's `agentlink` runs
//! `agentlink-<name>` for any command it does not know (as git does), so `agentlink pair` works
//! when both are installed, and core's CLI carries no device code (docs/design/SPLIT.md §3.4).
//! Every command accepts `--json`; core's CLI passes it on when it was given before the name.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod bench;
mod devices;
mod ipc;
mod ota;
mod pair;
mod power;

use anyhow::Result;
use clap::{Parser, Subcommand};

/// `agentlink pair`: bond, trust and link a watch over Bluetooth.
#[derive(Parser, Debug)]
#[command(
    name = "agentlink-pair",
    bin_name = "agentlink pair",
    version,
    about = "Pair the watch over Bluetooth: type the 6 digits it shows, and it is bonded, trusted \
             and linked (PROTOCOL.md §8)"
)]
pub struct Pair {
    /// Machine-readable JSON output.
    #[arg(long)]
    pub json: bool,
    /// The watch's name, as it advertises it (AgentLink-XXXX); needed when several are near.
    #[arg(long)]
    pub name: Option<String>,
    /// The watch's Bluetooth address (AA:BB:CC:DD:EE:FF).
    #[arg(long)]
    pub address: Option<String>,
}

/// Runs `agentlink pair`.
///
/// # Errors
///
/// When the command fails: the daemon cannot be reached, or what it was asked for failed.
pub fn pair(a: Pair) -> Result<()> {
    pair::run(
        a.json,
        &pair::Opts {
            name: a.name,
            address: a.address,
        },
    )
}

/// `agentlink devices`: the watches served over Bluetooth.
#[derive(Parser, Debug)]
#[command(
    name = "agentlink-devices",
    bin_name = "agentlink devices",
    version,
    about = "The watches served over Bluetooth (PROTOCOL.md §8); with no subcommand, list them"
)]
pub struct Devices {
    /// Machine-readable JSON output.
    #[arg(long, global = true)]
    pub json: bool,
    /// What to do; nothing lists the watches.
    #[command(subcommand)]
    pub cmd: Option<DevicesCmd>,
}

/// `agentlink devices` subcommands.
#[derive(Subcommand, Debug)]
pub enum DevicesCmd {
    /// Serve this watch over Bluetooth (its uid, as `agentlink status` shows it).
    Trust {
        /// The watch's uid (hex).
        uid: String,
    },
    /// Stop serving this watch over Bluetooth, and remove its Bluetooth bond where the OS lets us.
    Forget {
        /// The watch's uid (hex).
        uid: String,
    },
}

/// Runs `agentlink devices`.
///
/// # Errors
///
/// When the command fails: the daemon cannot be reached, or what it was asked for failed.
pub fn devices(a: Devices) -> Result<()> {
    match a.cmd {
        None => {
            devices::list(a.json);
            Ok(())
        }
        Some(DevicesCmd::Trust { uid }) => devices::trust(&uid),
        Some(DevicesCmd::Forget { uid }) => devices::forget(&uid),
    }
}

/// `agentlink ota`: a firmware update over the air.
#[derive(Parser, Debug)]
#[command(
    name = "agentlink-ota",
    bin_name = "agentlink ota",
    version,
    about = "Send a signed firmware image to the connected watch over the air (PROTOCOL §6c)",
    long_about = "Send a signed firmware image to the connected watch over the air (PROTOCOL \
                  §6c). When ~/.agentlink/fw holds the image the watch runs, only a patch against \
                  it is sent."
)]
pub struct Ota {
    /// Machine-readable JSON output.
    #[arg(long)]
    pub json: bool,
    /// The signed app image (build/agentlink.bin).
    pub image: std::path::PathBuf,
    /// Skip the signature check here (the watch refuses an unsigned image itself).
    #[arg(long)]
    pub unsigned: bool,
    /// Device id (hex uid, a prefix will do); needed when several watches are connected.
    #[arg(long)]
    pub device: Option<String>,
}

/// Runs `agentlink ota`.
///
/// # Errors
///
/// When the command fails: the daemon cannot be reached, or what it was asked for failed.
pub fn ota(a: Ota) -> Result<()> {
    ota::run(a.json, &a.image, a.unsigned, a.device)
}

/// `agentlink power`: where the battery goes.
#[derive(Parser, Debug)]
#[command(
    name = "agentlink-power",
    bin_name = "agentlink power",
    version,
    about = "Analyse the watch's power-report log: battery drain overall and per power state"
)]
pub struct Power {
    /// Machine-readable JSON output.
    #[arg(long)]
    pub json: bool,
    /// The report log (default: ~/.agentlink/power-reports.csv).
    #[arg(long)]
    pub csv: Option<std::path::PathBuf>,
    /// Device id (hex uid, a prefix will do); default: the latest real (non-sim) device in the log.
    #[arg(long)]
    pub device: Option<String>,
    /// Only the battery reports of the last H hours (default: since the last unplug/charge).
    #[arg(long, conflicts_with = "all")]
    pub hours: Option<f64>,
    /// Every battery report of the device.
    #[arg(long)]
    pub all: bool,
    /// Battery capacity for the mA estimates.
    #[arg(long, default_value_t = 450.0)]
    pub capacity_mah: f64,
}

/// Runs `agentlink power`.
///
/// # Errors
///
/// When the command fails: the daemon cannot be reached, or what it was asked for failed.
pub fn power(a: Power) -> Result<()> {
    power::run(
        a.json,
        power::Opts {
            csv: a.csv,
            device: a.device,
            hours: a.hours,
            all: a.all,
            capacity_mah: a.capacity_mah,
        },
    )
}

/// `agentlink bench`: task scripts played on the watch as a finger.
#[derive(Parser, Debug)]
#[command(
    name = "agentlink-bench",
    bin_name = "agentlink bench",
    version,
    about = "Play task scripts on the watch as a finger and report frame times and task times \
             (BENCH.md)"
)]
pub struct Bench {
    /// Machine-readable JSON output.
    #[arg(long, global = true)]
    pub json: bool,
    /// What to do.
    #[command(subcommand)]
    pub cmd: BenchCmd,
}

/// `agentlink bench` subcommands.
#[derive(Subcommand, Debug)]
pub enum BenchCmd {
    /// Run task scripts (bench/tasks/*.txt) on the connected watch. The watch shows only the script's
    /// sessions meanwhile, and its answers reach no agent.
    Run {
        /// Task scripts, in the simulator's script language.
        #[arg(required = true)]
        tasks: Vec<std::path::PathBuf>,
        /// Runs per task.
        #[arg(long, default_value_t = 3)]
        runs: u32,
        /// Play input like a person: taps scattered around their target and a reaction time before each
        /// input, seeded (run i uses SEED + i). Without it the input is exact.
        #[arg(long, value_name = "SEED")]
        human: Option<u64>,
        /// Where to write report.md, report.json and the timelines (default: ~/.agentlink/bench/<time>).
        #[arg(long)]
        out: Option<std::path::PathBuf>,
        /// Device id (hex uid, a prefix will do); needed when several watches are connected.
        #[arg(long)]
        device: Option<String>,
    },
    /// Report on timeline records saved by the simulator (`bench save FILE`); one file per run, named by task.
    Report {
        /// The saved records.
        #[arg(required = true)]
        files: Vec<std::path::PathBuf>,
    },
}

/// Runs `agentlink bench`.
///
/// # Errors
///
/// When the command fails: the daemon cannot be reached, or what it was asked for failed.
pub fn bench(a: Bench) -> Result<()> {
    match a.cmd {
        BenchCmd::Run {
            tasks,
            runs,
            human,
            out,
            device,
        } => bench::run(
            a.json,
            &tasks,
            bench::RunOpts {
                runs,
                human,
                out,
                device,
            },
        ),
        BenchCmd::Report { files } => bench::report(a.json, &files),
    }
}

/// `agentlink device`: inspect or drive the connected device.
#[derive(Parser, Debug)]
#[command(
    name = "agentlink-device",
    bin_name = "agentlink device",
    version,
    about = "Inspect or drive the connected device"
)]
pub struct Device {
    /// Machine-readable JSON output.
    #[arg(long, global = true)]
    pub json: bool,
    /// What to do.
    #[command(subcommand)]
    pub cmd: DeviceCmd,
}

/// `agentlink device` subcommands.
#[derive(Subcommand, Debug)]
pub enum DeviceCmd {
    /// Report the device's UI state.
    State,
    /// Inject a tap.
    Tap {
        /// X in pixels.
        x: Option<i64>,
        /// Y in pixels.
        y: Option<i64>,
    },
    /// Inject a button press.
    Press {
        /// The button (a or b).
        button: String,
    },
    /// Inject a wrist-lift.
    Lift,
}

/// Runs `agentlink device` (not yet implemented: it says so).
///
/// # Errors
///
/// When the command fails: the daemon cannot be reached, or what it was asked for failed.
pub fn device(a: &Device) -> Result<()> {
    let name = match a.cmd {
        DeviceCmd::State => "state",
        DeviceCmd::Tap { .. } => "tap",
        DeviceCmd::Press { .. } => "press",
        DeviceCmd::Lift => "lift",
    };
    if a.json {
        println!(
            "{}",
            serde_json::json!({"ok": false, "command": name, "error": "not yet implemented"})
        );
    } else {
        println!("device {name}: not yet implemented");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_is_taken_before_the_subcommand() {
        // core's `agentlink --json devices trust X` runs `agentlink-devices --json trust X`
        let d = Devices::try_parse_from(["agentlink-devices", "--json", "trust", "ab12"]).unwrap();
        assert!(d.json);
        assert!(matches!(d.cmd, Some(DevicesCmd::Trust { ref uid }) if uid == "ab12"));
        let b = Bench::try_parse_from(["agentlink-bench", "report", "--json", "a.bin"]).unwrap();
        assert!(b.json);
    }
}
