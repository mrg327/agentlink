---
id: 20261206-7c82
title: KEYS: per-character kb_del and the composed line in kb_cands
status: fixed
severity: low
area: protocol
platforms: any
owner: claude-cloud@cloud
created: 2026-12-06T22:11:01Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
gh:
---

## Summary

The owner asked for a per-character delete: today kb_del erases the last word. The reader team
also reported that kb_cands does not carry the composed text, so a device rebuilds the words
itself and can drift (their protocol gap 2).

Plan, gated on a new proto minor: `cmd kb_del {sid, arg: 1}` erases one character (arg 0 or
absent keeps the whole-word delete; an older daemon ignores arg), trims the last word, pops it
and the space before it when it empties, drops the last tap of an open tap run and re-decodes,
and answers with a kb_cands carrying the new state. kb_cands gets an optional `line`: the last
<= 120 bytes of the composed text, kept out of the trace like cands. PROTOCOL.md, the CDDL,
names, vectors and conformance follow.

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
- git: 4d74ab1 claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-06T22:11:01Z · claude-cloud@cloud · linux-x86_64 · 4d74ab1: filed
- 2026-12-06T22:11:03Z · claude-cloud@cloud · linux-x86_64 · 4d74ab1: claimed
- 2026-12-06T22:25:55Z · claude-cloud@cloud · linux-x86_64 · e9b4fe9: Proto 0.27 (KEYS_EDIT_MINOR): cmd kb_del arg 1 = one char (tap run: drop last tap + re-decode; else literal trim; emptied word goes with its space); arg 0/absent = word. kb_cands key 5 line (last <= 120 bytes, '' when empty), stripped below 0.27, private in trace. kb_cands with the new state before the result of a successful kb_pick/kb_del/kb_send (0.27 only). Vectors kb_cands_line, cmd_kb_del_char.
- 2026-12-06T22:25:55Z · claude-cloud@cloud · linux-x86_64 · e9b4fe9: fixed: commit e9b4fe9; scripts/check --changed: format structure docs lint protocol daemon PASS, commits FAIL only on the known 12f4a36
    - agent: claude-cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
    - git: e9b4fe9 claude/current-overview-status-3her9f
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
