---
id: 20261206-5325
title: BLE: an auto-connect timeout cuts a pairing that opened mid-attempt; a lost bond retries every 20 s
status: fixed
severity: high
area: daemon
platforms: linux
owner: claude-cloud@cloud
created: 2026-12-06T06:00:16Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
gh:
---

## Summary

Found on hardware (Linux, BlueZ). A device on known-ble-devices.txt whose bond is gone on both sides
(deleted on the device, `bluetoothctl remove` on the PC) is auto-connected every ~20-25 s; each try
ends in "connect timed out" (once "le-connection-abort-by-local").

`agentlink pair --name X` then fails: the device starts pairing and shows the passkey, 0.6 s later the
link drops (device: disconnect reason 0x213), the CLI says "pairing was cancelled", and at that instant
the daemon logs "ble connect to X timed out". An auto-connect attempt begun before the pair window
opened ran with CONNECT_TIMEOUT (15 s); on timeout `accept` called `p.disconnect()` and tore down the
shared BlueZ connection mid-pairing (central.rs `BleTransport::accept`). Dropping the device from the
known list and restarting the daemon made pairing work first try.

Should happen:
(a) when a pair window opens for a device (seen::want, relink), an in-flight attempt to it is not cut
    by the short timeout, and no disconnect() is called on a link pairing under an open window;
(b) a known device that keeps failing the way a lost bond does (an auth error, a link up but no hello)
    backs off as the 10-minute auth rule does instead of looping every 20 s.

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
- git: 8d50287 claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-06T06:00:16Z · claude-cloud@cloud · linux-x86_64 · 8d50287: filed
- 2026-12-06T06:00:19Z · claude-cloud@cloud · linux-x86_64 · 8d50287: claimed
- 2026-12-06T06:02:49Z · claude-cloud@cloud · linux-x86_64 · 79d5f12+dirty: Cause confirmed in central.rs accept: tokio::time::timeout(wait) fixed wait at attempt start; on expiry p.disconnect() cut the BlueZ link the pair window had started. Fix: run_attempt re-reads the window on each relink and at the deadline (Deadline: pair timeout from when a window opens, short timeout back if abandoned); no disconnect while the window is open (timeout and open() error paths). Lost bond: Strikes, 3 misses in a row (link up at timeout, or link dropped with no frame) hold the device off AUTH_COOLDOWN; stays on the known list.
- 2026-12-06T06:06:24Z · claude-cloud@cloud · linux-x86_64 · 94840c4: fixed: commit 94840c4; scripts/check --changed: format structure docs lint protocol daemon PASS (commits FAIL only on the known 12f4a36). Unit tests: Deadline, run_attempt (window opening under an attempt, abandoned window), Strikes. Verified in unit tests only on linux-x86_64; needs a BlueZ hardware run (platforms: linux).
    - agent: claude-cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
    - git: 94840c4 claude/current-overview-status-3her9f
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
