# daemon/

The cross-platform PC side of agentlink (Rust, tokio). It collects agent status, pushes it to devices, and records everything it does.

```text
agent hooks ─► agentlink-hook ─► ~/.agentlink/hook.sock ─► agentlinkd ─► device (WebSocket, or a module's transport)
                                                              │
                                                     ~/.agentlink/trace/YYYY-MM-DD.jsonl
```

## Crates

| Crate | What |
|---|---|
| `crates/agentlink-proto` | Wire types and CBOR codec (`minicbor`, integer keys) mirroring `protocol/agentlink.cddl`; `Envelope::{to_bytes, from_bytes}`; serde JSON (symbolic names) for traces. Tests round-trip every vector under `protocol/vectors/` (base and every extension). |
| `crates/agentlinkd` | The daemon binary: a thin `main.rs` that runs `agentlink_core::Core` with no device module (devices over WebSocket; a device's own daemon adds its module, `examples/device-template`), `build.rs` (the macOS Info.plist), `tests/smoke.rs`. |
| `crates/agentlink-core` | Core agentlink as a library (docs/design/SPLIT.md §3.2). Public: `Core` (`new`, `add`, `host`, `serve`, `status`, `run`), the `DeviceModule` and `Host` traits a device plugs in with, `Transport`/`Link` and `text` (what a device can draw, PROTOCOL.md §2a); everything else is internal. `tests/module.rs` is a small example module with a fake transport. `source.rs` (`AgentSource` trait), `hook_source.rs` (hook IPC → events), `registry.rs` (sessions + deltas), `ws.rs` (WebSocket, 127.0.0.1:7878), `focus/` (`FocusDriver`; kitty, Terminal.app, Windows Terminal, tmux, generic), `broker.rs` (approval broker: `rid` → the hook waiting for a decision; first answer wins), `prompt.rs` (Copilot prompts: cards from the screen, a device answer typed into kitty; DESIGN §6a), `device.rs` (admission, hello→welcome→snapshot, deltas, attentions, `cmd` handling; the module hooks), `deltas.rs` (per-link delta coalescing), `trace.rs` (JSONL trace + audit log). |
| `crates/agentlink-hook` | Tiny shim for agent hooks: `agentlink-hook <agent> <event>` with the hook JSON on stdin. Fail-open, hard 1.5 s deadline, always exits 0, silent on stdout. One Claude Code hook blocks instead: `PermissionRequest` (an `AskUserQuestion` question's included, docs/design/LAST-MESSAGE.md) waits for the daemon's answer window (60 s by default, docs/design/ANSWER-WINDOW.md; 15 s with an older daemon) for a watch answer and print it in Claude Code's hook-output format; no answer prints nothing, so the terminal prompt appears as usual. Copilot's `permissionRequest` blocks the same way, printing `{"behavior":"allow"\|"deny"}`, but the daemon holds it only for a session with no terminal (the Copilot desktop app) and a tool it has seen prompt (docs/design/STANDING-RULES.md §7); a terminal session's prompt is answered by typing into the terminal instead. Copilot's `preToolUse` blocks for `ask_user` too, held with no terminal: the watch's answers come back in a deny reason (docs/design/LAST-MESSAGE.md §3.4). |
| `crates/agentlink` | CLI: `status`, `trace [--follow] [--sid N]`, `decode <hex>`, `hooks print`, `hooks list [agent]`, `hooks install copilot\|claude\|pi` (adds missing or stale hooks, keeps a `.agentlink-bak`), `hooks pi` (the pi extension, docs/design/PI.md), `remote init [--rotate]`, `remote add\|edit\|list\|rm\|setup` (saved remotes, Windows and Linux/WSL onboarding), `ssh [--port P] [--no-cmd] <name\|host> [ssh args]` (REMOTE.md §4), `pair`, `devices`, `ota <image.bin> [--device NAME\|UID]`, and any device's commands: `agentlink <name>` runs `agentlink-<name>` from next to the binary or from `PATH` (as git does), and `--help` lists the ones it finds. All accept `--json`, passed on first. |
| `crates/agentlink-delta` | Delta firmware patches: detools sequential, bsdiff with heatshrink 11/10, byte-identical to detools 0.53.1 (`protocol/fixtures/ota`). No IO, no async; `agentlink-core`'s OTA uses it. |
| `../examples/device-template` | A device module on core's public API with a fake transport, a member of this workspace so its tests run here (docs/guide/build-a-device.md). |

The StopWatch's crates (`agentlink-stopwatch`, the device module: its trust rules, its firmware policy, bench, power, what the watch draws; its `agentlinkd`; and `agentlink-stopwatch-cli`, the `agentlink-power`, `-bench` and `-device` commands, and `agentlink-ota`, which runs core's `agentlink ota`) are in [m5-stopwatch-agentlink](https://github.com/mrg327/m5-stopwatch-agentlink). The section below on the bench describes those commands, run by the StopWatch's daemon; pairing, trust, firmware updates and the power log (`agentlink power`) are core's.

## Build, test, lint

```sh
. ~/.cargo/env          # if cargo is not on PATH
cd daemon
cargo build --workspace
cargo test --workspace  # includes the 12-vector round trip and a daemon end-to-end smoke test
cargo clippy --workspace -- -D warnings
```

## Run

```sh
cargo run -p agentlinkd                      # ws://127.0.0.1:7878, hook socket ~/.agentlink/hook.sock
cargo run -p agentlinkd -- --version         # also --help; any other argument is refused (exit 2)
cargo run -p agentlink -- status
cargo run -p agentlink -- trace --follow
cargo run -p agentlink -- decode a30008010503a200000102
cargo run -p agentlink -- hooks print        # config snippets (nothing is installed)
cargo run -p agentlink -- hooks list         # which agents have the hooks
cargo run -p agentlink -- hooks install claude   # add them where missing (copilot | claude | pi)
cargo run -p agentlink -- hooks pi > ~/.pi/agent/extensions/agentlink.ts   # pi coding agent (docs/design/PI.md)
echo '{"sessionId":"s1","toolName":"bash"}' | cargo run -p agentlink-hook -- copilot preToolUse
```

On macOS, to start the daemon at login and restart it if it exits, install it and load it as a launchd agent
(`dev.agentlink.agentlinkd`; log in `~/.agentlink/agentlinkd.log`):

```sh
cargo install --locked --path crates/agentlinkd && tools/launchd.sh install   # also: status, uninstall
```

Stop a daemon started by hand first. `install` takes the current `PATH` (kitty, osascript, caffeinate …),
`RUST_LOG` and `AGENTLINK_*` variables into the agent, and re-signs the binary so the Info.plist that
`build.rs` embeds is bound to it. Under launchd the daemon is not covered by the terminal's grants: macOS asks
for its own Bluetooth and (for the trackpad) Accessibility grants. Run `install` again after each `cargo install`.

macOS keeps those grants for the signature's designated requirement. An ad hoc signature changes with every
build, so a rebuild silently loses them while System Settings still shows agentlinkd switched on. Run
`tools/launchd.sh cert` once: it makes a self-signed code-signing certificate in the login keychain and asks
for your password to trust it for code signing. From then on `install` signs with it, and after one more grant
(remove the old agentlinkd entry under Privacy & Security > Accessibility, then allow it again) rebuilds keep
the grants.

Environment: `AGENTLINK_HOME` (default `~/.agentlink`), `AGENTLINK_ANSWER_WINDOW_S` (daemon: how long a blocking hook holds the terminal prompt for the watch, default 60, 5-300, 0 = never; also `~/.agentlink/answer_window`, read per request; see docs/design/ANSWER-WINDOW.md), `AGENTLINK_PRESENCE` (daemon: `on`/`off`, optionally with the idle limit in seconds, also `~/.agentlink/presence`; off = alerts and the window as before presence; see docs/design/PRESENCE.md), `AGENTLINK_KEEP_AWAKE` (daemon: `ac` (default), `always`, `off`; whether to hold an idle-sleep inhibitor while a session works or a job runs, also `~/.agentlink/keep_awake`), `AGENTLINK_PRESENCE_FILE` (TEST ONLY: a file that stands in for the presence and power sources, see PRESENCE.md section 4), `AGENTLINK_WAIT_MS` (hook: pins that hook's window, max 300000; an older daemon's whole window, default 15000), `AGENTLINK_WS_ADDR` (default `127.0.0.1:7878`, loopback only: another address is refused at start, PROTOCOL.md §8.4), `AGENTLINK_USB=0` / `AGENTLINK_BLE=0` (disable a transport), `AGENTLINK_USB_PORT` (a serial port or a pty instead of discovery), `AGENTLINK_USB_IDS` (`vid:pid,…` in hex, default `303a:1001`), `AGENTLINK_BLE_NAME` (link only the BLE device advertising this whole name), `AGENTLINK_BLE_WRITE_LEN` (see below), `AGENTLINK_PIPE` (Windows hook pipe name; default `\\.\pipe\agentlink-<USERNAME>-<fnv64 of socket path>`), `AGENTLINK_REMOTE` (hook: `tcp:<loopback>:<port>`, see docs/design/REMOTE.md), `AGENTLINK_SSH`, `RUST_LOG`.

BLE write size: each write-without-response carries ATT MTU − 3 bytes (fragment header included), read per frame from btleplug's negotiated MTU (CoreBluetooth: `maximumWriteValueLength(.withoutResponse)` + 3, sampled after service discovery; BlueZ: the characteristic's `MTU`; WinRT: `GattSession.MaxPduSize`). It is clamped to 20…244 B: 244 matches the firmware's MTU of 247, and a backend that has not seen the MTU exchange reports 23, which gives the old 20 B. If a larger write fails, the frame is resent at 20 B and the link stays at 20 B. Older firmware is unaffected: fragments are reassembled by header, not size, and every firmware build negotiates MTU 247. `AGENTLINK_BLE_WRITE_LEN=<2..244>` pins the size and disables the fallback. With MTU 247, a 1.5 KB frame takes 7 writes instead of 79. `RUST_LOG=agentlinkd=debug` logs `ble tx N B in K writes of <= C B` per frame and `ble rx N B in K notifications`.

## Jobs

Commands typed into a terminal that are still running after 10 s get a card on the watch (docs/design/JOBS.md). Setup is one line in the shell's rc file, with `agentlink-hook` on PATH:

```sh
eval "$(agentlink shell-init zsh)"     # or bash
```

The snippet calls `agentlink-hook shell start|end|exit --pid <shell> …` in the background (the shim never reads stdin and never delays a command). `agentlinkd` tracks every command per shell (`shell:<pid>`) and shows it as a session only past the threshold, with `AGENTLINK_JOB_MIN_S` (default 10, fractions allowed). Ends: exit 0 is `done`, other is `error` with `exit`, 130 (Ctrl-C) removes the card silently. A card goes on `ack` (Dismiss or Button A), 10 minutes after the job ended, when the shell exits (also when its pid disappears, checked every 5 s) or when the same shell starts another long job. `cancel` (hold) sends SIGINT to the terminal's foreground process group; `rerun` (hold) types the command line again through the kitty typing driver.

- `~/.agentlink/jobs-ignore.txt`: extra program names never shown, one per line, `#` comments. Built in: editors, pagers, `ssh` and `agentlink ssh`, `tmux`, `top`, `watch`, `fg`, the agent CLIs, and REPLs or shells started without arguments. A terminal that already hosts an agent session is skipped too.
- `~/.agentlink/job-history.json`: for the ETA only. Key = hash of directory + command line, value = the last 5 successful run times in seconds (runs of 5 s or more), at most 500 keys. No command text. The ETA is the median once there are 2 runs.
- The trace and the audit log never hold the command line (`payload.cmd` of the hook line and `sum` are replaced by `<private>`; `rerun` is audited without its text). Devices below proto 0.9 get neither job sessions nor `eta` / `exit`.

## Gauges

Plan usage, context fill, model, permission mode and pull request on the watch (docs/design/GAUGES.md). The
data comes from Claude Code's status line. Print the setting and merge it into `~/.claude/settings.json`
yourself (nothing is installed; your current status-line command, if any, is read and kept):

```sh
agentlink hooks statusline                 # or: --chain '<your status-line command>'
```

`agentlink-hook statusline [-- <command>]` reads the status-line JSON, forwards `session_id`, `cwd`, `model`,
`context_window.used_percentage`, `rate_limits.five_hour|seven_day` and `pr` (nothing else) as
`event: "statusline"`, then runs `<command>` with the same stdin and passes its output and exit status
through. `usage.rs` keeps the account's two windows (local status lines only), projects when they run out at
the current pace and publishes the `usage` message; a status line updates only a session the hooks created.
`permission_mode` comes from the hook payloads. Devices below proto 0.10 get none of it; the pull request is
withheld under privacy `meta`. Try it:

```sh
echo '{"session_id":"s1","context_window":{"used_percentage":42}}' | cargo run -p agentlink-hook -- statusline
```

## Presence and keep-awake

docs/design/PRESENCE.md. The daemon asks whether the user is at the keyboard (screen saver / idle monitor over D-Bus and logind on Linux, `ioreg` on macOS; unknown elsewhere) and whether a session's terminal is the focused window (kitty remote control, X11 `xdotool`). With the terminal focused the default answer window is 2 s and the watch is told not to buzz (`hush`, proto 0.12); at the keyboard elsewhere the window is 10 s; away, locked or unknown nothing changes. An explicit `answer_window` setting is never shortened. `AGENTLINK_PRESENCE=off` / `~/.agentlink/presence` turns the rules off. While a session works or waits on the user, or a job runs, the daemon holds an idle-sleep inhibitor (`systemd-inhibit --what=idle` on Linux, `caffeinate -i` on macOS) according to `~/.agentlink/keep_awake`: `ac` (default, on AC power only), `always`, `off`. `agentlink status` prints both (`presence:`, `keep awake:`, and `--json`). End to end: `uv run --with cbor2 --with websockets python daemon/tools/presence_e2e.py "$PWD/.."`.

## Notify

Which finished sessions buzz on the watch (PROTOCOL §6j, issue 20261126-27b7). `~/.agentlink/notify` (or `AGENTLINK_NOTIFY`) holds `all`, the default: every turn of 30 s or more that ends done, every error, and the sessions armed with Notify; or `armed`: only armed sessions, jobs and the session open on the watch, as before. `agentlink notify [all|armed]` writes the file and prints the setting; `agentlink status` prints it too (`notify:`, and `--json`). The daemon reads it at every welcome and before every delta that enters done / error, and sends it as `device_cfg.done_buzz` to watches with proto 0.25 (`notify.rs`, gate `NOTIFY_MINOR`); the watch applies the 30 s minimum itself. End to end: `uv run --with cbor2 --with websockets python daemon/tools/notify_e2e.py "$PWD"`.

## Nested sessions

Devices show only top-level sessions (issue 20261218-cda4, `nested.rs`). A session another session started, such
as a child session a Copilot app Project coordinates, is withheld from them until it needs the user (input, a
request, or another device selects it), then it stays like any other (PROTOCOL §6m; no wire change). Withheld and evicted sessions are left out before
a snapshot is capped at the 32 newest, so they never push a shown session out. While a child works, its
coordinator (the `from_session_id` of the child's `<cross_session_message>`) shows busy if it rests, and goes
back to its own state once no child works (registry.rs `roll`): only the state rolls up, never the child's text. Going back
to a done it already had is no finish (no buzz, no narrator line); only its own turn ending is. The app
marks a child's first prompt (`<copilot_coordinated_child>`, or a forwarded `<cross_session_message>` with
`forwarded_from_coordinator: true`; hook_source.rs `marked`), read from the hooks, or from `events.jsonl` for a
session found again after a restart. Runtime sub-agents (Copilot `task` agents, Claude Code subagents) are folded
into their parent session already; Claude Code, pi, cloud and jobs have no parent signal and count as top level.
`~/.agentlink/nested` (or `AGENTLINK_NESTED`, `;` between rules) holds rules `show` or `hide` with an optional
selector: a board (`m5stopwatch`, `smartipi`), a class (`watch`, `desk`, `pad`, `sim`, `other`) or a hello uid in
hex. A bare word sets the default; the last rule naming the device wins. Missing or empty: `hide` everywhere. Read
at every handshake and resync, so an edit reaches a device when it next links. For example, nested sessions on
the dashboard only:

```text
hide
show desk
```

## Narrator

Agent mode ([NARRATOR.md](../docs/design/NARRATOR.md), issue 20261218-3f98), off by default. With `enabled = true` in `~/.agentlink/narrator` (or `AGENTLINK_NARRATOR=1`) the daemon speaks what needs you (a question, an approval, an error) and finished turns, never progress: the events of a 15 s window become one line that a local LLM writes (`qwen3:4b-instruct` in Ollama, loopback only) or, when it is slow, fails or names something not in the facts, a template. Kokoro-82M (`tools/kokoro_tts.py`) or `say` voices it, and it is spoken on the linked devices in `speak_to` (default `watch`) that claim `say` (proto 0.37, Phase 1, `say.rs`, PROTOCOL.md §6n), as a caption and an ADPCM clip; with none linked it plays on the PC (`fallback = pc`, the default; `none` drops it). A line whose requests were answered first is dropped, and lines never overlap (`narrator.rs`). Check the setup with `cargo test -p agentlink-core narrator_setup -- --ignored --nocapture`.

## Review bodies

What a device may read before it answers a request (PROTOCOL §4 and §5, proto 0.30,
docs/design/REVIEW.md, issue 20261209-d672; `agentlink-core/src/review.rs`). For a Claude Code
`Edit`, `MultiEdit` or `Write` the daemon builds a line diff of the text the tool call carries (the
path, `@` for each hunk, then lines marked ` `, `-`, `+` and `~ n` for lines left out), for an
`ExitPlanMode` with a string `plan` the plan's cleaned text, and titles that card "Review plan".
The attention carries the kind (`rv`), the length (`rl`) and for a diff the line counts (`la`, `lr`);
a device fetches the body with `cmd review` in `detail` chunks marked `rv`. Copilot CLI's `edit` and
`create` calls that carry their text are reviewed the same way. Any request may carry the agent's
own `description` of the call as its `note` (120 bytes; a web fetch's `prompt`). Nothing is read
from disk; a body is at most 4096 bytes, cut at a line end with a last `~ n`. The note and the body
are content: `cmd review` is refused under privacy `meta`, and devices below 0.30 get none of it
(gate `REVIEW_MINOR`). End to end: `uv run --with cbor2 --with websockets python
daemon/tools/review_e2e.py "$PWD"`.

## Cloud sessions (trial)

Claude Code sessions that run somewhere else, beside the local ones (issue 20270101-d9bc;
`agentlink-core/src/cloud_sessions.rs`): cloud sessions (claude.ai/code) and sessions with Remote
Control on the user's other machines. Off unless the Claude Code mod is loaded
([integrations/claude-cloud](integrations/claude-cloud/README.md)). It passes on, once a minute, what
Claude Code's own session list shows: a title and a status word. So a session shows as working or
idle; going from working to anything but offline is a finish. Nothing can be typed into one,
answered or opened on the PC. The 8 newest resting sessions of each kind show, and every working
one; one that no list has named for 4 minutes goes. They never keep the PC awake. Titles are not
traced. End to end: `uv run --with cbor2 --with websockets python
daemon/tools/cloud_sessions_e2e.py "$PWD"`.

## Quick replies on the keyboard

Tiles of stock phrases on a device keyboard (PROTOCOL §6a, proto 0.28, issue 20261207-82c5;
`agentlink-core/src/tiles.rs`). When a keyboard opens the daemon sends the tiles for the session's
agent (`kb_replies`, gate `KEYS_REPLIES_MINOR`); a tap on one (`cmd kb_reply`) puts its text into the
keyboard's line after a space, and only the hold on Send sends it. `~/.agentlink/tiles.txt` is read
each time a keyboard opens: one tile per line, its glyph id (also the word under the glyph) and then
the text, at most 8 per list; `[claude]`, `[copilot]`, `[pi]`, `[shell]`, `[cloud]` or `[other]`
starts a list that replaces the global one for that agent; `#` starts a comment.

```text
# glyph   text
yes       yes
no        no
continue  continue
stop      stop
tests     run the tests
commit    commit
explain   explain
undo      undo that
[copilot]
yes
tests     run the tests and fix what fails
```

Without the file (or with no tile before the first header) the eight above are the list. A line
with an id that is not 1-12 characters of `a-z 0-9 _ -`, or a text over 64 bytes, is skipped. This is
not `replies.txt`, the watch's one-tap replies that type and press Enter at once (PROTOCOL §5 `type`).

## Firmware update

`agentlink ota <image.bin> [--device NAME|UID] [--unsigned]` sends an app image to a connected device over the air (PROTOCOL §6c; `agentlink-core/src/ota.rs`, issue 20261207-df9a), only on request and only to a device that claims the `ota` feature with proto 0.15 or later; `--device` picks one by uid prefix, Bluetooth name or board when several are connected. The daemon checks the image against the device's `FwPolicy` first, sends `fw_begin` and 2 KB `fw_chunk`s with at most 4 unanswered, resends from the device's `next` after a gap, opens the transfer again when a dropped link comes back within 20 s (the device resumes), gives up after 10 s without an answer (a repeated `go` counts as one), then waits for the restarted device to say hello and compares its `fw` with the image's version (`ok`, or `rolled back`): 90 s, then up to 7 min in all, so an image that never links is seen rolling back once its trial ends. Speed over BLE is the PC's: about 10 KB/s on a UART-attached controller left at its default 115200 baud (a whole 5 MB reader image takes over 10 minutes), more on USB adapters; a patch is usually a minute or two. Ctrl-C stops the transfer. Chunk data never reaches the trace (its length does); the audit log has `ota_start`, `ota_fallback` and `ota_end`.

To a device with proto 0.21 it sends a patch instead (`agentlink-delta`) when it has the image the device runs, found by the `fw` in its hello: every image sent is kept in `~/.agentlink/fw/<uid>/<sha256>.bin` (the newest 8 per device), and images a firmware build leaves in `~/.agentlink/fw/` are bases too. A patch that is not under three quarters of the image is not sent; a device that refuses the patch (`bad` with "Base mismatch", "Patch too big", "Bad patch", "Out of memory", "Too much data" or "Checksum mismatch") gets the whole image, once; one that refuses the rebuilt image itself (not an app, another board, its signature) would refuse it whole too, so the update ends there.

What is checked and sent is the device's `FwPolicy` (`agentlink_core::FwPolicy`): a module returns its own from `DeviceModule::firmware` (or `None`: not updated by core), and a device core serves gets the default, for a generic ESP32: an ESP-IDF app image (magic `0xE9`, app description) up to 16 MB, any project and chip, unsigned allowed, patches allowed. The fields are `max_image` (the update slot), `project` (the app description's project name), `chip` (the image header's chip id), `signed` (a Secure Boot V2 signature block, skipped by `--unsigned`), `delta` and `cache` (where sent images go). The StopWatch's: 6 MB, `agentlink`, signed. End to end: `uv run --with cbor2 --with websockets --with detools==0.53.1 python daemon/tools/ota_e2e.py` (a desk device core serves); the StopWatch's repository runs its own against its daemon.

## Power report

What drained a device's battery while it was off the charger (PROTOCOL §6f, docs/design/POWER.md, issue 20261208-894f). The daemon appends every `power` report from a device that claims `feature_power` to `~/.agentlink/power-reports.csv`; from proto 0.29 a report is a 5-minute span that the device (the e-ink reader) keeps in storage, sends live while linked and backfills at its next link. The daemon writes each span once per (device, boot, seq), answers it with a `result` so the device can drop it, and estimates the end of a span sent without a time from the spans of its boot (`t_est`). New columns go after the old ones, and a file from an older daemon is read as it is (its header is replaced on the first write). `agentlink status` shows each device's last report. The daemon never writes `~/.agentlink/power.csv`.

`agentlink power [--device UID|BOARD] [--hours H | --all] [--csv FILE] [--json]` reads the file. `--device` takes a uid prefix or any part of the board name (`xteink`); by default it takes the last stretch off the charger of the device that reported last:

```text
x4 0a0b0c0d0e0f1011 · last unplugged · 54 spans
time            %/h  mV/h  hi rad  lk pnl   lt@%  rd  ag drf tch  dp
12-08 07:10    12.0    36   6 100 100   7 100@40 100   ·  14  15   ·
  ↻ boot 317 pwr ✂ log cut
12-08 07:15~↩   0.0    12   3   ·   ·   2      · 100   ·   6   7   ·
Σ 4.5h · 19% · 174mV · 4.22%/h · 38.7mV/h (n 54)
              %/h   mV/h      h  vs     %/h   mV/h      h
hi ≥10%      5.00   45.0    1.0  vs    4.00   36.9    3.5
rad up       5.18   45.3    3.7  vs    0.00    9.6    0.8
fit ≈ mV/h 8.7 +47.4·hi +24.4·rad +12.0·lt pnl~hi (est. n 54, R² 0.78; cost at 100% of a span)
✂ 1 power lost · ⋯ 2 spans missing
```

One line per span: its end (`~` estimated, `↩` backfill, `⚡` plugged), %/h and mV/h, then the percent of the span at the high CPU clock, radio up, linked, panel powered, light on (`@` brightness), in a book, on the agent screens and in deep sleep, and the refreshes and touches (`·` none, `-` not reported). `↻` is a new boot, `✂` a power-on or brownout reset (the log was cut), `⋯` missing spans or time no span covers. The summary splits the unplugged spans by state and, from 12 spans that vary, fits each state's cost in mV/h by least squares (an estimate; folded `a~b` when two states move together, `≈0` when a cost came out negative). The StopWatch's own analysis still runs as `agentlink-power`. Tests: `cargo test -p agentlink power`, `-p agentlink-core power`, `-p agentlink-proto powerlog`.

## BLE

Core's BLE transport (`agentlink-core/src/ble.rs`, `ble/`, cargo feature `ble`, on by default; issue
20261205-8702) is the central of protocol/transport/ble.md. It scans for the agentlink service
(`a9e1f000-7c3b-4d52-9e18-b06a35c4d2f1`, `rx` …f001, `tx` …f002) and also lists an advertised name
starting `AgentLink-` (the StopWatch) or `CrossPoint-` (the Xteink readers); `Core::ble(BleConfig)` replaces
the UUIDs and prefixes for a device with its own. It connects on its own only to **known** devices, those it
has linked before (`~/.agentlink/known-ble-devices.txt`, `agentlink-core/src/ble/known.rs`: a device joins once
its link is admitted after its hello), and to the device an open `agentlink pair` window names; a device it
only sees is listed by `agentlink pair` and `agentlink status`, never connected to, since connecting makes an
unbonded device show a passkey nobody answers (issue 20261206-69d9). **Pair each device once with `agentlink
pair`**, also one bonded and trusted before this list existed (it keeps the bond by default: press Enter, no
passkey); until then the log says ``ble: no known devices; run `agentlink pair` once per device``. One link per
device, reconnected after 5 s when it drops (60 s for a device whose GATT has no agentlink service; 10
minutes, or until `agentlink pair`, for a known device that refuses the link for missing pairing). After the hello the link goes to the module that
claims the device's class (SPLIT.md §3.13: the StopWatch's module takes `watch` and `sim`); any other device,
such as an X4 reader (`desk`), is served by core with the base protocol, if it is trusted (below). Grep the
log for `ble: connecting to NAME [ADDR] (attempt N)`, `ble linked to …`, `device connected: NAME [ADDR] (ble,
served by core)` (or `served by stopwatch`), `ble link to … lost` and `device disconnected: …`.

