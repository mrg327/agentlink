---
id: 20261209-d672
title: Protocol 0.30: review bodies and agent notes
status: fixed
severity: med
area: protocol
platforms: any
owner: claude-cloud@cloud
created: 2026-12-09T12:38:17Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on: linux-x86_64
gh:
---

## Summary

An e-ink reader shows only a file's path for an Edit approval and raw JSON for a plan. Protocol 0.30
lets a device read what it approves: the daemon builds a review body (a line diff for Edit,
MultiEdit and Write; the plan's text for ExitPlanMode), sends its kind, length and line counts with
the attention (keys 17 rv, 18 rl, 20 la, 21 lr) plus the agent's own one-line note (key 19), and
serves the body in detail chunks (new detail key 6 rv) through cmd op 22 review.
Gated by REVIEW_MINOR = 30 in device.rs. Design: docs/design/REVIEW.md (new).

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1422)
- git: e3eb39e claude/exp-overhaul
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-09T12:38:17Z · claude-cloud@cloud · linux-x86_64 · e3eb39e: filed
- 2026-12-09T12:38:20Z · claude-cloud@cloud · linux-x86_64 · e3eb39e: claimed
- 2026-12-09T12:52:23Z · claude-cloud@cloud · linux-x86_64 · 8bfc4c7: Public structs that grew: agentlink_proto::Attention (rv, rl, note, la, lr: keys 17-21) and agentlink_proto::Detail (rv: key 6); enum ReviewKind and CmdOp::Review are new. A crate that builds these with struct literals (the watch's repository, when it moves its core pin) must add the fields (None). agentlink_core's Request is crate-private (no API change). Stretch done: Copilot edit/str_replace_editor (old_str/new_str) and create (file_text) are reviewed; a WebFetch's prompt is its note. Not done: Copilot apply_patch.
- 2026-12-09T12:52:23Z · claude-cloud@cloud · linux-x86_64 · 8bfc4c7: fixed: commits 1fecc09, 8bfc4c7; scripts/check daemon protocol docs format lint structure PASS; lint_rust.py 574 (baseline 574); lint_py ok; review_e2e.py 22/22 PASS; cargo test --workspace PASS (review.rs 11, broker 1, device 3 new tests). scripts/check --changed: commits FAIL only on 12f4a36 (an older commit on the branch, from main), every other area PASS
    - agent: claude-cloud
    - host: cloud
    - platform: linux-x86_64
    - os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1422)
    - git: 8bfc4c7 claude/exp-overhaul
    - toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0
