---
id: 20261205-24f5
title: DeviceModule::outbound gets the link's device
status: fixed
severity: med
area: daemon
platforms: all
owner: claude-code/cloud@cloud
created: 2026-12-05T05:49:00Z
reporter: claude-code/cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
gh:
---

## Summary

Plan: docs/agentlink/PLAN.md in mrg327/crosspoint-agentlink (CrossPoint e-ink readers as a second device). outbound(&mut Message) has no link or device argument and runs for every module, so with two devices registered the StopWatch's watchtext filter would squeeze another device's text. Pass the Device/LinkInfo and run a module's outbound only on links it admitted.

## Environment (reporter)

- agent: claude-code/cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
- git: fccf900 claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-05T05:49:00Z · claude-code/cloud@cloud · linux-x86_64 · fccf900: filed
- 2026-12-05T07:19:16Z · claude-code/cloud@cloud · linux-x86_64 · bffa08a: claimed
- 2026-12-05T07:50:04Z · claude-code/cloud@cloud · linux-x86_64 · 04697c7: fixed: commit 4257dbc: outbound(&self, dev: &Device, msg) runs only for the module that claimed the link (device.rs test a_claimed_link_is_its_modules_alone..., tests/module.rs, template); checks as d251; StopWatch adapted in m5-stopwatch-agentlink feat/core-usb (its issue 20261205-941b)
    - agent: claude-code/cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
    - git: 04697c7 worktree-agent-a7300606c88c1c167
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
