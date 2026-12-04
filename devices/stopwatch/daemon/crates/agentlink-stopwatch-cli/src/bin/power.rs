//! `agentlink-power`: `agentlink power`, which core's `agentlink` runs for that name.

use clap::Parser;

fn main() -> anyhow::Result<()> {
    agentlink_stopwatch_cli::power(agentlink_stopwatch_cli::Power::parse())
}
