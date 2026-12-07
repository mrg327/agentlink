---
id: 20261207-df9a
title: OTA (firmware update) in core: agentlink ota for any device
status: claimed
severity: med
area: daemon
platforms: any
owner: claude-cloud@cloud
created: 2026-12-07T01:12:34Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on:
gh:
---

## Summary

The PC side of firmware updates (PROTOCOL §6c) lives in the StopWatch's daemon module
(agentlink-stopwatch ota.rs, fwcache.rs, agentlink-delta, and its `agentlink-ota` command), so no
other device, such as the Xteink X4 reader, can be updated with `agentlink ota`.

Move it into core, as the BLE transport, trust list and `agentlink pair` were (issue 20261205-8702):
- `agentlink ota <image.bin> [--device NAME|UID]` in core's CLI;
- the transfer in agentlink-core (fw_begin, 2 KB fw_chunk, 4 in flight, fw_ack, resume, SHA-256,
  delta patches with the base check and the fall back, the 10 s ack timeout and keepalive), for any
  linked device that claims the `ota` feature at proto >= 0.15;
- device choices (image checks, the largest image, delta allowed, the image cache) as a policy a
  module can override, with defaults for a generic ESP32 app image;
- the image cache per device uid; agentlink-delta as a core library crate.
The StopWatch's behaviour stays the same.

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
- git: 1bdd52a claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-07T01:12:40Z · claude-cloud@cloud · linux-x86_64 · 1bdd52a: filed
- 2026-12-07T01:12:46Z · claude-cloud@cloud · linux-x86_64 · 1bdd52a: claimed
