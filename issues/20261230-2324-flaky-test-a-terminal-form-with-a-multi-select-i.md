---
id: 20261230-2324
title: Flaky test: a_terminal_form_with_a_multi_select_is_held_for_a_device
status: open
severity: low
area: daemon
platforms: linux
owner:
created: 2026-12-30T22:26:38Z
reporter: claude-code/opus@linux-dev
reported_on: linux-x86_64
verified_on:
gh:
---

## Summary

hook_source::tests::a_terminal_form_with_a_multi_select_is_held_for_a_device_that_shows_it fails now and
then on a busy machine: at 818250c, 1 of 12 runs of the hook_source tests with four running at once.
The panic is at the unwrap of its 5 s timeout. The cause has not been looked for.

## Environment (reporter)

- agent: claude-code/opus
- host: linux-dev
- platform: linux-x86_64
- os: NixOS 26.11 (Zokor) (kernel 6.18.70)
- git: 87fc53f HEAD
- toolchains: cc 16.2.0, cmake 4.5.0, node 24.22.3

## Log

- 2026-12-30T22:26:38Z · claude-code/opus@linux-dev · linux-x86_64 · 87fc53f: filed
