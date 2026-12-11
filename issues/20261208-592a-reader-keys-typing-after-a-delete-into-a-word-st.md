---
id: 20261208-592a
title: Reader keys: typing after a delete into a word starts a new word
status: fixed
severity: med
area: daemon
platforms: any
owner: claude-cloud@cloud
created: 2026-12-08T01:36:06Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
gh:
---

## Summary

On the X4 Pro reader (firmware 3ee035be, core 0600c84): deleting back into a committed word and
then tapping more starts a NEW word with a space. 'kbtest' ⌫⌫ 'st' types 'kbte st'; 'agentlink'
space ⌫ 'json' types 'agentlink json' where 'agentlinkjson' is meant. After ⌫ trims a word, or takes
back a pending space, the next taps should extend that word, with candidates for the extended word.
Code: daemon/crates/agentlink-core/src/keys.rs (tap runs end on space/delete, then Words::push).

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1300)
- git: 53483d8 claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-08T01:36:22Z · claude-cloud@cloud · linux-x86_64 · 53483d8: filed
- 2026-12-08T01:36:25Z · claude-cloud@cloud · linux-x86_64 · 53483d8: claimed
- 2026-12-08T01:47:31Z · claude-cloud@cloud · linux-x86_64 · 105a73b: Rule: after a one-character delete that leaves the line ending in a word (a trim, or a pending space taken back), the word's trailing letters become the tap run again (centre taps; leading symbols/digits are the glued prefix; a word ending in a non-letter is glued to as after a symbol). Next taps extend it; cands are for the whole word, typed 0. A swipe after a trim starts a new word after a space. An emptied word still goes with its space and the next stroke starts a new word. Fork d0b95b03 (tiles mode drew q/?12 beside the tiles) is a separate fix there.
- 2026-12-08T01:47:31Z · claude-cloud@cloud · linux-x86_64 · 105a73b: fixed: commit b7c3dd0; cargo test -p agentlink-core --lib keys:: 29/29, cargo test -p agentlink-keys ok, lint_rust 574 = baseline, cargo fmt clean. Not yet run on hardware.
    - agent: claude-cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1300)
    - git: 105a73b claude/current-overview-status-3her9f
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
