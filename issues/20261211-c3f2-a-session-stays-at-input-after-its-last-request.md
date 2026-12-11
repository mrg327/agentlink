---
id: 20261211-c3f2
title: A session stays at input after its last request is answered
status: fixed
severity: med
area: daemon
platforms: any
owner: claude-cloud@cloud
created: 2026-12-11T07:40:55Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
gh:
---

## Summary

Bench: after a request is answered (device or PC), withdrawn or expires, the session keeps
st = input with no request until its next hook event, so the reader keeps its needs-you mark.
Input is set by hook_source.rs (permission request, notification prompts, AskUserQuestion /
ask_user) and cleared only by a later hook patch; Broker::settle and Broker::cancel
(broker.rs) publish only the Clear. Should: when a session's last open request ends and nothing
else waits, the session goes back to work at once, with its delta. Not on Open on PC (handed
back: the PC still asks) and not for notices.

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1523)
- git: 15eb99b+dirty fix/answer-clears-input
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-11T07:40:56Z · claude-cloud@cloud · linux-x86_64 · 15eb99b+dirty: filed
- 2026-12-11T07:41:00Z · claude-cloud@cloud · linux-x86_64 · 15eb99b+dirty: claimed
- 2026-12-11T07:41:00Z · claude-cloud@cloud · linux-x86_64 · 15eb99b+dirty: Broker::settle/cancel now call Registry::leave_input when the session's last held request ends (not HandedBack). Test the_last_request_ending_takes_its_session_out_of_input fails without it. Reader side (Home kept the PC glyph and Blot's alert: Deck.cpp waitsOnPc, Colophon.cpp moodOf) fixed in the firmware fork, branch fix/form-send.
- 2026-12-11T07:42:39Z · claude-cloud@cloud · linux-x86_64 · c16c7bf: fixed: commit c16c7bf; scripts/check format structure lint protocol pass; cargo test --workspace 633 passed, 2 ignored; new test the_last_request_ending_takes_its_session_out_of_input fails without the fix
    - agent: claude-cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1523)
    - git: c16c7bf fix/answer-clears-input
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
