---
id: 20261208-dab5
title: BLE: connect aborts count as lost-bond strikes
status: fixed
severity: med
area: daemon
platforms: linux
owner: claude-cloud@cloud
created: 2026-12-08T01:36:33Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
gh:
---

## Summary

Hardware test (Linux, BlueZ via btleplug): a CrossPoint reader reset over RTS 10 times while linked.
After reset 10, three `le-connection-abort-by-local` connect errors in a row (the PC's own connect
attempts aborting) gave "said no hello 3 times (its bond lost?); not trying again for 600s". The reader
never saw a connect and its bond was intact, so a healthy reader stayed unlinked for 10 minutes.
Resets 7 and 8 each had 2 such aborts before relinking.

Cause: daemon/crates/agentlink-core/src/ble/central.rs, `BleTransport::accept`, the `Some(Err)` arm
strikes any connect error once the adapter reported a DeviceConnected event during the try; BlueZ
reports one for an LE connection the host then aborts.

Want: a strike only when the link came up (connect and GATT discovery done, the try reached the
subscribe) and then failed, or on an auth/encryption error. Connect failures that never reached the
device (abort-by-local, page/connection timeout, "Not connected") back off at the normal retry delay.

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1300)
- git: 7689de6 claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-08T01:36:33Z · claude-cloud@cloud · linux-x86_64 · 7689de6: filed
- 2026-12-08T01:36:36Z · claude-cloud@cloud · linux-x86_64 · 7689de6: claimed
- 2026-12-08T01:43:47Z · claude-cloud@cloud · linux-x86_64 · c3a39b9: fixed: commit c3a39b9; cargo test -p agentlink-core --lib -- ble:: 44/44; cargo fmt clean; lint_rust.py: no new findings in central.rs (the run is over baseline only from keys.rs, another agent's uncommitted work). Linux only, not re-run on hardware.
    - agent: claude-cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1300)
    - git: c3a39b9 claude/current-overview-status-3her9f
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
