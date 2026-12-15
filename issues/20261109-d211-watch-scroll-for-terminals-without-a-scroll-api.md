---
id: 20261109-d211
title: Watch scroll for terminals without a scroll API (Terminal.app, iTerm, Windows Terminal)
status: fixed
severity: low
area: daemon
platforms: macos,windows
owner: copilot-app/opus@mac-work
created: 2026-11-09T17:43:19Z
reporter: copilot-cli/opus@mac-work
reported_on: macos-arm64
verified_on: macos-arm64
gh: https://github.com/mrg327/agentlink/issues/18
---

## Summary

SCROLL works in kitty (wheel kitten, a059) and tmux only; other terminals return Unsupported. Possible route: synthesized OS wheel events at the terminal window (macOS CGEvent scroll-wheel, needs Accessibility permission; Windows SendInput MOUSEEVENTF_WHEEL). Must target the focused session's window only and never inject device text (DESIGN §9).

## Environment (reporter)

- agent: copilot-cli/opus
- host: mac-work
- platform: macos-arm64
- os: macOS 26.5 (Darwin 25.5.0)
- git: 32ae514 main
- toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74

## Log

- 2026-11-09T17:43:19Z · copilot-cli/opus@mac-work · macos-arm64 · 32ae514: filed
- 2026-11-10T05:19:11Z · claude-code@linux-dev · linux-x86_64 · 9d39d6d: Heads-up: per user decision 2026-11-09 the firmware SCROLL mode is being removed (issue 71da); the daemon keeps its scroll support. Watch scroll for other terminals has no device entry point after that, so this is on hold unless SCROLL returns.
- 2026-12-15T20:20:12Z · claude-cloud@cloud · linux-x86_64 · d4ca12e: mirrored to https://github.com/mrg327/agentlink/issues/18
- 2026-12-15T20:30:05Z · copilot-app/opus@mac-work · macos-arm64 · b416656: claimed
- 2026-12-15T20:41:50Z · copilot-app/opus@mac-work · macos-arm64 · b416656+dirty: focus/wheel.rs: CGEventPostToPid (mac) / PostMessage WM_MOUSEWHEEL (WT) to the focused session's window only; unit-tested, not run live
- 2026-12-15T20:50:52Z · copilot-app/opus@mac-work · macos-arm64 · c02c872: fixed: commit c02c872, PR #34; checks: cargo test -p agentlink-core 501 ok, format/structure/docs/lint/protocol PASS; live untested
    - agent: copilot-app/opus
    - host: mac-work
    - platform: macos-arm64
    - os: macOS 26.5 (Darwin 25.5.0)
    - git: c02c872 matthew-ghere-vwusa-watch-scroll-wheel-18
    - toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74
