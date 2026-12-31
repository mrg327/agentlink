---
status: implemented
owner: daemon
issue: [20261113-da11, 20261113-bcd9, 20261216-a99b]
last_reviewed: 2026-11-13
summary: Read what the agent said, answer what it asks (protocol 0.18); rich last messages (0.35)
---

# Last message and questions: read what the agent said, answer what it asks

> Status: built on branch `response` (issues 20261113-da11 and 20261113-bcd9). Protocol 0.18. Run against the
> real hook and daemon with fake devices (`daemon/tools/last_message_e2e.py`) and in the simulator; not yet on
> the device or against a live Claude Code session.

The owner's ask: "when I step away from my pc with the watch, I need to be able to see what the agent said in
order to be able to do something like dictate from across the room." And: when Claude Code asked a question
with `AskUserQuestion`, the watch "was only able to 'open on PC', not able to respond on it".

## 1. What the user gets

| Where | What |
|---|---|
| The finished card (HOME, a Claude Code or Copilot CLI session that is done) | The first lines of the agent's final message in place of the step text, and a `Read` button. No pop-up, no extra buzz. |
| `Read` (the button, or `Read` in the agent menu) | The message in the paged reader (seven lines a page, `2 of 6`), fetched from the daemon as it is read. Markdown is cleaned to plain text. |
| The end of the message | `Reply` and `Dictate` under the last page: the Reply list (the closing question's answers first, then the user's quick replies) or the voice flow, which types into the session (or queues it if the agent is working again, proto 0.17). |
| A question from the agent (`AskUserQuestion`) | One question at a time: its header and text, its options as rows. Single choice: hold the row you want. Several choices: tap rows to tick them, then hold `Send`. `Other` dictates a free answer. With several questions, each answer moves to the next one and the last sends them all together. The terminal's own question appears if the watch does not answer within the answer window. |

Copilot CLI's `agentStop` carries no final message; `agentlink-hook` reads it from the session transcript
(§2.1, issue 20261113-be4e). Under privacy `meta` the card
shows no text and the reader is not offered (the daemon says only that a message exists).

## 2. The last message (issue da11)

### 2.1 Source and lifetime

