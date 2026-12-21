---
id: 20261217-f3a5
title: Tidy: per-device clear of resting sessions (cmd tidy, proto 0.36)
status: fixed
severity: med
area: daemon
platforms: any
owner: copilot-app@mac-work
created: 2026-12-17T18:02:43Z
reporter: copilot-app@mac-work
reported_on: macos-arm64
verified_on: macos-arm64
gh:
---

## Summary

Owner: after many sessions a device's list is crowded; a per-device way to clear it so it repopulates with running sessions. cmd op 25 tidy hides resting sessions for the sending device (by hello uid) until they work, ask or are selected.

## Environment (reporter)

- agent: copilot-app
- host: mac-work
- platform: macos-arm64
- os: macOS 26.5 (Darwin 25.5.0)
- git: 0d3f880 matthew-ghere-vwusa-session-tidy
- toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74

## Log

- 2026-12-17T18:02:43Z · copilot-app@mac-work · macos-arm64 · 0d3f880: filed
- 2026-12-17T18:02:43Z · copilot-app@mac-work · macos-arm64 · 0d3f880: claimed
- 2026-12-17T18:10:34Z · copilot-app@mac-work · macos-arm64 · c1832f4: fixed: commit c1832f4; checks format structure docs lint protocol PASS; cargo test core/proto/hook --no-fail-fast PASS
    - agent: copilot-app
    - host: mac-work
    - platform: macos-arm64
    - os: macOS 26.5 (Darwin 25.5.0)
    - git: c1832f4 matthew-ghere-vwusa-session-tidy
    - toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74
