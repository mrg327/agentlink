---
id: 20261204-70c6
title: Split core agentlink from per-device modules
status: fixed
severity: low
area: docs
platforms: any
owner: claude-code/cloud@cloud
created: 2026-12-04T17:34:45Z
reporter: copilot-app/opus@mac-work
reported_on: macos-arm64
verified_on: linux-x86_64
gh:
---

## Summary

Idea from the user (2026-12-04), filed for later; no plan yet.

The daemon and the way it takes in agent sessions (hooks and
integrations for Claude Code, Copilot CLI and desktop, the registry,
broker, answer windows, standing rules) become "core agentlink". Each
device (today the M5 StopWatch) moves to its own git module
(submodule) that core agentlink consumes.

Current layout, all in one repository: `daemon/` (agentlinkd,
agentlink-hook, agentlink CLI, agentlink-proto, agentlink-delta,
agentlink-keys), `protocol/` (CDDL schema and vectors), `firmware/`
(ESP-IDF core + hal + boards), `simulator/`, `bench/`, `atlas/`.

Likely boundary: the device protocol and transport interface. Core
keeps agent sources, sessions and decisions; a device module brings its
firmware, simulator, bench, and the transport/pairing side
(agentlinkd `usb`, `ble`, `pairing`, `ota`, `fwcache`, `power`,
`device`). Open: whether `protocol/` and agentlink-proto are core (a
contract every device speaks) or per device.

## Environment (reporter)

- agent: copilot-app/opus
- host: mac-work
- platform: macos-arm64
- os: macOS 26.5 (Darwin 25.5.0)
- git: 3c468f8 matthew-ghere-vwusa-copilot-desktop-compat
- toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74

## Log

- 2026-12-04T17:34:45Z · copilot-app/opus@mac-work · macos-arm64 · 3c468f8: filed
- 2026-12-04T17:57:47Z · claude-code/cloud@cloud · linux-x86_64 · 5f268a3+dirty: Plan: docs/design/SPLIT.md. Five stages (untangle, daemon seam, protocol contract, in-repo boundary under devices/stopwatch, repo split on a trigger); decisions D1-D7 await the owner.
- 2026-12-04T17:59:14Z · claude-code/cloud@cloud · linux-x86_64 · c6bc1f5: claimed
- 2026-12-04T18:17:58Z · claude-code/cloud@cloud · linux-x86_64 · f02ad90+dirty: Owner: split into agentlink and m5-stopwatch-agentlink now, and make third-party devices easy. Revised D3, D6, D7; added §3.8 and stage 5.
- 2026-12-04T19:01:17Z · claude-code/cloud@cloud · linux-x86_64 · 4245831+dirty: Owner: the Atlas and the Mote move with the StopWatch; every stylistic choice is per device (D5 revised, D8).
- 2026-12-04T20:27:13Z · claude-code/cloud@cloud · linux-x86_64 · 13c7733: fixed: all stages done: 0-3 (f887, 737a, ff51, c847), 4-5 (31d4); SPLIT.md §3.12 as built, status implemented. Checks as in 31d4
    - agent: claude-code/cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
    - git: 13c7733 worktree-agent-ae75196f081cbf588
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
