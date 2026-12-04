---
id: 20261204-c847
title: Split stage 3: move the StopWatch under devices/stopwatch
status: fixed
severity: med
area: docs
platforms: all
owner: claude-code/cloud@cloud
created: 2026-12-04T17:59:15Z
reporter: claude-code/cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
gh:
---

## Summary

Stage 3 of docs/design/SPLIT.md, parent 20261204-70c6: move firmware, simulator, bench, board, the device crate and docs; rule 'core never reads devices/' at zero.

## Environment (reporter)

- agent: claude-code/cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
- git: c6bc1f5 claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-04T17:59:15Z · claude-code/cloud@cloud · linux-x86_64 · c6bc1f5: filed
- 2026-12-04T19:15:15Z · claude-code/cloud@cloud · linux-x86_64 · 0e617b4: claimed
- 2026-12-04T19:49:08Z · claude-code/cloud@cloud · linux-x86_64 · 3171b9a+dirty: Stage 3 built: devices/stopwatch holds firmware, simulator, bench, Atlas, design, tools/board, scripts, OTA fixtures, its four crates (agentlink-stopwatch, agentlink-delta, agentlinkd-stopwatch, agentlink-stopwatch-cli) and its docs. CLI runs agentlink-<name> (git-style); S-DEV-01 at zero. Checks: format structure docs lint protocol atlas daemon sim firmware pass, except the known lint_py mypy on copilot_desktop_e2e.py and commits on 12f4a36; e2e: all pass but presence_e2e (systemd-inhibit). As built in SPLIT.md 3.11.
- 2026-12-04T19:49:55Z · claude-code/cloud@cloud · linux-x86_64 · fc6290f: fixed: commits 1d745e8 (move only), 7350f25, fdfc66a, 3171b9a, fc6290f; checks format structure docs protocol atlas daemon sim firmware pass, lint passes but for the known mypy on copilot_desktop_e2e.py, commits but for 12f4a36; e2e all pass but presence_e2e (systemd-inhibit)
    - agent: claude-code/cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
    - git: fc6290f worktree-agent-a7d01abb9d4caeb84
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
