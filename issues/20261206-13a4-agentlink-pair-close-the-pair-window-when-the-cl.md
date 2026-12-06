---
id: 20261206-13a4
title: agentlink pair: close the pair window when the CLI exits; keep a bond by default
status: claimed
severity: med
area: daemon
platforms: any
owner: claude-cloud@cloud
created: 2026-12-06T05:00:31Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on:
gh:
---

## Summary

Found on hardware.

1. `agentlink pair` opens a pairing window in the daemon (`{"ctl":"ble_pair"}`, agentlink-core
   ble/seen.rs `want`, PAIR_WINDOW 180 s). When the CLI is interrupted (Ctrl-C) or killed, the
   window stays open: the daemon and BlueZ connect again, the device starts pairing and shows its
   passkey screen for 30 s with nobody to type it. The window must end when the CLI goes away,
   killed included.
2. With stdin not a terminal (run from a tool), pair hangs at the BlueZ passkey prompt. It should
   say up front that it needs a terminal and exit.
3. On Linux, pairing an already bonded device asks "Remove that bond and pair again?" with default
   Y, so Enter wipes a good bond. The default should keep it (link with no passkey); removing
   needs an explicit y. Docs and the StopWatch README's upgrade step say "answer n".

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
- git: f78b6f6 claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-06T05:00:31Z · claude-cloud@cloud · linux-x86_64 · f78b6f6: filed
- 2026-12-06T05:00:34Z · claude-cloud@cloud · linux-x86_64 · f78b6f6: claimed
