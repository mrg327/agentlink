# protocol/

The wire protocol between the agentlink daemon and any device. This directory is the public
contract: a device built outside this repository implements what is here, against a pinned
checkout of core, and needs nothing else. Semantics live in
[`docs/design/PROTOCOL.md`](../docs/design/PROTOCOL.md); the rules for names and numbers in
[`docs/conventions/protocol.md`](../docs/conventions/protocol.md).

| Path | What it is |
|---|---|
| `agentlink.cddl` | **The base** (normative): the envelope, the handshake, sessions, attention, commands, results. Every device implements it |
| `ext/<ns>.cddl` | **Extensions** (normative): `voice`, `keys`, `usage`, `fw`, `power`, `graph`, `pointer`, `debug`, `say`. A device implements the ones it claims |
| `transport/` | How a message travels: [`usb.md`](transport/usb.md) (COBS + CRC-16), [`ble.md`](transport/ble.md) (GATT, fragments), [`websocket.md`](transport/websocket.md) |
| `vectors/base/*.json` | Test vectors every codec must pass: symbolic JSON and `cbor_hex` |
| `vectors/ext/<ns>/*.json` | Test vectors of one extension, for codecs that claim it |
| `fixtures/ota/` | Firmware-update patch fixtures (extension `fw`) |
| `tools/gen_names.py` | Generates every language's names (message types, enums) from the CDDL (PROTO-27) |
| `tools/gen_vectors.py` | Regenerates `vectors/` from the symbolic definitions |
| `tools/validate_vectors.py` | Checks each vector against the base, or the base plus its extension |

## Building a device

1. **Pick a transport** and implement its framing from `transport/`. Choose your device-specific
   constants (USB VID/PID, BLE UUIDs and name, WebSocket address): each page marks them.
2. **Generate a codec** from `agentlink.cddl` plus the `ext/*.cddl` you claim. With zcbor 0.9.1 (C):

   ```sh
   uvx --with 'cbor2<5.7' --from zcbor==0.9.1 zcbor code -c core/protocol/agentlink.cddl \
       -c core/protocol/ext/voice.cddl -t envelope -d -e \
       --output-c agentlink_codec.c --output-h agentlink_codec.h
   ```

   Any CBOR library works instead; the CDDL is the schema either way.
   The StopWatch's `firmware/components/agentlink_proto/regen.sh` is a worked version (its `EXTENSIONS`
   list), in [m5-stopwatch-agentlink](https://github.com/mrg327/m5-stopwatch-agentlink).
3. **Generate the names** (message type ids, enum values) for your languages:

   ```sh
   python3 core/protocol/tools/gen_names.py --cddl core/protocol/agentlink.cddl \
       core/protocol/ext/voice.cddl --out-dir gen --lang c py js
   ```

   This writes `gen/agentlink_names.h` (`AL_MT_HELLO`, `AL_SESS_STATE_WORK`, …),
   `gen/agentlink_names.py` and `gen/names.generated.js`; `--check` fails when they are stale.
4. **Pass the vectors**: decode every `vectors/base/*.json` and every `vectors/ext/<ns>/*.json` of
   the extensions you claim, and re-encode each to the same bytes. A base-only codec rejects the
   extension vectors; that is expected.
5. **Say what you support** in `hello` (below) and handle the daemon's `welcome`, `snapshot` and
   deltas (PROTOCOL.md §3-5). Send only what the daemon's `welcome.proto` minor knows.

## What a device declares

`hello.caps` tells the daemon what to send:

- The **feature flags** (`feature` in `agentlink.cddl`) are the base groups a device supports
  (`focus`, `ack`, `approve`, `reply`, `scroll`, `badge`) and one flag per extension it claims:
  `voice`, `keys`, `ota` (extension `fw`), `power`, `pointer`, `graph`, `usage`, `debug`, `say` (32). They travel
  in two keys (PROTO-13b):
  - `feats` (key 8) holds flags 0-8 and nothing else. A daemon before 0.25 decodes it as a closed
    enum, and a device may link to several machines running different daemons.
  - `feats_more` (key 10, optional) holds flags 9 and up (`ota`, `power`, `pointer`, `graph`,
    `usage` and every later one). It is an open list: a receiver ignores a flag it does not know, so
    a new flag needs no new decoder anywhere.

  A receiver takes the two keys as one set.
- `ext` (key 9, optional) maps an extension's namespace to the minor of that extension the device
  speaks, for an extension that versions on its own; absent means each one at the protocol minor.
- `proto` is `[major, minor]`; the majors must match. The daemon sends an extension's messages only to
  a device that declares its flag (today it still gates most groups on the minor alone; per-group
  gating on the flag arrives with the next minor, docs/design/SPLIT.md §3.3).

## Number ranges

Numbers are never reused or renumbered (PROTO-12). New ones come from these ranges (PROTO-13):

| What | Base | Extensions | Debug |
|---|---|---|---|
| Message types | 1-31 | 32-63 | 64-95 |
| `cmd` ops | 0-31 | 32-63 | 64-95 |
| `caps` keys | 0-31 | 32-63 | |
| Feature flags | 0-31 | 32-63 | |

Today's extension messages (16-28) and ops (dictate 12, kb_* 13-16, pointer 20, graph 21) and flags
(voice 4, keys 8, ota 9 to usage 13) predate the ranges and keep their numbers.

## Adding to the protocol (this repository)

A new message or key follows S-NEW-03 in
[structure.md](../docs/conventions/structure.md): the CDDL (the base or its extension), a vector in
`tools/gen_vectors.py`, then:

```sh
python3 protocol/tools/gen_names.py         # names in every language (PROTO-27)
uv run protocol/tools/gen_vectors.py        # vectors into vectors/base and vectors/ext/<ns>
uv run protocol/tools/validate_vectors.py   # each vector against its CDDL
scripts/check protocol                      # all of the above, as CI runs it
```

A new extension is a new `ext/<ns>.cddl` (its messages join with `envelope /= msg_…`; a cmd argument
of its own is a `$socket` in the base, as `$pointer_arg` is), a `feature_<ns>` flag, and vectors under
`vectors/ext/<ns>/`.

## zcbor constraints on the CDDL

- Pin `cbor2<5.7` (zcbor 0.9.1 breaks with newer versions).
- No `&( name: value )` enums. Write named constants (`x = x_a / x_b`, `x_a = 0`).
- Enum labels must not collide with rule names.
- Arrays must be bounded (`[0*8 foo]`, not `[* foo]`) so that the generated C has fixed storage.
- Messages are `{ 0 => mt_<type>, hdr, 3 => body }`. The type id selects the body.
- `envelope /= …` and `$socket /= …` (used by the extensions) work in zcbor 0.9.1, in its validator
  and its code generator.
