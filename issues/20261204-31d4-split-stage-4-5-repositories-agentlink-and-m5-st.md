---
id: 20261204-31d4
title: Split stage 4-5: repositories agentlink and m5-stopwatch-agentlink, third-party device kit
status: fixed
severity: med
area: docs
platforms: all
owner:
created: 2026-12-04T18:17:58Z
reporter: claude-code/cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
gh:
---

## Summary

Stages 4 and 5 of docs/design/SPLIT.md (§3.5, §3.8), parent 20261204-70c6. Needs the owner to create m5-stopwatch-agentlink and rename this repository to agentlink.

## Environment (reporter)

- agent: claude-code/cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
- git: f02ad90+dirty claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-04T18:17:58Z · claude-code/cloud@cloud · linux-x86_64 · f02ad90+dirty: filed
- 2026-12-04T18:31:31Z · claude-code/cloud@cloud · linux-x86_64 · 87b3b68: Stage 5 kit, part 1 (commits 783aa77, then the e2e commit): examples/device-ws/device.py (reference device over WebSocket, --auto, --count, --listen), protocol/conformance/conformance.py (daemon side; 10 steps: hello, welcome, snapshot, delta, attention, answer, unknown, unclaimed, resync, envelopes), docs/guide/build-a-device.md (path 2 marked as landing with stage 1), daemon/tools/device_ws_e2e.py as a step of scripts/check daemon and a daemon.yml job. Results: e2e 10/10 own checks plus conformance 10/10 against the reference device; conformance 10/10 against the StopWatch simulator (headless, scripted holds; the sim claims every feat, so 'unclaimed' sends nothing to it). scripts/check format structure docs PASS; lint and commits FAIL on pre-existing items only: daemon/tools/copilot_desktop_e2e.py has no lint_py baseline (from 1f9b4e6) and commit 12f4a36 has a 79-char subject. Not done here: examples/device-template (needs the stage 1 DeviceModule API), stage 4 (needs the owner). Disk on the cloud box was nearly full, so the sim run used an existing simulator build of main (firmware unchanged since).
- 2026-12-04T20:27:12Z · claude-code/cloud@cloud · linux-x86_64 · 13c7733: fixed: core commits 9006cad..13c7733 (device removed, agentlinkd device-less, examples/device-template, checks and docs without a device, issues moved); device repo m5-stopwatch-agentlink built with its own checks. Checks: scripts/check format structure docs protocol PASS, cargo test --workspace PASS, lint PASS but for the known copilot_desktop_e2e.py lint_py findings; device: format structure docs protocol atlas lint sim firmware PASS, daemon tests and ota/power/trust e2e pass
    - agent: claude-code/cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
    - git: 13c7733 worktree-agent-ae75196f081cbf588
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
