---
id: 20261207-5c70
title: keys: a keyboard reopened on kept words starts after a space
status: fixed
severity: low
area: daemon
platforms: any
owner: claude-cloud@cloud
created: 2026-12-07T17:18:39Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
gh:
---

## Summary

Reader hardware round: closed with back (kb_end 0, words kept on the prompt) and reopened, the first word glued to the old text (hellothe).

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1300)
- git: 1a82b2f+dirty claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-07T17:18:39Z · claude-cloud@cloud · linux-x86_64 · 1a82b2f+dirty: filed
- 2026-12-07T17:18:42Z · claude-cloud@cloud · linux-x86_64 · 1a82b2f+dirty: claimed
- 2026-12-07T18:59:23Z · claude-cloud@cloud · linux-x86_64 · c544e42+dirty: fixed: KeysLink.kept: a keyboard reopened on words kept on the same session in the same state starts after a space; test added; checks: cargo test keys::
    - agent: claude-cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1300)
    - git: c544e42+dirty claude/current-overview-status-3her9f
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
