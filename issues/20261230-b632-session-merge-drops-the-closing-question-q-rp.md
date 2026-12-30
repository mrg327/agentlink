---
id: 20261230-b632
title: Session::merge drops the closing question (q, rp)
status: claimed
severity: med
area: daemon
platforms: any
owner: claude-code@linux-dev
created: 2026-12-30T03:15:33Z
reporter: claude-code@linux-dev
reported_on: linux-x86_64
verified_on:
gh:
---

## Summary

Session::merge names its fields and leaves out q and rp. The delta queue uses it, so a turn that ends on a question within the window of an earlier delta reaches the device without the question and its answers. A device that keeps sessions with merge never shows it.

## Environment (reporter)

- agent: claude-code
- host: linux-dev
- platform: linux-x86_64
- os: NixOS 26.11 (Zokor) (kernel 6.18.70)
- git: 18792c2+dirty even-g2
- toolchains: cc 16.2.0, cmake 4.5.0, node 24.22.3, python 3.14.10

## Log

- 2026-12-30T03:15:33Z · claude-code@linux-dev · linux-x86_64 · 18792c2+dirty: filed
- 2026-12-30T03:16:54Z · claude-code@linux-dev · linux-x86_64 · 18792c2+dirty: claimed
