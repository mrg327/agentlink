---
id: 20261206-13a4
title: agentlink pair: close the pair window when the CLI exits; keep a bond by default
status: fixed
severity: med
area: daemon
platforms: any
owner: claude-cloud@cloud
created: 2026-12-06T05:00:31Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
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
- 2026-12-06T05:06:30Z · claude-cloud@cloud · linux-x86_64 · ddc0c68: Chose the connection-held window over a ble_pair_end ctl or a lease: the kernel closes the socket however the CLI ends (Ctrl-C, SIGKILL, crash), so no handler or renew loop is needed. Window = while the conn is open AND <=180 s; a newer ble_pair is not ended by an older conn closing (window ids). On close a not-yet-hello link to that device ends (seen::abandoned, central.rs recv). Older daemon: keeps its 180 s. No-TTY: checked where a new bond needs the passkey (bond.rs), so a bonded device still links without a terminal; there was no non-interactive passkey input (stdin only), none removed beyond piped stdin. Not tried on hardware.
- 2026-12-06T05:06:30Z · claude-cloud@cloud · linux-x86_64 · ddc0c68: fixed: commits 76986d0 (daemon) ddc0c68 (docs); scripts/check --changed: format structure docs lint protocol daemon PASS, commits FAIL only on known 12f4a36; new tests seen.rs (3), hook_source the_pair_window_closes_with_its_connection, bond.rs (2). Linux only, not on hardware.
    - agent: claude-cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
    - git: ddc0c68 claude/current-overview-status-3her9f
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
