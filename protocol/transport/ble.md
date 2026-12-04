# BLE binding: one GATT service, fragmented messages

How one protocol message (one CBOR `envelope`, [`../agentlink.cddl`](../agentlink.cddl)) travels over
Bluetooth Low Energy. The device is the GATT server (peripheral); the daemon is the central.
Implemented by the daemon (`devices/stopwatch/daemon/crates/agentlink-stopwatch/src/ble.rs`, `ble/frag.rs`), the StopWatch board
(`devices/stopwatch/firmware/boards/stopwatch/link_ble.cpp`) and the Atlas (`devices/stopwatch/atlas/js/proto/blefrag.js`).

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

## Link behaviour

- **Security:** the StopWatch requires LE Secure Connections with a passkey shown on the device, bonded,
  and refuses `rx` writes before the link is encrypted and authenticated. The daemon serves a BLE
  device only when its `uid` is in its trusted list (PROTOCOL.md §8). A new device should do the same.
- **`hello`:** the device sends `hello` once the central has subscribed (and, with security, once the
  link is encrypted). The daemon flags a link with no `hello` within 8 s as not paired.
- **Liveness:** the protocol's rule (PROTOCOL.md §3, *Liveness*) applies; BLE has no extra ping.

## Device-specific choices

These are the device's, not the protocol's. The daemon learns them from the device module that
claims the device (docs/design/SPLIT.md §3.2):

| Choice | StopWatch value | Notes |
|---|---|---|
| Service UUID | `a9e1f000-7c3b-4d52-9e18-b06a35c4d2f1` | A new device may reuse the agentlink UUIDs or pick its own, which its daemon module then lists |
| `rx` UUID | `a9e1f001-7c3b-4d52-9e18-b06a35c4d2f1` | |
| `tx` UUID | `a9e1f002-7c3b-4d52-9e18-b06a35c4d2f1` | |
| Advertised name | `AgentLink-XXXX` (last two bytes of the address) | The daemon also connects to a name starting with `AgentLink-`; `AGENTLINK_BLE_NAME` pins one |
| MTU requested | 247 (239 when the central refuses LE Data Length 251) | So one fragment fills whole link-layer packets |
| PHY | 2M preferred | |
| LE Data Length | 251 requested, so one MTU-sized fragment fits one link-layer packet | Without it (some Linux laptops' BCM4350C0) the 239 MTU fills nine 27-byte packets exactly |
| Battery Service | Battery Level (0x2A19) read and notify, on a change of 1 % or more of the device's own linear 3.3-4.2 V figure, sampled at least once a minute (POWER.md) | Optional |
| Daemon write size | MTU − 3, at most 244 B; 20 B after a failed large write | `AGENTLINK_BLE_WRITE_LEN` pins it |
