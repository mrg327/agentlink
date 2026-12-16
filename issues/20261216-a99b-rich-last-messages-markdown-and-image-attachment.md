---
id: 20261216-a99b
title: Rich last messages: markdown and image attachments (proto 0.35)
status: claimed
severity: med
area: protocol
platforms: any
owner: copilot-app@mac-work
created: 2026-12-16T21:27:43Z
reporter: copilot-app@mac-work
reported_on: macos-arm64
verified_on:
gh:
---

## Summary

Devices that opt in with hello caps.rich get the last message as raw markdown (session lf) plus image attachments (session lx, cmd blob, mt blob). Path allowlist, magic-byte type check, size caps, privacy meta withholds. SmartiPi proposal rich-last-message-proposal.md.

## Environment (reporter)

- agent: copilot-app
- host: mac-work
- platform: macos-arm64
- os: macOS 26.5 (Darwin 25.5.0)
- git: 0fd3867 matthew-ghere-vwusa-rich-last-message
- toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74

## Log

- 2026-12-16T21:27:44Z · copilot-app@mac-work · macos-arm64 · 0fd3867: filed
- 2026-12-16T21:27:48Z · copilot-app@mac-work · macos-arm64 · 0fd3867: claimed
