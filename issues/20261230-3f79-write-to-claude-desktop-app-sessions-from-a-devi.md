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
