---
id: 20261206-4c7d
title: KEYS taps: a word missing from the lexicon can't be typed letter by letter
status: fixed
severity: med
area: daemon
platforms: any
owner: claude-cloud@cloud
created: 2026-12-06T22:39:26Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
gh:
---

## Summary

Hardware finding (e-ink reader, tap-only keyboard): tapping c-h-e-c-k _ d-r-a-m . p-y with
every tap at the centre of its key (the device's tap log confirms the keys) typed
"check_seam.oh". `Decoder::decode_taps` (agentlink-keys/src/decode.rs) puts the literal
spelling first only when it is a known word; otherwise the best same-length correction is
first and the literal second. So "dram" became "seam" and "py" became "oh", and an
identifier, file name or code token can't be typed letter by letter.

Should: the literal spelling is always among the candidates, and is first (typed) when every
tap is well inside its key, when the word is glued after a symbol, or when the run is 1-2
letters. A tap near a key edge may still be corrected toward a lexicon word ("teh" -> "the").

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
- git: 3bcb9a6 claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-06T22:39:27Z · claude-cloud@cloud · linux-x86_64 · 3bcb9a6: filed
- 2026-12-06T22:39:30Z · claude-cloud@cloud · linux-x86_64 · 3bcb9a6: claimed
- 2026-12-06T22:46:51Z · claude-cloud@cloud · linux-x86_64 · 8ea9cd9+dirty: decode_taps_with(taps, n, Literal::{Auto,First}): literal (letter key under each tap) always #0 or #1; #0 when every tap is within 0.35 of its key's half-size of the centre (kb_start rects), run <= 2 taps, glued to a symbol (core passes Literal::First), or known word ranking first. Added an adjacent-swap reading (swap_cost 3 nats) so sloppy teh -> the (the old same-length model never produced it). Eval: taps top1 97.2 -> 97.0% common, 98.3 -> 98.7% dev words; top4 100%.
- 2026-12-06T22:47:37Z · claude-cloud@cloud · linux-x86_64 · 811834a: fixed: commit 811834a; scripts/check --changed: format structure docs lint protocol daemon PASS (commits FAIL only on known 12f4a36)
    - agent: claude-cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
    - git: 811834a claude/current-overview-status-3her9f
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
