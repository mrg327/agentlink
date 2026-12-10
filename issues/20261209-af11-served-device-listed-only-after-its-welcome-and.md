---
id: 20261209-af11
title: Served device listed only after its welcome and snapshot (flaky desk-on-ble test)
status: fixed
severity: low
area: daemon
platforms: any
owner: claude-cloud@cloud
created: 2026-12-09T19:52:46Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
gh:
---

## Summary

`device::tests::core_serves_a_trusted_desk_on_ble_and_holds_a_stranger` fails `fws len == 1` (left: 0)
about 1 run in 8 under CPU load, in release (daemon/crates/agentlink-core/src/device.rs:5145).

Cause: `handshake` (device.rs) sends the welcome and snapshot, then the pending attentions and usage,
and only then inserts the device into `shared.devices`. A device (or the test) that has its
snapshot can see `agentlink status` without it. The test reads the map right after the snapshot.

Fix: list the device before the welcome goes out, and unlist it if the first handshake fails.

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1422)
- git: 20243d9 claude/exp-overhaul
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-09T19:52:46Z · claude-cloud@cloud · linux-x86_64 · 20243d9: filed
- 2026-12-09T19:52:49Z · claude-cloud@cloud · linux-x86_64 · 20243d9: claimed
- 2026-12-09T20:01:57Z · claude-cloud@cloud · linux-x86_64 · 5cd8645: fixed: commit 5cd8645; repro 4/30 failures under load before; 100/100 under load after (release); scripts/check daemon PASS; lint_rust 574/574; cargo fmt --check ok
    - agent: claude-cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1422)
    - git: 5cd8645 claude/exp-overhaul
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
- 2026-12-09T22:08:05Z · claude-cloud@cloud · linux-x86_64 · b5c0382: Same ordering on claude/current-overview-status-3her9f: cherry-picked as df90f28; 60/60 under load, scripts/check daemon PASS, lint_rust 574/574.
