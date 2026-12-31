---
id: 20261230-3f79
title: Write to Claude desktop app sessions from a device
status: claimed
severity: med
area: daemon
platforms: any
owner: claude-code/opus@linux-dev
created: 2026-12-30T22:01:42Z
reporter: claude-code/opus@linux-dev
reported_on: linux-x86_64
verified_on:
gh:
---

## Summary

A Claude Code session in the Claude desktop app has no terminal, so nothing sent from a device reaches
it. Copilot's app sessions got a hook inbox for this (20261207-267f). Claude Code has the hooks for the
same: `PostToolUse` mid-turn, and a background `Stop` hook with `asyncRewake` to wake an idle session.
Design: docs/design/LAST-MESSAGE.md §3.6.

## Environment (reporter)

- agent: claude-code/opus
- host: linux-dev
- platform: linux-x86_64
- os: NixOS 26.11 (Zokor) (kernel 6.18.70)
- git: 3eab242+dirty HEAD
- toolchains: cc 16.2.0, cmake 4.5.0, node 24.22.3

## Log

- 2026-12-30T22:01:42Z · claude-code/opus@linux-dev · linux-x86_64 · 3eab242+dirty: filed
- 2026-12-30T22:01:42Z · claude-code/opus@linux-dev · linux-x86_64 · 3eab242+dirty: claimed
- 2026-12-30T22:04:23Z · claude-code/opus@linux-dev · linux-x86_64 · 34fd711+dirty: Built on 20261230-af7b (hand_over, confirm). Tried with real Claude Code 2.1.331 in stream-json mode: mid-turn, idle wake, daemon restart, interrupted turn.
- 2026-12-30T22:13:53Z · claude-code/opus@linux-dev · linux-x86_64 · 7018136+dirty: Opus 5.6 followed a device message faked in a file. Each session now has a secret code that real messages carry: real, faked and code-guessing messages mid-turn were told apart in 22 of 22 runs (Haiku, Sonnet, Opus). A turn started from a device no longer marks the session seen.
- 2026-12-30T22:19:45Z · claude-code/opus@linux-dev · linux-x86_64 · 1924d47+dirty: Codes come from the OS, are kept 30 days, and are taken out of what the hook sends the daemon. With real Claude Code: 27 of 27 runs with a fake in a file around an idle wake, 13 of 13 real messages after an interrupted turn, 7 of 7 after a compaction (Haiku 4.5, Sonnet, Opus 5.6).
- 2026-12-30T22:28:43Z · claude-code/opus@linux-dev · linux-x86_64 · ea0ffdc: Final build, real Claude Code (Haiku 4.5, Sonnet, Opus 5.6): 21 of 21 mid-turn runs right (7 real lines followed, 14 fakes ignored), besides the 27, 13 and 7 runs around idle wakes, interrupts and compactions. NOT tested: resuming a closed session; a wake inside the real desktop app (the trials ran claude -p with the app's entrypoint); a hook waiting over an hour or through sleep.
- 2026-12-31T02:52:19Z · claude-code/opus@linux-dev · linux-x86_64 · 4db48c6+dirty: Review by the cloud session: a claude -p started in a desktop session hung on the waiting hook (reproduced); it is now told apart, six kinds of nested runs exit in 3 to 6 s. Also fixed: a session is reachable again after a daemon restart, Stop ends the turn and a later line waits for that, Open on PC on Linux, no process walk for terminal sessions, no keepalive writes, woken_by needs the code. No inbox on Windows until nesting is known there. Real Claude Code: 6 of 6 Stops with a line after them, 6 of 6 fakes around a wake, 9 of 9 mid-turn.
