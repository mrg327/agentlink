---
id: 20261219-815c
title: Narrator on Linux: setup steps and a first live run
status: open
severity: low
area: docs
platforms: linux
owner:
created: 2026-12-19T01:09:39Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on:
gh:
---

## Summary

NARRATOR.md 3.2 documents only macOS (`say`, `afplay`, brew, launchd). Section 3.2a now gives Linux steps (the Ollama installer, Kokoro through `kokoro_tts.py`, `play_cmd = paplay` or `aplay`). They are untested. To close: run `narrator_setup` on the Linux PC, then hear a needs-you line on the StopWatch (proto 0.37 `say`), and fix the steps if anything differs.

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v2836)
- git: 172b254+dirty integ/unified
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-19T01:09:39Z · claude-cloud@cloud · linux-x86_64 · 172b254+dirty: filed
