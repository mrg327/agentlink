# agentlink-stopwatch

The StopWatch's part of the daemon: a `DeviceModule` for [`agentlink-core`](../../../../../daemon/crates/agentlink-core/README.md)
that adds the watch's transports, pairing and trust, firmware updates, the bench, the power log and
the text the watch can draw. It uses only core's public API, so it can move to its own repository
unchanged ([SPLIT.md](../../../../../docs/design/SPLIT.md) §3.3). `agentlinkd` registers it when its feature
`stopwatch` is on (the default).

## Build and test

```sh
cargo test -p agentlink-stopwatch         # from daemon/
python3 scripts/watch_buffers.py  # from the repo root: tests/watch_buffers.json against the firmware
```

| File | Concern |
|---|---|
| `lib.rs` | `StopWatch` and its `DeviceModule` hooks: admission, messages, control requests, status |
| `usb.rs` (+`usb/`), `ble.rs` (+`ble/`) | The watch's transports (`AGENTLINK_USB`, `AGENTLINK_BLE`) |
| `pairing.rs`, `trust.rs` | Unpaired BLE watches; which watches this PC serves (PROTOCOL.md §8) |
| `ota.rs`, `fwcache.rs` | Firmware updates and the image cache (PROTOCOL §6c) |
| `bench.rs` | Task scripts played on the watch (BENCH.md) |
| `power.rs` | The power-report log (POWER.md) |
| `watchtext.rs` | What the watch's font can draw, cut to its buffers (PROTOCOL.md §2a) |
| `tests.rs`, `tests/watch_buffers.json` | The module on a real core through fake links; the watch's buffer sizes |

## Rules that bind it

- S-CRATE-01: on `agentlink-core`'s public API, `agentlink-proto` and `agentlink-delta` only.
- SPLIT.md §3.7: it never writes to a link; what it sends goes through core's host (`ToLink`).
- PROTO-20: never send the watch what its proto minor does not know.
