# WebSocket binding: one binary frame per message

How one protocol message (one CBOR `envelope`, [`../agentlink.cddl`](../agentlink.cddl)) travels over
a WebSocket (RFC 6455). Used by the simulator and by development devices on the same machine as the
daemon. Implemented by the daemon (`daemon/crates/agentlink-core/src/ws.rs`), the simulator
(`devices/stopwatch/simulator/src/sim_ws.c`, `sim_link.c`) and the Atlas's mock daemon (`devices/stopwatch/atlas/js/proto/mock-daemon.js`).

## Connection

- The **daemon is the server**, the device the client. The daemon listens on `127.0.0.1:7878`
  (`AGENTLINK_WS_ADDR` changes it) and never on another interface (PROTOCOL.md §8.4).
- The device opens `ws://127.0.0.1:7878/` with a plain RFC 6455 handshake (`GET / HTTP/1.1`,
  `Upgrade: websocket`, `Sec-WebSocket-Key`, version 13). No subprotocol, no extensions
  (no `permessage-deflate`). The daemon closes a connection whose handshake takes more than 5 s.

## Frames

- Each protocol message is **one binary data frame** (opcode `0x2`) whose payload is the encoded
  `envelope`, at most 4096 bytes. No COBS, CRC or fragment header: WebSocket already delimits and
  checks frames. As RFC 6455 requires, the client masks its frames and the server does not.
- A receiver ignores text frames (they are not protocol) and answers WebSocket pings as RFC 6455
  says. A close frame, or the TCP connection dropping, ends the link.
- A sender may split a message into continuation frames, but neither side does; a receiver that
  accepts them reassembles before decoding.

Worked example: the `ping` vector (`vectors/base/ping.json`) from the daemon is the frame
`82 07 a3 00 0d 01 09 03 a0` (FIN, binary, length 7, unmasked).

## Link behaviour

- The device sends `hello` as soon as the socket is open; the daemon answers `welcome` and a
  `snapshot`. The protocol's liveness rule (PROTOCOL.md §3) applies; there is no extra ping.
- A WebSocket link is trusted because it is local; pairing and the trusted list apply to BLE.

## Device-specific choices

| Choice | Simulator value | Notes |
|---|---|---|
| Daemon address | `127.0.0.1:7878` | The daemon's setting (`AGENTLINK_WS_ADDR`), not the device's; a device makes it configurable |
| Path | `/` | The daemon accepts any path |
| Largest frame the device accepts | 8192 bytes | At least 4096 |
