---
id: 20261113-bcd9
title: Answer an agent's multiple-choice question (AskUserQuestion) on the watch
status: fixed
severity: med
area: daemon
platforms: esp32,linux
owner:
created: 2026-11-13T01:56:36Z
reporter: claude-code@linux-dev
reported_on: linux-x86_64
verified_on: macos-arm64
gh: https://github.com/mrg327/agentlink/issues/23
---

## Summary

## Summary

Seen 2026-11-12: Claude Code asked a two-question AskUserQuestion; the watch only offered "Open on PC", so the
user could not answer away from the PC. The daemon marks the request as a question (sub question) but the
watch has no way to pick an option.

## Plan

- Hold the PermissionRequest for tool AskUserQuestion like an approval (answer window) and send the
  questions, options (label + description) and multiSelect to the watch.
- The watch shows one question at a time, options as rows; a hold picks (multi-select: toggles, then a Send
  hold). "Other": dictate or type a free answer.
- The daemon answers allow with updatedInput = original input plus `answers` keyed by question text (verify
  the exact shape against Claude Code docs and a live run before relying on it); the terminal dialog stays
  usable in parallel, first answer wins.
- Areas: protocol, daemon, firmware, simulator. Same branch as 20261113-da11.

## Environment (reporter)

- agent: claude-code
- host: linux-dev
- platform: linux-x86_64
- os: Ubuntu 24.04.4 LTS (kernel 7.0.0-42-generic)
- git: fce1a1d HEAD
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.2, python 3.12.3, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-11-13T01:56:36Z · claude-code@linux-dev · linux-x86_64 · fce1a1d: filed
- 2026-11-13T01:56:36Z · claude-code@linux-dev · linux-x86_64 · bf451bb: claimed
- 2026-11-13T06:58:09Z · claude-code@linux-dev · linux-x86_64 · f288ede: Deployed tonight: watch runs a389685 (branch power, which contains response 11baa78) via BLE OTA; daemon/hook/CLI from the same commit. Awaiting the user's live test.
- 2026-11-21T23:15:57Z · claude-code@linux-dev · linux-x86_64 · dc17059+dirty: Code merged and on the watch (main dc17059). Claim released; to close, live check: answer one live AskUserQuestion from the watch and the agent receives the chosen option.
- 2026-12-15T20:20:16Z · claude-cloud@cloud · linux-x86_64 · d4ca12e: mirrored to https://github.com/mrg327/agentlink/issues/23
- 2026-12-15T20:41:36Z · copilot-app/opus@mac-work · macos-arm64 · 8b8ae5c: fixed: Live check (mac-work daemon, X4 over BLE): 2026-12-07 a Claude PermissionRequest AskUserQuestion went out as kind:question with qs, answered on device op:answer picks:[2], cleared answered_dev, audit 'decision allow answers'; caveat: synthetic Claude hook through the real daemon and device. 2026-12-04 a Copilot desktop ask_user answered on the watch (b073). core lib tests 'question' 14 ok. Mirrors GitHub #23.
    - agent: copilot-app/opus
    - host: mac-work
    - platform: macos-arm64
    - os: macOS 26.5 (Darwin 25.5.0)
    - git: 8b8ae5c matthew-ghere-vwusa-issue-triage-13-19-24
    - toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74
