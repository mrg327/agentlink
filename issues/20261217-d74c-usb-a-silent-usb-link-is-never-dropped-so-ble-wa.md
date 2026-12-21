---
id: 20261217-d74c
title: usb: a silent USB link is never dropped, so BLE waits on standby forever
status: fixed
severity: high
area: daemon
platforms: macos
owner: copilot-app@mac-work
created: 2026-12-17T18:35:31Z
reporter: copilot-app@mac-work
reported_on: macos-arm64
verified_on: macos-arm64
gh:
---

## Summary

On live e741bfa the watch's USB link went silent at 10:19:43 after a welcome at 10:18:44. From 10:19:49 the watch said hello on BLE every 3 s; agentlinkd logged 'device on standby … served on usb' and never welcomed it. usb.rs pings every 5 s but never closes a link that stops answering, so the USB hold never drops and standby never ends. Fix: close a greeted USB link after 15 s without a frame or a 15 s write stall; standby then welcomes BLE.

## Environment (reporter)

- agent: copilot-app
- host: mac-work
- platform: macos-arm64
- os: macOS 26.5 (Darwin 25.5.0)
- git: e741bfa+dirty matthew-ghere-vwusa-usb-liveness
- toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74

## Log

- 2026-12-17T18:35:32Z · copilot-app@mac-work · macos-arm64 · e741bfa+dirty: filed
- 2026-12-17T18:35:39Z · copilot-app@mac-work · macos-arm64 · e741bfa+dirty: claimed
- 2026-12-17T18:36:25Z · copilot-app@mac-work · macos-arm64 · 0f9fa3a: fixed: commit 0f9fa3a; checks format structure docs lint protocol PASS; cargo test core/proto/hook --no-fail-fast PASS
    - agent: copilot-app
    - host: mac-work
    - platform: macos-arm64
    - os: macOS 26.5 (Darwin 25.5.0)
    - git: 0f9fa3a matthew-ghere-vwusa-usb-liveness
    - toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74
