---
id: 20261215-0d20
title: agentlinkd --version or help starts a full daemon
status: fixed
severity: med
area: daemon
platforms: any
owner: copilot-cli/opus@mac-work
created: 2026-12-15T20:32:17Z
reporter: copilot-cli/opus@mac-work
reported_on: macos-arm64
verified_on: macos-arm64
gh:
---

## Summary

`agentlinkd` ignores its arguments, so `agentlinkd --version` or `agentlinkd help` starts a
default-home daemon: beside the service it fails to bind 7878 and exits, after leaving voice
self-test WAVs in the home's voice/ and trace lines. It should print and exit for
--version/-V and --help/-h/help, and refuse any other argument, before any startup side effect.

## Environment (reporter)

- agent: copilot-cli/opus
- host: mac-work
- platform: macos-arm64
- os: macOS 26.5 (Darwin 25.5.0)
- git: b416656+dirty matthew-ghere-vwusa-pair-empty-entries-cli-args
- toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74

## Log

- 2026-12-15T20:32:18Z · copilot-cli/opus@mac-work · macos-arm64 · b416656+dirty: filed
- 2026-12-15T20:32:21Z · copilot-cli/opus@mac-work · macos-arm64 · b416656+dirty: claimed
- 2026-12-15T20:51:46Z · copilot-cli/opus@mac-work · macos-arm64 · 6a2505a: fixed: commit 6a2505a; cargo test -p agentlinkd (3 unit + smoke arguments_exit_before_the_daemon_starts, 4/4 smoke with a short CARGO_TARGET_DIR); scripts/check format PASS; verified on macos
    - agent: copilot-cli/opus
    - host: mac-work
    - platform: macos-arm64
    - os: macOS 26.5 (Darwin 25.5.0)
    - git: 6a2505a matthew-ghere-vwusa-pair-empty-entries-cli-args
    - toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74
