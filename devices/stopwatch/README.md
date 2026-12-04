<!-- markdownlint-disable-next-line MD033 -- the Mote mark: Markdown images cannot set a size -->
# <img src="atlas/img/favicon-96.svg" width="44" height="44" alt=""> agentlink StopWatch

The M5Stack StopWatch as an agentlink device: its firmware, the simulator, the Atlas, the bench,
its daemon crates and commands, and its docs. Core agentlink (the daemon library, the protocol,
the CLI) lives in the repository root; this directory is laid out as the root of the future
`m5-stopwatch-agentlink` repository ([SPLIT.md](../../docs/design/SPLIT.md) §3).

**New here? Open the Atlas**, the interactive guide to how the watch works; the watch on the page
runs the real firmware compiled to WebAssembly:

```sh
devices/stopwatch/scripts/atlas --open   # from core's root: http://localhost:8700/
```

## Build and run

From core's root (the checks find this directory through `scripts/device-root`):

```sh
scripts/check sim atlas daemon     # simulator tests, the Atlas, the crates here and core's
. ~/esp/esp-idf/export.sh && scripts/check firmware
cd daemon && cargo run -p agentlinkd-stopwatch   # the daemon with the watch's module
cargo build --workspace                          # agentlink plus its watch commands (agentlink-pair, ...)
```

`agentlink pair`, `agentlink devices`, `agentlink ota`, `agentlink power`, `agentlink bench` and
`agentlink device` are this device's commands: core's CLI runs `agentlink-<name>` from next to
itself or from `PATH` ([agentlink-stopwatch-cli](daemon/crates/agentlink-stopwatch-cli/README.md)).

## Repository map

| Path | What it is |
|---|---|
| `index.html`, `atlas/` | **The Atlas**, the living visual guide (facts generated from source; `atlas/CONTRACT.md`) |
| `firmware/` | ESP-IDF project: portable `core` + `hal` contract + `boards/<name>` |
| `simulator/` | The same firmware core on SDL2, linked to the daemon over WebSocket |
| `bench/` | Task scripts the bench plays on the real watch as a finger (`agentlink bench`, `docs/design/BENCH.md`) |
| `daemon/` | The watch's Rust crates, members of core's workspace (`daemon/Cargo.toml`); `clippy.toml` matches core's |
| `daemon/crates/agentlink-stopwatch/` | The device module: USB and BLE transports, pairing, OTA, what the watch can draw |
| `daemon/crates/agentlink-delta/` | The delta codec for OTA images (no IO, no workspace crate) |
| `daemon/crates/agentlink-stopwatch-cli/` | The watch's commands, one binary each: `agentlink-pair`, `-devices`, `-ota`, `-power`, `-bench`, `-device` |
| `daemon/crates/agentlinkd-stopwatch/` | `agentlinkd-stopwatch`: core's daemon with the watch's module |
| `daemon/tools/` | End-to-end tests of the watch's features over a scratch daemon: `ota_e2e.py`, `power_e2e.py`, `trust_e2e.py` |
| `protocol/fixtures/ota/` | OTA images and deltas the firmware, the simulator and the crates test against |
| `design/` | Design board states (`design/board/`); the Mote's look profile and generator (`design/mote/`) |
| `docs/` | The watch's design docs ([index](docs/design/README.md)), research, guides and the vendor's pages ([README](docs/README.md)) |
| `scripts/` | `atlas` (serve the Atlas), `fetch_docs.py` (the vendor's pages), `watch_buffers.py` (the firmware's text buffers) |
| `tools/board/` | The design board ([README](tools/board/README.md)) |

## Working here

[AGENTS.md](AGENTS.md) names the check for each directory. Issues, conventions and checks are
core's: [issues/README.md](../../issues/README.md), [docs/conventions/](../../docs/conventions/README.md).