USB first: a device core serves on both USB and BLE gets one link. Its BLE link waits silent (`device on
standby: …`) while the same uid is served on USB, and a served BLE link ends when the device says hello on
USB (`agentlink-core/src/arbiter.rs`). The StopWatch chooses for itself (its firmware answers one link, and
its firmware updates go over USB), so this applies to links no module claims.

## Trusted devices

Any device can advertise an agentlink name, so the daemon serves a Bluetooth device only when it is in
`~/.agentlink/trusted-devices.txt` (one device uid per line; PROTOCOL.md §8, `agentlink-core/src/trust.rs`).
The list's old name, `trusted-watches.txt`, is still read (both files count; new uids go into
`trusted-devices.txt`), so a watch paired before keeps working. A device on USB is added on its own; while the
list is empty, the first device over Bluetooth is added; the loopback WebSocket (the simulator) is always
served. Anything else gets no welcome, no snapshot and no commands, and `agentlink status` lists it with
`trusted: false`. `agentlink devices` lists both files, `agentlink devices trust UID` and `forget UID` edit
them (`forget` also drops the device from `known-ble-devices.txt`, so the daemon stops connecting to it); a
refused link looks at the list again every 2 s and is served once its uid is listed, otherwise a
change applies when the device next connects. `forget` also removes the Bluetooth bond on Linux (BlueZ
`RemoveDevice`, by the address `agentlink pair` noted in the file or the daemon links the device on) and says
where to remove it on macOS and Windows. A device should only talk over an encrypted link paired with the
passkey on its screen. The StopWatch's module applies the same list to the links it claims. End to end:
`daemon/tools/trust_e2e.py` in the StopWatch's repository.

