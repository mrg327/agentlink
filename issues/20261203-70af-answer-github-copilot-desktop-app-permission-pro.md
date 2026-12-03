---
id: 20261203-70af
title: Answer GitHub Copilot desktop app permission prompts from the watch
status: claimed
severity: med
area: daemon
platforms: any
owner: copilot-app/opus@mac-work
created: 2026-12-03T22:34:55Z
reporter: copilot-app/opus@mac-work
reported_on: macos-arm64
verified_on:
gh:
---

## Summary

The Copilot desktop app runs copilot --server with no terminal, so prompt.rs cannot read or type its prompts and the watch only gets a focus card. Use Copilot's permissionRequest hook (allow/deny), held only for terminal-less sessions and tools learned to prompt (STANDING-RULES.md §7). Validated in simulation only (no watch).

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
