---
id: 20261230-7594
title: cmd.cf: record how the user confirmed (two-step devices have no hold)
status: fixed
severity: med
area: protocol
platforms: any
owner: claude-code@linux-dev
created: 2026-12-30T02:51:23Z
reporter: claude-code@linux-dev
reported_on: linux-x86_64
verified_on: linux-x86_64
gh:
---

## Summary

`cmd.hold_ms` is the measured hold-to-confirm time and approve-class commands need 1000 ms
(1500 for a standing rule). A device with no hold gesture (smart glasses: a click arms the
request, a swipe at least 1000 ms later confirms it) can only send that time as `hold_ms`,
so the audit log claims a hold that never happened.

Wanted: an optional `cmd` key naming the method (0 = hold, the meaning when absent; 1 =
two_step, `hold_ms` is the time between the two gestures). Same minimum times. An unknown
value on a command that needs confirmation is refused. Proto minor bump.

## Environment (reporter)

- agent: claude-code
- host: linux-dev
- platform: linux-x86_64
- os: NixOS 26.11 (Zokor) (kernel 6.18.70)
- git: 51d6c90 even-g2
- toolchains: cc 16.2.0, cmake 4.5.0, node 24.22.3

## Log

- 2026-12-30T02:51:23Z · claude-code@linux-dev · linux-x86_64 · 51d6c90: filed
- 2026-12-30T02:51:32Z · claude-code@linux-dev · linux-x86_64 · 51d6c90: claimed
- 2026-12-30T02:56:06Z · claude-code@linux-dev · linux-x86_64 · e5bd3c9+dirty: Implemented cmd.cf (key 12, uint, enum confirm), proto 0.38. Checked that the branch point's decoder skips an unknown cmd key. Claim not pushed: this work stays on the local branch even-g2, by instruction. Devices built outside core that construct Cmd literally need the new field when they move their pin.
- 2026-12-30T03:09:45Z · claude-code@linux-dev · linux-x86_64 · 4f159ef: fixed: commit 4f159ef; checks: format, structure, docs, lint, protocol pass; cargo test --workspace 763 passed, 4 ignored; node and usb e2e pass; ota e2e passes with UV_PYTHON set to a 3.14 interpreter. device_ws_e2e fails 2 steps and check commits fails 34 old commits, both the same on the branch point. lint_rust needs clippy 0.1.95; run with 0.1.99 for the Linux target only, no new findings; macOS and Windows targets not linted. Not pushed.
    - agent: claude-code
    - host: linux-dev
    - platform: linux-x86_64
    - os: NixOS 26.11 (Zokor) (kernel 6.18.70)
    - git: 4f159ef even-g2
    - toolchains: cc 16.2.0, cmake 4.5.0, node 24.22.3
