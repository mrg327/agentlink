---
id: 20261217-8288
title: dictate: dictation lost when a question is open
status: claimed
severity: high
area: daemon
platforms: macos
owner: copilot-app@mac-work
created: 2026-12-17T19:01:02Z
reporter: copilot-app@mac-work
reported_on: macos-arm64
verified_on:
gh:
---

## Summary

On live a9676a3 the watch sent cmd dictate without q while the session had an open question; the daemon answered 'Answer the agent first' and the watch had already dropped the recording. Also queue.put replaced an earlier queued message, so a second queued dictation silently overwrote the first. Fix: put appends (typed as one message, joined by a space); a dictate that would be refused is queued as if q were set and answers ok.

## Environment (reporter)

- agent: copilot-app
- host: mac-work
- platform: macos-arm64
- os: macOS 26.5 (Darwin 25.5.0)
- git: a9676a3+dirty matthew-ghere-vwusa-dictate-queue
- toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74

## Log

- 2026-12-17T19:01:03Z · copilot-app@mac-work · macos-arm64 · a9676a3+dirty: filed
- 2026-12-17T19:01:07Z · copilot-app@mac-work · macos-arm64 · a9676a3+dirty: claimed
