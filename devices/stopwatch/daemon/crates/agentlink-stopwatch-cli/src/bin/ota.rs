//! `agentlink-ota`: `agentlink ota`, which core's `agentlink` runs for that name.

use clap::Parser;

fn main() -> anyhow::Result<()> {
    agentlink_stopwatch_cli::ota(agentlink_stopwatch_cli::Ota::parse())
}
