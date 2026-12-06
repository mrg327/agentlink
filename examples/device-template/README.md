# examples/device-template

A Rust device template: a [`DeviceModule`](../../daemon/crates/agentlink-core/README.md) crate on
core's public API, with a fake transport in place of a real one. Start here when your device needs
code in the daemon (a transport of its own, pairing, firmware updates, an edit of what it is sent);
a device that speaks the base protocol over core's USB serial transport or the WebSocket needs none
(core serves a link no module claims), and starts from [`device-ws`](../device-ws/README.md) instead.
The walk-through is [Build a device](../../docs/guide/build-a-device.md), path 2. The StopWatch's
repository, [m5-stopwatch-agentlink](https://github.com/mrg327/m5-stopwatch-agentlink), is a full
worked example.

| File | What it is |
| --- | --- |
| `src/lib.rs` | `Template`, the module: its transports, `claims` (its own links), `admit`, `on_hello`, a control request (`ctl`) and its part of `agentlink status` |
| `src/fake.rs` | `FakeTransport` and `FakeLink`, an in-memory transport; `Plug` opens a link on it, as a device plugging in would |
| `src/main.rs` | `agentlinkd-template`: `Core::new()`, the module added, `run()`. Your device's daemon is these lines |
| `src/tests.rs` | The module against a real core: a device welcomed and counted, one refused, one it does not claim served by core, the control request answered |
| `ci/daemon.yml` | A sample GitHub Actions workflow for your device's repository |

## Run

```sh
cd daemon && cargo test -p agentlink-device-template    # part of scripts/check daemon
cargo run -p agentlink-device-template                  # the daemon, with no device plugged in
```

## Make it yours

1. Copy this directory into your device's repository, with core as a git submodule at `core/` (as
   m5-stopwatch-agentlink does), and give it a workspace of its own: drop the
   `workspace = "../../daemon"` line, and point `agentlink-core` and `agentlink-proto` at
   `core/daemon/crates/`.
2. Rename the crate, `Template` and the module's `name()`, and name the binary `agentlinkd`.
3. Replace `fake.rs` with your transport: `accept()` hands core each new link, with a `LinkInfo`
   that says what it is. Core then runs the handshake and the protocol on it.
4. Say which links are yours with `claims`, usually by `hello.dev.class` (the first module that
   claims a link owns it; the others never see it). Keep the hooks your device needs: `admit` to refuse or hold a device before it is served,
   `on_hello` to see it arrive, `ctl` for your device's CLI commands (`agentlink-<name>` on
   `PATH`), `status` for its part of `agentlink status`.
5. Copy `ci/daemon.yml` to `.github/workflows/` in your repository; it checks out submodules.
