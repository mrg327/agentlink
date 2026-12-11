---
id: 20261207-267f
title: keys: replies from the device never reach a Copilot desktop session
status: fixed
severity: high
area: daemon
platforms: any
owner:
created: 2026-12-07T20:01:38Z
reporter: copilot-app/opus@mac-work
reported_on: macos-arm64
verified_on: macos-arm64
gh:
---

## Summary

Every free-text reply from a device (keyboard kb_send, quick-reply tiles kb_reply, CmdOp::Type quick replies, dictation, queued messages) is typed into the agent's terminal through `focus::Terminal::send_keys` (focus/mod.rs), which only kitty implements. A Copilot desktop-app session (`copilot --server --stdio` under the GitHub Copilot app) has no tty and no terminal, so every reply fails with "this terminal cannot be typed into" / focus unsupported. Approvals and ask_user answers already work there through blocking hooks (copilot_desktop.rs, LAST-MESSAGE.md §3.4).

Fix: deliver the text through Copilot's hooks. A terminal-less local Copilot session gets a hook-backed terminal: composed keys build a line in the daemon, Enter puts it in the session's inbox. The inbox is delivered mid-turn as `postToolUse` `additionalContext`, and at the end of a turn as `agentStop` `{"decision":"block","reason":text}` (a new turn with the reply as its prompt). With a device linked, `agentStop` of such a session is held for the answer window so a reply to the finished card still gets in; a reply releases it at once. Copilot ends the turn anyway after 8 consecutive blocks (hooks reference, runaway guard).

## Environment (reporter)

- agent: copilot-app/opus
- host: mac-work
- platform: macos-arm64
- os: macOS 26.5 (Darwin 25.5.0)
- git: 0600c84 fix/copilot-desktop-replies
- toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74

## Log

- 2026-12-07T20:01:38Z · copilot-app/opus@mac-work · macos-arm64 · 0600c84: filed
- 2026-12-07T21:35:17Z · copilot-app/opus@mac-work · macos-arm64 · 0600c84+dirty: fixed: Fixed. A Copilot session with no tty gets an inbox (inbox.rs). The device's keys land there. postToolUse delivers a reply as additionalContext, and agentStop holds for the answer window and continues the turn with decision block. Checked live with an X4 Pro over BLE (proto 0.28): a typed reply mid-turn reached a Copilot desktop session, and a typed reply to a finished turn released agentStop after 13 s with decision block. Limits are in LAST-MESSAGE.md §3.5.
    - agent: copilot-app/opus
    - host: mac-work
    - platform: macos-arm64
    - os: macOS 26.5 (Darwin 25.5.0)
    - git: 0600c84+dirty fix/copilot-desktop-replies
    - toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74
