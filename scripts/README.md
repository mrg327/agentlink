# scripts

Repo-wide entry points, run from the repository root. The StopWatch's own scripts (`atlas`,
`fetch_docs.py`, `watch_buffers.py`) are in [its `scripts/`](../devices/stopwatch/README.md).

| Path | What it does |
|---|---|
| `check` | The one entry point for checks: `scripts/check [AREA...] [--changed] [--list] [--fail-fast]`; areas `sim daemon protocol atlas firmware docs` ([conventions](../docs/conventions/README.md)) |
| `check.d/` | The scripts `check` runs beside the build tools (formatting, links, commit messages, structure) |
| `hooks/` | Git hooks: `commit-msg` checks the message ([changes.md](../docs/conventions/changes.md) §5); install once with `git config core.hooksPath scripts/hooks` |
| `issue` | The shared work log: `new`, `list`, `show`, `claim`, `log`, `close`, `reopen`, `env` ([issues/README.md](../issues/README.md)) |
| `device-root` | The device root the checks build: `devices/stopwatch`, where its `firmware/`, `simulator/`, `atlas/` and crates live ([SPLIT.md](../docs/design/SPLIT.md) §3.4); `AGENTLINK_DEVICE_ROOT` overrides it. Read by `check`, `check.d/*.py` and `protocol/tools/gen_names.py`; the only core file that names the device (S-DEV-01) |

## Test

```sh
scripts/check --list      # the exact command behind each area
scripts/check --changed   # the areas your branch touches
```

## Rules

- S-NEW-06: a script run from the root goes here; a helper for one component goes in its `tools/`.
- S-TOOL-01: a Python script is one file, run with `uv run` (PEP 723) or `python3` (stdlib only); it
  never imports another component's Python. Follow [python.md](../docs/conventions/python.md).
- Shell scripts run under bash 3.2 too (the macOS system bash), as `check` does.
