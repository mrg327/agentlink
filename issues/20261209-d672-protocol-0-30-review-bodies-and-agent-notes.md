---
id: 20261209-d672
title: Protocol 0.30: review bodies and agent notes
status: claimed
severity: med
area: protocol
platforms: any
owner: claude-cloud@cloud
created: 2026-12-09T12:38:17Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on:
gh:
---

## Summary

An e-ink reader shows only a file's path for an Edit approval and raw JSON for a plan. Protocol 0.30
lets a device read what it approves: the daemon builds a review body (a line diff for Edit,
MultiEdit and Write; the plan's text for ExitPlanMode), sends its kind, length and line counts with
the attention (keys 17 rv, 18 rl, 20 la, 21 lr) plus the agent's own one-line note (key 19), and
serves the body in detail chunks (new detail key 6 rv) through cmd op 22 review.
Gated by REVIEW_MINOR = 30 in device.rs. Design: docs/design/REVIEW.md (new).

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1422)
- git: e3eb39e claude/exp-overhaul
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-09T12:38:17Z · claude-cloud@cloud · linux-x86_64 · e3eb39e: filed
- 2026-12-09T12:38:20Z · claude-cloud@cloud · linux-x86_64 · e3eb39e: claimed
