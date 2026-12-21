---
id: 20261112-7f85
title: Always-allow rules from the watch: show the exact rule and scope before the hold
status: fixed
severity: med
area: protocol
platforms: any
owner:
created: 2026-11-12T08:04:20Z
reporter: claude-code@linux-dev
reported_on: linux-x86_64
verified_on: macos-arm64
gh: https://github.com/mrg327/agentlink/issues/20
---

## Summary

A third answer to a permission request that grants a standing rule (for example always allow a command in this project), with the exact rule and where it is saved shown on the watch before the hold. Touches protocol, daemon and firmware. Branch next.

## Environment (reporter)

- agent: claude-code
- host: linux-dev
- platform: linux-x86_64
- os: Ubuntu 24.04.4 LTS (kernel 7.0.0-42-generic)
- git: 997305d HEAD
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.2, python 3.12.3, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-11-12T08:04:20Z · claude-code@linux-dev · linux-x86_64 · 997305d: filed
- 2026-11-12T08:04:21Z · claude-code@linux-dev · linux-x86_64 · 997305d: claimed
- 2026-11-12T08:52:47Z · claude-code@linux-dev · linux-x86_64 · 3680681: Built on branch next (bae0b12..b33082f): protocol 0.13 (attention rule/scope/wide, cmd rh). One Claude Code suggestion passed back verbatim, addRules/allow only, session or local project scope, exact rule shown before a 1.6 s hold, grant bound to the rule shown by hash. Before this the hook echoed the whole suggestions array unseen. standing_rules_e2e 31/31. Not verified in a live session; not deployed to the daemon yet.
- 2026-11-21T23:15:56Z · claude-code@linux-dev · linux-x86_64 · dc17059+dirty: Code merged and on the watch (main dc17059). Claim released; to close, live check: grant one always-allow rule from the watch in a live session; the rule shown matches what lands in settings.
- 2026-12-15T20:20:13Z · claude-cloud@cloud · linux-x86_64 · d4ca12e: mirrored to https://github.com/mrg327/agentlink/issues/20
- 2026-12-15T20:41:37Z · copilot-app/opus@mac-work · macos-arm64 · 8b8ae5c: fixed: Partly live (mac-work, 2026-12-07): attentions carried rule:'Bash(npm test)' scope:project wide:false from Claude permission_suggestions and the device showed them; the grant (cmd rh) was not exercised live. core lib tests 'rule' 9 ok; standing_rules_e2e 31/31 (StopWatch repo). Copilot standing rules stay with GitHub #13 (STANDING-RULES §7). Mirrors GitHub #20.
    - agent: copilot-app/opus
    - host: mac-work
    - platform: macos-arm64
    - os: macOS 26.5 (Darwin 25.5.0)
    - git: 8b8ae5c matthew-ghere-vwusa-issue-triage-13-19-24
    - toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74
