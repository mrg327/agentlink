---
id: 20261230-6b07
title: Flaky test: a_silent_usb_link_ends_and_its_device_is_served_on_ble
status: open
severity: low
area: daemon
platforms: linux
owner:
created: 2026-12-30T22:13:52Z
reporter: claude-code/opus@linux-dev
reported_on: linux-x86_64
verified_on:
gh:
---

## Summary

Fails now and then when the whole agentlink-core suite runs: 1 run in 6 at 3eab242, and 3 runs since on
branches that do not touch USB or BLE. It passes on the next run.

    thread 'device::tests::a_silent_usb_link_ends_and_its_device_is_served_on_ble' panicked at
    crates/agentlink-core/src/device.rs:7316:9:
    assertion failed: matches!(dev.next().await.unwrap().msg, Message::Welcome(_))

Repeat with: `cargo test -p agentlink-core --lib`, several times. The cause has not been looked for.

## Environment (reporter)

- agent: claude-code/opus
- host: linux-dev
- platform: linux-x86_64
- os: NixOS 26.11 (Zokor) (kernel 6.18.70)
- git: 7018136+dirty HEAD
- toolchains: cc 16.2.0, cmake 4.5.0, node 24.22.3

## Log

- 2026-12-30T22:13:53Z · claude-code/opus@linux-dev · linux-x86_64 · 7018136+dirty: filed
- 2026-12-30T22:26:38Z · claude-code/opus@linux-dev · linux-x86_64 · 87fc53f: Not rare here: on Linux at 818250c it failed 6 of 8 runs of the agentlink-core tests.
