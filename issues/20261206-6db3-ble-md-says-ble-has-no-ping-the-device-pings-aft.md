---
id: 20261206-6db3
title: ble.md says BLE has no ping; the device pings after 60 s of quiet
status: fixed
severity: low
area: docs
platforms: any
owner: claude-cloud@cloud
created: 2026-12-06T05:32:12Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
gh:
---

## Summary

protocol/transport/ble.md Liveness says BLE has no extra ping, but PROTOCOL.md §3 Liveness has the device ping after 60 s of quiet on any transport but USB (where the daemon pings). A reader that read ble.md never pinged and re-handshook every 12 s on hardware.

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
- git: 823fff6 claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-06T05:32:12Z · claude-cloud@cloud · linux-x86_64 · 823fff6: filed
- 2026-12-06T05:32:12Z · claude-cloud@cloud · linux-x86_64 · 823fff6: claimed
- 2026-12-06T05:32:27Z · claude-cloud@cloud · linux-x86_64 · c186077: fixed: commit c186077; checks docs format
    - agent: claude-cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
    - git: c186077 claude/current-overview-status-3her9f
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
