---
id: 20261207-45b6
title: Keys: a space tap did not end the tap run (kbtest agentlink -> industrializing)
status: fixed
severity: high
area: daemon
platforms: any
owner: claude-cloud@cloud
created: 2026-12-07T19:02:22Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
gh:
---

## Summary

Hardware test on the e-reader: "kbtest", a space tap, then "agentlink" typed one
15-letter word, "industrializing": the space did not end the tap run, so the
second word's taps extended the first. A space must always end a run.

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1300)
- git: 7adb396 claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-07T19:02:22Z · claude-cloud@cloud · linux-x86_64 · 7adb396: filed
- 2026-12-07T19:02:25Z · claude-cloud@cloud · linux-x86_64 · 7adb396: claimed
- 2026-12-07T19:29:45Z · claude-cloud@cloud · linux-x86_64 · d7e21de: fixed: commit bc240a3 (daemon: a stroke from space/backspace/symbol is that key's press, a no-word swipe ends the run); reader fork 7bc9ac1a (a touch from space is always a space, sent as a zero-extent tap). Daemon test fails without the fix (kbtestagentlink). cargo tests, lint_rust baseline, scripts/check --changed pass (commits: old 12f4a36 only); reader pio run, clang-format, pio check, ctest 105/105. Hardware re-test not run.
    - agent: claude-cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1300)
    - git: d7e21de claude/current-overview-status-3her9f
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
