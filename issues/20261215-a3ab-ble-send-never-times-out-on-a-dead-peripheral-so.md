---
id: 20261215-a3ab
title: BLE send never times out on a dead peripheral, so no link-lost (GitHub #32)
status: fixed
severity: high
area: daemon
platforms: macos
owner: copilot-cli/opus@mac-work
created: 2026-12-15T20:45:18Z
reporter: copilot-cli/opus@mac-work
reported_on: macos-arm64
verified_on: macos-arm64
gh:
---

## Summary

Mirrors GitHub mrg327/agentlink#32. `BleLink::send` (daemon/crates/agentlink-core/src/ble/central.rs)
awaits each write-without-response with no timeout. On macOS a write can wait for good once
CoreBluetooth drops the peripheral; the liveness check in the reader task then ends that task but
does not cancel a `send` already blocked, so the daemon never reports link-lost or reconnects
(reader OTA wedged at window 32, 12-11). Fix: bound each write and end `send` when the reader task
sees the link lost, so it fails into the usual link-lost and reconnect path.

## Environment (reporter)

- agent: copilot-cli/opus
- host: mac-work
- platform: macos-arm64
- os: macOS 26.5 (Darwin 25.5.0)
- git: b416656 matthew-ghere-vwusa-fix-ble-send-timeout-32
- toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74

## Log

- 2026-12-15T20:45:19Z · copilot-cli/opus@mac-work · macos-arm64 · b416656: filed
- 2026-12-15T20:45:23Z · copilot-cli/opus@mac-work · macos-arm64 · b416656: claimed
- 2026-12-15T20:51:33Z · copilot-cli/opus@mac-work · macos-arm64 · b4da235a630d: fixed: commit b4da235a630d; cargo test -p agentlink-core ble::central 19/19 (2 new); scripts/check format structure docs lint PASS; workspace tests pass but pre-existing shell_init bash prompt-hook test; lint_rust same as base
    - agent: copilot-cli/opus
    - host: mac-work
    - platform: macos-arm64
    - os: macOS 26.5 (Darwin 25.5.0)
    - git: b4da235a630d matthew-ghere-vwusa-fix-ble-send-timeout-32
    - toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74
