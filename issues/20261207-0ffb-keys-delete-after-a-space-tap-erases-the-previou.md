---
id: 20261207-0ffb
title: Keys: delete after a space tap erases the previous word's last letter
status: claimed
severity: med
area: daemon
platforms: any
owner: claude-cloud@cloud
created: 2026-12-07T19:02:22Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on:
gh:
---

## Summary

The reader's text box showed a lingering space. A space tap types nothing until
the next word, so kb_del (one character) right after a space tap trims the
previous word's last letter, while the user expects it to delete the space they
just tapped. Wanted: delete after a space tap removes only that pending space
(nothing sent to the terminal), and the reader's box matches the terminal at
every step (delete that empties a word, pick, long delete, kb_reply).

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
