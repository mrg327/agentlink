---
id: 20261204-c847
title: Split stage 3: move the StopWatch under devices/stopwatch
status: claimed
severity: med
area: docs
platforms: all
owner: claude-code/cloud@cloud
created: 2026-12-04T17:59:15Z
reporter: claude-code/cloud@cloud
reported_on: linux-x86_64
verified_on:
gh:
---

## Summary

Stage 3 of docs/design/SPLIT.md, parent 20261204-70c6: move firmware, simulator, bench, board, the device crate and docs; rule 'core never reads devices/' at zero.

## Environment (reporter)

- agent: claude-code/cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
- git: c6bc1f5 claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-04T17:59:15Z · claude-code/cloud@cloud · linux-x86_64 · c6bc1f5: filed
- 2026-12-04T19:15:15Z · claude-code/cloud@cloud · linux-x86_64 · 0e617b4: claimed
