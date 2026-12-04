//! agentlinkd: the agentlink PC daemon, a thin main around [`agentlink_core::Core`] with the device
//! modules built in (feature `stopwatch`, on by default). Without them it serves WebSocket links
//! only, and needs no device.

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let core = agentlink_core::Core::new();
    #[cfg(feature = "stopwatch")]
    core.add(std::sync::Arc::new(agentlink_stopwatch::StopWatch::new(
        core.host(),
    )));
    core.run().await
}
