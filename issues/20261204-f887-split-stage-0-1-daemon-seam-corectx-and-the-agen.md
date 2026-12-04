---
id: 20261204-f887
title: Split stage 0-1: daemon seam, CoreCtx and the agentlink-stopwatch crate
status: fixed
severity: med
area: daemon
platforms: all
owner: claude-code/cloud@cloud
created: 2026-12-04T17:59:14Z
reporter: claude-code/cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
gh:
---

## Summary

Stages 0 (daemon part) and 1 of docs/design/SPLIT.md, parent 20261204-70c6.

## Environment (reporter)

- agent: claude-code/cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
- git: c6bc1f5 claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-04T17:59:15Z · claude-code/cloud@cloud · linux-x86_64 · c6bc1f5: filed
- 2026-12-04T18:05:18Z · claude-code/cloud@cloud · linux-x86_64 · f02ad90: claimed
- 2026-12-04T18:14:06Z · claude-code/cloud@cloud · linux-x86_64 · 73c9604+dirty: stage 0: limits::cut in agentlink-proto; ota owns FW_MINOR; the watch's buffer sizes come from a fixture kept equal to the firmware by scripts/check.d/watch_buffers.py (structure area), so the daemon no longer include_str!s firmware sources
- 2026-12-04T18:23:39Z · claude-code/cloud@cloud · linux-x86_64 · 38a1ab2+dirty: core library: agentlinkd's code moves to crates/agentlink-core (lib); agentlinkd is a thin main around agentlink_core::run, per the owner's ask that other devices build on core without forking it. Transport/Link and the device text rules (text::fit) are core's public API
- 2026-12-04T18:46:46Z · claude-code/cloud@cloud · linux-x86_64 · df5863b+dirty: C3: DeviceModule seam in agentlink-core (module.rs, ctx.rs: CoreCtx replaces Shared); agentlink-stopwatch crate holds usb, ble, pairing, trust, ota, fwcache, power, bench, watchtext; agentlinkd thin main with feature stopwatch; CLI device commands behind its stopwatch feature. Tests: workspace green, -p agentlinkd --no-default-features green, e2e all pass but presence_e2e (fails at baseline here: systemd-inhibit).
- 2026-12-04T18:51:31Z · claude-code/cloud@cloud · linux-x86_64 · d8e5116+dirty: Merged claude/current-overview-status-3her9f (protocol contract, device kit): vector paths, build-a-device guide and SPLIT §3.10 follow the built Core API. Checks: format, structure, docs, protocol, daemon (incl. device_ws_e2e) pass; lint fails only on copilot_desktop_e2e.py mypy (from main).
- 2026-12-04T19:13:59Z · claude-code/cloud@cloud · linux-x86_64 · 54eccf9: fixed: agentlink-core library, DeviceModule, agentlink-stopwatch crate; cargo test --workspace and --no-default-features pass; e2e pass (presence_e2e fails as before)
    - agent: claude-code/cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
    - git: 54eccf9 claude/current-overview-status-3her9f
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
