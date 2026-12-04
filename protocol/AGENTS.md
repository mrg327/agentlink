# Agent guide: protocol

The wire protocol between the daemon and any device, and the public contract a device author reads:
`agentlink.cddl` (the base), `ext/*.cddl` (extensions), `transport/`, vectors (`vectors/base`,
`vectors/ext/<ns>`) and fixtures. See [README.md](README.md) and [docs/design/PROTOCOL.md](../docs/design/PROTOCOL.md).

Follow [docs/conventions/protocol.md](../docs/conventions/protocol.md) (Python tools:
[python.md](../docs/conventions/python.md)).

## Build and test

```sh
scripts/check protocol
# = python3 protocol/tools/gen_names.py --check && uv run protocol/tools/validate_vectors.py \
#   && uv run protocol/tools/gen_vectors.py && git diff --exit-code protocol/vectors
scripts/check daemon                      # the Rust crate and the template, against the vectors
```

## Where new code goes

A new message or key follows S-NEW-03 in
[structure.md](../docs/conventions/structure.md), in order: `agentlink.cddl` or the extension's
`ext/<ns>.cddl`; `python3 tools/gen_names.py`; a vector in `tools/gen_vectors.py` (an extension hook
on a base message goes in `VECTOR_NS`) and regenerated `vectors/`; the `agentlink-proto` crate;
`agentlink-core/src/device.rs`; `docs/design/PROTOCOL.md`. Then each device, in its own repository,
moves its core pin, regenerates its codec (the StopWatch: `regen.sh`, `link_rx.c` / `link_tx.c`,
its Atlas facts) and handles the message.

## Gotchas

- **The device's zcbor decoder rejects unknown keys** and unknown enum values: it drops the whole
  message. Every new field needs a proto minor bump (PROTO-16, PROTO-17) and a daemon gate on the
  peer's minor (PROTO-20). New keys are optional (`? n =>`, PROTO-21).
- Encode map keys in ascending order (PROTO-15); the device reads maps in schema order.
- **Regenerate both** the vectors (`gen_vectors.py`) and the zcbor codec (`regen.sh`) and commit
  them with the CDDL. Never edit generated output by hand (PROTO-26).
- Number ranges (PROTO-13): types 1-31 base, 32-63 extensions, 64-95 debug; the same for `cmd`
  ops; `caps` keys and feature flags 0-31 base, 32-63 extensions.
- Feature flags 0-8 go in `caps.feats` (key 8), which a daemon before 0.25 decodes as a closed
  enum, and never anything else; flags 9 and up go in `caps.feats_more` (key 10), an open list of
  uints, never decoded as a closed enum. A receiver unions the two (PROTO-13b).
- The base must validate alone (`validate_vectors.py` checks `vectors/base` against it): an
  extension's type used in a base map is a `$socket` the extension fills.
- Never reuse or renumber a type, key or enum value (PROTO-12).
- zcbor 0.9.1 needs `cbor2<5.7`, bounded arrays and no `&( … )` enums ([README.md](README.md)).
