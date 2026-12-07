---
id: 20261207-82c5
title: KEYS quick-reply tiles: the daemon's stock phrases on the keyboard
status: open
severity: med
area: protocol
platforms: any
owner:
created: 2026-12-07T07:37:53Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on:
gh:
---

## Summary

Most replies to an agent are a few stock phrases (yes, no, continue,
run the tests, commit). On a tap/swipe keyboard each costs several taps
and a candidate correction. The CrossPoint reader's input research
(option 1, "quick replies") asks for a grid of glyph tiles: one tap
puts a phrase into the keyboard's line, hold Send sends it as today.

Wanted: the daemon owns the list (a config file in ~/.agentlink, a
built-in default of 8, per agent kind), sends it when a keyboard opens,
and a tile tap goes through the keyboard's own line state (kb_cands.line
follows), so hold-to-send and the typing refusals stay as they are. The
device never sends text: it names a tile by index.

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1300)
- git: b015534 claude/quick-replies
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-07T07:38:05Z · claude-cloud@cloud · linux-x86_64 · b015534: filed
