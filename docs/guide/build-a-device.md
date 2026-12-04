# Build a device for agentlink

agentlink has two halves. The daemon, `agentlinkd`, runs on your PC: it takes in your coding agents'
sessions through their hooks and holds their permission requests and questions. A device shows those
sessions and answers the requests: a watch, a desk display, a macro pad, a terminal window. The M5
StopWatch is one such device. This guide is for building another one without forking agentlink.

The plan behind it is [SPLIT.md](../design/SPLIT.md) §3.8. The protocol itself is
[PROTOCOL.md](../design/PROTOCOL.md), and the schema is `protocol/agentlink.cddl`.

## Two ways in

| | Wire only | Native module |
|---|---|---|
| You write | A program that speaks the protocol over WebSocket, in any language | A Rust crate that implements `DeviceModule`, and a small `main` |
| The daemon | The stock `agentlinkd`, unchanged | Your own build: `agentlink_core::run(vec![Box::new(MyDevice::new())])` |
| Transport | The daemon's WebSocket on 127.0.0.1 | Your own (USB, Bluetooth, a network link), plus the WebSocket |
| Pairing, extra messages, CLI commands, status | No | Yes |
| Available | Now | With stage 1 of the split (below) |

Start with the wire. A device that needs its own transport can still begin as a WebSocket client
and move into a module later: the messages are the same.

## What every device does

The base protocol is a handful of messages. Each one is a CBOR map with small integer keys, the
envelope `{0: type, 1: id, 3: body}` (`2: re` names the message it answers). Keys inside a body are
integers too; `protocol/agentlink.cddl` assigns them, and its comments give the symbolic names.

```text
device                                  agentlinkd
  |-- hello {proto, dev, caps} -------->|
  |<-- welcome {proto, host, time, cfg} |
  |<-- snapshot {sessions} -------------|
  |<-- session / gone (deltas) ---------|
  |<-- attention {rid, sid, acts, ...} -|   a request waits for an answer
  |-- cmd {op: approve, rid, hold_ms} ->|
  |<-- result {ok} ---------------------|
  |<-- clear {rid, why} ----------------|
  |<-> ping / pong ---------------------|
```

| Type | Message | Direction | What the device does with it |
|---|---|---|---|
| 1 | `hello` | device to daemon | First message on every link: protocol version, device info (class, board, fw, an 8-byte uid), capabilities |
| 2 | `welcome` | daemon to device | The daemon's version, host name, clock and settings (privacy, alerts) |
| 3 | `snapshot` | daemon to device | Replace the whole session list |
| 4 | `session` | daemon to device | A delta: `sid` plus only the keys that changed; absent keys keep their value |
| 5 | `gone` | daemon to device | Drop session `sid` |
| 6 | `attention` | daemon to device | A request on a session, with the actions (`acts`) the device may offer |
| 7 | `clear` | daemon to device | The request is closed (answered on the PC or here, expired, cancelled) |
| 8 | `cmd` | device to daemon | An answer or an action: approve, deny, reply with an option, focus, ack ... |
| 9 | `result` | daemon to device | The verdict on a `cmd`, with `re` set to its id |
| 13, 14 | `ping`, `pong` | both | Answer a `ping` with a `pong` that names it in `re` |

The rules that matter most:

