---
id: 20261207-6344
title: ota: patch fallback only for patch refusals; wait through the trial
status: fixed
severity: med
area: daemon
platforms: any
owner: claude-cloud@cloud
created: 2026-12-07T17:18:38Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
gh:
---

## Summary

Hardware round on the reader: a delta whose rebuilt image failed validation fell back to a 10-minute whole image that fails the same way; the CLI gave up 90 s after the restart, so a rollback at the end of the 5-minute trial was never reported. Fix: fall back only on patch reasons; wait up to 7 min for the hello; doc the BLE speed limit (host-bound, ~10 KB/s on a UART controller at default baud).

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1300)
- git: 1a82b2f+dirty claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-07T17:18:39Z · claude-cloud@cloud · linux-x86_64 · 1a82b2f+dirty: filed
- 2026-12-07T17:18:41Z · claude-cloud@cloud · linux-x86_64 · 1a82b2f+dirty: claimed
- 2026-12-07T18:59:21Z · claude-cloud@cloud · linux-x86_64 · 1a82b2f+dirty: fixed: patch_refusal() limits the delta fallback; the CLI waits up to 7 min through the trial; README/PROTOCOL updated; checks: cargo test ota::, lint_rust ok
    - agent: claude-cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1300)
    - git: 1a82b2f+dirty claude/current-overview-status-3her9f
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
