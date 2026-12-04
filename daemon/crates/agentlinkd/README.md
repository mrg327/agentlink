# agentlinkd

The daemon binary: a thin main around [`agentlink-core`](../agentlink-core/README.md), which holds
all of the daemon's logic. Overview and environment variables: [daemon/README.md](../../README.md).

## Build and test

```sh
cargo run -p agentlinkd                   # from daemon/: ws://127.0.0.1:7878, hook socket under AGENTLINK_HOME
cargo test -p agentlinkd                  # tests/smoke.rs: the real binary over WebSocket and the hook socket
cargo install --locked --path crates/agentlinkd
```

| File | Concern |
|---|---|
| `src/main.rs` | Logging, then `agentlink_core::Core` with the StopWatch's module (feature `stopwatch`, default; the StopWatch's own `agentlinkd-stopwatch` is the same daemon built from its side) |
| `build.rs` | Embeds an Info.plist on macOS (Bluetooth usage string for launchd) |
| `tests/smoke.rs` | End to end: hello over WebSocket, a hook event, the trace |
