//! `agentlink-device`: `agentlink device`, which core's `agentlink` runs for that name.

use clap::Parser;

fn main() -> anyhow::Result<()> {
    agentlink_stopwatch_cli::device(&agentlink_stopwatch_cli::Device::parse())
}
