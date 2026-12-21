---
id: 20261218-9715
title: daemon: narrator lines spoken on the watch (agent mode Phase 1, ext say)
status: fixed
severity: med
area: daemon
platforms: any
owner: copilot-app@mac-work
created: 2026-12-18T18:25:47Z
reporter: copilot-app@mac-work
reported_on: macos-arm64
verified_on: macos-arm64
gh:
---

## Summary

Adopt the StopWatch's provisional say extension (say_start, say, say_end, said) in core as proto 0.37, renumbered to PROTO-13 ranges, and send routed narrator lines to linked devices that claim feature_say: 16 kHz IMA ADPCM, chunk flow control, cancel on settle, Mac playback fallback when no device takes the line. Follows 20261218-3f98.

## Environment (reporter)

- agent: copilot-app
- host: mac-work
- platform: macos-arm64
- os: macOS 26.5 (Darwin 25.5.0)
- git: 3f7db28 matthew-ghere-vwusa-agent-voice
- toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74

## Log

- 2026-12-18T18:25:47Z · copilot-app@mac-work · macos-arm64 · 3f7db28: filed
- 2026-12-18T18:25:47Z · copilot-app@mac-work · macos-arm64 · 3f7db28: claimed
- 2026-12-18T18:39:32Z · copilot-app@mac-work · macos-arm64 · 6eeb977: fixed: commits 5459c52 6eeb977; checks format structure docs lint protocol PASS, cargo test core+proto+hook --no-fail-fast all pass
    - agent: copilot-app
    - host: mac-work
    - platform: macos-arm64
    - os: macOS 26.5 (Darwin 25.5.0)
    - git: 6eeb977 matthew-ghere-vwusa-agent-voice
    - toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74
