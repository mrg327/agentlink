# agentlink-core

Core agentlink as a library: it takes agent hook events over a local socket, keeps the session
registry, and serves devices through its protocol host: WebSocket (loopback), USB serial
(feature `usb`) and BLE (feature `ble`), both on by default, here; other transports from the device modules registered on it (`DeviceModule`; a template is
[`examples/device-template`](../../../examples/device-template/README.md), and the StopWatch's is
[`agentlink-stopwatch`](https://github.com/mrg327/m5-stopwatch-agentlink/blob/main/daemon/crates/agentlink-stopwatch/README.md)). The `agentlinkd` binary is a thin
main around it ([`../agentlinkd`](../agentlinkd/README.md)). Overview and
environment variables: [daemon/README.md](../../README.md); design:
[DESIGN.md](../../../docs/design/DESIGN.md), the seam: [SPLIT.md](../../../docs/design/SPLIT.md) §3.2.

## Build and test

```sh
scripts/check daemon                      # fmt, clippy (baseline), cargo test --workspace
cargo test -p agentlink-core              # from daemon/: unit tests, doc tests, tests/module.rs
cargo run -p agentlinkd                   # ws://127.0.0.1:7878, hook socket under AGENTLINK_HOME
```

End-to-end tests drive the real binary from [`daemon/tools/`](../../tools/README.md).

| File | Concern |
|---|---|
| `lib.rs` | The public API: `Core` (`new`, `add`, `host`, `serve`, `status`, `run`, `usb_id`, `ble`), start-up |
| `module.rs`, `transport.rs`, `text.rs` | Public: the `DeviceModule` (with `firmware`, the module's `FwPolicy`) and `Host` traits; the `Transport` / `Link` traits; what a device can draw (PROTOCOL.md §2a) |
| `ctx.rs` | Core's shared state (`CoreCtx`), the registered modules, a link's owner (the module that claims it, or core's generic path), the `Host` a module gets |
| `device.rs` | The protocol host: per-link claiming and admission (SPLIT.md §3.13), handshake (hello, welcome, snapshot), deltas, attentions, `cmd` handling, the `*_MINOR` gates |
| `registry.rs`, `deltas.rs`, `turn.rs` | Sessions, per-link delta coalescing, per-turn tallies |
| `ws.rs` | The WebSocket transport, loopback only |
| `usb.rs`, `usb/frame.rs` | The USB serial transport (feature `usb`): ports by VID/PID, COBS + CRC frames, pings, device logs |
| `ble.rs`, `ble/` | The BLE transport (feature `ble`): the btleplug central (`central.rs`), fragments (`frag.rs`), devices seen and the pairing window (`seen.rs`), not-paired flags (`pairing.rs`) |
| `ota.rs`, `ota/` | Firmware updates for any device that claims `ota` (PROTOCOL.md §6c; `agentlink ota`): the transfer and resume (`ota.rs`), the send window (`window.rs`), the per-device image cache and patches (`fwcache.rs`, with `agentlink-delta`), the image checks and `FwPolicy` (`image.rs`, public) |
| `trust.rs`, `arbiter.rs` | The trusted-devices list (PROTOCOL.md §8; public); USB before BLE for core's own devices |
| `hook_source.rs`, `source.rs`, `ipc.rs`, `remote.rs` | Hook IPC (Unix socket, Windows pipe), remote hooks |
| `broker.rs`, `ask.rs`, `standing.rs`, `prompt.rs` | Approvals and questions: who waits for which answer |
| `focus/` | Focus drivers: kitty, Terminal.app, Windows Terminal, tmux, generic |
| `jobs.rs`, `usage.rs`, `lastmsg.rs`, `rich.rs`, `tidy.rs`, `graph.rs`, `presence.rs`, `keepawake.rs`, `voice.rs`, `keys.rs` | One feature each, named after its design doc |
| `trace.rs` | JSONL trace and audit log |

## Rules that bind it

- S-CRATE-01: a library on the leaf libraries only (`agentlink-proto`, `agentlink-keys`, `agentlink-delta`); the CLI reaches the daemon over IPC.
- SPLIT.md §3.7: a module never writes to a link; what it sends goes through the host (`ToLink`),
  after admission, privacy filtering and tracing.
- S-NEW-04: a feature is one module here plus its CLI side, an e2e test and a README section.
- RS-14: the public API stays small and documented (`#![warn(missing_docs)]`); every other module
  is private.
- RS-27: `unsafe` only in OS-binding modules, each block with a `// SAFETY:` comment (RS-28).
- PROTO-20: never send a device what its proto minor does not know.