- Claude Code's `Stop` hook input has `last_assistant_message`: "the text content of Claude's final response"
  ([hooks](https://code.claude.com/docs/en/hooks), checked 2026-11-12). Only `Stop` is used: `StopFailure`
  carries the API error string in that field, and a sub-agent's stop is not its parent's.
- Copilot CLI's `agentStop` input has no message, but names the session transcript (`transcriptPath`, the
  session's `events.jsonl`, checked with Copilot CLI 1.0.106), which already holds the turn's end when the hook
  fires. `agentlink-hook` reads the last 512 KB and puts the newest final message since the last `user.message`
  into `last_assistant_message`: an `assistant.message` with text and no tool call, or a `session.task_complete`
  summary (autopilot ends with that tool). Sub-agent events (`parentToolCallId`) are skipped. The hook reads it,
  not the daemon, because on a remote session only the hook can see the file.
- The daemon keeps **one message per session**, the last one, in memory only (lost on a daemon restart, dropped
  with the session). A new `Stop` replaces it. A new prompt (`UserPromptSubmit`) **clears** it: from then on the
  message describes a turn that is over, and the card shows the agent working instead. (Decided 2026-11-12. The
  alternative, keeping it until the next stop, would let a stale answer sit next to a running turn.)
- Only the final message, never the text between tool calls (the owner's choice).

### 2.2 Cleaning (`agentlink-core/src/lastmsg.rs`)

The watch has no markdown renderer, so the daemon turns the message into readable plain text:

| Markdown | On the watch |
|---|---|
| `# Heading`, `**bold**`, `*em*`, `_em_`, `` `code` `` | the words alone (`__name__` around one identifier is kept: it is a name) |
| `- item`, `* item`, `+ item` | `• item` (nested: two spaces per level) |
| `1. item` | unchanged |
| `> quote` | the text |
| fenced code block | its lines, unchanged, at most 6 of them, then `  … N more lines` |
| table | one line per row, cells joined by ` · `; the separator row dropped |
| `[text](url)`, `![alt](url)` | `text`, `alt` |
| `---` | a blank line |
| two or more blank lines | one |

Then the text is made drawable like the request reader's (`broker::detail_text`), except that a few common
symbols get a drawable stand-in (`→` `->`, `⇒` `=>`, `≥` `>=`, `≠` `!=`, `✓` `✔` `✅` `[x]`, `❌` `✗` `[ ]`, `▸` `•`) and emoji and other characters outside
the watch's glyph set are dropped instead of spelled out: this is something to read, not a command to approve.
At most **4096 bytes** (the reader's buffer, `DETAIL_CAP`), cut on a line or character boundary with `…`.

### 2.3 Protocol (0.18)

```cddl
session.36 lm: uint    ; the last message's id, new for each message; 0 = none        ┐ only to devices
session.37 ll: uint    ; its length in bytes as cleaned (<= 4096)                      │ with proto
session.38 lp: tstr    ; its start, one paragraph, <= 160 bytes; "" under privacy meta ┘ >= 0.18
detail.5   lm: uint    ; on chunks of a last message (no rid)
cmd_op_detail {sid, arg: off} with no rid  ; the session's last message from byte off
```

- The preview is the first paragraph (and the next one when the first is a heading-like line), whitespace
  collapsed, cut between words with `…`. A stop whose message cleans to nothing clears the old one.
- Keys 36-38 come with the delta that enters done (and in a snapshot) and are cleared with `lm: 0, ll: 0,
  lp: ""` (a delta cannot remove a key) when a prompt starts.
- `cmd detail` without a `rid` from a device with proto >= 0.18 asks for the session's last message; the
  daemon answers with `detail {sid, text, off, total, lm}` chunks of at most 1024 bytes, cut on UTF-8
  boundaries, then `result ok`. `stale` when the session has no message, `denied` under privacy `meta` or for an
  offset inside a character. A device below 0.18 never asks: there it is `denied` (`rid required`) from 0.11 and
  `unsupported` below, as before. With a `rid` it is the request text, as before.
- **Bound to the message.** The device keeps a chunk only if it names the session it asked for, the message id
  it showed (`lm`), the offset it has reached and the length the session announced (`ll`). A new message (new
  `lm`) starts over; a chunk of another one is dropped.
- **Privacy.** Agent content: `lp` and the chunks' `text` never reach the audit log or the trace (`<private>`,
  as for `q`, `rp` and `qd`), and the Stop hook line's `last_assistant_message` is redacted before it is traced.
  Under privacy `meta`, `lm` and `ll` are still sent (a message exists), `lp` is `""` and `detail` is refused.
  The `decision` audit line says `<private>` for a question's answers. A question's own text and options (`qs`)
  are traced like any request's `title` and `text`.
- Older devices get none of it. A 0.18 watch on an older daemon never sees `lm`, so it shows the card as before.

## 3. Questions (issue bcd9)

### 3.1 What Claude Code sends and expects (checked 2026-11-12)

From the [hooks reference](https://code.claude.com/docs/en/hooks):

- `AskUserQuestion`'s input (the daemon accepts 1-4 options per question, as the CDDL does): `questions`, "each with a `question` string, short `header`, `options` array, and
  optional `multiSelect` flag" (options are `{label, description}`; 1-4 questions, 2-4 options each).
- `answers`: "Maps question text to the selected option label. **Multi-select answers join labels with
  commas.** Claude doesn't set this field; supply it via `updatedInput` to answer programmatically."
- `PermissionRequest` decision: `updatedInput` "For `"allow"` only: modifies the tool's input parameters before
  execution. Replaces the entire input object … `AskUserQuestion` and `ExitPlanMode` need this field."
- "Returning `"allow"` alone is not sufficient for these tools."

From the owner's live trace (2026-11-12): Claude Code sends `PermissionRequest` with `tool_name`
`AskUserQuestion`, and after an answer in the terminal the tool's input was `{questions, answers, annotations}`
with `answers` = `{"<question text>": "<chosen label>"}`, one entry per question.

**Verified** (docs + trace): the hook event, the input shape, `answers` keyed by the question text with the
chosen label, `updatedInput` on a `PermissionRequest` allow. **Assumed**, not yet seen live: the separator for
several labels (the docs say "commas"; the daemon joins with `", "`),
that a free "Other" answer is the typed text itself, and that `annotations` may be left out (it is optional and
the daemon does not send it). The e2e test checks the hook output against this shape; the first live run must
confirm it.

### 3.2 The daemon

- **Held where approvals are held.** The `PermissionRequest` for `AskUserQuestion` is a held request with the
  answer window (ANSWER-WINDOW.md), like an approval: the terminal shows its own question when the window ends,
  on Open on PC, or when the hook goes away; first answer wins, and silence never answers. `PreToolUse` for
  `AskUserQuestion` no longer holds anything (the hook does not block on it; an older hook that still waits is
  answered "no decision" at once), so a question is never held twice.
- **The request.** `kind` question; `title` the header (or `2 questions`), `text` the first question, and the new
  `qs` (attention key 16) with every question: header (<= 16 bytes), question (<= 160 bytes), options (label
  <= 48 bytes, description <= 120 bytes) and `m` for multi-select. Descriptions are shortened, then dropped, if
  the message would pass 3 KB. A malformed question (no options, more than four of anything) is a notice: the
  card shows it with Open on PC only.
- **Answering: `cmd answer` (op 19)** `{sid, rid, picks, aids, hold_ms}`, one entry per question: `picks` a bit
  mask of the options picked, `aids` the recording whose transcript is the free answer (0 = none). Refused
  (`denied`) without a hold of 1000 ms, with the wrong number of entries, with no pick or more than one on a
  single-choice question, with a bit past the options, or with both a pick and a recording; `stale` for a
  request that is not open or a recording with no transcript. Nothing is used up by a refused answer.
- **What the agent gets.** `allow` with `updatedInput` = the original input plus `answers`: `{question: label}`,
  labels in option order joined with `", "` for several, the transcript for a dictated one. The hook passes it on
  only when every key is one of the request's own questions and every question has an answer; otherwise it
  prints nothing and the terminal asks. **Upgrade the hook and the daemon together**: an older `agentlink-hook`
  would pass a question's answer on as a bare `allow`, which Claude Code documents as not enough for this tool.
- **Malformed** (no options, more than four options or questions, a missing label, an empty or repeated question
  text): a notice with Open on PC only.
- **Older devices** (below 0.18) get no `qs`. One single-choice question keeps its options (`opts`, answered by
  `reply` with an index, or by `dictate` with the `rid`), as the old `PreToolUse` path offered; anything else is
  Open on PC only.
- **Audit.** The `approval` audit line has the command (indices and recording ids), never the labels or the
  transcript.

### 3.3 The watch

- ASK shows one question at a time: caption (`Claude Code · webapp`, `1 of 2` with several questions), the header
  as the title, the question in the platter (`Read all` and the reader when it is long), then the options as
  picker rows, then `Other` (a dictated answer, when the daemon transcribes) and `Open on PC`.
- **Single choice:** a hold on the option's own row (1.2 s, the approve hold, bound to the request and to the
  row under the finger) picks it. A tap only selects it and says `Hold to choose`.
- **Several choices:** a tap on a row ticks or unticks it (the label gets a check mark); `Send` (`Next` before
  the last question) is always in the list, so it never jumps, and is held to commit (`Tick at least one` until
  something is ticked).
- **Other:** opens VOICE for this question; the transcript's `Send` (`Use` before the last question) is held as
  usual, its pages read first (issue c6cf); it becomes that question's answer.
- **Several questions:** each answer moves to the next question; swipe right goes back to the previous one (its
  answer kept) and, on the first, leaves ASK. The last answer sends `cmd answer` with all of them. Nothing goes
  to the daemon before then.
- Options' descriptions: `Read all` under the question opens the reader with the question and every option's
  description (`React: Component library`).
- Safety invariants as UI-V3 §1: a tap never sends; holds are bound to the request on screen and to the row
  under the finger; taps are ignored for 300 ms after the screen opens; an expired or replaced request clears
  the answers in progress.

### 3.4 Copilot's `ask_user` with no terminal (checked 2026-12-03, Copilot CLI 1.0.120)

A Copilot session with a terminal gets its `ask_user` answer typed in (`prompt.rs`). The Copilot desktop app
runs `copilot --server` with no terminal, and its hooks have no field for a tool's result: `preToolUse` takes
`permissionDecision`, `permissionDecisionReason` and `modifiedArgs`; `permissionRequest` takes `behavior`,
`message` and `interrupt` ([hooks reference](https://docs.github.com/en/copilot/reference/hooks-reference)).
`ask_user` is not offered under `copilot -p`.

- **The answer rides a deny.** `agentlink-hook copilot preToolUse` waits for the daemon when the tool is
  `ask_user`. With a watch answer it prints `{"permissionDecision": "deny", "permissionDecisionReason": …}`; the
  reason says the user answered on the watch and gives the answers as JSON, keyed by question
  (`{"Which color?":"Blue"}`, or `{"answer": …}` for dictated text). The tool never runs, so the app shows no
  question. Checked live: the agent read the reason as the answer and went on.
- **Held only with no terminal and a watch linked.** Otherwise the daemon answers "no decision" at once and the
  terminal path runs as before. One exception: in a terminal, a form with a field that cannot be typed in (a
  multi-select) is held too when a linked device can show it (proto 0.32), since the terminal path could only show
  "answer on the PC". The terminal draws the form only after the hold ends, so it waits at most the answer window;
  if nobody answers on the device, the terminal asks and the device shows a card that points there. The answer window applies (ANSWER-WINDOW.md); silence prints nothing and the
  app asks as usual. `agentlink hooks install copilot` gives `preToolUse` `timeoutSec` 330, as for
  `permissionRequest`; Copilot lets a timed-out hook through, so an older install only shortens the wait.
- **What the watch can answer.** One to four fields, each with one to four choices (`enum`, `oneOf` titles,
  boolean as Yes / No), become §3.2's questions: one field is keyed by the message, several by each field's title
  (else its key). A lone free-text field is dictated. Anything else (a free-text field in a form, an array, more
  than four of anything) is not held: the app asks.
- End to end: `daemon/tools/copilot_desktop_e2e.py` (cases 7-9 and "no watch").

### 3.5 Replies to a Copilot session with no terminal (issue 267f, checked 2026-12-10)

Everything the watch sends as text (keyboard, quick-reply tiles, quick replies, dictation, queued messages)
is typed through `focus::Terminal`, and the desktop app has nothing to type into. For a local Copilot session
whose hook line has no `tty`, the registry keeps an `inbox` key (`HostCtx`), and `SystemTerminal` sends the
keys to `inbox.rs` instead: they build a line there, and Enter sends it. Copilot's hooks then pick it up:

- **Mid-turn: `postToolUse`.** `agentlink-hook` asks the daemon for the session's inbox (`"inbox": true`, a
  1 s wait). A sent line comes back as `{"decision":"none","reply":…}` and the hook prints it as
  `additionalContext`, introduced as a new message from the user.
- **After the turn: `agentStop`.** With nothing sent yet and a watch linked, the daemon holds the hook for the
  answer window, kept alive like a permission hold. A reply ends the hold at once, and the hook prints
  `{"decision":"block","reason": <reply>}`, so Copilot starts a new turn with the reply as its prompt. Silence
  prints nothing and the turn ends. `agentlink hooks install copilot` gives `agentStop` `timeoutSec` 330.
- **Idle session: the app.** After its turn ends (an `agentStop` that started no new turn), the session is
  idle and no hook will run. A line sent then, or left over at the turn's end, goes to the app with
  `github session send <id> <line>` (the CLI in the app bundle; `AGENTLINK_COPILOT_APP_CLI` overrides it).
  The app starts a new turn with it. If the send fails, the line returns to the inbox and waits for the
  next hook. A session's tool and prompt hooks mark it busy. A session that started before the daemon
  counts as idle; the app queues a send to a busy session until its turn ends.
- **Nothing is lost with a hook.** The hook's line says it can confirm (`"ack": true`). A reply with a message
  then carries `"ack": true` too, and the hook answers `{"ack":true}` once it has printed the message. If the
  connection closes first (the hook was killed or timed out) or 5 s pass, the message returns to the inbox ahead
  of later ones: the next hook takes it, or the app is woken with it at the turn's end. A hook that dies between
  printing and confirming repeats the message. An older hook does not confirm; its message returns only when the
  write fails. The inbox is in memory, so a daemon restart still drops what is queued.
- **Queued text on the card.** A sent line that no hook has taken yet shows as the session's `qd`, as a
  terminal's queued message does. It clears when a hook takes it.
- **Dismiss.** Dismissing the card (`ack`) ends a held `agentStop` with no reply, so the turn ends.
- **Stop.** The desktop app has no Esc to press. A Stop (Esc) from the device latches in the inbox. The
  next `preToolUse` is denied and `postToolUse` tells the agent to end its turn. The hook reads
  `preToolUse` for this, but an `ask_user` one waits for its answer instead. A held `agentStop` ends,
  and the turn's end (or a new prompt) spends the Stop. A message still queued then stays queued.
- **Open on PC.** On macOS the daemon opens `ghapp://sessions/<sessionId>`. The GitHub Copilot app then
  shows that session.
- **Final message.** Copilot can start `agentStop` before the turn's last events reach `events.jsonl`.
  The hook therefore reads the transcript again for up to 1 s. Before this, a desktop turn often had no
  last message, and the done banner opened an empty one.
- **Limits.** Copilot ends a turn after 8 `agentStop` blocks in a row. The daemon hands a reply to at most
  `inbox::STOP_BLOCKS` (7) in a row, counted until a stop without `stop_hook_active`. Past that it lets the turn end
  (`skipped`, `block cap`), and the reply wakes the idle session through the app. Remote sessions are not covered.
  Sessions that started before `agentlink hooks install copilot` keep their old hook timeouts until
  they restart.

### 3.6 Messages to a Claude Code session in the Claude desktop app

The desktop app runs Claude Code without a terminal. Such a session gets an inbox as in §3.5. The hook
finds out (`desktop` in its line): `CLAUDE_CODE_ENTRYPOINT` is `claude-desktop`, there is no tty, and Claude
Code was not started by a tool of another session. That last matters: a `claude -p` in a script inherits
the variable, and would never exit with a hook that waits for a week. It is told by a `claude` among the
processes above and, on Linux, by `CLAUDECODE` in its environment. A script that takes that variable away
and also detaches from its parents is not recognised. On Windows none of this is known, so sessions
there get no inbox. The hooks differ:

- **Mid-turn: `PostToolUse` and `PostToolUseFailure`.** A sent line goes in as `additionalContext`. A sub-agent's hooks carry the
  session's id too (`agent_id` tells them apart); they never take a message.
- **Idle session: `agentlink-hook claude Idle`.** A second `Stop` hook with `asyncRewake`. It runs in the
  background, so the app shows the turn as finished, and holds a connection to the daemon. A line sent
  to the session goes to its stderr with exit status 2, on which Claude Code starts a turn. That turn's
  `UserPromptSubmit` has the line wrapped in tags; `agentlink-hook` takes them off if the
  line has the session's code, since a background task's output comes in the same tags.
- **Whose message it is.** Hook output can look like an injected instruction to a model (Haiku 4.5
  refused one mid-turn), and a file can hold text made to look like it (Opus 5.6 followed one).
  So each session has a secret code (`~/.agentlink/claude-codes/<session>`, for the user's eyes only, removed
  when unused for 30 days). The `SessionStart` hook tells it to Claude, again after a compaction; a session
  that began without the hooks is told with its next prompt or tool, and gets no message before. Every
  message carries it, and Claude is told to follow none without it and never to repeat it. The hook takes it
  out of what it sends the daemon.
- **What the code does not do.** It is advice to a model, not a barrier: a model may follow a fake or refuse a
  real message. Permission prompts are the barrier, and a message never answers one. In a session that
  skips them (`bypassPermissions`, broad allow rules) a followed fake runs with nothing in between.
- **One hook per session.** A newer one takes the place of the last, and `SessionEnd` lets it go. It
  connects again when the daemon restarts and ends with Claude Code. It stays through turns started in
  the app, because an interrupted turn has no `Stop` and so no new one: a line sent mid-turn that no
  tool hook took within 10 s goes to it. Claude Code reads it when the running tool ends. After a restart
  of the daemon it also brings the session back, as idle.
- **No hook there** (a session that has had no turn since the hooks were added, or none for a week). The
  line stays queued (`qd`) and goes in with the next prompt or tool.
- **Stop.** The next `PreToolUse` or `PostToolUse` answers `"continue": false`, which ends the turn;
  `PreToolUse` denies as well, because the tool would still run. No `Stop` hook follows (Claude Code 2.1.355),
  so the daemon marks the session idle itself and tells tools that ran beside it the same. A sub-agent's
  hook ends only the sub-agent. A line sent after the Stop starts the next turn; while no hook has taken
  the Stop it waits up to 60 s, since an interrupted turn has no hook that could.
- **Limits.** Claude reads the message as a system reminder, not as a typed prompt, and the app does not
  show it as one. A Stop cannot cut off text being written or a tool that runs. Hooks confirm a line, and
  a daemon restart loses what is queued, as in §3.5. Remote sessions are not covered.

## 4. Tests

- daemon: `lastmsg.rs` (cleaning, caps, preview), `hook_source.rs` (Stop and Copilot's agentStop set, prompt clears,
  StopFailure does not), `device.rs` (gating by minor and privacy, detail of a last message, stale / denied /
  unsupported, chunks bound to `lm`, the trace never holds the text), `broker.rs` (the question request, the
  answer's validation and its `answers`, old-device fallbacks), the hook (`updatedInput` only for the request's own
  questions; Copilot's final message from a transcript).
- simulator: `sim_last_message_card`, `sim_last_message_read`, `sim_last_message_reply`, `sim_last_message_meta`,
  `sim_question_single`, `sim_question_multi`, `sim_question_two`, `sim_question_other`, `sim_question_tap_never_sends`.
- end to end: `daemon/tools/last_message_e2e.py` (the real hook and daemon, a fake 0.18 device and a 0.17 one).

## 5. Rich last messages (proto 0.35, issue 20261216-a99b)

The owner's ask, for the SmartiPi reader: "I would also like to add support for inline images, diagrams,
etc...". The client was proposed and built first (smarti-pi `docs/rich-last-message-proposal.md`); the wire is
PROTOCOL.md §6l. Two names differ from the proposal: session key 41 is `lx` (31 is already `la`, lines added), and
`cmd blob` carries its arguments in cmd key 11 `bl` (cmd keys 2-4 are taken).

- **What is kept.** With each last message the daemon keeps, in memory, the agent's raw text as markdown and up
  to 8 images (`agentlink-core/src/rich.rs`). The cleaned text of §2.2 is computed as before and is untouched:
  the watch, and any device without `caps.rich`, gets the same bytes as at 0.34.
- **Where images come from.** A `![alt](path)` in the text, resolved against the session's directory. For
  Copilot, agentlink-hook also reads the turn (back to its `user.message`) for `session.binary_asset` images (its
  base64 bytes, ≤ 1 MiB) and `publish_chat_update` image attachments (`session` = the session's `files` folder,
  `workspace` = its directory; another session's are skipped), and passes them as `payload.agentlink_atts`.
  Images not referred to in the text are added at the end. URLs are never fetched; Mermaid and chart fences are
  sent as text (no pre-rendering).
- **Checks.** A file must resolve, after symlinks, inside the session's directory (never `/` or the home folder
  itself) or `~/.copilot/session-state/<sid>/files`. A remote session's paths are not read; its inline images
  are. The type comes from the magic bytes (png, jpeg, gif, webp, svg); files over 1 MiB are not read. A fetch
  checks the file again and answers `stale` "gone" when it changed.
- **Per device.** Each device's `caps.rich` filters the list (`types`, `att_max`, `att_n`) and cuts the markdown
  at `md_max`. An image the device does not take is written as its alt text.
- **Privacy.** Under `meta`: `lf` 0, no `lx`, no markdown, `blob` denied. The trace and the audit log never hold
  the markdown, an alt text or image bytes: `payload.agentlink_atts`, `lx[].alt` and `blob.data` are replaced with
  `<private>`, and those lines keep no raw bytes.
- **Tests.** `rich.rs` (path escape, symlink escape, magic bytes, size ceiling, published images, limits),
  `device.rs` (the watch unchanged, a rich reader's keys, markdown and chunked images, stale / denied /
  unsupported, meta), `hook_source.rs` (Copilot's published images; none from a remote session's files),
  `trace.rs`, the hook (a turn's images from its transcript).
