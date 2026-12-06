---
id: 20261206-0b3d
title: BLE: lost-bond hold-off never engages; pair retry right after a cancel fails
status: fixed
severity: med
area: daemon
platforms: linux
owner: claude-cloud@cloud
created: 2026-12-06T07:09:10Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
gh:
---

## Summary

Follow-up to 20261206-5325, found on hardware (BlueZ, reader firmware as the peripheral).

1. Strikes never engage. Reader on the known list, bond removed on both sides: the daemon retries
   every 20 s for 7+ misses with no hold. Daemon: "ble connect to AgentLink-ECFD timed out" (15 s).
   Reader: connect, mtu 247, then it drops the link itself (0x216) 0.2-0.3 s later (its Security
   Request fails with no bond). btleplug's BlueZ connect() is Device1.Connect() plus a wait for
   ServicesResolved, so it never returns once the link drops; at the timeout the link is down, and
   neither "up at timeout" nor "ended without a frame" holds. The miss is not counted.

2. `agentlink pair` again ~0.5 s after Ctrl-C in the passkey prompt fails with "pairing was
   cancelled", no passkey shown. Daemon: link lost, "not paired (dropped)", then an ordinary
   auto-connect (attempt 1) right away; reader: connect, mtu 247, 0x216 0.25 s later. A retry 13 s
   later pairs. On Linux the CLI calls Device1.Pair() before it sends ble_pair, so no window is
   open while BlueZ pairs: the daemon's auto-connect can bring the link up before the CLI's agent
   answers, the device's Security Request fails, and it drops the link under Pair().

Should happen: a known device whose link comes up and drops without a hello counts a strike; a
retry right after a cancelled pair pairs.

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
- git: 3eb6936 claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-06T07:09:11Z · claude-cloud@cloud · linux-x86_64 · 3eb6936: filed
- 2026-12-06T07:09:13Z · claude-cloud@cloud · linux-x86_64 · 3eb6936: claimed
- 2026-12-06T07:12:44Z · claude-cloud@cloud · linux-x86_64 · 11723fa+dirty: Cause 1: bluez-async connect = Device1.Connect() + await ServicesResolved, so connect() never returns once the device drops the link; at the timeout is_connected is false. Fix: an adapter event task records DeviceConnected per peripheral; a timed-out or failed try (outside a window) whose link came up since it started counts a strike. Blind timeouts (out of range) do not count. Cause 2: on Linux the CLI calls Pair() before ble_pair, so no window covered the bond; the auto-connect after the cancelled link dropped brought the link up before the new CLI's agent answered. Fix: the CLI holds a bonding window (ble_pair bonding:true) around Pair(): no new connects, no relink/disconnect of a silent link; plus QUIET 10 s with no auto-connect after a window closes.
- 2026-12-06T07:14:05Z · claude-cloud@cloud · linux-x86_64 · abda3b3: fixed: commit abda3b3; scripts/check --changed: format structure docs lint protocol daemon PASS, commits FAIL only on known 12f4a36. Not verified on hardware: needs BlueZ + reader (lost-bond hold after 3 misses; pair again right after Ctrl-C).
    - agent: claude-cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
    - git: abda3b3 claude/current-overview-status-3her9f
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
