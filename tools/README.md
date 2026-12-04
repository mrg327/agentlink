# tools

Standalone developer tools, each with its own README, run from the repo root. A helper for one
component lives in that component's `tools/`; a repo-wide entry point lives in
[`scripts/`](../scripts/README.md) (structure.md S-NEW-06).

| Path | What it is |
|---|---|
| [`lint/`](lint/README.md) | The pinned ESLint and TypeScript that `scripts/check.d/lint_js.py` runs (`npm ci --prefix tools/lint`) |
| [`linux/bcm4350c0-le-fix/`](linux/bcm4350c0-le-fix/README.md) | A DKMS patch to `hci_bcm` so the BCM4350C0 Bluetooth in some MacBook Pros can make BLE connections on Linux |

The StopWatch's design board is in its repository's `tools/board/`
([README](https://github.com/mrg327/m5-stopwatch-agentlink/blob/main/tools/board/README.md)). The Linux fix is kernel C built by DKMS and is not covered by `scripts/check`.
