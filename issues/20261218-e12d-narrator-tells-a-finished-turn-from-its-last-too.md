---
id: 20261218-e12d
title: Narrator tells a finished turn from its last tool, not its result
status: fixed
severity: med
area: daemon
platforms: any
owner:
created: 2026-12-18T19:12:27Z
reporter: copilot-app@mac-work
reported_on: macos-arm64
verified_on: macos-arm64
gh:
---

## Summary

User report: when a computer-use session finished, the spoken line told the tools that were used,
not what the agent returned. narrator.rs Mirror::facts set summary = sum (the last tool step,
hook_source step_summary) else lp. A Done line should come from the final message (registry last),
and the LLM should be told to say what the agent concluded, not list tools.

## Environment (reporter)

- agent: copilot-app
- host: mac-work
- platform: macos-arm64
- os: macOS 26.5 (Darwin 25.5.0)
- git: c9dcbbb+dirty matthew-ghere-vwusa-agent-voice
- toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74

## Log

- 2026-12-18T19:12:27Z · copilot-app@mac-work · macos-arm64 · c9dcbbb+dirty: filed
- 2026-12-18T19:13:01Z · copilot-app@mac-work · macos-arm64 · d30a406: fixed: commit d30a406; checks format structure docs lint protocol, cargo test core/proto/hook
    - agent: copilot-app
    - host: mac-work
    - platform: macos-arm64
    - os: macOS 26.5 (Darwin 25.5.0)
    - git: d30a406 matthew-ghere-vwusa-agent-voice
    - toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, rustc 1.99.1, cargo 1.99.1, sdl2 2.32.74
