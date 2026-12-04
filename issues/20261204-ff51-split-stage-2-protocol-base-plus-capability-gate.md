---
id: 20261204-ff51
title: Split stage 2: protocol base plus capability-gated extensions
status: fixed
severity: med
area: protocol
platforms: all
owner: claude-code/cloud@cloud
created: 2026-12-04T17:59:15Z
reporter: claude-code/cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
gh:
---

## Summary

Stage 2 of docs/design/SPLIT.md, parent 20261204-70c6: number ranges, open feats with new flags, gating for every group, protocol/ext and split vectors, minor bump.

## Environment (reporter)

- agent: claude-code/cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
- git: c6bc1f5 claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-04T17:59:15Z · claude-code/cloud@cloud · linux-x86_64 · c6bc1f5: filed
- 2026-12-04T18:04:13Z · claude-code/cloud@cloud · linux-x86_64 · f02ad90+dirty: claimed
- 2026-12-04T18:32:57Z · claude-code/cloud@cloud · linux-x86_64 · 4c323ea+dirty: Commit 4c323ea: base agentlink.cddl + protocol/ext/{voice,keys,usage,fw,power,graph,pointer,debug}.cddl; vectors/base and vectors/ext/<ns> (96, plus hello_feats_open); open caps.feats in Rust/C/JS/Python; flags ota 9, power 10, pointer 11, graph 12, usage 13; caps.ext key 9; core fill_caps declares flags. Docs: protocol/README.md is the device-author entry point, protocol/transport/{usb,ble,websocket}.md. Not done here (needs the daemon refactor to land): minor bump and per-group gates minor && feats in device.rs/ota.rs/bench.rs, listed in SPLIT.md §3.8.
- 2026-12-04T18:44:20Z · claude-code/cloud@cloud · linux-x86_64 · ad8cc6e: Commit fixing the C names banner (/* inside comment, caught by the ESP-IDF build). Checks after it: protocol atlas sim (311/311) daemon format structure docs firmware PASS; lint ok but for pre-existing copilot_desktop_e2e.py mypy; commits fails only on pre-existing 12f4a36. E2E tools not run.
- 2026-12-04T18:58:18Z · claude-code/cloud@cloud · linux-x86_64 · 12963f4: Old daemons keep working (coordinator, multi-link): caps.feats (key 8) frozen to flags 0-8, flags 9+ in new optional open list caps.feats_more (key 10), PROTO-13b. Verified: a 0.24 agentlink-proto (minicbor #[cbor(map)] derive) skips unknown map keys; its Feature is #[cbor(index_only)] and refuses 9. tests/old_daemon.rs proves the new hello decodes with the 0.24 Caps. Device never decodes hello, so zcbor not involved. Checks: protocol atlas sim (311/311) daemon format structure docs firmware PASS; lint only pre-existing copilot_desktop_e2e.py mypy. E2E not run (they send the unchanged hello_sim vector).
- 2026-12-04T19:12:36Z · claude-code/cloud@cloud · linux-x86_64 · 4245831+dirty: Daemon half: proto 0.26 (CDDL, agentlink-proto PROTO, LINK_PROTO_MINOR, link_tx.c, PROTOCOL.md, vectors, reference device, conformance runner). CAPS_MINOR = 26 in agentlink-core: from 0.26 voice, usage, graph, trackpad, scroll (core) and ota, power (stopwatch) need their flag; keys and bench already did; below 0.26 unchanged. Tests per group at 25 / 26 without / 26 with. Checks: format, structure, docs, atlas, sim, firmware, daemon pass; device_ws_e2e passes direct.
- 2026-12-04T19:13:59Z · claude-code/cloud@cloud · linux-x86_64 · 54eccf9: fixed: 669fb9b and 12963f4: base plus extensions, feats_more, 0.26 gates every optional group on its flag; checks daemon protocol atlas sim firmware pass
    - agent: claude-code/cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
    - git: 54eccf9 claude/current-overview-status-3her9f
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
