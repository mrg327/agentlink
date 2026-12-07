---
status: implemented
owner: architecture
issue: 20261204-70c6
last_reviewed: 2026-12-04
summary: Core agentlink and per-device modules, split in stages that keep every check green
---

# Splitting core agentlink from the devices

Code before the split: `daemon/` (core and StopWatch mixed), `firmware/`, `simulator/`, `bench/`,
`protocol/`, `atlas/`, `design/`. After stage 3 (§3.11) everything of the StopWatch's is under
`devices/stopwatch/`; after stage 4 (§3.12) it is a repository of its own,
[m5-stopwatch-agentlink](https://github.com/mrg327/m5-stopwatch-agentlink), and core has no device. Issue `20261204-70c6`. The owner accepted
the decisions in §2 on 2026-12-04; stages 0-3 are tracked as `20261204-f887` and `20261204-737a`
(stage 0 and 1), `20261204-ff51` (stage 2) and `20261204-c847` (stage 3), stages 4 and 5 as
`20261204-31d4`. Status: done.

## 1. Problem

The repository holds one product made of two things: **core agentlink**, the daemon and everything
that takes in agent sessions (hooks, sources, the registry, the broker, answer windows, standing rules,
jobs, presence, focus, remote sessions); and **a device**, today the M5 StopWatch (firmware, simulator,
bench, board, and the daemon's transport, pairing, OTA and power code). The owner wants each device to
become a module that core consumes, so a second device can be added without touching the StopWatch,
and core can move without a firmware build.

The two are not separated today, even inside the daemon:

- `daemon/crates/agentlinkd/src/device.rs` (about 1.8 k lines of code, 2.8 k of tests) is both the
  generic protocol host (handshake, session deltas, command dispatch) and the StopWatch's features
  (trust and pairing at admission, OTA, bench, power, voice, keyboard, pointer, the watch's glyph
  filter). Its `Shared` struct mixes core state (registry, broker, focus, jobs) with device state
  (pairing, OTA, bench, power, pointer, speech).
- Core modules reach into device ones: `hook_source.rs` holds `Ota` and `Bench` and routes the `ota`,
  `bench`, `ble_seen` and `ble_pair` control requests; `main.rs` builds the status JSON from pairing,
  power and device state; `queue.rs` uses `device::Shared`; `broker.rs` uses `watchtext::fit`.
- The daemon compiles firmware sources into its tests (`watchtext.rs` `include_str!` of `model.h`,
  `model.c`, `link_rx.c`), and its tests and 11 end-to-end tools read `protocol/vectors`.
- Shared tools read both sides: `atlas/tools/extract.py` (firmware sources, the CDDL, the daemon's USB
  and BLE code), `design/mote/gen.py` (writes into firmware, atlas and the CLI), `scripts/check
  protocol` (regenerates the firmware's C codec), `structure.py` (rules over every directory).
- The protocol has one linear minor version (0.25) for everything. A second device that wants session
  deltas would have to claim a minor that also implies OTA (`fw_*`) and the power report, which are
  gated on the minor alone.

So a submodule split today would break `cargo test`, `scripts/check protocol`, the Atlas and the
structure check at once.

Goals:

- Core builds, tests and runs with no device present, and a device module plugs in through one trait
  and one protocol contract.
- The StopWatch keeps working at every step: every `scripts/check` area and every `daemon/tools/*_e2e.py`
  passes after each stage, and the watch needs no reflash until the protocol stage (§3.3).
- A second device can declare what it supports and get only that, without claiming StopWatch features.
- The boundary is checked by a script, so it cannot erode.
- Anyone can build a device for agentlink without forking core (owner, 2026-12-04): the protocol is a
  documented public contract, core's daemon is a library with a small documented device API, and
  there is a template and a conformance check to start from (§3.8).

Not goals:

- A second first-party device. This plan makes room for any number, ours or other people's.
- Dynamic plugins (loading a device as a shared library at run time): Rust has no stable ABI and the
  repository's Rust rules assume static linking.
- Rewriting the firmware. The firmware core (`firmware/components/core`) is already portable across
  boards; it moves as a whole.

## 2. Decisions

Accepted by the owner on 2026-12-04, each over its runner-up.

- D1 **Stage it: boundary inside this repository first, repository split later.** Recommended over an
  immediate submodule split, because the cross-reads above would break every check at once, and
  because agents on several machines coordinate by `git pull --rebase` and a pushed `issue: claim`;
  submodules add a second commit per change (the pin bump) and a `submodule update` that is easy to
  forget. The in-repo boundary (§3.4) makes a later `git filter-repo` mechanical.
- D2 **Protocol: a core base plus capability-gated extensions, all owned by core.** Recommended over
  "fully core, one linear minor" (a new device would inherit every StopWatch feature) and over "a
  protocol per device" (the daemon's broker, registry and gates speak one session/attention/command
  language; a second device would copy about 90 % of the schema). The daemon is the one decoder for
  every device, so the extension schemas live in core.
- D3 **Device daemon code links in statically.** Core's daemon is a library crate, `agentlink-core`,
  whose public API is the `DeviceModule` trait, the handles a module needs and
  `agentlink_core::run(modules)`. A device repository depends on it and builds its own daemon with a
  few-line `main`; the StopWatch repository does exactly that. Core's own `agentlinkd` binary runs with
  no module (WebSocket only, §3.8). Recommended over a separate device process talking to core over
  IPC: one tokio runtime, no new wire, and the device code is small (§3.2). (Revised 2026-12-04: the
  first draft had the StopWatch as a cargo feature of core's binary, which does not work once the
  StopWatch lives in its own repository.)
- D4 **Keyboard, voice and pointer stay in core as optional "host input" capabilities** (behind cargo
  features), because the action runs on the host (typing, speech to text, moving the pointer) and any
  device with a touchscreen, keys or a microphone can use them. The StopWatch module only declares that
  it has them. Runner-up: move them into the StopWatch module.
- D5 **The Atlas moves with the StopWatch** (`index.html`, `atlas/`): it is the watch's manual, built
  from its firmware and sources, so keeping it in core would make core read a device. Each device can
  ship its own. (Revised by the owner on 2026-12-04; the draft kept it in core.)
- D6 **Each repository keeps its own `issues/`** with the same `scripts/issue` format, so IDs never
  collide (they are dated and random) and an issue can name one in the other repository as
  `m5-stopwatch-agentlink#<ID>`. (Revised 2026-12-04 from one tracker in core, once the split was
  approved.)
- D7 **Split the repositories now (§3.5), after the in-repo boundary (§3.4) passes:** core becomes
  `agentlink` (the current repository, renamed, so history, issues and clones carry over) and the
  StopWatch becomes `m5-stopwatch-agentlink`. **The device depends on core, never the reverse**: core
  builds, tests and documents itself with no device present. (Revised 2026-12-04: the owner asked for
  the split and for third-party devices, which also reverses the draft's "core leads".)

- D8 **Every stylistic choice is per device** (owner, 2026-12-04): the Mote (`design/mote`, its look
  profile and generator), the design board (`design/board`, `tools/board`), design tokens, glyphs,
  sounds and haptics belong to the device. Core carries no look of its own; a CLI command that draws
  the Mote is the device's.

## 3. Design

### 3.1 Where things go

| Area | Core | StopWatch module |
|---|---|---|
| Daemon crates | `agentlink-hook`, `agentlink-proto`, the CLI's core commands, `agentlinkd` (registry, broker, sources, hooks, IPC, standing rules, answer window, presence, prompt, typing, queue, jobs, turn, ask, last message, usage, graph, focus, scroll, keep-awake, remote, trace, paths, notify, deltas, transport, ws, the protocol host) | `agentlink-stopwatch` crate: `usb` (+frame), `ble` (+frag, seen), `pairing`, `trust`, `ota`, `fwcache`, `power`, `bench`, the watch glyph filter (`watchtext::for_watch`); `agentlink-delta` |
| Host input (D4) | `keys`, `voice`, `pointer`, `agentlink-keys` (the StopWatch's key layout moves to the device) | declares the capabilities |
| CLI | `status`, `hooks`, `trace`, `graph`, `remote`, `ssh`, `shell-init`, `decode`, `notify` | `pair`, `devices`, `ota`, `bench`, `power`, `device`, registered by the module |
| Protocol | `protocol/` base and extensions, vectors, transport bindings (USB COBS and CRC, BLE fragmentation, WebSocket) as separate docs | its codec generation, its board constants (BLE UUIDs, USB VID/PID, MTU quirks), the OTA fixtures |
| Firmware, simulator, bench, board | | `devices/stopwatch/{firmware,simulator,bench,board}` |
| Atlas, `design/`, docs, issues, `scripts/check` | docs about every device, issues (until stage 4, D6), `scripts/check` | the Atlas (D5), `design/` and the design board (D8), its design docs, research and vendor pages (§3.4, §3.11) |

About 9 to 11 k lines of the daemon's Rust (a quarter of it) move to the module; core keeps about 25 k.

### 3.2 The daemon seam

`transport.rs` (`Transport`, `Link`: whole frames in and out) already makes USB, BLE and WebSocket
pluggable, but it sits below the device logic: `accept_loop` hard-wires `device::run_link`, and
admission and every device feature live inside it. The split needs a second seam above the protocol.

**Core** keeps a *protocol host* carved out of `device.rs`: the handshake (hello, welcome, snapshot,
pending attentions), `for_peer` (privacy and version filtering), the feature gates, `serve` (registry
updates to deltas), `resync`, and the closed command set (focus, approve, deny, reply, answer, ack,
snooze, unqueue, type, cancel, rerun, detail, scroll). It owns a `CoreCtx` (registry, broker, focus,
scroll, terminal, jobs, queue, replies, trace, paths) that replaces `device::Shared`.

**A device module** implements one trait, registered from `main` at start-up:

```rust
pub trait DeviceModule: Send + Sync {
    fn transports(&self) -> Vec<Box<dyn Transport>>;          // USB, BLE, …
    fn admit(&self, link: &LinkInfo, hello: &Hello) -> Admit; // trust, pairing, hello timeout
    fn welcome_caps(&self, hello: &Hello) -> Caps;            // voice, keys, pointer
    fn on_link(&self, link: LinkHandle);                      // a sender, a hold flag (OTA, bench)
    fn on_message(&self, link: LinkId, msg: &Message) -> Handled; // fw_ack, power, dbg_*, …
    fn outbound(&self, link: LinkId, msg: &mut Message);      // the glyph filter
    fn ctl(&self, req: &CtlRequest) -> Option<CtlReply>;      // ota, bench, ble_seen, ble_pair
    fn status(&self) -> serde_json::Value;                    // devices, pairing, power
    fn register_cli(&self, cli: clap::Command) -> clap::Command;
}
```

Core gives a module a read-only registry handle (snapshot and `subscribe()`), the command sink
(`CoreCmds::dispatch`), host services (focus, terminal, pointer, paths, trace), and one privileged
hook for the bench (inject scripted sessions, hold a link).

The hard parts, in order: carving `device.rs` (most of its tests move with the host), replacing
`Shared` with `CoreCtx` plus module state, removing the device routes from `hook_source.rs` and the
device fields from the status JSON in `main.rs`, then the small tangles (`ota.rs` reads
`device::FW_MINOR`, `queue.rs` uses `Shared`, `broker.rs` truncates with the watch's `fit` and needs a
wire-level length cap from `agentlink-proto` instead).

### 3.3 The protocol contract

The protocol stays one schema owned by core (D2), with room for devices to differ:

- **Number ranges** (extending PROTO-12 and PROTO-13): message types 1-31 base, 32-63 optional
  extensions (voice, keys, pointer, fw, power), 64-95 debug; matching ranges for `cmd` ops and `caps`
  keys. Today's types keep their numbers; the ranges apply to new ones.
- **Capabilities gate every optional group**: `hello.caps.feats` becomes an open list of unsigned
  integers (so adding a flag no longer needs a regenerated decoder on older devices), with new flags
  `feature_ota`, `feature_power`, `feature_pointer`, `feature_graph`, `feature_usage` (as built they
  travel in `caps.feats_more`, §3.9). The daemon sends
  a group only when `minor >= X && feats.contains(F)`, for every group, not only voice, keys, debug and
  scroll as today. An optional `caps.ext: {namespace: minor}` lets an extension version on its own.
- **Files**: `protocol/agentlink.cddl` (base), `protocol/ext/*.cddl` (extensions), `protocol/transport/`
  (USB, BLE, WebSocket framings), `protocol/vectors/base/` (every codec passes them) and
  `protocol/vectors/ext/<ns>/` (codecs that claim the extension). Board constants (UUIDs, VID/PID,
  MTU quirks) move to the device's docs; the OTA fixtures move with OTA.
- **Consumption**: the daemon uses `agentlink-proto` (core). A device generates its own codec from the
  core CDDL and the extensions it claims, commits the result (as the firmware does today, checked with
  `--check`), and runs the base vectors plus its extensions' vectors.
- **Generator first**: the planned name generator (PROTO-27) should land before this stage, so the
  Rust, C, JavaScript and Python enum names come from the CDDL and the hand copies disappear.

This is a protocol minor bump with sender-side gating (PROTO-19, PROTO-20): an old watch keeps working
because the daemon infers its capabilities from its minor, and the next firmware sends the new flags.

### 3.4 The in-repository boundary

Move the StopWatch into `devices/stopwatch/` inside this repository:

```text
core:    daemon/  protocol/  examples/  docs/  issues/  scripts/  tools/{lint,linux}/
device:  devices/stopwatch/{firmware, simulator, bench, index.html, atlas, design, tools/board,
         scripts, protocol/fixtures/ota, daemon (agentlink-stopwatch, agentlink-delta,
         agentlinkd-stopwatch, agentlink-stopwatch-cli; tools/), docs (FIRMWARE, MOTION, BOARD,
         BENCH, GLYPHS, UI-*, UX-PROFILE, EXPERIMENTS, research, vendor pages)}
```

Shared docs stay in `docs/design/` (DESIGN, PROTOCOL, POWER, MULTI-LINK and the agent features:
ANSWER-WINDOW, GAUGES, JOBS, LAST-MESSAGE, PRESENCE, REMOTE, STANDING-RULES, PI). Docs that specify both
daemon logic and a watch screen keep the daemon half in core and link to the device half.

A new structure rule makes the boundary measurable: **core never reads `devices/`**, except through
the protocol, the declared generated outputs (the Atlas's `watch.wasm` and facts, `mote_look.h`), and a
device root that tools take as a setting (`extract.py`, `gen.py`, `regen.sh`). The rule runs in
`scripts/check structure` with a baseline that must reach zero before §3.5.

The move is mostly mechanical but wide: about 1,800 path references (most in lint baselines, which a
script re-keys), the six CI workflow path filters, `scripts/check`'s path-to-area map, `README.md`'s
repository map, `structure.md`, `CODEOWNERS`, `.gitattributes`, and the commit areas in `changes.md`.
History follows with `git log --follow`.

### 3.5 The repository split (D7)

`git filter-repo --path devices/stopwatch/ --path-rename devices/stopwatch/:` makes
`m5-stopwatch-agentlink` with the StopWatch's history; `devices/stopwatch/` then leaves core. The
device repository pins core in two ways: its daemon crate depends on `agentlink-core` and
`agentlink-proto` by git tag (later by crates.io version), and its codec generation and conformance
run read a pinned core checkout (a submodule at `core/`, used only by tools, never by the firmware
build). Core's CI runs with no device; the device's CI runs its firmware, simulator, bench and the
conformance suite against the pinned core. A core change that breaks the device is caught when the
device bumps its pin, as for any third-party device.

What core loses: its end-to-end tests that drive a simulated watch keep running against core's own
reference device (§3.8) instead of the StopWatch simulator; the Atlas reads the StopWatch's published
WASM build and facts from a configured path.

### 3.6 Stages

Each stage is one or more commits that leave every check green; the watch needs a reflash only at
stage 2.

| Stage | Work | Size | Device test |
|---|---|---|---|
| 0. Untangle | Replace `watchtext.rs`'s `include_str!` of firmware files with limits the firmware exports (a vectors-style fixture); `broker.rs` uses an `agentlink-proto` length cap; `ota.rs` stops reading `device::FW_MINOR`; `queue.rs` stops using `Shared`; `extract.py`, `gen.py` and `regen.sh` take a device root setting; the protocol check calls the device's regen through it | 1-2 days | none |
| 1. Daemon seam | `CoreCtx` replaces `Shared`; `device.rs` becomes the protocol host plus the `DeviceModule` hooks; the `agentlink-stopwatch` crate holds usb, ble, pairing, trust, ota, fwcache, power, bench and the glyph filter; device control routes, status fields and CLI subcommands register through the module | 4-6 days | the existing end-to-end tools pass unchanged; one session on the watch (pair, approve, OTA, bench) |
| 2. Protocol contract | PROTO-27 generator; number ranges; open `feats` and the new flags; capability gating for every group; `protocol/ext/` and split vectors; minor bump | 3-4 days | reflash: an old firmware still served, the new one declares its flags |
| 3. In-repo boundary | Move to `devices/stopwatch/`; the "core never reads devices/" rule at zero; CI filters, check areas, docs, commit areas, issue areas | 2 days | none (paths only) |
| 4. Repository split | `filter-repo`; the device depends on core by tag and pins a core checkout for tools; CI on both sides; core renamed `agentlink` | 1 day plus CI | one session on the watch built from the new repository |
| 5. Third-party kit | Reference device, device template, conformance runner, "Build a device" guide (§3.8) | 2-3 days | none |

### 3.7 Safety and limits

- No stage may change what the watch shows or what the daemon accepts: approvals stay hold-gated and
  bound to their request, trust and pairing keep refusing unknown watches. Stage 1's seam must route
  `admit` before any session data reaches a link.
- Sender-side gating (PROTO-20) protects old firmware: a watch that declares no capability for a group
  never receives it, because its decoder drops a message with an unknown key.
- The protocol host stays the only place that speaks to links: a module adds messages through
  `on_link` and `outbound`, never by writing to a link directly, so privacy filtering (`for_peer`) and
  tracing apply to everything.

### 3.8 Building a device (third parties)

Two ways in, from least to most work:

1. **Wire only.** A device, or a small host-side bridge for it, speaks the base protocol over core's
   WebSocket transport (today loopback only, PROTOCOL §8.4). No Rust and no fork: core's stock
   `agentlinkd` serves it. It gets sessions, attentions and commands; it claims extensions through
   `feats`.
2. **Native module.** A Rust crate implements `DeviceModule` (its own transports, admission and
   pairing, extra messages, control routes, status) and a small `main` calls
   `agentlink_core::run(vec![Box::new(MyDevice::new())])`.

Core ships what a device author needs, all in core:

- `protocol/README.md` as the entry point: what the base requires, how to claim an extension, number
  ranges, `feats` and `caps.ext`, the vectors to pass, and the transport bindings in
  `protocol/transport/` (device-chosen constants such as VID/PID and UUIDs marked as such).
- The PROTO-27 generator, run from any repository with the CDDL paths and an output directory.
- A reference device (`examples/device-ws/`, Python, about 200 lines) that connects over WebSocket,
  shows sessions and answers an attention; core's end-to-end tests use it.
- A device template (`examples/device-template/`: a `DeviceModule` crate with a fake transport, its
  `main`, a CI file) to copy.
- A conformance runner (`agentlink conformance` or `protocol/conformance/`) that drives a device
  through the handshake, a snapshot, an attention, a reply and the gates for the flags it declares, and
  reports what passed.
- `docs/guide/build-a-device.md` walking through both paths. The StopWatch repository is the worked
  example of path 2.

The device API (`agentlink-core`'s public items) is versioned with the crate: breaking it is a major
bump, and the protocol keeps its own minor (PROTO-20) so devices built against an older core keep
working.

### 3.9 As built: stage 0 tooling and stage 2's contract (issues 20261204-737a, 20261204-ff51)

Done, and where it differs from the plan above:

- **Device root.** `scripts/device-root` holds the setting (`.` today), `AGENTLINK_DEVICE_ROOT`
  overrides it. `extract.py`, `gen.py`, `gen_names.py` and `scripts/check` (protocol, sim, firmware
  steps) read it; stage 3 changes that one line. `regen.sh` lives in the device and needs the *core*
  root instead: `AGENTLINK_CORE_ROOT`, default the git top level.
- **PROTO-27 generator** (`protocol/tools/gen_names.py`): writes Rust `enums.rs` and `messages.rs`,
  JS `names.generated.js`, the C `agentlink_names.h` (`AL_*`, under the device root) and the Python
  `MT` region of `gen_vectors.py`. The owner's later requirement (devices outside this repository)
  added an outside mode: `--cddl` (base, then claimed extensions), `--out-dir`, `--lang c py js
  rust`. The core's short C enums (`SESS_*`, PROTO-8) are not yet replaced by the header.
- **Extensions** are `voice`, `keys`, `usage`, `fw`, `power`, `graph`, `pointer` and `debug`. Hook
  points stay in the base so it validates alone: the `welcome` bools, the existing ops (dictate,
  `kb_*`, pointer, graph) and `cmd` key 9 as the socket `$pointer_arg`, which `ext/pointer.cddl`
  fills. zcbor 0.9.1 handles `envelope /=` and sockets in both its validator and its generator, and the
  generated C names did not change.
- **Vectors** that use a base message to exercise an extension's hook (`welcome_voice`, `cmd_kb_*`,
  `cmd_pointer_*`, …) live with that extension (`VECTOR_NS` in `gen_vectors.py`).
- **Minor bump and per-group gates** (done after stage 1 landed): proto 0.26 (`CAPS_MINOR` in
  `agentlink_core`). From 0.26 each optional group needs its `<FEATURE>_MINOR` and its flag: voice
  (welcome, audio), keys (as before), usage, graph, the trackpad (welcome and `cmd pointer`), `cmd
  scroll`, and in the StopWatch's module firmware updates (`Ota`), power reports (`Power`) and the
  bench (`Debug`, as before). A device below 0.26 is gated by its minor alone, exactly as before.
  The base-only reference device gets no extension traffic. Old-peer vectors per gate (PROTO-20,
  planned: phase 2) and `protocol/CHANGELOG.md` (PROTO-24, planned) are not done.
- **Not done here**: board constants and the OTA fixtures stay where they are; the transport pages
  in `protocol/transport/` mark the StopWatch's constants as its own instead. They move in stage 3.
- **Compatibility note.** A daemon before this change decodes `caps.feats` (key 8) as a closed enum
  of 0-8 and refuses a `hello` with any other value in it, but skips map keys it does not know. One
  watch links to several machines, which can run different daemon versions, so a watch updated by one
  machine must still link to the others. So `feats` keeps flags 0-8 forever, and flags 9 and up
  (`feature_ota` … `feature_usage`, and every later one) travel in the new optional open list
  `caps.feats_more` (key 10); `caps.ext` (key 9) is new too and is skipped the same way. A new
  daemon takes the two keys as one set (PROTO-13b). Proved by `agentlink-proto`
  `tests/old_daemon.rs`, which decodes the new `hello` vector with a copy of the 0.24 `Caps`, and by
  the validator (`feats` is `[0*12 0..8]`). Old firmware with the new daemon works unchanged. The
  device never decodes a `hello`, so the firmware's zcbor decoder is not involved in this direction.

### 3.10 As built: stages 0 and 1 in the daemon (issue 20261204-f887)

What the daemon side of stages 0 and 1 built differently from §3.2 and §3.6:

- **Core is a library.** The daemon's logic is the crate `agentlink-core`, so a device of someone
  else's can be built against it without a fork. `agentlinkd` is a thin `main` that runs
  `agentlink_core::Core` with the StopWatch's module when its feature `stopwatch` is on (the default),
  and with no module otherwise. `agentlink-stopwatch` uses only core's public API, so it can move out
  of the repository unchanged. The public API is `Core` (`new`, `untraced`, `host`, `add`, `serve`,
  `status`, `run`), `DeviceModule`, `Host`, `Transport` and `Link`, the hook types (`LinkInfo`,
  `Device`, `PreHello`, `Admit`, `ToLink`, `LinkTx`, `Ctl`, `Stream`) and `text` (PROTOCOL.md §2a).
  Everything else stays private to core.
- **The entry point** is `Core`, not the `agentlink_core::run(vec![…])` of §3.8: a native
  module's `main` is `let core = Core::new(); core.add(Arc::new(MyDevice::new(core.host())));
  core.run().await`, so a module gets its `Host` before it is registered.
- **The trait.** Every hook has a default that does nothing, so a module implements only what it
  needs:

  ```rust
  pub trait DeviceModule: Send + Sync {
      fn name(&self) -> &'static str;
      fn transports(&self) -> Vec<Box<dyn Transport>>;           // USB, BLE
      fn hello_timeout(&self, link: &LinkInfo) -> Option<Duration>; // the pairing watch
      fn pre_hello(&self, link: &LinkInfo, ev: PreHello);        // late, arrived, never came
      fn admit(&self, link: &LinkInfo, hello: &Hello) -> Admit;  // trust
      fn readmit(&self, link: &LinkInfo, hello: &Hello) -> bool; // asked while refused
      fn on_hello(&self, dev: &Device<'_>);                      // OTA and bench learn the device
      fn on_link(&self, id: u64, tx: LinkTx);                    // ToLink::Send, ToLink::Hold
      fn on_message(&self, dev: &Device<'_>, msg: Message) -> Option<Message>; // None: taken
      fn link_down(&self, id: u64);
      fn outbound(&self, msg: &mut Message);                     // the glyph filter
      fn ctl(&self, name: &str, req: &Value) -> Option<Ctl>;     // ota, bench, ble_seen, ble_pair
      fn status(&self) -> Map<String, Value>;                    // unpaired, power
  }
  ```

  Pairing needs the time before the hello, so it has `hello_timeout` and `pre_hello` in place of
  living inside `admit`. A refused device's link stays open; the host asks `readmit` of each module
  that refused it, every 2 s. `welcome_caps` is not there: voice, keys and pointer stay core's host
  input (D4) and are not yet behind cargo features. `register_cli` is not there: the CLI's `pair`,
  `devices`, `ota`, `power`, `bench` and `device` sit behind the CLI crate's own `stopwatch` feature.
  A module gets a `Host` (home, audit, trace note, requests waiting), not a registry handle or
  `CoreCmds`: the bench needs only `ToLink::Hold` and the count of requests waiting.
- **Status.** `agentlink status` keeps its keys in the same order; the modules' keys (`unpaired`,
  `power`) come after `devices`, from `status()`.
- **`broker.rs`** still cuts text with the glyph-aware `fit` (now `agentlink_core::text::fit`, which
  cuts through `agentlink_proto::limits::cut`). A plain wire-level cut there would cut before the glyph
  fit and change what the watch shows for long text outside Latin-1.
- **The watch's buffer sizes** are a fixture, `daemon/crates/agentlink-stopwatch/tests/watch_buffers.json`,
  kept honest against the firmware by `scripts/check.d/watch_buffers.py` (`scripts/check structure`).
- **Feature gates for modules**: `Device::claims(Feature)` and `CAPS_MINOR` are public, so a module
  gates its own groups the way core does (§3.9).

### 3.11 As built: stage 3, the StopWatch under `devices/stopwatch/` (issue 20261204-c847)

`devices/stopwatch/` is laid out as the root of `m5-stopwatch-agentlink`: `firmware/`, `simulator/`,
`bench/`, `index.html` and `atlas/` (D5), `design/` and `tools/board/` (D8), `scripts/` (`atlas`,
`fetch_docs.py`, `watch_buffers.py`), `protocol/fixtures/ota/`, `daemon/crates/` and `daemon/tools/`,
and `docs/` (its design docs with their own generated index, research, guides and the vendor
pages), with its own `README.md`, `AGENTS.md` and `CLAUDE.md`. The first commit only moves (`git
mv`, so `git log --follow` works); the fixes follow in separate commits. What differs from §3.1 to
§3.6:

- **More moved than §3.1 listed.** `agentlink-delta` (only the watch's OTA uses it) and the OTA
  fixtures went with the device; so did five research pages about the watch, three vendor guides
  and the e2e tests of its own features (`ota_e2e.py`, `power_e2e.py`, `trust_e2e.py`).
- **The CLI has no device code.** Its `stopwatch` feature is gone. `agentlink <name>` runs
  `agentlink-<name>` from next to the binary or from `PATH`, as git does, and `--help` lists the
  ones it finds (`--json` before the name is passed on first). The watch's commands are the crate
  `agentlink-stopwatch-cli`, one binary per command: `agentlink-pair`, `-devices`, `-ota`,
  `-power`, `-bench`, `-device`. This replaces §3.10's "`register_cli` is not there": a device
  ships commands without core linking them.
- **`agentlinkd-stopwatch`** is the daemon §3.8 path 2 describes, built from the device's side
  (`Core::new()`, the `StopWatch` module, `run()`); the device's e2e tests run it. `agentlinkd`
  keeps its `stopwatch` feature until stage 4, so `cargo run -p agentlinkd` still serves the watch.
- **One workspace until stage 4.** The four device crates are members of `daemon/Cargo.toml` (by
  `package.workspace = "../../../../../daemon"`), so `cargo` sees one lockfile and one target. The
  device has its own copy of `clippy.toml` (clippy reads the nearest one up the tree); stage 4 also
  needs its own `rustfmt.toml` and `Cargo.lock`.
- **The device root and the core root.** `scripts/device-root` says `devices/stopwatch`, and core's
  checks (`scripts/check`, `structure.py`, `doc_coverage.py`, `doc_meta.py`, `links.py`,
  `lint_c.py`, `gen_names.py`) build the device's paths from it. The device's tools take their own
  directory as the root and find core through `AGENTLINK_CORE_ROOT`, by default the git top level:
  `regen.sh` and `extract.py` (the CDDL), the simulator's `CMakeLists.txt` and the crates' tests
  (the vectors), the Atlas codec test and the e2e tests (`daemon/target`). In stage 4 that variable
  points at the pinned core checkout.
- **S-DEV-01 at zero** ("core never reads `devices/`", structure.md). It allows two files:
  `daemon/Cargo.toml` (the members and `agentlinkd`'s optional dependency) and
  `scripts/device-root`. Markdown, `issues/`, CI workflows, `CODEOWNERS`, the baselines and the
  lint and format configs' path lists are exempt, because they describe or route the tree rather
  than read it. No core crate may depend on a device crate except through that one feature.
- **Commit areas.** The device's components keep their areas (`firmware`, `sim`, `atlas`, `bench`,
  `board`); `stopwatch` is new, for a change across the device (changes.md CHG-23).

**What core still carries that is the watch's look or limits** (D8), left for stage 4 or later
because each is protocol or host behaviour every device gets today, not a file to move:
`agentlink-core/src/text.rs` (the character set the watch's fonts draw, and the `HIDDEN` glyph
stand-in), `agentlink-keys` (the watch keyboard's layout and lexicon; D4 keeps the decoder in core,
the layout should come from the device), `agentlink-proto`'s field byte limits (sized to the watch's
buffers, checked by the device's `watch_buffers.json`), and the minor gates in `device.rs`
(`<FEATURE>_MINOR`, numbered by the watch's releases). Each wants a capability the device declares.

**Cross references for stage 4.** Once `devices/stopwatch/` leaves, these must be cut or turned into
URLs (`scripts/check structure` and `links.py` catch the code and Markdown ones):

| From | To | What |
|---|---|---|
| `daemon/Cargo.toml` | the device crates | workspace members, `agentlinkd`'s `stopwatch` dependency: drop both |
| `scripts/device-root` | `devices/stopwatch` | becomes `.` in the device repository, absent (or empty) in core |
| `.github/workflows/*.yml`, `CODEOWNERS`, `.gitattributes`, `.gitignore`, `.clang-format-ignore`, `.clang-tidy`, `.editorconfig`, `.prettierignore`, `.markdownlint-cli2.jsonc`, `_typos.toml`, `ruff.toml`, `eslint.config.mjs`, `tsconfig.json` | device paths | each splits in two, one per repository |
| `scripts/check.d/baselines/*.txt` | device findings | split by path |
| `README.md`, `AGENTS.md`, `ARCHITECTURE.md`, `docs/design/README.md`, `daemon/README.md`, `daemon/AGENTS.md`, `daemon/tools/README.md`, `daemon/crates/agentlink-core/README.md`, `scripts/README.md`, `tools/README.md` | device README, AGENTS, design docs | links to become URLs |
| `docs/conventions/*.md` (structure, c, js, python, docs, glossary, tooling, changes, protocol), `docs/design/{DESIGN,PROTOCOL,POWER,GAUGES,DONE-SUMMARY}.md`, `docs/guide/build-a-device.md`, `protocol/{AGENTS,README}.md`, `protocol/conformance/README.md`, `protocol/transport/{usb,ble,websocket}.md` | device paths named as examples | rewrite as "a device's `firmware/`" or URLs; the C and Atlas rules in `structure.md` and `c.md` move to the device |
| `devices/stopwatch/**/AGENTS.md`, `README.md`, `docs/design/*.md` and `glyphs/*.md`, crate READMEs, `agentlink_proto/README.md` | core's `docs/conventions/`, `docs/design/` (PROTOCOL, POWER, GRAPH, ANSWER-WINDOW, LAST-MESSAGE, STANDING-RULES, GAUGES, JOBS, PRESENCE, DONE-SUMMARY, SPLIT), `AGENTS.md`, `daemon/AGENTS.md`, `issues/` | about 50 distinct relative link targets: URLs into core, or into the device's own `issues/` (D6) |
| `devices/stopwatch/docs/design/README.md` | core's `issues/` | the generated issue links: `doc_meta.py` writes them relative to `issues/` |
| `devices/stopwatch/index.html` | core's README and design docs | already URLs |
| device tools (`regen.sh`, `extract.py`, `CMakeLists.txt`, `agentlink-stopwatch` tests, `proto_codecs.test.mjs`, `daemon/tools/*_e2e.py`) | core's `protocol/`, `daemon/target` | through `AGENTLINK_CORE_ROOT`: set it to the pinned core |
| device crates' `Cargo.toml` | `agentlink-core`, `agentlink-proto` (workspace deps) | by git tag (§3.5) |

### 3.12 As built: stage 4, two repositories (issue 20261204-31d4)

**The device repository.** [m5-stopwatch-agentlink](https://github.com/mrg327/m5-stopwatch-agentlink) is `devices/stopwatch/` at the
stage-3 tip, with its history: `git filter-repo --paths-from-file` with a map that renames each
`devices/stopwatch/<path>` to `<path>` and each file's names before the stage-3 move (`firmware/`,
`simulator/`, `atlas/`, `bench/`, `design/`, and the daemon files that were `agentlinkd`'s or
`agentlink-core`'s before stage 1) to the same place, so `git log --follow` reaches past the move.
On top of that history, bootstrap commits:

- **Core as a submodule** at `core/`, pinned to the stage-3 tip of core. The device's tools find
  it through `AGENTLINK_CORE_ROOT` (default `core/`): `regen.sh`, `extract.py`, the simulator's
  CMake, the codec tests and the end-to-end tools. A core change reaches the device when it moves
  the pin (`git -C core fetch && git -C core checkout <rev>`, then its checks).
- **A Cargo workspace of its own** in `daemon/`: `agentlink-stopwatch`, `agentlink-delta`,
  `agentlink-stopwatch-cli` and the daemon, renamed `agentlinkd` (the bundle id
  `dev.agentlink.agentlinkd`), with core's lint tables. It depends on `agentlink-core` and
  `agentlink-proto` by path into `core/daemon/crates/` rather than by git tag (§3.5): the submodule
  is already the pin, and one pin is easier to move than two. `scripts/build-daemon` builds the
  device's binaries and core's `agentlink` CLI into `daemon/target`.
- **Its own checks:** `scripts/check` with the areas format, structure (the firmware layering,
  S-DEP-\*, S-CORE-\*, moved from core), commits (from the first bootstrap commit), docs, lint
  (C included), protocol (its codec and names against the pinned CDDL), atlas, daemon (with its
  OTA, power and trust end-to-end tools), sim and firmware; `scripts/issue`, the hooks, the configs
  and baselines split by path, its own workflows (checkout with `submodules: recursive`) and
  CODEOWNERS.
- **Its issues:** the StopWatch's open and claimed issues moved there; its closed ones were copied
  and stay in core as history. Links into core became URLs into core.

**Core.** `devices/stopwatch/` is removed in one commit; the next ones cut every reference in the
stage-3 table above:

- `agentlinkd` is core with no device module: WebSocket devices only. Its `stopwatch` feature, the
  device's workspace members and the dependencies only the device used are gone.
- `scripts/check` has no sim, atlas or firmware area, and `scripts/device-root` and every reader of
  it are gone. `gen_names.py` writes core's Rust and Python names; a device writes its C and JS
  names with `--cddl … --out-dir`. S-DEV-01 is now "core has no `devices/` and reads no device":
  nothing tracked under `devices/`, no Cargo path out of the repository, no code naming a path under
  `devices/`. The C layering rules left with the firmware.
- `examples/device-template/` is the Rust template of §3.8: a `DeviceModule` with a fake transport,
  a `main`, four tests against a real core and a sample workflow. It is a member of core's
  workspace, so `scripts/check daemon` breaks on an API change before a device does.
- The docs point to the StopWatch's repository and to [Build a device](../guide/build-a-device.md).

Not done here: renaming core's repository to `agentlink` (§3.6) is the owner's, on GitHub. The
end-to-end tools that drive a StopWatch (OTA, power, trust) run in the device's repository.

### 3.13 As built: core's USB transport and claiming (issues 20261205-9e39, 20261205-24f5, 20261205-d251)

For a second device, the Xteink X3/X4 readers (CrossPoint firmware, an ESP32-C3 with the same USB
Serial/JTAG as the StopWatch's S3), core grew what made the StopWatch's module the only way onto USB:

- **Core's USB transport.** `usb.rs` and `usb/frame.rs` moved from `agentlink-stopwatch` into
  `agentlink-core`, behind the cargo feature `usb` (on by default, so `agentlinkd` and the StopWatch's
  daemon both have it). Framing, pings every 5 s after the hello, `#` log lines to `device_log`, the
  hand-off of a second hello to a fresh link on the open port, and opening without touching DTR/RTS
  are unchanged. Core starts it itself in `Core::run`, unless `AGENTLINK_USB=0`. It opens serial
  ports by a VID/PID list: `ESP_USB_JTAG` (`303A:1001`) by default, `Core::usb_id` adds one,
  `AGENTLINK_USB_IDS=vid:pid,…` replaces the list, and `AGENTLINK_USB_PORT` names one port (a
  pseudo-terminal works, which `daemon/tools/usb_device_e2e.py` uses).
- **Claiming.** `DeviceModule::claims(&self, link, hello) -> bool`, false by default. On each hello
  the host gives the link to the first module, in registration order, that claims it; that module's
  `admit`, `readmit`, `on_hello`, `on_link`, `on_message`, `outbound`, `link_down` and its hold apply
  to that link only. `hello_timeout` and `pre_hello` still go to every module (no owner before a
  hello), and `transports`, `ctl` and `status` are the module's as a whole. A new hello on a live link
  that would change its owner ends the link (on USB the next hello arrives on a fresh link anyway).
  This replaces "every module is asked, and one refusal keeps a device out".
- **The generic path.** A link no module claims is served by core with the base protocol and no
  device-specific filtering: admitted on `usb` (a cable is physical, the StopWatch's USB-first rule)
  and `ws` (loopback, below), refused on any other transport, and never readmitted.
- **`outbound(&self, dev: &Device<'_>, msg)`** gets the device it is for, and runs only for the
  owning module (issue 24f5): the StopWatch's glyph filter no longer squeezes another device's text.
- **The WebSocket is loopback only** (issue d251): `AGENTLINK_WS_ADDR` must resolve to loopback
  addresses, or the daemon does not start (an error naming PROTOCOL.md §8.4). A LAN listener, if
  ever wanted, is a separate transport with its own pairing.
- **The StopWatch** drops its own USB transport, claims `watch` (0) and `sim` (3), and keeps its
  trust rules (USB records the watch, BLE needs pairing) for the links it claims. BLE stayed in the
  StopWatch until §3.14.

### 3.14 As built: core's BLE transport (issue 20261205-8702)

The rest of 9e39, so the Xteink X4 reader (`desk`) links over Bluetooth as the StopWatch does:

- **Core's BLE transport.** `ble.rs` with `ble/central.rs` (btleplug central), `ble/frag.rs`,
  `ble/seen.rs` and `ble/pairing.rs` moved from `agentlink-stopwatch` into `agentlink-core`, behind the
  cargo feature `ble` (on by default; `--no-default-features` still builds and tests). Core starts it in
  `Core::run` unless `AGENTLINK_BLE=0`. It looks for `BleConfig`: by default the agentlink service and
  characteristics (`a9e1f000/001/002-7c3b-4d52-9e18-b06a35c4d2f1`) and the name prefixes `AgentLink-` and
  `CrossPoint-`; `Core::ble` replaces it. Scanning, connecting with a 5 s cooldown, the MTU-sized writes
  with their 20 B fallback, the pairing window and relink, `AGENTLINK_BLE_NAME` and
  `AGENTLINK_BLE_WRITE_LEN` are unchanged. A device whose GATT lacks the characteristics waits 60 s.
- **Claiming** is §3.13's: after the hello the link goes to the module that claims its class, or to core.
- **Pairing flags** (no hello within 8 s, an auth error, a drop before the hello) are core's, for every
  link judged as BLE, and `agentlink status` gets `unpaired` from core. The `hello_timeout` and
  `pre_hello` hooks stay for modules that want them; the StopWatch's module no longer uses them.
  `ble_seen` and `ble_pair` are core's control requests.
- **Trust** (`trust.rs`, public): the list is `trusted-devices.txt`, and `trusted-watches.txt` is still
  read, so a watch paired before stays trusted. Core's generic path admits a BLE device that is listed
  (and the first BLE device while the list is empty), records a USB device, and readmits a refused BLE
  device once it is listed. The StopWatch's module keeps its own `admit` for its links, on the same
  functions (`trust::check`, `trust::listed`, `trust::judged`).
- **USB first** (`arbiter.rs`): a device core serves itself on USB and BLE at once gets the USB link;
  the BLE link waits silent until USB goes, and a served BLE link ends when the device says hello on USB.
  The StopWatch keeps its own arbitration (firmware, and OTA over USB), so links a module claims are left
  alone.
- **The CLI.** `agentlink pair` and `agentlink devices` are core's commands now (`agentlink/src/pair.rs`,
  `pair/`, `devices.rs`), for any device the transport links; the StopWatch drops its `agentlink-pair`
  and `agentlink-devices` binaries.

### 3.15 As built: core's firmware updates (issue 20261207-df9a)

So any device, the Xteink X4 reader among them, can be updated with `agentlink ota`:

- **The transfer** (`ota.rs`, `ota/window.rs`) moved from `agentlink-stopwatch` into `agentlink-core`
  unchanged: `fw_begin`, 2 KB `fw_chunk`s with 4 in flight, the rewind on a gap, resume when a dropped
  link comes back within 20 s, the 10 s ack timeout (a repeated `go` keeps it alive), the 90 s wait for
  the restart and the `fw` compare, a USB link preferred, the `{"ctl":"ota"}` stream and the audit lines.
  Core's protocol host registers every served device that claims `ota` (PROTOCOL.md §1, `CAPS_MINOR`)
  after each handshake, gives the transfer the link's module inbox, and routes `fw_ack` to it after the
  owning module had its look.
- **The policy** (`ota/image.rs`, public `FwPolicy`): the image checks and choices that were the
  watch's are fields, `max_image`, `project`, `chip`, `signed`, `delta` and `cache`.
  `DeviceModule::firmware` gives a module's devices theirs (or `None`); a device core serves gets the
  default for a generic ESP32 (any ESP-IDF app image up to 16 MB, unsigned allowed, patches allowed).
- **The image cache** (`ota/fwcache.rs`) is per device: `fw/<uid>/`, with `fw/` itself (where the
  StopWatch's build leaves images, and where every sent image went before) still read for bases.
- **`agentlink-delta`** moved too, a leaf library crate (no IO, no async), with its fixtures in
  `protocol/fixtures/ota/`.
- **The CLI.** `agentlink ota IMAGE [--device NAME|UID] [--unsigned]` is core's
  (`agentlink/src/ota.rs`); `--device` takes a uid prefix, a Bluetooth name or a board. The StopWatch's
  `agentlink-ota` stays as a name that runs it.

## 4. Checks

| Size | Test | Command |
|---|---|---|
| small | the protocol host with a fake module (admit refuses, `on_message` claims a type, `outbound` edits); `CoreCtx` without a module; capability gating per group | `cargo test -p agentlinkd`, `cargo test -p agentlink-stopwatch` |
| small | core builds and tests with the StopWatch feature off | `cargo test -p agentlinkd --no-default-features` |
| medium | every `daemon/tools/*_e2e.py` unchanged after stages 0-3; base and extension vectors in every codec; the boundary rule at zero | `scripts/check daemon protocol structure` |
| medium | simulator and Atlas against the moved paths | `scripts/check sim atlas` |
| large | one session on the watch after stages 1 and 2: pair, approve with a hold, OTA, a bench task; an old firmware against the new daemon | `agentlink pair`, `agentlink bench run bench/tasks/approve.txt` |

## 5. Later

- A device-agnostic "watch core" for other ESP32 boards: the firmware core is already board-portable
  (`firmware/boards/`), so a second board could share `devices/stopwatch/firmware/components` before it
  needs its own module.
- The protocol's planned link security (§8 AEAD) belongs in the core protocol host, per link, for every
  device.
- Whether `agentlink-proto` is published as a crate once a device outside this repository needs it.
