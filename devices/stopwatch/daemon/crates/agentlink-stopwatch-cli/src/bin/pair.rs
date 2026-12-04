//! `agentlink-pair`: `agentlink pair`, which core's `agentlink` runs for that name.

use clap::Parser;

fn main() -> anyhow::Result<()> {
    agentlink_stopwatch_cli::pair(agentlink_stopwatch_cli::Pair::parse())
}
