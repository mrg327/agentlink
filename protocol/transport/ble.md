# BLE binding: one GATT service, fragmented messages

How one protocol message (one CBOR `envelope`, [`../agentlink.cddl`](../agentlink.cddl)) travels over
Bluetooth Low Energy. The device is the GATT server (peripheral); the daemon is the central.
The daemon side is core's (`daemon/crates/agentlink-core/src/ble.rs`, `ble/`, cargo feature `ble`; issue
20261205-8702), for every device. Devices: the StopWatch board in m5-stopwatch-agentlink
(`firmware/boards/stopwatch/link_ble.cpp`, and its Atlas `atlas/js/proto/blefrag.js`), and the Xteink X4
reader's CrossPoint firmware.

## Standard UUIDs

Every agentlink device uses these unless its daemon module names its own (`Core::ble`):

| Item | UUID |
|---|---|
| agentlink service | `a9e1f000-7c3b-4d52-9e18-b06a35c4d2f1` |
| `rx` characteristic | `a9e1f001-7c3b-4d52-9e18-b06a35c4d2f1` |
| `tx` characteristic | `a9e1f002-7c3b-4d52-9e18-b06a35c4d2f1` |

## GATT

| Item | Properties | Direction |
|---|---|---|
| agentlink service | primary | |
| `rx` characteristic | write without response | daemon → device |
| `tx` characteristic | notify | device → daemon |

Each write to `rx` and each notification on `tx` carries **one fragment**. The daemon subscribes to
`tx` (CCCD) before it expects the device's `hello`. A device may add the standard Device Information
(0x180A) and Battery (0x180F) services; the protocol does not need them.

## Fragment

```text
header (1 byte) ‖ data (1 or more bytes)
header = FIRST (0x80) | LAST (0x40) | seq (6 bits, 0x3F)
```

- A message is cut into consecutive fragments. The first has `FIRST` set, the last has `LAST` set, a
  message that fits in one fragment has both (`0xC0`).
