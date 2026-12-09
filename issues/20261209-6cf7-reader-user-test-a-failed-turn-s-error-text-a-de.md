---
id: 20261209-6cf7
title: Reader user test: a failed turn's error text, a device-neutral deny reason
status: claimed
severity: med
area: protocol
platforms: any
owner: claude-cloud@cloud
created: 2026-12-09T21:53:03Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on:
gh:
---

## Summary

A blind user test of Folio (the e-ink reader's AgentLink UI) found two things core can fix:

1. A turn that ends in error (Claude Code StopFailure, Copilot errorOccurred, pi's StopFailure) reaches
   the device as `st` = error with no text: the reader's failed banner opens an almost empty screen and
   the failure text never shows anywhere. After the ack the session rests as idle (registry.rs `ack`, by
   design) and nothing says the last turn failed. Wanted: the error's text on the session, kept until the
   next prompt, gated on a new proto minor.
2. A Deny from a device reaches the agent as "Denied from the watch" (agentlink-hook), and an answered
   question says "on their watch". The watch is retired; the reader and other devices answer too. Wanted:
   device-neutral wording.

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1422)
- git: 13b2223 claude/exp-overhaul
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-09T21:53:04Z · claude-cloud@cloud · linux-x86_64 · 13b2223: filed
- 2026-12-09T21:53:06Z · claude-cloud@cloud · linux-x86_64 · 13b2223: claimed
