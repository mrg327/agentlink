# agentlink-core

Core agentlink as a library: it takes agent hook events over a local socket, keeps the session
registry, and serves devices over USB, BLE and WebSocket through its protocol host. The `agentlinkd`
binary is a thin main around it ([`../agentlinkd`](../agentlinkd/README.md)). Overview and
environment variables: [daemon/README.md](../../README.md); design:
[DESIGN.md](../../../docs/design/DESIGN.md), the seam: [SPLIT.md](../../../docs/design/SPLIT.md) §3.2.

## Build and test

```sh
scripts/check daemon                      # fmt, clippy (baseline), cargo test --workspace
cargo test -p agentlink-core              # from daemon/: unit tests and doc tests
cargo run -p agentlinkd                   # ws://127.0.0.1:7878, hook socket under AGENTLINK_HOME
```

End-to-end tests drive the real binary from [`daemon/tools/`](../../tools/README.md).

| File | Concern |
|---|---|
| `lib.rs` | The public API: `run`, start-up, module list |
| `transport.rs`, `text.rs` | Public: the `Transport` / `Link` traits; what a device can draw (PROTOCOL.md §2a) |
| `device.rs` | The protocol host: per-link handshake (hello, welcome, snapshot), deltas, attentions, `cmd` handling, the `*_MINOR` gates |
| `registry.rs`, `deltas.rs`, `turn.rs` | Sessions, per-link delta coalescing, per-turn tallies |
| `ws.rs`, `ble.rs` (+`ble/`), `usb.rs` (+`usb/`) | The three transports |
| `hook_source.rs`, `source.rs`, `ipc.rs`, `remote.rs` | Hook IPC (Unix socket, Windows pipe), remote hooks |
| `broker.rs`, `ask.rs`, `standing.rs`, `prompt.rs` | Approvals and questions: who waits for which answer |
| `focus/` | Focus drivers: kitty, Terminal.app, Windows Terminal, tmux, generic |
| `jobs.rs`, `usage.rs`, `lastmsg.rs`, `graph.rs`, `presence.rs`, `keepawake.rs`, `power.rs`, `ota.rs`, `bench.rs`, `voice.rs`, `keys.rs` | One feature each, named after its design doc |
| `trace.rs` | JSONL trace and audit log |

## Rules that bind it

- S-CRATE-01: a library on the leaf libraries only; the CLI reaches the daemon over IPC.
- S-NEW-04: a feature is one module here plus its CLI side, an e2e test and a README section.
- RS-14: the public API stays small and documented (`#![warn(missing_docs)]`); every other module
  is private.
- RS-27: `unsafe` only in OS-binding modules, each block with a `// SAFETY:` comment (RS-28).
- PROTO-20: never send a device what its proto minor does not know.
