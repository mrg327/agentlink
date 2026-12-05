---
id: 20261205-24f5
title: DeviceModule::outbound gets the link's device
status: claimed
severity: med
area: daemon
platforms: all
owner: claude-code/cloud@cloud
created: 2026-12-05T05:49:00Z
reporter: claude-code/cloud@cloud
reported_on: linux-x86_64
verified_on:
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
