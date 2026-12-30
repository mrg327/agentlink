---
id: 20261230-af7b
title: Copilot desktop: a reply is lost when the hook that takes it dies
status: fixed
severity: high
area: daemon
platforms: any
owner: claude-cloud@cloud
created: 2026-12-30T21:50:53Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
gh:
---

## Summary

For a Copilot session with no terminal, the inbox removes a sent line when a hook asks for it and ignores whether the hook got it (hook_source.rs: the result of the socket write is dropped). A hook that was killed or timed out loses the user's reply. Also: with Stop pressed while a line is queued, postToolUse takes the line but the hook prints only the Stop notice, so the line is lost.

Wanted: a line leaves the inbox for good only once the hook confirms it printed it; otherwise it returns to the queue, ahead of later lines, and an idle session is woken with it.

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v5796)
- git: 51d6c90 claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.2, cmake 3.28.3, ninja 1.11.1, node 22.24.0, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-30T21:50:53Z · claude-cloud@cloud · linux-x86_64 · 51d6c90: filed
- 2026-12-30T21:50:53Z · claude-cloud@cloud · linux-x86_64 · 51d6c90: claimed
- 2026-12-30T21:59:19Z · claude-cloud@cloud · linux-x86_64 · 51d6c90+dirty: fixed: a hook confirms a printed reply (ack); an unconfirmed one is requeued; a Stop leaves queued lines queued. checks: format structure docs lint PASS; cargo test --workspace PASS (core 606); copilot_desktop_e2e PASS with a new dying-hook case; agentlink-hook and core compile for Windows. Not run in the Copilot app itself. lint_rust fails as on main: two errors in the focus/mod.rs tests on the Windows target
    - agent: claude-cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v5796)
    - git: 51d6c90+dirty claude/current-overview-status-3her9f
    - toolchains: cc 13.3.0-6ubuntu2~24.04.2, cmake 3.28.3, ninja 1.11.1, node 22.24.0, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
