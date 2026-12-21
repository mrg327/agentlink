---
id: 20261206-3eb5
title: agentlink pair: empty passkey entries read as a wrong passkey
status: open
severity: low
area: daemon
platforms: any
owner:
created: 2026-12-06T08:21:27Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on:
gh: https://github.com/mrg327/agentlink/issues/29
---

## Summary

Found on hardware (BlueZ). Three empty lines at the passkey prompt print 'that is 0 digits, the device shows 6' three times, then 'Those digits did not match. The device shows new ones: try again.' and a new Pair() round starts. Nothing was typed, so the message is wrong, and starting a whole new round is unexpected. Count invalid input apart from a wrong passkey: after three empty or invalid entries, end with 'No digits entered; cancelled' and do not pair again.

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
- git: 0f3f0c0 claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-06T08:21:28Z · claude-cloud@cloud · linux-x86_64 · 0f3f0c0: filed
- 2026-12-15T20:20:21Z · claude-cloud@cloud · linux-x86_64 · d4ca12e: mirrored to https://github.com/mrg327/agentlink/issues/29
