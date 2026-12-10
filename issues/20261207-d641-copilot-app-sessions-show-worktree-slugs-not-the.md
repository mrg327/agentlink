---
id: 20261207-d641
title: Copilot app sessions show worktree slugs, not their app names; stale sessions linger
status: fixed
severity: med
area: daemon
platforms: any
owner: copilot-names@mac-work
created: 2026-12-07T22:07:04Z
reporter: copilot-names@mac-work
reported_on: macos-arm64
verified_on: macos-arm64
gh:
---

## Summary

Mirror of GitHub mrg327/agentlink#14. hook_source.rs labels a session with repo_of(cwd), the last path
component. For Copilot app sessions that is a generated worktree or chat-folder slug, not the name in the
app's sidebar. Copilot keeps the name in session-state/<sessionId>/workspace.yaml (`name`, `repository`).
Sessions also leave the grid only on sessionEnd, so archived or abandoned app sessions linger.

## Environment (reporter)

- agent: copilot-names
- host: mac-work
- platform: macos-arm64
- os: macOS 26.5 (Darwin 25.5.0)
- git: b0e82ac+dirty matthew-ghere-vwusa-copilot-session-names-on-reader
- toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74

## Log

- 2026-12-07T22:07:05Z · copilot-names@mac-work · macos-arm64 · b0e82ac+dirty: filed
- 2026-12-07T22:07:11Z · copilot-names@mac-work · macos-arm64 · b0e82ac+dirty: claimed
- 2026-12-07T22:07:20Z · copilot-names@mac-work · macos-arm64 · 32a22d7+dirty: workspace.yaml name -> repo label, repository -> br; sweep every 60 s drops sessions whose state dir is gone or that rested > 12 h. Smoke tests fail only with the long worktree target dir (SUN_LEN; pass with a short CARGO_TARGET_DIR); device_ws/usb e2e fail identically on b0e82ac.
- 2026-12-07T22:07:24Z · copilot-names@mac-work · macos-arm64 · fc2c9d8: fixed: commit fc2c9d8; cargo test --workspace (agentlink-core 433 pass; smoke 3/3 with short CARGO_TARGET_DIR); format structure docs PASS. Follow-up: firmware end-truncation, sessions with no hook since daemon start.
    - agent: copilot-names
    - host: mac-work
    - platform: macos-arm64
    - os: macOS 26.5 (Darwin 25.5.0)
    - git: fc2c9d8 matthew-ghere-vwusa-copilot-session-names-on-reader
    - toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74
- 2026-12-10T23:56:53Z · human@macos · macos-arm64 · 806df38: Startup rediscovery (18ac37d, capped at 12 in 806df38) verified live: after a daemon restart, 12 open app sessions were found again and listed before any hook fired; the reader relinked over BLE and received them. Stale expiry (12 h rest or archived state) was already in d8907a6.
