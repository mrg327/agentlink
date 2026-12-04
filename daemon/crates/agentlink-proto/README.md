# agentlink-proto

The wire types and CBOR codec (`minicbor`, integer keys) on the daemon side. They mirror the
normative [`protocol/agentlink.cddl`](../../../protocol/agentlink.cddl) field for field, and serialise
to JSON with the symbolic names the trace and `agentlink decode` print. Semantics:
[PROTOCOL.md](../../../docs/design/PROTOCOL.md).

## Build and test

```sh
scripts/check daemon protocol            # the crate, then the vectors it must round-trip
cargo test -p agentlink-proto            # from daemon/: tests/vectors.rs reads protocol/vectors
```

| File | Concern |
|---|---|
| `src/lib.rs` | The `PROTO` version and the public API |
| `src/envelope.rs` | `Envelope::{to_bytes, from_bytes}`, `Message` (unknown types kept as `Unknown`) |
| `src/body.rs` | Message bodies, in CDDL key order |
| `src/enums.rs`, `src/messages.rs` | Enums and the message table, generated from the CDDL by `protocol/tools/gen_names.py` (PROTO-27). Do not edit |
| `src/enum_impls.rs` | Methods on the generated enums (Claude Code's names) |
| `src/battery.rs` | The LiPo voltage curve and the power log's columns ([POWER.md](../../../docs/design/POWER.md)) |
| `tests/vectors.rs` | Round trip of every vector in `protocol/vectors/base` and `vectors/ext/*` (the daemon claims every extension) |

## Rules that bind it

- S-CRATE-01 / RS-5: depends on no workspace crate. RS-26: no `unsafe`.
- PROTO-15: fields are declared in key order, so they encode in ascending key order.
- PROTO-17: a minor bump changes `PROTO` here together with the CDDL, `link_tx.c` and the gate in
  `agentlink-core/src/device.rs` ([protocol.md](../../../docs/conventions/protocol.md)).
- Enum and message names are generated (`python3 protocol/tools/gen_names.py`, checked by `scripts/check
  protocol`); the bodies are a hand-kept mirror of the CDDL that the vectors hold together.
