---
id: 20261210-4af7
title: keys: Copilot desktop sessions lack Stop, Open on PC, dismiss and qd
status: fixed
severity: med
area: daemon
platforms: any
owner:
created: 2026-12-10T18:46:32Z
reporter: copilot-app/opus@mac-work
reported_on: macos-arm64
verified_on: macos-arm64
gh:
---

## Summary

Follow-up to issue 20261207-267f (replies through the hook inbox). For a Copilot
desktop-app session (no tty), these still fail:

- Dismissing the finished card does not end the held `agentStop`; the turn waits
  for the whole answer window.
- Stop (Esc, `CmdOp::Cancel`) is refused: the inbox rejects `\x1b`.
- Open on PC (`CmdOp::Focus`) fails: there is no window to raise.
- A sent line waiting in the inbox shows no `qd` preview on the card.
- The done banner opens an empty message: `agentStop` often fires before Copilot
  flushes the turn's last `assistant.message` to `events.jsonl`, so the hook finds
  no final message (6 of 25 desktop stops on 2026-12-10 had one).

Fix: `ack` releases the held wait; Esc latches a stop that denies the next
`preToolUse` and tells the agent to end via `postToolUse`; Open on PC opens
`ghapp://sessions/<sessionId>` on macOS; the inbox notifies `qd`; the hook rereads
the transcript for up to 1 s. Still open: Copilot's 8-block limit, remote sessions,
Stop cannot cut a model reply already streaming.

## Environment (reporter)

- agent: copilot-app/opus
- host: mac-work
- platform: macos-arm64
- os: macOS 26.5 (Darwin 25.5.0)
- git: 9033d85+dirty fix/copilot-desktop-replies
- toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74

## Log

- 2026-12-10T18:46:32Z · copilot-app/opus@mac-work · macos-arm64 · 9033d85+dirty: filed
- 2026-12-10T18:46:41Z · copilot-app/opus@mac-work · macos-arm64 · 9033d85+dirty: fixed: cargo test --workspace (465 core, 23 hook) pass; check format/docs/structure pass; device check pending
    - agent: copilot-app/opus
    - host: mac-work
    - platform: macos-arm64
    - os: macOS 26.5 (Darwin 25.5.0)
    - git: 9033d85+dirty fix/copilot-desktop-replies
    - toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74
