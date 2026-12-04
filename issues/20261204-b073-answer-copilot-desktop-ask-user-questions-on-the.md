---
id: 20261204-b073
title: Answer Copilot desktop ask_user questions on the watch
status: claimed
severity: med
area: daemon
platforms: any
owner: copilot-app/opus@mac-work
created: 2026-12-04T17:30:07Z
reporter: copilot-app/opus@mac-work
reported_on: macos-arm64
verified_on:
gh:
---

## Summary

A Copilot session with no terminal (the desktop app) shows ask_user cards on
the watch, but an answer picked there fails: "this terminal cannot be typed
into". Copilot's hooks have no tool-result field, so hold ask_user's
preToolUse and return the answers in a deny reason (checked live: the agent
takes it as the answer).

## Environment (reporter)

- agent: copilot-app/opus
- host: mac-work
- platform: macos-arm64
- os: macOS 26.5 (Darwin 25.5.0)
- git: e812416+dirty matthew-ghere-vwusa-copilot-desktop-compat
- toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74

## Log

- 2026-12-04T17:30:07Z · copilot-app/opus@mac-work · macos-arm64 · e812416+dirty: filed
- 2026-12-04T17:30:12Z · copilot-app/opus@mac-work · macos-arm64 · e812416+dirty: claimed
- 2026-12-04T17:30:12Z · copilot-app/opus@mac-work · macos-arm64 · e812416+dirty: preToolUse deny reason carries the watch answer; probe under expect with copilot -i (ask_user absent in -p). Unit + e2e 25/25.
