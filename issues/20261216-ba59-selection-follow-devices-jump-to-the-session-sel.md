---
id: 20261216-ba59
title: Selection follow: devices jump to the session selected on another (proto 0.34)
status: fixed
severity: med
area: protocol
platforms: any
owner: copilot-app@mac-work
created: 2026-12-16T21:05:15Z
reporter: copilot-app@mac-work
reported_on: macos-arm64
verified_on: macos-arm64
gh:
---

## Summary

A device reports the session the user selects (cmd view, op 23); the daemon keeps one selection and sends sel (type 29) to the other devices at proto >= 0.34. Last selection wins, no timeout, cleared when the session ends. PROTOCOL.md 6k.

## Environment (reporter)

- agent: copilot-app
- host: mac-work
- platform: macos-arm64
- os: macOS 26.5 (Darwin 25.5.0)
- git: c98ee91+dirty matthew-ghere-vwusa-cross-device-session-follow
- toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74

## Log

- 2026-12-16T21:05:15Z · copilot-app@mac-work · macos-arm64 · c98ee91+dirty: filed
- 2026-12-16T21:05:15Z · copilot-app@mac-work · macos-arm64 · c98ee91+dirty: claimed
- 2026-12-16T21:05:15Z · copilot-app@mac-work · macos-arm64 · c98ee91+dirty: proto 0.34 cmd view + sel, daemon selection in registry/sel.rs, tests in device.rs and sel.rs
- 2026-12-16T21:05:57Z · copilot-app@mac-work · macos-arm64 · 4e52a8a: fixed: commit 4e52a8a; checks format structure docs lint protocol PASS; cargo test agentlink-core/proto pass
    - agent: copilot-app
    - host: mac-work
    - platform: macos-arm64
    - os: macOS 26.5 (Darwin 25.5.0)
    - git: 4e52a8a matthew-ghere-vwusa-cross-device-session-follow
    - toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74
