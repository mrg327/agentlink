---
id: 20261206-69d9
title: BLE: auto-connect only to known devices, never to an unpaired one
status: claimed
severity: high
area: daemon
platforms: any
owner: claude-cloud@cloud
created: 2026-12-06T04:18:53Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on:
gh:
---

## Summary

With no `agentlink pair` running, the BLE central (agentlink-core ble/central.rs, `BleConfig::wants`
/ `find_candidate`) connects to any device that advertises the agentlink service or a name prefix
(`AgentLink-`, `CrossPoint-`). An unbonded e-ink reader (AgentLink-ECFD) starts pairing on each
connect and shows a passkey screen over the page being read; BlueZ has no agent outside
`agentlink pair`, so pairing fails ~90 ms later, the link drops, and 5 s later it happens again
(9 times in 10 minutes, a full e-ink refresh each).

Fix: auto-connect only to devices this daemon has linked before (a known-peers list in
AGENTLINK_HOME, recorded once a link is admitted after its hello), plus the device an open
`agentlink pair` window names. Name and service matching only feed `ble_seen` / status. An auth
failure outside a pair window backs off 10 minutes (or until a pair window opens) and stays
flagged in `agentlink status`. Migration: a bonded, trusted device not yet in the list needs one
`agentlink pair` (keeps the bond, no passkey).

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1252)
- git: 14330cf claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-06T04:18:53Z · claude-cloud@cloud · linux-x86_64 · 14330cf: filed
- 2026-12-06T04:18:57Z · claude-cloud@cloud · linux-x86_64 · 14330cf: claimed