## Pairing

`agentlink pair [--name NAME] [--address ADDR]` (PROTOCOL.md §8, `agentlink/src/pair.rs`), for any device
core's BLE transport links. It asks the daemon which devices its BLE transport sees (`{"ctl":"ble_seen"}`,
`agentlink-core/src/ble/seen.rs`), so the CLI never scans beside it, and picks the only one or the named one. Linux: it registers a BlueZ `Agent1`
(KeyboardOnly) over the system D-Bus for the pairing (the `dbus` crate btleplug already links), offers to turn
Bluetooth on or to remove an old bond (`[y/N]`: Enter keeps it), calls `Device1.Pair()`, reads the six digits from the terminal
(`Enter the 6 digits shown on the device:`, three tries at wrong digits), and sets `Trusted`. An empty
or invalid entry is not a try at the digits: it is asked again, and after three of them the CLI ends with
`No digits entered; cancelled` and starts no new `Pair()` (GitHub #29). Meanwhile it holds a
bonding window (`{"ctl":"ble_pair","bonding":true}`): the daemon starts no connection to the device and drops no link
to it, so an auto-connect cannot bring the link up before the CLI's agent answers the device's Security Request,
or cut it (issue 20261206-0b3d). macOS and
Windows show their own passkey prompt when the daemon's link asks for encryption. Either way it then sends
`{"ctl":"ble_pair"}` and keeps that connection open: while it is open, and for 3 minutes at most, the daemon connects to that device even though it is not known yet, it
skips the reconnect cooldown, gets a 90 s connect timeout (an auto-connect already under way when the window
opens gets it too, and is never disconnected while the window is open: issue 20261206-5325),
and a link that has not said hello yet is dropped and remade, so the device sends a fresh Security Request.
The window ends when `agentlink pair` does, also when it is stopped with Ctrl-C or killed (the daemon sees the
connection close), and a link to that device that has still not said hello is then dropped, so the device is
not left showing a passkey nobody types (issue 20261206-13a4). The device is then not auto-connected for 10 s,
so `agentlink pair` run again at once finds it free. BlueZ may still be closing that try, and fail the new
`Pair()` at once as cancelled or busy: when it does so within 2 s and before the passkey prompt, the CLI says
`BlueZ was still closing the last try; trying again`, waits for the device's link to drop (2 s at least, 5 s at
most) and calls `Pair()` once more (issue 20261206-82ab); a cancel after the prompt is never retried. Linux needs a terminal to type the digits in:
with stdin not one, a new bond stops before pairing with `agentlink pair needs a terminal to type the
device's 6-digit passkey: run it in one`, while a device already bonded is still linked.
Last it polls `agentlink status` until the device is welcomed, adding its uid to `trusted-devices.txt` (with
the name and address as the comment) if the daemon refused it; the welcome makes it a known device. Against a
device already bonded it keeps the bond (Enter or `n` on Linux, `y` removes it; macOS and Windows ask nothing), so it links
and records the device without a passkey. On failure it says why in plain words (no
adapter, Bluetooth off, BlueZ not running, digits wrong, timed out) and prints the manual steps.
`--json` prints `{ok, name, addr, uid, welcomed}`.

