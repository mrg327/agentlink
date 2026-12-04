//! `agentlinkd-template`: the template device's daemon, core agentlink with its module. Your
//! device's `main` is these few lines with your module in place of the template's; name the binary
//! `agentlinkd` so service files and `agentlink status` find it.

use std::sync::Arc;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let core = agentlink_core::Core::new();
    // The plug opens fake links; a real transport finds its devices itself, so it needs none.
    let (module, _plug) = agentlink_device_template::Template::new(core.host());
    core.add(Arc::new(module));
    core.run().await
}
