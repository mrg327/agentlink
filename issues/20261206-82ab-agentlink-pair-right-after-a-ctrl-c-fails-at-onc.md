---
id: 20261206-82ab
title: agentlink pair right after a Ctrl-C fails at once as cancelled
status: fixed
severity: med
area: daemon
platforms: linux
owner: claude-cloud@cloud
created: 2026-12-06T07:51:37Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
gh:
---

## Summary

Run `agentlink pair --name X`, press Ctrl-C at the passkey prompt, then rerun within about 1 s.
The rerun's BlueZ Device1.Pair() returns AuthenticationCanceled at once: the device sees no new
connection or pairing, and the CLI prints "Error: pairing was cancelled". bluetoothd logged only
the first agent's passkey_reply() NoReply, so BlueZ is still tearing down the cancelled attempt
(the device's disconnect came about 30 ms after the Ctrl-C). With a 3 s wait before the rerun,
pairing works first time. The daemon side is right: no auto-connect ran in either window.

Fix in the CLI (crates/agentlink/src/pair/bond.rs, pair/bluez.rs): when Pair() fails as cancelled
or busy within about 2 s, before any passkey was asked in this run, wait for the device's link to
go down (at least 2 s, at most 5 s) and call Pair() once more.

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
- git: 4508334 claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-06T07:51:37Z · claude-cloud@cloud · linux-x86_64 · 4508334: filed
- 2026-12-06T07:51:40Z · claude-cloud@cloud · linux-x86_64 · 4508334: claimed
- 2026-12-06T07:53:56Z · claude-cloud@cloud · linux-x86_64 · 4f4ced9: fixed: commit 4f4ced9; scripts/check --changed: format structure docs lint protocol daemon PASS (commits FAIL only on the known 12f4a36); verified in unit tests only, needs the Ctrl-C-and-rerun repro on Linux hardware
    - agent: claude-cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
    - git: 4f4ced9 claude/current-overview-status-3her9f
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
