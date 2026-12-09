---
id: 20261209-4f27
title: Drain log run A': spans lost while linked, sleep span levels, span clock
status: claimed
severity: high
area: daemon
platforms: any
owner: claude-cloud@cloud
created: 2026-12-09T08:06:43Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on:
gh:
---

## Summary

Run A' on the X4 Pro (reader 77965951, core 5a6d62e; issue 20261207-8b77, log of 2026-12-09T07:44Z) found:

1. Boot 1's spans seq 5-9 (unplugged, linked over BLE) never reached the daemon and were never
   backfilled; seq 0-4 (charging) arrived live, seq 10 and boot 2 arrived as backfill.
2. The reader deep-slept 21 min after unplug with Time to Sleep at Never (the owner slept it by hand).
3. The first span of a wake lumps the deep sleep with 5 min awake; a charger-caused wake has no
   end level for the sleep, and `agentlink power` drops the whole span (deep time included) as plugged.
4. The reader's span clock puts the sleep 7-9 min before the daemon saw the link drop.

Work: find the cause of 1 on both sides with a host test, close a sleep span at the wake reading,
mark a charger-tainted end level unknown, re-sync the span clock from every welcome, and have the
daemon and `agentlink power` prefer the receive time of live spans and keep deep-sleep time.
Reader side in the crosspoint fork (feat/agentlink-mvp); core side in
daemon/crates/agentlink-core/src/power.rs, device.rs, agentlink-proto/src/powerlog.rs and
daemon/crates/agentlink/src/power.rs.

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1422)
- git: 663aaee claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-09T08:06:59Z · claude-cloud@cloud · linux-x86_64 · 663aaee: filed
- 2026-12-09T08:07:02Z · claude-cloud@cloud · linux-x86_64 · 663aaee: claimed
