# protocol/conformance

A conformance runner for agentlink devices. It plays the daemon's side of one WebSocket link and
walks the device under test through the base protocol, step by step, printing `PASS` or `FAIL` for
each. Use it while building a device ([Build a device](../../docs/guide/build-a-device.md)).

## Run

```sh
uv run protocol/conformance/conformance.py                         # wait for a device on 127.0.0.1:7878
uv run protocol/conformance/conformance.py --listen 127.0.0.1:7990  # another port
uv run protocol/conformance/conformance.py --connect ws://127.0.0.1:7979/   # dial a device that listens
```

Point the device at the runner as it would point at `agentlinkd`. Stop a daemon of your own that
holds the port first, or use `--listen` with another one. The runner waits `--answer-timeout`
seconds (30) for each answer, so a person can approve on a real device. Exit status: 0 when every
step passed, 1 when any failed, 2 on bad usage.

## Steps

| Step | Passes when |
|---|---|
| `hello` | The first message is a well-formed `hello`: `proto` is `[0, minor]`, `dev` has class, board, fw and an 8-byte uid, `caps` has the required keys, `feats` (key 8) holds only flags 0-8, which a daemon before 0.25 can read, `feats_more` (key 10), if sent, is a list of unsigned integers (unknown numbers are fine), and `tc` (key 12, proto 0.33), if sent, is a charset 0-1 and limits of at least one byte |
| `welcome` | After `welcome` the device still answers `ping` with `pong` |
| `snapshot` | Same, after the `snapshot_two` vector |
| `delta` | Same, after the `session_delta_done` vector |
| `attention` | The device answers the `attention_approval` request (its expiry moved into the future) with `approve`, `deny` or `reply` |
| `answer` | The answer is one `acts` offers, names the request's `rid` and `sid`, and an approve carries `hold_ms` of at least 1000 |
| `unknown` | It survives a delta with unknown keys, an envelope with an unknown key and the unassigned types 31, 63 and 95 |
| `unclaimed` | It survives one message of each extension it did not claim in `feats` or `feats_more` (voice 4, debug 6, keys 8) |
| `resync` | After a fresh `snapshot` with only session 3, it answers a request on session 3 |
| `envelopes` | Everything it sent was a binary CBOR envelope `{0: type, 1: id, 3: body}`, with ids that only go up (a new `hello` restarts them) |

"Survives" means the link stays up and the next `ping` gets a `pong`. Dropping a message it cannot
decode is allowed: the StopWatch's decoder drops a message with a key it does not know.

Not checked yet: that the device decodes every base vector exactly, and the gates of the extensions
it claims. Both follow the protocol split into a base and extensions (SPLIT.md §3.3).

## Against the StopWatch simulator

The simulator dials `ws://127.0.0.1:7878/`, so run the runner on that port and let a script hold
Approve on each request as it comes (coordinates from the StopWatch's `simulator/scripts/approve_hold.txt`):

```sh
cat > /tmp/approve.txt <<'EOF'
wait 2500
hold 233 282 1500
wait 2500
hold 233 282 1500
wait 4000
quit
EOF
uv run protocol/conformance/conformance.py --answer-timeout 15 &
build/sim/agentlink_sim --headless --script /tmp/approve.txt
```

All ten steps pass (2026-12-04). The simulator claims every extension, so `unclaimed` sends nothing.

## Files

| File | Concern |
|---|---|
| `conformance.py` | The runner. `VECTORS` at its top is where it looks up the shared vectors, by name, in any subdirectory |

Dependencies are declared in the script (`cbor2`, `websockets`). It follows
[python.md](../../docs/conventions/python.md) and S-TOOL-01 in
[structure.md](../../docs/conventions/structure.md). Its own end-to-end test is
`daemon/tools/device_ws_e2e.py`, which runs it against `examples/device-ws`.
