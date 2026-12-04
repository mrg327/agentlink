---
id: 20261204-737a
title: Split stage 0: tools take a device root; PROTO-27 name generator
status: fixed
severity: med
area: protocol
platforms: all
owner: claude-code/cloud@cloud
created: 2026-12-04T17:59:15Z
reporter: claude-code/cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
gh:
---

## Summary

Stage 0 tooling (extract.py, gen.py, regen.sh, scripts/check protocol take a device root) and the PROTO-27 generator from docs/design/SPLIT.md, parent 20261204-70c6.

## Environment (reporter)

- agent: claude-code/cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
- git: c6bc1f5 claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-04T17:59:15Z · claude-code/cloud@cloud · linux-x86_64 · c6bc1f5: filed
- 2026-12-04T18:04:13Z · claude-code/cloud@cloud · linux-x86_64 · f02ad90+dirty: claimed
- 2026-12-04T18:32:57Z · claude-code/cloud@cloud · linux-x86_64 · 4c323ea+dirty: Generator gained outside mode: gen_names.py --cddl BASE [EXT...] --out-dir DIR --lang c py js rust [--check], for device repos against a pinned core.
- 2026-12-04T18:33:01Z · claude-code/cloud@cloud · linux-x86_64 · 4c323ea+dirty: fixed: commits 5e7dee3, acdb107 (+ outside mode in 4c323ea); checks: protocol atlas structure docs format pass, lint_js/lint_c ok, lint_py only pre-existing copilot_desktop_e2e.py mypy, cargo test -p agentlink-proto pass, ctest protocol_vectors pass; firmware ESP-IDF build not run (disk full)
    - agent: claude-code/cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
    - git: 4c323ea+dirty worktree-agent-ac3fce32cfb35437c
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
- 2026-12-04T18:44:20Z · claude-code/cloud@cloud · linux-x86_64 · ad8cc6e: Firmware ESP-IDF build now run and passes (after the banner fix in the ff51 branch commit).
