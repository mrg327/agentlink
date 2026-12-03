---
id: 20261203-3a9c
title: shell init breaks on macOS bash 3.2 (array PROMPT_COMMAND, negative index)
status: fixed
severity: med
area: daemon
platforms: macos
owner: copilot-app/opus@mac-work
created: 2026-12-03T22:34:54Z
reporter: copilot-app/opus@mac-work
reported_on: macos-arm64
verified_on: macos-arm64
gh:
---

## Summary

The bash snippet from shell_init.rs used array PROMPT_COMMAND and ${a[-1]}, which need bash 5.1 / 4.3; macOS /bin/bash is 3.2, so the shell_init tests fail there and the snippet errors in a stock macOS bash.

## Environment (reporter)

- agent: copilot-app/opus
- host: mac-work
- platform: macos-arm64
- os: macOS 26.5 (Darwin 25.5.0)
- git: 6259a4c+dirty matthew-ghere-vwusa-copilot-desktop-compat
- toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74

## Log

- 2026-12-03T22:34:55Z · copilot-app/opus@mac-work · macos-arm64 · 6259a4c+dirty: filed
- 2026-12-03T22:34:59Z · copilot-app/opus@mac-work · macos-arm64 · 6259a4c+dirty: claimed
- 2026-12-03T22:35:13Z · copilot-app/opus@mac-work · macos-arm64 · 665b25a: fixed: efc38a8; shell_init tests 9/9 on bash 3.2; checks format structure docs atlas pass; daemon lint (clippy 1.95, mac+windows targets) no new findings
    - agent: copilot-app/opus
    - host: mac-work
    - platform: macos-arm64
    - os: macOS 26.5 (Darwin 25.5.0)
    - git: 665b25a matthew-ghere-vwusa-copilot-desktop-compat
    - toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, rustc 1.99.1, cargo 1.99.1, sdl2 2.32.74