A device that is not paired with this PC links over Bluetooth but never says hello, so the daemon flags it
(`agentlink-core/src/ble/pairing.rs`, issue 20261127-f77e) when the link sends no hello within 8 s, when a GATT
step fails with insufficient authentication or encryption, or when the device drops the link before its hello.
It logs that once per device and `agentlink status` shows it until a hello clears it (90 s after its last link,
10 minutes for an auth refusal). A known device whose bond is gone on both sides may not refuse with an auth
error: its link comes up and stalls, or drops, without a hello. After 3 such tries in a row it is held off for
10 minutes too (each further miss holds it again), until a hello or `agentlink pair`; it stays on the known list.
A try counts when the adapter saw the device's link come up during it, even if it is down again when the connect
times out (on BlueZ the connect waits for the services, which never come once the device hangs up); a device out
of range never comes up, so it is never held off. A device in range that the daemon has never linked shows the same way (`why`:
`unknown`), since it is not connected to until `agentlink pair`:

```text
devices: 0
  device AgentLink-1234 (BLE) not paired: run agentlink pair
  device AgentLink-5678 (BLE) not trusted: run agentlink devices trust 0102030405060708
```

`devices:` counts only the watches served. `--json` has the flags under `unpaired` (`transport`, `peer`,
`name`, `addr`, `why`: `no_hello` / `auth` / `dropped` / `unknown`, `for_s`, `linked`, `hint`) and untrusted watches
in `devices` with `trusted: false`. While `agentlink pair` waits on a watch (its `ble_pair` window), the
watch's entry has `pairing: true` and reads `pairing (agentlink pair is waiting for the passkey)` instead;
`ble_seen` lists them under `devices` (and `watches`, for an older `agentlink-pair`) with each one's `unpaired` reason, which `agentlink pair` prints before it pairs. There is
no desktop notification. `AGENTLINK_TRUST_WS_AS_BLE` (test
only) watches WebSocket links the same way.

