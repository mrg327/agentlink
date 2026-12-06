---
id: 20261205-8702
title: Generic BLE transport in core
status: fixed
severity: med
area: daemon
platforms: any
owner: claude-cloud@cloud
created: 2026-12-05T07:50:13Z
reporter: claude-code/cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
gh:
---

## Summary

Rest of 20261205-9e39: the BLE transport (fragmentation, seen list, pairing hooks) is still in the StopWatch's agentlink-stopwatch. Move it into agentlink-core like USB (a cargo feature, a standard agentlink service UUID, name prefix and UUIDs as parameters), with the trust list and agentlink pair working for every device; links are already claimed by DeviceModule::claims (SPLIT.md 3.13). StopWatch behaviour unchanged.

## Environment (reporter)

- agent: claude-code/cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
- git: a62f913 worktree-agent-a7300606c88c1c167
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-05T07:50:13Z · claude-code/cloud@cloud · linux-x86_64 · a62f913: filed
- 2026-12-06T03:09:55Z · claude-cloud@cloud · linux-x86_64 · 6251649: claimed
- 2026-12-06T03:51:45Z · claude-cloud@cloud · linux-x86_64 · e799da4: fixed: core 1830cfc, edf12c9, e799da4; StopWatch feat/core-ble acab481, a793e67 (issue 20261206-552e). Checks: core --changed format structure docs lint protocol daemon PASS, commits FAIL only on 12f4a36 already on main; StopWatch format structure commits lint daemon sim PASS. Not run: real BLE with an adapter, firmware builds.
    - agent: claude-cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
    - git: e799da4 claude/current-overview-status-3her9f
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