- **Skip what you do not know.** A message type, a key or an enum value you do not know is not an
  error. The daemon adds keys over time and sends them only to devices whose minor knows them; a
  lenient decoder can claim the current minor and still skip the rest. A strict decoder (the
  StopWatch's generated C one drops a message with an unknown key) must declare the minor it was
  built for. [protocol.md](../conventions/protocol.md) has the compatibility rules.
- **Offer only what `acts` lists.** The daemon decides which requests may be answered from a
  device; the device shows approve and deny only when they are there.
- **An approval is deliberate.** `cmd approve` carries `hold_ms`, the time the user held to
  confirm, and the daemon refuses less than 1000. A device without a hold gesture needs another
  deliberate act before it sends one.
- **Ids go up.** Each side numbers its messages on a link, and a `hello` starts over.
- **Extensions are claimed.** Voice, the swipe keyboard, scrolling, debugging and the rest are
  optional groups. A device claims them with flags in `hello.caps.feats` (flags 0-8 only) and
  `caps.feats_more` (flags 9 and up, an open list of numbers); with no flags it gets the base
  protocol. The protocol stage of the split adds `feats_more`, gates every optional group on the
  flags, and moves the extensions into their own schema files ([SPLIT.md](../design/SPLIT.md) §3.3).

## Path 1: speak the protocol over WebSocket

1. Run the daemon. `cargo run -p agentlinkd` in `daemon/` serves WebSocket on `127.0.0.1:7878`
   beside USB and Bluetooth. For experiments, run a second one that leaves your own alone:

   ```sh
   cd daemon && cargo build -p agentlinkd
   AGENTLINK_HOME=/tmp/al AGENTLINK_USB=0 AGENTLINK_BLE=0 AGENTLINK_WS_ADDR=127.0.0.1:7979 \
       target/debug/agentlinkd
   ```

2. Run the reference device against it, from the repository root:

   ```sh
   uv run examples/device-ws/device.py --url ws://127.0.0.1:7979/
   ```

   It prints the sessions and each request; `a` approves the newest one, `d` denies it. With
   `--auto approve` it answers by itself. [examples/device-ws](../../examples/device-ws/README.md)
   says more.

3. Make it yours. `examples/device-ws/device.py` is about 300 lines of commented Python. Replace the
   `print` calls with your display and the keyboard with your buttons, or port its `Device` class
   to your language. On a microcontroller, generate a codec from the CDDL rather than writing one;
   the StopWatch firmware does that with zcbor (`firmware/components/agentlink_proto/regen.sh`).

The WebSocket is bound to loopback only ([PROTOCOL.md](../design/PROTOCOL.md) §8), so a device that
is not a program on the PC needs a small bridge there: a process that relays frames between, say, a
serial port and the WebSocket. The daemon serves WebSocket links without pairing, because only
programs on the PC can reach them.

## Path 2: a native device module

> This lands with stage 1 of the split (issue `20261204-f887`). The names below are the plan in
> [SPLIT.md](../design/SPLIT.md) §3.2 and may change until that stage is merged.

Write a module when the device needs what the wire cannot give it: its own transport (USB, Bluetooth),
admission and pairing, messages of its own (a firmware update, a power report), control routes,
`agentlink` subcommands or fields in `agentlink status`. Core's daemon becomes a library crate,
`agentlink-core`; a device repository depends on it and builds its own daemon:

```rust
pub trait DeviceModule: Send + Sync {
    fn transports(&self) -> Vec<Box<dyn Transport>>;          // USB, BLE, …
    fn admit(&self, link: &LinkInfo, hello: &Hello) -> Admit; // trust, pairing, hello timeout
    fn welcome_caps(&self, hello: &Hello) -> Caps;            // voice, keys, pointer
    fn on_link(&self, link: LinkHandle);                      // a sender, a hold flag (OTA, bench)
    fn on_message(&self, link: LinkId, msg: &Message) -> Handled; // fw_ack, power, dbg_*, …
    fn outbound(&self, link: LinkId, msg: &mut Message);      // e.g. a glyph filter
    fn ctl(&self, req: &CtlRequest) -> Option<CtlReply>;      // control routes
    fn status(&self) -> serde_json::Value;                    // devices, pairing, power
    fn register_cli(&self, cli: clap::Command) -> clap::Command;
}

fn main() -> anyhow::Result<()> {
    agentlink_core::run(vec![Box::new(MyDevice::new())])
}
```

Core keeps the protocol host: the handshake, privacy filtering, the gates, the session deltas and
the command set. A module adds to a link only through `on_link` and `outbound` and never writes to
it directly, so filtering and tracing apply to everything, and `admit` runs before any session data
reaches a link. The StopWatch, as `agentlink-stopwatch`, is the worked example; a copyable crate
(`examples/device-template/`, with a fake transport, its `main` and a CI file) comes with the rest
of the kit. The API is versioned with the crate: breaking it is a major version, while the protocol
keeps its own minor, so a device built against an older core keeps working.

## Check your device

The conformance runner plays the daemon's side and walks a device through the handshake, a
snapshot, a delta, a request and its answer, unknown keys and types, messages of extensions it did
not claim, and a resync:

```sh
uv run protocol/conformance/conformance.py                # then start your device; it dials 7878
uv run protocol/conformance/conformance.py --connect ws://127.0.0.1:7979/   # a device that listens
```

It prints `PASS` or `FAIL` for each step and exits 1 on any failure. Each step is described in
[protocol/conformance](../../protocol/conformance/README.md). The reference device and the StopWatch
simulator both pass it; `python3 daemon/tools/device_ws_e2e.py` runs it against the reference device
on every `scripts/check daemon`.

A codec should also round-trip the shared test vectors in `protocol/vectors/`: each file holds a
message in symbolic form and its exact `cbor_hex`. With the protocol stage they split into
`vectors/base/`, which every codec passes, and `vectors/ext/<namespace>/` for the extensions a
device claims.

## Where things are

| Path | What it is |
|---|---|
| `protocol/agentlink.cddl` | The schema: every message, key and enum value, with its number |
| `protocol/vectors/` | Test vectors, symbolic and as CBOR bytes |
| `protocol/README.md` | The protocol directory: tools, codec generation, zcbor constraints |
| [PROTOCOL.md](../design/PROTOCOL.md) | What each message means, versions, transports, security |
| [protocol.md](../conventions/protocol.md) | Naming, numbering and compatibility rules for changes to the protocol |
| `protocol/conformance/` | The conformance runner |
| `examples/device-ws/` | The reference device |
| `daemon/crates/agentlink-proto/` | The daemon's Rust types for every message |
| `firmware/components/agentlink_proto/` | A generated C codec (zcbor), as a device firmware uses it |
