//! agentlinkd: the agentlink PC daemon, a thin main around [`agentlink_core::Core`] with no device
//! module: it serves WebSocket devices (the reference device, a bridge). A device with its own
//! transports builds its own daemon the same way, with its module added (docs/guide/build-a-device.md).

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    agentlink_core::Core::new().run().await
}
