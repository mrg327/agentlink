---
id: 20261218-cda4
title: Devices show only top-level sessions; a Project's child sessions only when they need the user
status: fixed
severity: med
area: daemon
platforms: any
owner: copilot-app/opus@mac-work
created: 2026-12-18T18:05:05Z
reporter: copilot-app/opus@mac-work
reported_on: macos-arm64
verified_on: macos-arm64
gh:
---

## Summary

The Copilot app's persistent Projects start child sessions (and those start more). Each child is its own
Copilot CLI session, so every one reaches the StopWatch, the SmartiPi dashboard and the X4 reader and
crowds them, though the user talks to the Project, not the children.

Signal: a child's first prompt (sessionStart `initialPrompt`, `userPromptSubmitted` `prompt`, events.jsonl
`user.message`) is the coordinator's kickoff: a `<cross_session_message>` with
`forwarded_from_coordinator: true`, and from app 1.0.119 a `<copilot_coordinated_child>` block.
Runtime sub-agents (Copilot `task`, `parentAgentId`; Claude Code subagents, same `session_id`) already
fold into their parent. Claude Code, pi, cloud and jobs carry no parent signal: top level.

Wanted: a nested session reaches no device unless it needs the user (input, a request) or is selected,
like an evicted session coming back; `~/.agentlink/nested` (`show`/`hide`, globally and per device) to
change it. No wire change.

## Environment (reporter)

- agent: copilot-app/opus
- host: mac-work
- platform: macos-arm64
- os: macOS 26.5 (Darwin 25.5.0)
- git: 92623e7 matthew-ghere-vwusa-top-level-sessions-only
- toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74

## Log

- 2026-12-18T18:05:06Z · copilot-app/opus@mac-work · macos-arm64 · 92623e7: filed
- 2026-12-18T18:05:10Z · copilot-app/opus@mac-work · macos-arm64 · 92623e7: claimed
- 2026-12-18T18:11:24Z · copilot-app/opus@mac-work · macos-arm64 · 9631cf0: fixed: commit 9631cf0; checks format structure docs lint protocol PASS; cargo test core/proto/hook all pass. Signal: Copilot app Project children only (first-prompt markers); runtime sub-agents already folded; others top level. Knob ~/.agentlink/nested / AGENTLINK_NESTED (default hide)
    - agent: copilot-app/opus
    - host: mac-work
    - platform: macos-arm64
    - os: macOS 26.5 (Darwin 25.5.0)
    - git: 9631cf0 matthew-ghere-vwusa-top-level-sessions-only
    - toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74
