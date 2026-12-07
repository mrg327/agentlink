---
id: 20261207-ef75
title: Keys: taps inside their keys are overridden by the dictionary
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

Hardware test on the AgentLink e-reader (keys 44x62 px): each letter tapped with
jitter of +-14 px in x and +-16 px in y, always inside the right key. "kbtest"
typed "bluest" (strip: bluest | kbtest | inters | infest); "ota" typed "pay"
(strip: pay | ota | pat | its), another run "oar". Exact key-centre taps give the
literal letters. The literal wins today only when every tap is within 0.35 of
its key's half-size of the centre (Params::tap_centre), the run is glued to a
symbol, or it is 1-2 taps (issue 20261206-4c7d).

Wanted: a run whose taps are all inside the key nearest to them types the
literal, the dictionary words follow as candidates 2-4. At most one exception,
a much likelier word one key away whose taps are all near its keys. Swipes keep
the decoder.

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
- 2026-12-07T19:17:25Z · claude-cloud@cloud · linux-x86_64 · ac9b11c: Rule: literal first when every tap is inside its nearest key; one exception, a word one letter away whose key is within 0.15 kw of that tap and 5 nats likelier. Eval in ac9b11c's message.
- 2026-12-07T19:29:45Z · claude-cloud@cloud · linux-x86_64 · d7e21de: fixed: commit ac9b11c; cargo test -p agentlink-keys 14/14, cargo test -p agentlink-core keys:: pass; lint_rust 574 = baseline; scripts/check --changed all pass but commits (old 12f4a36 only). Eval taps on keys, identifiers top1 5.0 -> 97.5; reader 14/16 px identifiers 7.5 -> 100; sloppy common taps top1 97.0 -> 63.5 (top4 100). Hardware re-test on the reader not run.
    - agent: claude-cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1300)
    - git: d7e21de claude/current-overview-status-3her9f
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
