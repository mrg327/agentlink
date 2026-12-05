---
id: 20261205-9e39
title: Generic USB and BLE transports in core, claimed by device_class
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

Plan: docs/agentlink/PLAN.md in mrg327/crosspoint-agentlink (CrossPoint e-ink readers as a second device). The USB (COBS+CRC) and BLE (fragmentation) transports live in agentlink-stopwatch and are generic apart from VID/PID, UUIDs, a name prefix and pairing hooks (~1,000 lines). Move them to core (or a shared crate) with parameters; a USB transport opens candidate ports (ESP USB-JTAG 303A:1001 is shared by the StopWatch S3 and Xteink C3 readers) and hands the link to the module or generic handler that claims the hello's device_class; define a standard agentlink BLE service UUID; trust list and agentlink pair work for every device, so a device that speaks the protocol needs no daemon module. StopWatch behaviour unchanged.

## Environment (reporter)

- agent: claude-code/cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
- git: fccf900 claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-05T05:49:00Z · claude-code/cloud@cloud · linux-x86_64 · fccf900: filed
- 2026-12-05T07:19:15Z · claude-code/cloud@cloud · linux-x86_64 · bffa08a: claimed
- 2026-12-05T07:19:41Z · claude-code/cloud@cloud · linux-x86_64 · bffa08a: MVP scope: USB only. The USB transport moves to agentlink-core (feature usb), links claimed by DeviceModule::claims; BLE stays in the StopWatch for now (its UUIDs, name prefix and pairing hooks) and follows later.
