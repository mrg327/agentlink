---
id: 20261207-82c5
title: KEYS quick-reply tiles: the daemon's stock phrases on the keyboard
status: fixed
severity: med
area: protocol
platforms: any
owner:
created: 2026-12-07T07:37:53Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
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
- 2026-12-07T07:59:28Z · claude-cloud@cloud · linux-x86_64 · 4313201: Core 4313201: proto 0.28, kb_replies (type 32) + cmd_op_kb_reply (32), tiles.rs (~/.agentlink/tiles.txt, 8 defaults, [agent] sections), keys.rs types a tile through Words like a word. Device side on the CrossPoint fork, branch feat/quick-replies (tile grid behind a bolt key).
- 2026-12-07T08:04:31Z · claude-cloud@cloud · linux-x86_64 · 4313201: fixed: commit 4313201; scripts/check protocol, daemon (cargo fmt/clippy/test, lint_rust 574/574), lint, docs, format, structure PASS. Device side: CrossPoint fork feat/quick-replies 57e03ed4, b1cc8bbd (pio run agentlink-x4pro, pio check, clang-format, 101/101 host tests). Not run on hardware: MVP.md steps 25-34.
    - agent: claude-cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1300)
    - git: 4313201 claude/quick-replies
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
