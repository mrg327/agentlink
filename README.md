<!-- markdownlint-disable-next-line MD033 -- the Mote mark: Markdown images cannot set a size -->
# <img src="https://raw.githubusercontent.com/mrg327/m5-stopwatch-agentlink/main/atlas/img/favicon-96.svg" width="44" height="44" alt=""> m5-agent-link

A wearable control surface for AI coding agents. A small device (initially the
**M5Stack StopWatch**) shows the state of your GitHub Copilot CLI, Copilot cloud
agent, and Claude Code sessions. When an agent finishes or needs input, it buzzes,
you hold to approve or deny on the watch, and key A brings that agent's terminal
to the front on your PC.

```text
 agents ──hooks──► agentlinkd (PC, Rust) ──BLE / USB / WebSocket──► device firmware (ESP32 + LVGL)
                        │                                                │
                   ~/.agentlink/trace (JSONL)                    `#` debug lines over USB
```

This repository is **core agentlink**: the protocol, the daemon and its `agentlink-core` library,
the hooks and the CLI. It has no device of its own.

- **The StopWatch** (firmware, simulator, the Atlas, its daemon module) lives in
  [m5-stopwatch-agentlink](https://github.com/mrg327/m5-stopwatch-agentlink), with core as a submodule. Start there to run one; its Atlas is
  an interactive, visual guide to how the watch works.
- **Your own device:** [Build a device](docs/guide/build-a-device.md), from a reference device over
  WebSocket ([`examples/device-ws`](examples/device-ws/README.md)) or a Rust module on core's API
  ([`examples/device-template`](examples/device-template/README.md)).

## Repository map

| Path | What it is |
|---|---|
| `docs/design/` | **Start here.** `DESIGN.md`, `PROTOCOL.md` ([index](docs/design/README.md)); the StopWatch's own are in its repository |
| `docs/conventions/` | How code, names, docs and commits are written, and how `scripts/check` verifies them |
| `docs/` (rest) | `research/` (similar products, use cases, host integration) and `guide/build-a-device.md` (how to build your own device for agentlink) |
| `protocol/` | Normative CDDL schema plus shared test vectors; `conformance/` checks a device against it |
| `examples/` | Starting points for your own device: `device-ws/`, a reference device over WebSocket, and `device-template/`, a Rust device module ([build a device](docs/guide/build-a-device.md)) |
| `daemon/` | Rust workspace: `agentlinkd` (core with no device module), `agentlink-hook`, `agentlink` CLI, `agentlink-core` |
| `issues/` | The shared work log: one Markdown file per issue (`scripts/issue`, `issues/README.md`) |
| `scripts/` | `check` (every check, `docs/conventions/`), `issue` |
| `tools/` | Host helpers: `lint/` (the JS lint tools), `linux/` (a Bluetooth driver fix for one Linux laptop chipset) |

## Principles

1. **Auditable.** Every message and every agent event is traced, and every screen
   can be inspected or driven from the CLI.
2. **Readable.** Small modules with one concern each, and contracts written before code.
3. **Device-agnostic.** The daemon sends semantic data, never pixels, and devices
   declare their capabilities.
4. **Glyphs over words.** We should use the least amount of text possible and represent
   information via an image or glyph whenever possible. A new screen starts as glyphs,
   colours and shapes. Text is added only when a glyph can't carry the meaning
   ([UI-V3](https://github.com/mrg327/m5-stopwatch-agentlink/blob/main/docs/design/UI-V3.md) §1, principle 7).

## Setup (user)

Run the daemon (`cargo run -p agentlinkd` in `daemon/`; see `daemon/README.md`). Core's `agentlinkd` serves devices over WebSocket, USB and BLE (`agentlink pair` pairs a Bluetooth device, once per device: the daemon connects on its own only to devices it has linked before, so run it once for a device bonded with an older daemon too); a device that needs more ships its own `agentlinkd`, core plus its module, as the StopWatch does ([install it](https://github.com/mrg327/m5-stopwatch-agentlink#readme)). On macOS, `daemon/tools/launchd.sh install` runs it as a launchd agent that starts at login (see `daemon/README.md`).

**The StopWatch:** how to wear it, pair it over Bluetooth and update its firmware is in
[its README](https://github.com/mrg327/m5-stopwatch-agentlink#readme).

**macOS permissions**

- **Bluetooth:** allow the terminal (or the `agentlinkd` binary) under System Settings › Privacy & Security › Bluetooth, or BLE scanning finds nothing. Under launchd, the `agentlinkd` binary needs its own grant.
- **Automation:** to focus Terminal.app, allow your terminal/`agentlinkd` to control Terminal under System Settings › Privacy & Security › Automation.

**kitty:** add this to `kitty.conf`, then restart kitty (a config reload is not enough):

```text
allow_remote_control socket-only
listen_on unix:/tmp/kitty
```

**Terminal jobs:** to see builds, tests and other long commands on the watch (run time, an estimate, how
they ended; [docs/design/JOBS.md](docs/design/JOBS.md)), add one line to `~/.zshrc` or `~/.bashrc`:

```sh
eval "$(agentlink shell-init zsh)"   # or: bash
```

**Usage and context gauges:** to see the plan's 5-hour and weekly usage, each session's context fill, model,
permission mode and pull request ([docs/design/GAUGES.md](docs/design/GAUGES.md)), route Claude Code's status
line through the watch. `agentlink hooks statusline` prints the `statusLine` block for `~/.claude/settings.json`;
it keeps your own status-line command, if you have one.

**Answer window:** a permission request waits for the watch for 60 s by default before the terminal asks as
usual; the watch shows the time left as a thin ring and fetches the full text of a long command
([docs/design/ANSWER-WINDOW.md](docs/design/ANSWER-WINDOW.md)). Set it with `AGENTLINK_ANSWER_WINDOW_S` or one
number of seconds in `~/.agentlink/answer_window` (5-300; 0 = never hold), and give the two blocking hooks a
Claude Code `timeout` above it (`agentlink hooks` prints 330); the daemon shortens the window to fit a smaller one.

**Always allow:** when Claude Code suggests a rule for a permission request (`Bash(npm test:*)`), the watch offers
`Always allow` after Deny; it shows the rule exactly as it will be saved and where (this session, or this project's
`.claude/settings.local.json`) before a 1.6 s hold, never a whole-tool rule or one for all projects
([docs/design/STANDING-RULES.md](docs/design/STANDING-RULES.md)). Each grant is in `~/.agentlink/audit.jsonl`;
remove a rule with `/permissions` in Claude Code.

**Daemon environment**

| Variable | Effect |
|---|---|
| `AGENTLINK_USB=0` / `AGENTLINK_BLE=0` | Disable core's USB / BLE transport (`0`, `false` or `off`) |
| `AGENTLINK_HOME` | State directory (default `~/.agentlink`: hook socket, trace, audit log) |
| `AGENTLINK_WS_ADDR` | WebSocket listen address (default `127.0.0.1:7878`); loopback only, anything else is refused (PROTOCOL.md §8.4) |
| `AGENTLINK_USB_PORT` | Serial port (or pseudo-terminal) to use instead of auto-discovery |
| `AGENTLINK_USB_IDS` | USB `vid:pid` list (hex, comma separated) whose serial ports core opens (default `303a:1001`, the ESP USB-JTAG) |
| `AGENTLINK_BLE_NAME` | Consider only the BLE device advertising this whole name (`AgentLink-XXXX`, `CrossPoint-XXXX`); it is still connected to only once known (`agentlink pair`) |
| `AGENTLINK_BLE_WRITE_LEN` | BLE write size in bytes, 2-244 (default: the ATT MTU − 3) |
| `AGENTLINK_PIPE` | Windows only: hook named-pipe name override |
| `AGENTLINK_REMOTE` | Hook on a remote machine: `tcp:127.0.0.1:<port>`, the loopback end of an SSH tunnel to the daemon (REMOTE.md) |
| `AGENTLINK_SSH` | ssh binary used by `agentlink ssh` (default `ssh` on PATH) |
| `AGENTLINK_ANSWER_WINDOW_S` | Seconds a blocking hook holds the terminal prompt for the watch (default 60, 5-300, 0 = never); `~/.agentlink/answer_window` when unset |

Hook IPC uses `$AGENTLINK_HOME/hook.sock` on Unix. On Windows it is the named pipe `\\.\pipe\agentlink-<USERNAME>-<fnv64 of the socket path>`.

Remote sessions: Copilot can run on a Windows machine reached over SSH while the watch stays on this machine. Run `agentlink remote init` once, then `agentlink ssh <win-host>`. Setup and security: [docs/design/REMOTE.md](docs/design/REMOTE.md).

## Status

Early scaffold. See `docs/design/DESIGN.md` §13 for phasing.

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
