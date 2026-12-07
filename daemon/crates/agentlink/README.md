# agentlink (CLI)

The command-line client: `status`, `trace`, `decode`, `hooks`, `remote`, `ssh`, `graph`, `pair`,
`devices`, `ota` and more.
It talks to `agentlinkd` over its IPC socket. Full command list: [daemon/README.md](../../README.md).

A device's commands are separate binaries: `agentlink <name> ...` runs `agentlink-<name> ...` from
next to this binary or from `PATH` when the CLI has no `<name>` of its own, as git runs `git-<name>`,
and `agentlink --help` lists the ones it finds. The StopWatch's (`power`, `bench`, `device`)
are built by its `agentlink-stopwatch-cli` crate, so this crate carries no device code. Pairing over
Bluetooth is core's, for any device core's BLE transport links (issue 20261205-8702), and so are
firmware updates, for any device that claims `ota` (issue 20261207-df9a).

## Build and test

```sh
scripts/check daemon                     # fmt, clippy -D warnings, cargo test --workspace
cargo run -p agentlink -- status         # from daemon/; every command accepts --json
```

| File | Concern |
|---|---|
| `main.rs` | Argument parsing (`clap`) and dispatch |
| `status.rs`, `trace.rs` | Daemon state and the JSONL trace |
| `hooks.rs`, `shell_init.rs` | Print and install agent hooks; embeds `daemon/integrations/pi/agentlink.ts` |
| `remote.rs`, `remotes.rs`, `ssh.rs` | Remote sessions over SSH ([REMOTE.md](../../../docs/design/REMOTE.md)) |
| `external.rs` | Device commands: find and run `agentlink-<name>` |
| `graph.rs`, `notify.rs` | One feature each; see its design doc |
| `ota.rs` | `agentlink ota IMAGE [--device NAME\|UID] [--unsigned]`: one `{"ctl":"ota"}` request, its progress lines shown (PROTOCOL.md §6c) |
| `pair.rs`, `pair/`, `devices.rs` | `agentlink pair` (BlueZ over D-Bus on Linux: `pair/bluez.rs`; the bond steps: `pair/bond.rs`) and the trusted devices (PROTOCOL.md §8) |

## Rules that bind it

- S-CRATE-02: a binary that depends on `agentlink-proto` only, never on `agentlinkd`.
- RS-26: no `unsafe`.
- RS-16: `anyhow::Result` at the edges.
