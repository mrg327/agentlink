# Build a device for agentlink

agentlink has two halves. The daemon, `agentlinkd`, runs on your PC: it takes in your coding agents'
sessions through their hooks and holds their permission requests and questions. A device shows those
sessions and answers the requests: a watch, a desk display, a macro pad, a terminal window. The M5
StopWatch is one such device, in a repository of its own ([m5-stopwatch-agentlink](https://github.com/mrg327/m5-stopwatch-agentlink)).
This guide is for building another one the same way, without forking agentlink.

The plan behind it is [SPLIT.md](../design/SPLIT.md) §3.8. The protocol itself is
[PROTOCOL.md](../design/PROTOCOL.md), and the schema is `protocol/agentlink.cddl`.

## Two ways in

| | Wire only | Native module |
|---|---|---|
| You write | A program that speaks the protocol over WebSocket, in any language | A Rust crate that implements `DeviceModule`, and a small `main` |
| Start from | [`examples/device-ws`](../../examples/device-ws/README.md) | [`examples/device-template`](../../examples/device-template/README.md) |
| The daemon | The stock `agentlinkd`, unchanged | Your own build: `Core::new()`, `core.add(…)`, `core.run()` |
| Transport | The daemon's WebSocket on 127.0.0.1, USB serial, or BLE | Your own (a network link), plus core's |
| Pairing, extra messages, CLI commands, status | No | Yes |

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
  confirm, and the daemon refuses less than 1000. A device without a hold gesture confirms in two
  different gestures, one to arm and one to confirm, and sends `cf: 1` (two_step, proto 0.38) with the
  time between them as `hold_ms`, so the audit log does not claim a hold.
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
   the StopWatch firmware does that with zcbor (`firmware/components/agentlink_proto/regen.sh` in
   [its repository](https://github.com/mrg327/m5-stopwatch-agentlink)).

The WebSocket is bound to loopback only ([PROTOCOL.md](../design/PROTOCOL.md) §8; another address is
refused at start), and the daemon serves its links without pairing, because only programs on the PC
can reach them.

**A device on a USB cable needs no bridge and no module.** Core's own USB transport opens every
serial port whose USB VID/PID it knows (by default the ESP32 USB Serial/JTAG, `303A:1001`) and
speaks the same messages in COBS + CRC frames ([usb.md](../../protocol/transport/usb.md)); a link
no module claims is served by core with the base protocol. Test your firmware's framing against a
real daemon on a pseudo-terminal with `daemon/tools/usb_device_e2e.py`: its `PtyDevice` plays a
device on a pty and `start_daemon` runs `agentlinkd` with `AGENTLINK_USB_PORT` set to it.

**Nor does a device on Bluetooth.** Core's BLE transport finds every device that advertises the
agentlink service ([ble.md](../../protocol/transport/ble.md): the standard UUIDs, fragments, LE
Secure Connections with a passkey shown on the device) or a name starting `AgentLink-` or
`CrossPoint-`. The user pairs it once with `agentlink pair`, which adds its uid to the trusted
devices and makes it a known device, the only kind the daemon connects to on its own; core then
serves it with the base protocol, or hands it to the module that claims its class.

**Firmware updates need no module either.** `agentlink ota build/<project>.bin` updates any linked
device whose hello claims the `ota` feature (flag 9, in `caps.feats_more`) with proto 0.15 or later
([PROTOCOL.md](../design/PROTOCOL.md) §6c). The firmware answers `fw_begin` and each `fw_chunk` with
`fw_ack` (resuming a transfer of the same `sha` and `size` from what it holds), checks the image,
acks `done`, restarts, and reports the new app version as `dev.fw` in its next hello: that is how the
daemon tells an update from a rollback, and how it finds the base of a patch. From proto 0.21 it may
get a patch (`fw_begin.patch`); one it cannot apply it answers `bad`, and the whole image follows.
Refusals are the device's: `busy` (low battery, another update) or `bad` (does not fit, not signed).
A device core serves gets the generic ESP32 policy: any ESP-IDF app image up to 16 MB; a module can
set its own (`DeviceModule::firmware`: the slot size, the project name, the chip, a signature, patches,
where sent images are kept).

## Path 2: a native device module

Write a module when the device needs what the wire cannot give it: its own transport (or BLE UUIDs of
its own, `Core::ble`), admission rules, its own firmware policy (`firmware`), messages of its own (a power report), control routes or
fields in `agentlink status`. Core's daemon is a library crate, `agentlink-core`; a device repository
depends on it and builds its own daemon. Every hook has a default, so a module implements only what
it needs ([SPLIT.md](../design/SPLIT.md) §3.10, rustdoc of `agentlink_core`):

```rust
pub trait DeviceModule: Send + Sync {
    fn name(&self) -> &'static str;
    fn transports(&self) -> Vec<Box<dyn Transport>>;           // beside core's USB, BLE, WS
    fn claims(&self, link: &LinkInfo, hello: &Hello) -> bool;  // which links are this module's
    fn hello_timeout(&self, link: &LinkInfo) -> Option<Duration>; // watch silent links
    fn pre_hello(&self, link: &LinkInfo, ev: PreHello);        // late, arrived, never came
    fn admit(&self, link: &LinkInfo, hello: &Hello) -> Admit;  // trust
    fn readmit(&self, link: &LinkInfo, hello: &Hello) -> bool; // asked while refused
    fn on_hello(&self, dev: &Device<'_>);
    fn on_link(&self, id: u64, tx: LinkTx);                    // ToLink::Send, ToLink::Hold
    fn on_message(&self, dev: &Device<'_>, msg: Message) -> Option<Message>; // None: taken
    fn link_down(&self, id: u64);
    fn firmware(&self, dev: &Device<'_>) -> Option<FwPolicy>;  // `agentlink ota`: what it takes
    fn outbound(&self, dev: &Device<'_>, msg: &mut Message);   // e.g. a glyph filter
    fn ctl(&self, name: &str, req: &Value) -> Option<Ctl>;     // control routes
    fn status(&self) -> Map<String, Value>;                    // keys after `devices`
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let core = agentlink_core::Core::new();
    core.add(std::sync::Arc::new(MyDevice::new(core.host()))); // Host: home, audit, trace
    core.run().await
}
```

A module claims its devices, usually by `hello.dev.class`: on each hello the first module that
claims the link owns it, and only that module's per-link hooks (from `admit` to `outbound`) run for
it. A link no module claims is core's: the base protocol, admitted on `usb` and `ws`, and on `ble`
when the device is trusted ([SPLIT.md](../design/SPLIT.md) §3.13, §3.14).

Core keeps the protocol host: the handshake, privacy filtering, the gates, the session deltas and
the command set. A module adds to a link only through the `LinkTx` it gets in `on_link` and through
`outbound`, and never writes to it directly, so filtering and tracing apply to everything, and
`admit` runs before any session data reaches a link.

Start from [`examples/device-template`](../../examples/device-template/README.md): a module with a
fake transport, a `main`, tests against a real core and a sample CI workflow, built and tested in
core's workspace so it keeps up with the API. Copy it into your repository, add core as a git
submodule at `core/` and point the crate's `agentlink-core` and `agentlink-proto` at it; its README
lists the steps. The StopWatch's repository, [m5-stopwatch-agentlink](https://github.com/mrg327/m5-stopwatch-agentlink), is the full worked
example: `agentlink-stopwatch` (claiming, trust, its firmware policy, the glyph filter), its `agentlinkd`,
its `agentlink-<name>` commands, and a check script that builds against the pinned core. The API is versioned with the crate: breaking it is a major version, while the
protocol keeps its own minor, so a device built against an older core keeps working.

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
| `examples/device-template/` | A Rust device module to start a native device from |
| `daemon/crates/agentlink-proto/` | The daemon's Rust types for every message |
| [m5-stopwatch-agentlink](https://github.com/mrg327/m5-stopwatch-agentlink) | A whole device: firmware with a generated C codec (zcbor), simulator, its daemon module and commands |
