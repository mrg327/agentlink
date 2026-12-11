---
status: implemented
owner: protocol
issue: 20261209-d672
last_reviewed: 2026-12-09
summary: 'Read the diff or the plan you approve, and the agent''s own note (protocol 0.30)'
---

# Review bodies and agent notes (proto 0.30, issue d672)

Protocol 0.30 (PROTOCOL.md §5, §6). Code: `daemon/crates/agentlink-core/src/review.rs`, `broker.rs`
(`Request.review`, `Broker::review`), `device.rs` (`REVIEW_MINOR`, `review_cmd`).

## 1. Problem

An `Edit` approval reaches a device as "Edit file" and the file's path; an `ExitPlanMode` approval as
the tool's name and its raw JSON, cut at 160 bytes. The daemon holds the whole tool call, but the device
cannot read what it is asked to allow. A device with a page-sized screen (the e-ink reader) can show a
60-line diff well.

Goals:

- An edit (`Edit`, `MultiEdit`, `Write`) can be read as a line diff, with its added and removed line
  counts, before it is allowed.
- A plan (`ExitPlanMode` with a string `plan`) can be read as prose, and its card says "Review plan".
- The agent's own one-line description of a call (`description`) travels with the request as its note.
- A device below 0.30 sees nothing new and behaves exactly as before.

Not goals:

- Reading the file on disk (line numbers, a `Write` diffed against what it replaces).
- Word-level marks inside a changed line.
- Extending the answer window while a review is read.

## 2. Decisions

- Decided (protocol, 2026-12-09): the device fetches the body with a new `cmd review` (op 22) as
  `detail` chunks marked `rv`, over sending the body with the attention, because most requests are
  answered from the card and a 4 KiB body would cost every device every request.
- Decided (protocol, 2026-12-09): `rv` is a `uint`, not the closed enum, so that a kind a device does
  not know costs it the review and not the whole request (PROTO-22).
- Decided (protocol, 2026-12-09): a line LCS written in the daemon with a 250 000-cell cap, over a diff
  crate, because no new crate is added and an edit's text is small.
- Decided (protocol, 2026-12-09): the note is taken only from the call's own `description` (and a web
  fetch's `prompt`), never made up from the call, because it is shown as the agent's words.

## 3. Design

### 3.1 The keys

| Where | Key | Name | Meaning |
|---|---|---|---|
| attention | 17 | `rv` | what there is to review: 1 a diff, 2 a plan (`review_kind`). 0 is never sent |
| attention | 18 | `rl` | the body's length in bytes, at most 4096. Always with `rv` |
| attention | 19 | `note` | the agent's own description of the call, at most 120 bytes |
| attention | 20 | `la` | lines the edit adds; only with `rv` 1 |
| attention | 21 | `lr` | lines it removes; only with `rv` 1 |
| cmd | op 22 | `review` | send request `rid`'s review body from byte `arg` (default 0) |
| detail | 6 | `rv` | on every chunk of a review body: its kind. Absent on any other chunk |

`cmd review {rid, arg: off}` answers as `cmd detail` does: chunks of at most 1024 bytes cut on
character boundaries, in order from `off`, each with `rid`, `sid`, `off`, `total` and `rv`, then
`result ok`. It fails with `stale` when the request is gone; `denied` when the request has no review
body, when the offset is not a character boundary, when `rid` is missing, or when the device's privacy
is `meta`; `unsupported` for a device below 0.30.

### 3.2 Which requests

| Tool call | `rv` | Body | `la` / `lr` |
|---|---|---|---|
| `Edit` | 1 | the path, then one hunk: the line diff of `old_string` against `new_string` | counted |
| `MultiEdit` | 1 | the path, then one hunk per edit | summed |
| `Write` | 1 | the path, then one hunk with every line of `content` added | lines / 0 |
| `ExitPlanMode` with a string `plan` | 2 | the plan, cleaned as a last message is (`lastmsg::clean`) | none |
| Copilot CLI `edit` / `str_replace_editor` with `old_str` and `new_str`, `create` with `file_text` | 1 | as `Edit` / `Write` | counted |
| anything else | none | | |

