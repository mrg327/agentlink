---
id: 20261205-7dce
title: Text capability: devices declare charset and field limits
status: fixed
severity: med
area: protocol
platforms: all
owner: copilot-opus@work-mac
created: 2026-12-05T05:49:00Z
reporter: claude-code/cloud@cloud
reported_on: linux-x86_64
verified_on: macos-arm64
gh: https://github.com/mrg327/agentlink/issues/28
---

## Summary

Plan: docs/agentlink/PLAN.md in mrg327/crosspoint-agentlink (CrossPoint e-ink readers as a second device). Core cuts titles, questions, options and session text to watch-sized limits and the watch's Latin-1 font set (agentlink-core/src/text.rs, agentlink-proto/src/limits.rs, broker.rs text::fit), listed in SPLIT.md 3.11 as watch leftovers. Add a capability in hello (charset class and per-field limits, within today's wire maxima or a raised base) so a reader with an 800x480 screen and Unicode fonts gets more text; today's limits stay the default for devices that do not declare it.

## Environment (reporter)

- agent: claude-code/cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
- git: fccf900 claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-05T05:49:01Z · claude-code/cloud@cloud · linux-x86_64 · fccf900: filed
- 2026-12-15T20:20:20Z · claude-cloud@cloud · linux-x86_64 · d4ca12e: mirrored to https://github.com/mrg327/agentlink/issues/28
- 2026-12-15T20:52:23Z · copilot-opus@work-mac · macos-arm64 · b416656+dirty: claimed
- 2026-12-15T20:52:23Z · copilot-opus@work-mac · macos-arm64 · b416656+dirty: caps.tc (base key 12), proto 0.33: charset + per-field UTF-8 byte limits, clamped to 4x default; GitHub #28
- 2026-12-15T20:52:23Z · copilot-opus@work-mac · macos-arm64 · b416656+dirty: fixed: branch matthew-ghere-vwusa-text-capability-28; checks: cargo test (core 502 ok; shell_init + 2 smoke fail same on base), fmt, format lint protocol
    - agent: copilot-opus
    - host: work-mac
    - platform: macos-arm64
    - os: macOS 26.5 (Darwin 25.5.0)
    - git: b416656+dirty matthew-ghere-vwusa-text-capability-28
    - toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74
