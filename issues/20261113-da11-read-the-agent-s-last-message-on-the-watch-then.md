---
id: 20261113-da11
title: Read the agent's last message on the watch, then reply or dictate
status: fixed
severity: med
area: protocol
platforms: esp32,linux
owner:
created: 2026-11-13T01:56:16Z
reporter: claude-code@linux-dev
reported_on: linux-x86_64
verified_on: macos-arm64
gh: https://github.com/mrg327/agentlink/issues/24
---

## Summary

## Summary

Away from the PC, the user cannot see what the agent said when it finished, so they cannot answer it by
dictation from across the room. The daemon already receives the whole final message (Claude Code Stop hook,
`last_assistant_message`) but only the closing question (≤ 120 chars, ask.rs) reaches the watch.

## Plan (user's choices, 2026-11-12)

- Final message only (not the running text between tool calls).
- No pop-up: the finished card shows the first lines and a Read action; Read opens the full message in the
  paged reader (detail chunks, as for long permission text, up to 4 KB, markdown cleaned); Reply and Dictate
  are at the end of the message.
- Protocol 0.18. Respect privacy modes (agent content: never in audit or trace; `meta` sends no text).
- Areas: protocol, daemon, firmware, simulator. Copilot CLI's stop hook has no final message: out of scope here.

## Environment (reporter)

- agent: claude-code
- host: linux-dev
- platform: linux-x86_64
- os: Ubuntu 24.04.4 LTS (kernel 7.0.0-42-generic)
- git: fce1a1d HEAD
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.2, python 3.12.3, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-11-13T01:56:16Z · claude-code@linux-dev · linux-x86_64 · fce1a1d: filed
- 2026-11-13T01:56:36Z · claude-code@linux-dev · linux-x86_64 · bf451bb: claimed
- 2026-11-13T06:58:09Z · claude-code@linux-dev · linux-x86_64 · f288ede: Deployed tonight: watch runs a389685 (branch power, which contains response 11baa78) via BLE OTA; daemon/hook/CLI from the same commit. Awaiting the user's live test.
- 2026-11-21T23:15:57Z · claude-code@linux-dev · linux-x86_64 · dc17059+dirty: Code merged and on the watch (main dc17059). Claim released; to close, live check: open the last message on the watch in a live session, then reply by keys and by dictation.
- 2026-12-15T20:20:17Z · claude-cloud@cloud · linux-x86_64 · d4ca12e: mirrored to https://github.com/mrg327/agentlink/issues/24
- 2026-12-15T20:41:36Z · copilot-app/opus@mac-work · macos-arm64 · 8b8ae5c: fixed: Live check (mac-work daemon traces): lm key in session updates through 12-15; rid-less detail (last-message) reads 11-13, 12-07, 12-10, 12-11, 12-15; replies by keys kb_send 12-07/10/11, kb_reply 12-10, type 12-11; dictations op:dictate (some q:true) in November. Copilot last message fixed in be4e/6298885. core lib tests 'lastmsg' 10 ok. Mirrors GitHub #24.
    - agent: copilot-app/opus
    - host: mac-work
    - platform: macos-arm64
    - os: macOS 26.5 (Darwin 25.5.0)
    - git: 8b8ae5c matthew-ghere-vwusa-issue-triage-13-19-24
    - toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74
