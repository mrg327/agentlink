---
id: 20261207-df9a
title: OTA (firmware update) in core: agentlink ota for any device
status: fixed
severity: med
area: daemon
platforms: any
owner: claude-cloud@cloud
created: 2026-12-07T01:12:34Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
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
- 2026-12-07T01:37:55Z · claude-cloud@cloud · linux-x86_64 · ac741d5: Policy fields: max_image, project, chip, signed, delta, cache (FwPolicy, DeviceModule::firmware). Generic default: any ESP-IDF app image <= 16 MB, unsigned ok, patches ok, cache fw/<uid>. Device needs: ota feature (flag 9, feats_more) at proto >= 0.15; fw in hello = app desc version (used for rollback detection and delta base). Not yet general: RECONNECT_WAIT 20 s vs the watch's 30 s, base found by version string only, no device-reported slot size or running-image hash in hello.
- 2026-12-07T01:37:55Z · claude-cloud@cloud · linux-x86_64 · ac741d5: fixed: commits 3ff8ba8, ac741d5; scripts/check --changed: format, structure, protocol, docs, lint, daemon PASS (incl. new daemon/tools/ota_e2e.py 25/25); commits FAIL only on the known 12f4a36. StopWatch pinned in 33e8338: format structure lint daemon sim commits PASS, its ota_e2e.py 25/25.
    - agent: claude-cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
    - git: ac741d5 claude/current-overview-status-3her9f
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