For a plan the card's title is "Review plan" and its 160-byte text the plan's start. When `plan` is not
a string the card is as before 0.30. No file is read.

### 3.3 The body

Plain UTF-8, at most 4096 bytes, every line ended by `\n`. A plan is its text. A diff:

```text
src/net/retry.rs            the first line: the path as the tool call gives it
@                           a hunk starts ("@ 41" is reserved for a known line number)
 fn next_delay(&self) {     a space: a line that stays
-    Duration::from_secs(1) a minus: a line that goes
+    let step = ...;        a plus: a line that comes
~ 9                         nine lines left out here
```

- A line's mark is its first byte; its text follows at once.
- Tabs become two spaces; a trailing `\r` and trailing spaces go; other control characters become `?`.
- Each line, the path and the note are drawable text (PROTOCOL.md §2a, `text::drawable`): "→" is
  "->", an emoji is dropped, a run of letters no font draws is one U+FFFD mark.
- A line longer than 200 bytes is cut on a character boundary and ends in `…`.
- Inside a hunk, a run of unchanged lines keeps the 3 next to each change it touches and a `~ n` for
  the rest (so a run between two changes is shortened when it is longer than 6).
- A body that would pass 4096 bytes is cut at a line end; its last line is `~ n`, the diff lines
  dropped. `la` and `lr` still count the whole diff.
- The diff is the longest common subsequence of the two texts' lines. Above 250 000 cells
  (lines times lines) every old line is removed and every new one added.

### 3.4 The note

The call's `description` when it is a non-empty string (for `WebFetch`, its `prompt` when there is no
description), control characters turned into spaces, trimmed, cut to 120 bytes on a character
boundary with `…`. Any request may carry one, a shell command most often.

### 3.5 Safety and limits

- Gate `REVIEW_MINOR = 30` in `device.rs`: `Conn::send` clears keys 17 to 21 for an older peer, and
  `cmd review` answers it `unsupported`, so a 0.29 reader or the watch see nothing new.
- The note and the body are agent content: the note goes where the request's `text` goes; `cmd review`
  is refused under privacy `meta`, as `cmd detail` is. The trace records review chunks and the note as
  it records a request's text and its detail chunks. `la` and `lr` are counts.
- A review never answers anything: approve and deny are unchanged, and the daemon's hold floors apply.

| Reader | Daemon | What happens |
|---|---|---|
| 0.29 | 0.30 | none of keys 17 to 21, op 22 refused: as before |
| 0.30 | 0.29 | no `rv`, so no `cmd review`; the full text by `cmd detail` as before |
| 0.30 | 0.30 | everything |

## 4. Checks

| Size | Test | Command |
|---|---|---|
| small | `review.rs`: edit, multi-edit, write, plan, a cut 300-line edit, the cell cap, CRLF and tabs, a cut note; `broker.rs`: titles, keys and `Broker::review` | `cargo test -p agentlink-core review` |
| small | `device.rs`: a 0.29 device gets no key and `unsupported`; a 0.30 device gets chunks with `rv` and `ok`; stale, denied, privacy `meta` | `cargo test -p agentlink-core review` |
| medium | vectors `attention_review_diff`, `attention_review_plan`, `cmd_review`, `detail_review` | `scripts/check protocol` |
| medium | a daemon with a scratch home, fake devices at 0.30 and 0.29, the real hook with an edit, a write, a plan and a shell command | `uv run --with cbor2 --with websockets python daemon/tools/review_e2e.py $PWD` |
| large | the e-ink reader's Review screen (its repository's overhaul plan, H5 and H6) | on the device |

## 5. Later

- Line numbers in `@` and a `Write` diffed against the file it replaces (read from disk).
- Word-level marks inside changed lines; notebook edits; Copilot's `apply_patch`.
- Reading a review extends the answer window.
