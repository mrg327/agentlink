---
id: 20261204-7f32
title: Question card: a way back to the options after navigating away
status: open
severity: med
area: firmware
platforms: any
owner:
created: 2026-12-04T17:34:16Z
reporter: copilot-app/opus@mac-work
reported_on: macos-arm64
verified_on:
gh:
---

## Summary

User report (2026-12-04, live Copilot ask_user card, Red/Green/Blue): after
scrolling through all the options the card disappeared, and there was no way
back to the options. (In that test the daemon's answer window was 10 s, the
at-keyboard cell, so the expiry may also have closed it.) Expected: navigating
away from a pending question leaves a way to return to it until it expires.

## Environment (reporter)

- agent: copilot-app/opus
- host: mac-work
- platform: macos-arm64
- os: macOS 26.5 (Darwin 25.5.0)
- git: a9bf5bc matthew-ghere-vwusa-copilot-desktop-compat
- toolchains: cc 21.0.0, cmake 4.4.5, ninja 1.13.2, node 26.13.0, python 3.15.2, sdl2 2.32.74

## Log

- 2026-12-04T17:34:17Z · copilot-app/opus@mac-work · macos-arm64 · a9bf5bc: filed
