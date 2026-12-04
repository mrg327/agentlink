# Agent guide: StopWatch

The watch as an agentlink device. Paths in the guides below are relative to this directory; run
`scripts/check` and `scripts/issue` from core's root, as the root [AGENTS.md](../../AGENTS.md) says.

## Per-component guides

[firmware](firmware/AGENTS.md), [simulator](simulator/AGENTS.md), [atlas](atlas/AGENTS.md),
[bench](bench/AGENTS.md). The crates under `daemon/crates/` follow core's
[daemon guide](../../daemon/AGENTS.md).

## Checks

```sh
scripts/check sim atlas      # simulator/, firmware core, atlas/, index.html
scripts/check daemon         # the crates in daemon/crates/ (core's workspace)
scripts/check structure      # also design/mote/gen.py --check and scripts/watch_buffers.py
. ~/esp/esp-idf/export.sh && scripts/check firmware
uv run --with cbor2 --with websockets python devices/stopwatch/daemon/tools/ota_e2e.py "$PWD"
```

## Rules for this directory

- **Glyphs over words** on every watch screen (root `README.md` Principles 4,
  [UI-V3](docs/design/UI-V3.md) §1.7).
- Core never reads this directory (S-DEV-01): put the watch's code, docs and tools here, and give
  core only what every device needs.
- Commit subjects use the component's area (`firmware`, `sim`, `atlas`, `bench`, `board`), or
  `stopwatch` for a change across the device ([changes.md](../../docs/conventions/changes.md)).
