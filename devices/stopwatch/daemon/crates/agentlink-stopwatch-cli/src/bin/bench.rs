//! `agentlink-bench`: `agentlink bench`, which core's `agentlink` runs for that name.

use clap::Parser;

fn main() -> anyhow::Result<()> {
    agentlink_stopwatch_cli::bench(agentlink_stopwatch_cli::Bench::parse())
}
