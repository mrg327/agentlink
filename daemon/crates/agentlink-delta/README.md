# agentlink-delta

Delta firmware updates: a detools sequential patch (bsdiff, heatshrink-compressed) in the format a
device's detools decoder applies (the StopWatch vendors one). `agentlink-core`'s OTA uses it
([PROTOCOL.md](../../../docs/design/PROTOCOL.md) §6c; the StopWatch's
[FIRMWARE.md](https://github.com/mrg327/m5-stopwatch-agentlink/blob/main/docs/design/FIRMWARE.md) §9).
Moved from the StopWatch's repository (issue 20261207-df9a): pure logic, no daemon state, async or IO.

## Build and test

```sh
scripts/check daemon                     # fmt, clippy -D warnings, cargo test --workspace
cargo test -p agentlink-delta            # from daemon/: compares against protocol/fixtures/ota
cargo run --release -p agentlink-delta --example delta -- create BASE NEW PATCH
```

| Path | Concern |
|---|---|
| `src/lib.rs` | Patch layout, `WINDOW_SZ2` / `LOOKAHEAD_SZ2`, create and apply |
| `src/bsdiff.rs`, `src/heatshrink.rs` | The diff and the compressor |
| `examples/delta.rs` | Make or apply a patch from the command line, with timing |
| `THIRD_PARTY.md` | Licences of the algorithms it ports |

## Rules that bind it

- S-CRATE-01 / RS-5: a leaf, depends on no workspace crate. RS-26: no `unsafe`.
- Patches are byte-identical to detools 0.53.1 with heatshrink 11/10; the test checks
  `protocol/fixtures/ota/rust.patch`, regenerated with `uv run protocol/fixtures/ota/gen.py`.