- `seq` is 0 on the `FIRST` fragment and goes up by one per fragment, modulo 64.
- A message is at most **4096** bytes (the device's `caps.max_msg` may be lower; a sender honours it).
- Fragment size: up to ATT MTU − 3 bytes (header included), so MTU − 4 data bytes. Receivers
  reassemble by header only, so any size from 2 bytes up to MTU − 3 is valid, and each side picks its
  own. Before the MTU exchange (MTU 23) that is 20 bytes.

Reassembly rules, which every receiver follows:

1. A `FIRST` fragment drops any partial message and starts a new one.
2. A fragment without `FIRST` when no message is in progress, or with a `seq` other than the expected
   one, drops the partial message (and the fragment).
3. A message that grows past 4096 bytes is dropped.
4. On `LAST` the message is complete and is decoded as an `envelope`.

Worked example: the `hello_sim` vector (`vectors/base/hello_sim.json`, 79 bytes) in 20-byte fragments:

```text
80 | a3 00 01 01 01 03 a3 00 82 00 01 01 a4 00 03 01 63 73 69   FIRST, seq 0
01 | 6d 02 65 30 2e 31 2e 30 03 48 01 02 03 04 05 06 07 08 02   seq 1
02 | a9 00 a4 00 00 01 19 01 d2 02 19 01 d2 03 f5 01 83 00 01   seq 2
03 | 03 02 02 03 f5 04 f5 05 f5 06 f5 07 19 10 00 08 85 00 01   seq 3
44 | 02 05 06                                                   LAST, seq 4
```

The data bytes, joined, are the vector's `cbor_hex`; 19 per fragment, 3 in the last.

## Discovery

- **Advertising:** the device advertises the 128-bit service UUID, in the advertisement or the scan
  response, and a complete local name. The daemon's scan filters on the service; it also counts a device
  whose name starts with `AgentLink-` or `CrossPoint-` when a scan does not list the service (some stacks
  show it only after connecting). `AGENTLINK_BLE_NAME` pins one whole name. On Linux BlueZ applies the
  scan filter itself, so a device that leaves the UUID out of its advertising data is not seen there at
  all, whatever its name: advertise it.
- **Who is connected to:** a device the scan finds is listed (`agentlink pair`, `agentlink status`), but
  the daemon connects on its own only to a device it has linked before: one whose link was admitted
  after its `hello` (encrypted and trusted), recorded in `~/.agentlink/known-ble-devices.txt` by
  peripheral id and address. It also connects to the device an open `agentlink pair` window names (while
  that command runs, 3 minutes at most; Ctrl-C or a kill ends it). Never to another: connecting makes an unbonded device start pairing and show a passkey,
  which nobody answers outside `agentlink pair` (issue 20261206-69d9). So each device is paired once
  with `agentlink pair`, a device bonded before this list existed included (it keeps its bond by default: Enter,
  no passkey). `agentlink devices forget UID` drops the device from the list.
- **GATT:** after connecting the daemon discovers services and needs both `rx` and `tx`. A device named
  like ours without them is tried again only after 60 s.
- **Reconnect:** the daemon keeps one link per known device and connects again 5 s after a link drops
  or a connection fails. A known device that refuses the link for missing pairing (its bond was removed
  on the device) is tried again only after 10 minutes, or once `agentlink pair` opens a window for it,
  and `agentlink status` shows it as not paired meanwhile. So is one whose tries reach it 3 times in a
  row without a `hello` (its link came up during a try that failed or timed out, or dropped before its
  `hello`): a bond lost on both sides fails that way. It stays known; `agentlink devices forget UID` drops it. A connect
  already under way when an `agentlink pair` window opens for its device gets the 90 s pairing timeout,
  and the daemon never disconnects a link while that window is open. While the CLI bonds the device
  through the OS itself (Linux), its window says `bonding` and the daemon starts no connection to the
  device. After a window closes the device is not auto-connected for 10 s. The device advertises again (connectable) as
  soon as a link ends.

## Link behaviour

- **Security:** LE Secure Connections with a passkey shown on the device (IO capability display only,
  MITM), bonded. The device refuses `rx` writes before the link is encrypted and authenticated, and sends
  a Security Request on connect, so that macOS and Windows show their passkey prompt. On Linux
  `agentlink pair` answers as a BlueZ agent (keyboard only) and the user types the digits in the terminal.
  The daemon serves a BLE device only when its `uid` is in its trusted list (PROTOCOL.md §8,
  `~/.agentlink/trusted-devices.txt`; `agentlink pair` adds it), so the `uid` must be stable across
  reboots.
- **`hello`:** the device sends `hello` once the central has subscribed (and, with security, once the
  link is encrypted). The daemon flags a link with no `hello` within 8 s as not paired.
- **Who serves it:** the hello's `dev.class` decides (docs/design/SPLIT.md §3.13): the module that
  claims it (the StopWatch's module: `watch`, `sim`), or core itself with the base protocol (a `desk`
  device such as the X4 reader).
- **USB first:** a device core serves itself that is linked on USB and BLE at once is served on USB only;
  its BLE link gets no `welcome` until the USB link goes, and a served BLE link is closed when the device
  says `hello` on USB. The device's own arbitration (PROTOCOL.md §3) still applies.
- **Liveness:** the protocol's rule (PROTOCOL.md §3, *Liveness*) applies: the daemon sends no ping on BLE, so the device pings after 60 s without a frame (4 s while another transport is up). A device that only re-handshakes after a silence, as on USB, loops on an idle BLE link.

## Device-specific choices

These are the device's, not the protocol's. The UUIDs and name prefixes are the daemon's defaults (above);
a device with its own sets them through its daemon module (`Core::ble`, docs/design/SPLIT.md §3.2):

| Choice | StopWatch value | Notes |
|---|---|---|
| Service UUID | `a9e1f000-7c3b-4d52-9e18-b06a35c4d2f1` | A new device may reuse the agentlink UUIDs or pick its own, which its daemon module then lists |
| `rx` UUID | `a9e1f001-7c3b-4d52-9e18-b06a35c4d2f1` | |
| `tx` UUID | `a9e1f002-7c3b-4d52-9e18-b06a35c4d2f1` | |
| Advertised name | `AgentLink-XXXX` (last two bytes of the address) | The daemon also lists a name starting with `AgentLink-` or `CrossPoint-` (and connects once it is known); `AGENTLINK_BLE_NAME` pins one |
| MTU requested | 247 (239 when the central refuses LE Data Length 251) | So one fragment fills whole link-layer packets |
| PHY | 2M preferred | |
| LE Data Length | 251 requested, so one MTU-sized fragment fits one link-layer packet | Without it (some Linux laptops' BCM4350C0) the 239 MTU fills nine 27-byte packets exactly |
| Battery Service | Battery Level (0x2A19) read and notify, on a change of 1 % or more of the device's own linear 3.3-4.2 V figure, sampled at least once a minute (POWER.md) | Optional |
| Daemon write size | MTU − 3, at most 244 B; 20 B after a failed large write | `AGENTLINK_BLE_WRITE_LEN` pins it |
