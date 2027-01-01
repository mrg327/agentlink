---
id: 20270101-d9bc
title: Trial: show Claude Code cloud and Remote Control sessions on the devices
status: claimed
severity: med
area: daemon
platforms: all
owner: claude-cloud@cloud
created: 2027-01-01T03:20:58Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on:
gh:
---

## Summary

The owner wants cloud sessions (claude.ai/code) and recent Remote Control sessions beside the local ones.

- Source: a Claude Code mod (`daemon/integrations/claude-cloud`) in a local session with Remote Control on calls the built-in ListAgents tool once a minute, with no model turn, and passes the cloud and Remote Control rows to the daemon through agentlink-hook.
- Shows: name, kind, running or idle. A session that goes from running to idle counts as finished.
- Not in the trial: replies, the last message, permission prompts, repo and branch (the list has none).
- Opt-in (R11): nothing happens unless the mod is loaded. No login token is read and nothing new is sent out.

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v5796)
- git: c15e3ef claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.2, cmake 3.28.3, ninja 1.11.1, node 22.24.0, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2027-01-01T03:20:58Z · claude-cloud@cloud · linux-x86_64 · c15e3ef: filed
- 2027-01-01T03:20:58Z · claude-cloud@cloud · linux-x86_64 · c15e3ef: claimed
- 2027-01-01T03:29:13Z · claude-cloud@cloud · linux-x86_64 · c15e3ef+dirty: Built on claude/current-overview-status-3her9f. ListAgents called from a mod timer gives structured rows with no model turn. Passed: cargo test --workspace (core 611), the mod's 3 tests, cloud_sessions_e2e, device_ws, usb_device and ota e2e, format, structure, docs, protocol, lint, Windows cargo check (compiled only). One run of the mod in real Claude Code 2.1.358 with a stand-in ListAgents answer: cloud session work, then done in agentlink status, 0 assistant turns. lint_rust fails on 2 Windows-target errors in focus/mod.rs tests, as on main. Not tested: real cloud rows (their structured type label is a guess, the printed form was confirmed on the owner's PC), a real device, older Claude Code.