## Files written

- `~/.agentlink/known-ble-devices.txt`: the BLE devices the daemon connects to on its own, `uid<TAB>address<TAB>peripheral id # name, date` (`agentlink-core/src/ble/known.rs`).
- `~/.agentlink/trace/YYYY-MM-DD.jsonl`: `{ts_us, ts, src, dir, kind, sid?, rid?, msg, bytes?}` for every hook event, registry transition and protocol message (decoded JSON plus raw hex).
- `~/.agentlink/audit.jsonl`: append-only record of focus actions and approval decisions.
- `~/.agentlink/power-reports.csv`: one row per power report or span (columns in docs/design/POWER.md).
- `~/.agentlink/trusted-devices.txt`: the devices served over Bluetooth (Trusted devices above); an older
  `trusted-watches.txt` is still read.
- `~/.agentlink/notify`: which finishes buzz on the watch, written by `agentlink notify` (Notify above).

## Status

Hook IPC is a Unix socket, or a named pipe on Windows. Remote hooks use `remote.sock` or a per-window `remote-<id>.sock` and must authenticate with `remote.token` first (docs/design/REMOTE.md). `cmd approve|deny|reply` for a `rid` the broker no longer holds is acked as `stale`, so a race against the terminal is safe; a device-side approve needs `hold_ms >= 1000`. Focus drivers and their verification status: DESIGN §10.

