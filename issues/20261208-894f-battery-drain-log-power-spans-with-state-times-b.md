---
id: 20261208-894f
title: Battery-drain log: power spans with state times, backfill, agentlink power attribution (proto 0.29)
status: fixed
severity: med
area: protocol
platforms: any
owner: claude-cloud@cloud
created: 2026-12-08T16:39:00Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
gh:
---

## Summary

The owner wants to tell what drained the e-ink reader's battery while it was off the charger.
The reader keeps 5-minute power spans in durable storage, sends each live while linked, and
backfills unsent ones at the next link.

Protocol 0.29 extends `power` (ext/power.cddl, type 27) with optional keys 15-29: hi, pnl, lt,
ltp, drf, tch, rd, ag, radio, t, boot, rst, bf, mv0, pct0. (boot, seq) identifies a span.

Daemon: accept `power` from any feature_power device; append the new fields to
power-reports.csv (new columns at the end, old files still read), record the receive time,
dedupe on (device, boot, seq), estimate t for t=0 spans from neighbours of the same boot.

CLI: `agentlink power` per-span table over the last unplugged stretch, summary (%, mV, hours,
%/h), grouped %/h by condition, a least-squares per-state cost when there is enough data, and
gap flags (missing seq, power-on or brownout resets).

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1362)
- git: 27a0aa7 claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-08T16:39:11Z · claude-cloud@cloud · linux-x86_64 · 27a0aa7: filed
- 2026-12-08T16:39:14Z · claude-cloud@cloud · linux-x86_64 · 27a0aa7: claimed
- 2026-12-08T23:51:00Z · claude-cloud@cloud · linux-x86_64 · 6d3de4f: Coordinator's reader points applied: the backfill vector puts awake time in on (4d7bb6f); every power from a 0.29+ device that claims feature_power is answered: ok once stored (a duplicate too), internal when the log write fails. Core's agentlink power now shadows the StopWatch's agentlink-power, which still runs by that name.
- 2026-12-08T23:51:00Z · claude-cloud@cloud · linux-x86_64 · 6d3de4f: fixed: commits 666b6a7, 4d7bb6f, 6d3de4f; checks: scripts/check --changed (format structure docs lint protocol daemon PASS; commits FAIL only on the older main commit 12f4a36), scripts/check protocol daemon PASS, lint_rust 574 = baseline, cargo fmt clean. Not verified on hardware.
    - agent: claude-cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1362)
    - git: 6d3de4f claude/current-overview-status-3her9f
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
