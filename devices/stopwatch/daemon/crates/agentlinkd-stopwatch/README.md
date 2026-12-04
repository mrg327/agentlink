# agentlinkd-stopwatch

The StopWatch's daemon: `agentlink_core::Core` with the
[`agentlink-stopwatch`](../agentlink-stopwatch/README.md) module, the few-line `main` every native
device builds against core ([SPLIT.md](../../../../../docs/design/SPLIT.md) §3.8, path 2). It
behaves exactly as core's `agentlinkd` with its `stopwatch` feature, which stage 4 of the split
removes; this binary then becomes the StopWatch repository's daemon.

## Build and test

```sh
cargo build -p agentlinkd-stopwatch       # from core's daemon/ (this crate is a member there)
python3 daemon/tools/power_e2e.py         # runs it, like ota_e2e.py and trust_e2e.py
```

| File | Concern |
|---|---|
| `src/main.rs` | Logging, then `Core::new()`, the `StopWatch` module and `run()` |
| `build.rs` | Embeds an Info.plist on macOS (Bluetooth usage string for launchd) |

## Rules that bind it

- S-CRATE-02: a binary on `agentlink-core` and `agentlink-stopwatch` only.
