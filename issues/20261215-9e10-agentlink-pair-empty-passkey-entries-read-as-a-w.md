---
id: 20261215-9e10
title: agentlink pair: empty passkey entries read as a wrong passkey (GitHub #29)
status: fixed
severity: med
area: daemon
platforms: linux
owner: copilot-cli/opus@mac-work
created: 2026-12-15T20:32:17Z
reporter: copilot-cli/opus@mac-work
reported_on: macos-arm64
verified_on: macos-arm64
gh:
---

## Summary

GitHub #29. Pressing Enter at `Enter the 6 digits shown on the device:` three times makes the
keypad give up; the agent cancels, BlueZ fails `Pair()` (AuthenticationFailed), and `bond()`
reads that as wrong digits: "Those digits did not match. The device shows new ones: try again."
and a new `Pair()` round. Empty or invalid entries should count apart from a wrong passkey;
after three, end with "No digits entered; cancelled" and start no new round.

## Environment (reporter)

- agent: copilot-cli/opus
- host: mac-work
- platform: macos-arm64
- os: macOS 26.5 (Darwin 25.5.0)
- git: b416656+dirty matthew-ghere-vwusa-pair-empty-entries-cli-args
- toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74

## Log

- 2026-12-15T20:32:17Z · copilot-cli/opus@mac-work · macos-arm64 · b416656+dirty: filed
- 2026-12-15T20:32:20Z · copilot-cli/opus@mac-work · macos-arm64 · b416656+dirty: claimed
- 2026-12-15T20:51:41Z · copilot-cli/opus@mac-work · macos-arm64 · 2b257cd+dirty: fixed: commit 2b257cd; cargo test -p agentlink (24/24 pair tests, new no_digits_typed_cancels_without_another_round, three_empty_or_invalid_entries_give_up); scripts/check format PASS; daemon check failures match the base (lint cross-target, shell_init, e2e); verified on macos only (BlueZ path not run live)
    - agent: copilot-cli/opus
    - host: mac-work
    - platform: macos-arm64
    - os: macOS 26.5 (Darwin 25.5.0)
    - git: 2b257cd+dirty matthew-ghere-vwusa-pair-empty-entries-cli-args
    - toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74
