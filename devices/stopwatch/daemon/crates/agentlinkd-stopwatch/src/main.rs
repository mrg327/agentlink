//! `agentlinkd-stopwatch`: the daemon the watch's owner runs, core agentlink as a library
//! ([`agentlink_core::Core`]) with the watch's device module, built the way any native device
//! builds its daemon (docs/design/SPLIT.md §3.8, path 2).

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let core = agentlink_core::Core::new();
    core.add(std::sync::Arc::new(agentlink_stopwatch::StopWatch::new(
        core.host(),
    )));
    core.run().await
}
