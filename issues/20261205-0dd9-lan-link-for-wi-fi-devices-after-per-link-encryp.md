---
id: 20261205-0dd9
title: LAN link for Wi-Fi devices, after per-link encryption
status: open
severity: low
area: protocol
platforms: all
owner:
created: 2026-12-05T05:49:01Z
reporter: claude-code/cloud@cloud
reported_on: linux-x86_64
verified_on:
gh: https://github.com/mrg327/agentlink/issues/27
---

## Summary

Plan: docs/agentlink/PLAN.md in mrg327/crosspoint-agentlink (CrossPoint e-ink readers as a second device). A Wi-Fi reader cannot reach the loopback-only WebSocket. A LAN listener needs the planned per-link AEAD and USB-first pairing (PROTOCOL.md section 8 items 1-2) first, since approve must not cross a LAN in clear text. Opt-in, separate from the loopback WebSocket (see 20261205-d251).

## Environment (reporter)

- agent: claude-code/cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
- git: fccf900 claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-05T05:49:01Z · claude-code/cloud@cloud · linux-x86_64 · fccf900: filed
- 2026-12-15T20:20:19Z · claude-cloud@cloud · linux-x86_64 · d4ca12e: mirrored to https://github.com/mrg327/agentlink/issues/27
