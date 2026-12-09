---
id: 20261209-bac0
title: Review bodies and notes are not drawable text; a plan at the cap has no final line break
status: claimed
severity: med
area: daemon
platforms: any
owner: claude-cloud@cloud
created: 2026-12-09T12:54:53Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on:
gh:
---

## Summary

S2 review: review.rs sends diff lines, the path and the note without text::drawable (PROTOCOL.md 2a: every string a device gets is drawable), and a plan cut by lastmsg::clean to exactly 4096 bytes ends without the line break REVIEW.md 3.3 promises.

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1422)
- git: 252f7a2+dirty claude/exp-overhaul
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-09T12:54:53Z · claude-cloud@cloud · linux-x86_64 · 252f7a2+dirty: filed
- 2026-12-09T12:54:55Z · claude-cloud@cloud · linux-x86_64 · 252f7a2+dirty: claimed
