---
id: 20261206-7c82
title: KEYS: per-character kb_del and the composed line in kb_cands
status: claimed
severity: low
area: protocol
platforms: any
owner: claude-cloud@cloud
created: 2026-12-06T22:11:01Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on:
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
