---
id: 20261215-c050
title: Copilot: a reply handed to an agentStop past Copilot's block cap is lost
status: fixed
severity: med
area: daemon
platforms: macos
owner: copilot-app/opus@mac-work
created: 2026-12-15T20:34:16Z
reporter: copilot-app/opus@mac-work
reported_on: macos-arm64
verified_on: macos-arm64
gh:
---

## Summary

Copilot ends a turn after 8 agentStop blocks in a row ('Agent stop hook blocked N consecutive times; ending turn'). The inbox hands every reply to agentStop as a block, so an 8th in a row would be dropped with the turn. Fix: count blocks in a row (reset on a stop without stop_hook_active), stop at 7, and let the reply wake the idle session through the app (GitHub #13).

## Environment (reporter)

- agent: copilot-app/opus
- host: mac-work
- platform: macos-arm64
- os: macOS 26.5 (Darwin 25.5.0)
- git: b416656+dirty matthew-ghere-vwusa-issue-triage-13-19-24
- toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74

## Log

- 2026-12-15T20:34:16Z · copilot-app/opus@mac-work · macos-arm64 · b416656+dirty: filed
- 2026-12-15T20:34:18Z · copilot-app/opus@mac-work · macos-arm64 · b416656+dirty: claimed
- 2026-12-15T20:41:04Z · copilot-app/opus@mac-work · macos-arm64 · b416656+dirty: fixed: inbox::STOP_BLOCKS cap on agentStop blocks in a row; hook_source test extended; checks: cargo test (core 496 ok, smoke 3 ok with short CARGO_TARGET_DIR; shell_init bash_ignores_a_prompt_hook_added_later_to_a_string fails on base too), scripts/check format structure docs lint PASS
    - agent: copilot-app/opus
    - host: mac-work
    - platform: macos-arm64
    - os: macOS 26.5 (Darwin 25.5.0)
    - git: b416656+dirty matthew-ghere-vwusa-issue-triage-13-19-24
    - toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74
