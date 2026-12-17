# USB CDC binding: COBS frames with a CRC

How one protocol message (one CBOR `envelope`, [`../agentlink.cddl`](../agentlink.cddl)) travels over a
USB serial port (CDC ACM, or a vendor serial/JTAG bridge that looks like one). Implemented by core
(`daemon/crates/agentlink-core/src/usb.rs`, `usb/frame.rs`, feature `usb`), the StopWatch board
(`firmware/boards/stopwatch/link_usb.cpp` in m5-stopwatch-agentlink), the Atlas
(`atlas/js/proto/cobs.js`, `crc16.js`) and a test device in Python (`daemon/tools/usb_device_e2e.py`).

## Frame

```text
0x00 ‖ COBS( payload ‖ crc16_be(payload) ) ‖ 0x00
```

- `payload` is one encoded `envelope`, 1 to **4096** bytes. A longer one is never sent.
- `crc16_be` is CRC-16/CCITT-FALSE over the payload, appended big-endian (high byte first):
  polynomial `0x1021`, initial value `0xFFFF`, no input or output reflection, final XOR `0x0000`.
  Check value: `"123456789"` gives `0x29B1`.
- COBS is standard Consistent Overhead Byte Stuffing (Cheshire and Baker, 1999): the output has no
  `0x00`; each code byte `n` (1 to 255) is followed by `n - 1` data bytes, and a code below 255 stands
  for a zero after them, except at the very end. The encoded block is at most
  `4096 + 2 + ceil(4098 / 254)` bytes.
- Each frame starts and ends with `0x00`. A receiver splits the byte stream on `0x00` and decodes each
  chunk between two delimiters on its own; empty chunks are skipped.

Worked example: the `ping` vector (`vectors/base/ping.json`, payload `a3 00 0d 01 09 03 a0`) has the
CRC `0xc5a5`, and its frame is:

```text
00 02 a3 08 0d 01 09 03 a0 c5 a5 00
```

## Receiving

1. Split on `0x00`. For each non-empty chunk: COBS-decode it; it is a frame when decoding succeeds,
   the result is 3 to 4098 bytes long, and the last two bytes equal the CRC of the rest.
2. Anything else is **text**, not an error. The same port may carry the device's boot log and
   debug lines (the StopWatch prints ESP-IDF log lines and `#`-prefixed JSON debug lines); text never
   contains `0x00`. The daemon logs such text, it never answers it.
3. A receiver bounds its buffer: a chunk longer than the largest possible frame is dropped.

## Link behaviour

- The device sends `hello` on its own (at boot, and again while no `welcome` arrived; the StopWatch
  retries every few seconds). The daemon answers each `hello` with `welcome` and a `snapshot`.
- **Liveness:** once welcomed, the daemon sends `ping` every 5 s; the device answers `pong`. A device
  re-handshakes (sends a new `hello`) after 12 s without any frame. The daemon closes a welcomed
  link after 15 s without any frame (three unanswered pings; log text does not count) or when a
  write stalls for 15 s (issue 20261217-d74c). The device is then served on BLE if it said hello
  there, and the port is opened again. The protocol's own liveness rule (PROTOCOL.md §3) applies
  on top.
- **Message ids:** the CDDL declares `id` as an unbounded `uint`, but a device may decode it as
  32-bit (zcbor does). The daemon's USB pings use ids from 2^30 up, so they fit in 32 bits.
- **Control lines:** the daemon opens the port without touching DTR or RTS. On ESP32 boards an
  explicit DTR=false then RTS=false resets the chip, so a device must not rely on them either way.

## Device-specific choices

These are the device's, not the protocol's. Core opens every serial port whose VID/PID is in its
list, and the hello decides who serves the link: the module that claims it, or core with the base
protocol (docs/design/SPLIT.md §3.13). A device that speaks the base protocol needs no module.

| Choice | StopWatch value | Notes |
|---|---|---|
| USB VID / PID the daemon looks for | `0x303A` / `0x1001` (ESP32-S3 USB Serial/JTAG; the Xteink readers' C3 has the same) | The default list; a module adds ids with `Core::usb_id`, `AGENTLINK_USB_IDS` replaces the list, `AGENTLINK_USB_PORT` overrides discovery |
| Baud rate | ignored (native USB) | A UART bridge needs a fixed rate on both sides |
| `hello` retry period | about 3 s | Any period works; the daemon answers every `hello` |