`cmd ack` sets `seen` (an `error` session then rests as `idle`), `snooze` sets `snz` to now + the arg in minutes (default 30, max 1440, 0 clears) and `notify_done` arms `ntf` (arg 0 disarms); each broadcasts a delta, an unknown `sid` is `stale`. Entering `done`/`error` sets `seen=false` and disarms `ntf`. Step summary: `pretooluse` sets `sum` (`<tool> · <command's first line | file's last two path components | url | pattern>`, ≤ 80 chars) and bumps `n`; `posttooluse*` sets `ok`; a new prompt resets `n`. Devices below proto 0.3 never get `snz`/`ntf`/`n`/`ok`; devices whose privacy is `meta` never get `sum`, and `sum` is redacted in the trace and never in the audit log.

Delta coalescing: each link holds a session's `session_upd` for up to 100 ms and merges what follows (last value wins per key), so a fast tool's start and result reach the device as one delta. It never merges two state changes, a new step `n` into anything about a step, or a step's text into its result, so every transition and every step of the device's timeline still arrives, in order. Any other message (attention, clear, gone, result, pong, snapshot) first flushes the held deltas, so its order relative to them is unchanged. A delta left with no keys the device takes (e.g. only `n`/`ok` for proto < 0.3) is not sent.

Done summary (docs/design/DONE-SUMMARY.md, proto 0.14): the daemon tallies each Claude Code turn's edited files, lines, last test verdict and length from the hook payloads and sends them with the delta that enters done / error. End to end: `uv run --with cbor2 --with websockets python daemon/tools/summary_e2e.py "$PWD/.."`.

The printed Claude Code hooks (`agentlink hooks print`) include `PostToolUseFailure` and `StopFailure`, which the done summary needs (failed test runs, errored turns), and `SubagentStop`, which merges a sub-agent's lane of the agent graph; re-merge the block into `~/.claude/settings.json` after upgrading.

Agent graph (docs/design/GRAPH.md, proto 0.22, PROTOCOL §6h): per session the daemon keeps the turn's tool calls (at most the newest 64) as nodes on lanes, lane 0 for the agent and 1-7 for its sub-agents, and answers `cmd graph` with a `graph` message. `agentlink graph SID` prints it newest first, one column per lane, a letter per kind (R read, E edit, $ shell, S search, W web, A agent, ? ask, P plan, G git, T test, M mcp, . other; `*` running, `!` failed); `--json` prints the `graph` body.
