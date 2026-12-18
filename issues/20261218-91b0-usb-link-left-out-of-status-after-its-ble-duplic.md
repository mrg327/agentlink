---
id: 20261218-91b0
title: USB link left out of status after its BLE duplicate ends
status: fixed
severity: med
area: daemon
platforms: any
owner:
created: 2026-12-18T19:17:54Z
reporter: copilot-app@mac-work
reported_on: macos-arm64
verified_on: macos-arm64
gh:
---

## Summary

Integrator on integ/live 1a1bea2: the watch's USB and BLE hellos 1 ms apart; "the device is on usb
now, ending its ble link", then "device disconnected". Since then `agentlink --json status` leaves
the served USB link out of devices. device.rs handshake: the later link's entry replaced the USB
one under the same uid key, and unlist for the BLE link then removed the key.

## Environment (reporter)

- agent: copilot-app
- host: mac-work
- platform: macos-arm64
- os: macOS 26.5 (Darwin 25.5.0)
- git: 1a1bea2+dirty matthew-ghere-vwusa-agent-voice
- toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, rustc 1.99.1, cargo 1.99.1, sdl2 2.32.74

## Log

- 2026-12-18T19:17:54Z · copilot-app@mac-work · macos-arm64 · 1a1bea2+dirty: filed
- 2026-12-18T19:18:31Z · copilot-app@mac-work · macos-arm64 · b09dc21: fixed: commit b09dc21; checks format structure docs lint protocol, cargo test core/proto/hook
    - agent: copilot-app
    - host: mac-work
    - platform: macos-arm64
    - os: macOS 26.5 (Darwin 25.5.0)
    - git: b09dc21 matthew-ghere-vwusa-agent-voice
    - toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74
