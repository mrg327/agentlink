//! `agentlink-devices`: `agentlink devices`, which core's `agentlink` runs for that name.

use clap::Parser;

fn main() -> anyhow::Result<()> {
    agentlink_stopwatch_cli::devices(agentlink_stopwatch_cli::Devices::parse())
}
