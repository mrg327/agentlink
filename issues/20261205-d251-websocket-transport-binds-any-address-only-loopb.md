---
id: 20261205-d251
title: WebSocket transport binds any address; only loopback is safe
status: fixed
severity: high
area: daemon
platforms: all
owner: claude-code/cloud@cloud
created: 2026-12-05T05:46:46Z
reporter: claude-code/cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
gh:
---

## Summary

PROTOCOL.md §8 item 4 and protocol/transport/websocket.md say the WebSocket link is never exposed beyond 127.0.0.1, and links on it are trusted because they are local. Nothing enforces that: AGENTLINK_WS_ADDR (daemon/crates/agentlink-core/src/lib.rs:227-228) is passed to WsTransport::bind (ws.rs:18-22) unchecked, so AGENTLINK_WS_ADDR=0.0.0.0:7878 serves the LAN. The StopWatch module's trust::decide treats every transport other than usb/ble as Trusted, so such a link gets sessions and can approve with no pairing. Fix: refuse a non-loopback WS address at bind (clear error naming PROTOCOL §8.4), with a test; a LAN listener, if ever wanted, is a separate opt-in transport with its own pairing (see the CrossPoint plan). Found while planning the CrossPoint reader.

## Environment (reporter)

- agent: claude-code/cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
- git: 300cf92 claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-05T05:46:56Z · claude-code/cloud@cloud · linux-x86_64 · 300cf92: filed
- 2026-12-05T07:19:15Z · claude-code/cloud@cloud · linux-x86_64 · bffa08a: claimed
- 2026-12-05T07:50:04Z · claude-code/cloud@cloud · linux-x86_64 · 04697c7: fixed: commit de60b45 (WsTransport::bind refuses a non-loopback address naming PROTOCOL.md 8.4, test ws::tests); checks: scripts/check format structure docs lint protocol daemon PASS (commits FAILs only on the older 12f4a36, not ours)
    - agent: claude-code/cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
    - git: 04697c7 worktree-agent-a7300606c88c1c167
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
