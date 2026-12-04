# examples/device-ws

A reference agentlink device in one Python file: it speaks the base protocol to `agentlinkd` over
WebSocket, shows sessions and requests in a terminal and answers a request from the keyboard. Copy
it as the starting point for a device of your own, or read it next to the protocol. The walk-through
is [Build a device](../../docs/guide/build-a-device.md).

## Run

Start the daemon (`cargo run -p agentlinkd` in `daemon/`), then:

```sh
uv run examples/device-ws/device.py                          # dials ws://127.0.0.1:7878/
uv run examples/device-ws/device.py --auto approve --count 1  # approve one request, then exit
uv run examples/device-ws/device.py --listen 127.0.0.1:7979   # wait to be dialled instead
```

While it runs, type `a [RID]` to approve, `d [RID]` to deny, `r [RID] N` to pick option `N`, `l` to
list what it holds and `q` to quit; without `RID` the newest request is meant. To make a request
appear, start a Claude Code session with the agentlink hooks installed and let it ask for a
permission (`daemon/README.md`).

## Test

```sh
python3 daemon/tools/device_ws_e2e.py    # part of scripts/check daemon
```

The end-to-end test starts a real daemon, approves one permission request through this device, and
then runs the [conformance runner](../../protocol/conformance/README.md) against it.

## Files

| File | Concern |
|---|---|
| `device.py` | The device: `hello`, the session list from `snapshot` and `session` deltas, requests (`attention`, `clear`), answers (`cmd`, `result`), `ping` / `pong` |

## What it shows a device author

- The envelope is a CBOR map with integer keys, `{0: type, 1: id, 3: body}`, and `id` counts up on
  each side of the link (`Device.send`).
- `hello` declares no extension (`caps.feats` is empty), so the daemon sends the base protocol.
- A `snapshot` replaces the session list; a `session` delta carries `sid` and only the keys that
  changed (`Device.handle`).
- A request may be answered only as its `acts` allow, and an approval carries `hold_ms` of at least
  1000: the daemon refuses a quicker one (`Device.answer`).
- Unknown message types and keys are skipped, never an error. That is what lets this device claim
  the daemon's current minor (`PROTO`) without knowing every key it adds.

Dependencies are declared in the script (`cbor2`, `websockets`) and installed by `uv run`. It
follows [python.md](../../docs/conventions/python.md); no rule from `structure.md` binds it beyond
S-TOOL-01 (a single file run with `uv run`).
