---
id: 20261218-3f98
title: daemon: spoken narrator, agent mode Phase 0
status: claimed
severity: high
area: daemon
platforms: macos
owner: copilot-app@mac-work
created: 2026-12-18T18:11:33Z
reporter: copilot-app@mac-work
reported_on: macos-arm64
verified_on:
gh:
---

## Summary

Speak needs-you events and finished turns on the Mac (stand-in for the watch). Local LLM (OpenAI-compatible, loopback only) with a grounded-template fallback, Kokoro TTS, 10-20 s batching, drop on settle, no overlap. Off by default. Design: docs/design/NARRATOR.md.

## Environment (reporter)

- agent: copilot-app
- host: mac-work
- platform: macos-arm64
- os: macOS 26.5 (Darwin 25.5.0)
- git: 92623e7+dirty matthew-ghere-vwusa-narrator
- toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74

## Log

- 2026-12-18T18:11:33Z · copilot-app@mac-work · macos-arm64 · 92623e7+dirty: filed
- 2026-12-18T18:11:37Z · copilot-app@mac-work · macos-arm64 · 92623e7+dirty: claimed
