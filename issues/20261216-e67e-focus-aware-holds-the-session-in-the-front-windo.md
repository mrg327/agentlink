---
id: 20261216-e67e
title: Focus-aware holds: the session in the front window is not held; focusing a held session hands it back
status: fixed
severity: med
area: daemon
platforms: macos
owner: copilot-app/opus@mac-work
created: 2026-12-16T18:40:40Z
reporter: copilot-app/opus@mac-work
reported_on: macos-arm64
verified_on: macos-arm64
gh:
---

## Summary

The user works in one Copilot (or terminal) session and answers the others on the devices. Today every
question of a desktop session is held for the full answer window (60 s explicit), including the one the
user is looking at, and the agentStop reply hold ignores presence (Dec 15-16: 270 of 314 agentStop holds
and all 7 questions expired unanswered).

Wanted: if the front window is a Copilot surface or a terminal and it shows session S, S's questions,
approvals and turn-end holds are not held (no card), whatever the answer window setting; every other
session is held as today. Unknown focus counts as not focused. While a hold is open, focusing its
session ends it at once with clear handed_back (as Open on PC).

macOS sources: frontmost app (lsappinfo), the Copilot app's focused window route via Accessibility
(AXWebArea AXURL tauri://localhost/<route>/<id>), Terminal/iTerm2 selected tab tty (AppleScript), kitty.

## Environment (reporter)

- agent: copilot-app/opus
- host: mac-work
- platform: macos-arm64
- os: macOS 26.5 (Darwin 25.5.0)
- git: c98ee91 matthew-ghere-vwusa-focus-aware-question-routing
- toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74

## Log

- 2026-12-16T18:40:41Z · copilot-app/opus@mac-work · macos-arm64 · c98ee91: filed
- 2026-12-16T18:40:45Z · copilot-app/opus@mac-work · macos-arm64 · c98ee91: claimed
- 2026-12-16T18:48:44Z · copilot-app/opus@mac-work · macos-arm64 · 529d773: fixed: commit 529d773; checks: cargo test -p agentlink-core 497 ok; workspace tests ok except known shell_init and smoke SUN_LEN (long worktree path); format structure docs lint PASS; lint_rust macOS target at baseline; live_front verified Copilot app AXURL route on macOS
    - agent: copilot-app/opus
    - host: mac-work
    - platform: macos-arm64
    - os: macOS 26.5 (Darwin 25.5.0)
    - git: 529d773 matthew-ghere-vwusa-focus-aware-question-routing
    - toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74
