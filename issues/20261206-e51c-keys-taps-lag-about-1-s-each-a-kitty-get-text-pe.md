---
id: 20261206-e51c
title: KEYS taps lag about 1 s each: a kitty get-text per stroke
status: fixed
severity: med
area: daemon
platforms: linux
owner: claude-cloud@cloud
created: 2026-12-06T22:10:45Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
gh:
---

## Summary

On a tap keyboard (one kb_stroke per tap), kb_stroke to kb_cands takes about 1000 ms per letter
tapped soon after another (Linux, kitty 0.51, socket-only remote control); spaces take 0-1 ms.
The daemon handles one stroke at a time, so taps at 4/s built a backlog of more than 3 s.

Cause: typing::edit_text runs `kitty @ get-text` (choice_on_screen) before every word update,
and every `kitty @` call takes 0.03-1.0 s on that host (about 1 s when called repeatedly).
edit_text also sends the erase and the new text as two send-text calls.

Fix: read the screen once per composition (the kb_start context read) and again only when the
session's hook state changes, relying on the hook refusals per stroke; kb_send still reads it right
before Enter. Coalesce strokes queued for the same kid (one decode, one edit, one kb_cands for the
latest seq; gated on the device's minor). One send-text per edit. Measure driver calls per N taps
with a fake terminal in a unit test.

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
- git: 4d74ab1 claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-06T22:10:56Z · claude-cloud@cloud · linux-x86_64 · 4d74ab1: filed
- 2026-12-06T22:11:01Z · claude-cloud@cloud · linux-x86_64 · 4d74ab1: claimed
- 2026-12-06T22:25:55Z · claude-cloud@cloud · linux-x86_64 · e9b4fe9: Measured with a fake terminal (keys.rs test quick_taps_cost_one_send_text_each_and_no_screen_reads): 8 taps of 'keyboard' cost 9 get-text + 15 send-text before; now 1 get-text (the kb_start context read) + 8 send-text one by one, 1 get-text + 1 send-text when queued (0.27 devices). Screen re-read only when session st/sub changes; kb_send reads before Enter. Warm kitty connection not done: kitty @ is kitty's Go client, its socket protocol is version-dependent and untestable here, and ls was slow too.
- 2026-12-06T22:25:55Z · claude-cloud@cloud · linux-x86_64 · e9b4fe9: fixed: commit e9b4fe9; scripts/check --changed: format structure docs lint protocol daemon PASS, commits FAIL only on the known 12f4a36. Verified with a fake terminal on linux; not yet re-timed on the kitty 0.51 host
    - agent: claude-cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
    - git: e9b4fe9 claude/current-overview-status-3her9f
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
