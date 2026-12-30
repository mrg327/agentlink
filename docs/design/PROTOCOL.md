---
status: implemented
owner: protocol
last_reviewed: 2026-11-22
summary: 'The wire protocol: envelope, messages, versions, AEAD'
---

# agentlink protocol v0 (draft)

> Status: **[D] v0 decisions: integer CBOR keys, always-on app-layer AEAD, zcbor C codegen.** The protocol is transport-agnostic and device-agnostic. See DESIGN.md §3.1 and §5.

## 1. Layers

```text
┌ app messages (CBOR maps, schema below) ┐
├ security envelope (after pairing)      ┤  AEAD (ChaCha20-Poly1305), per-link session key, counters
├ fragmentation (BLE only)               ┤  1-byte header: [FIRST|LAST|seq:6]
└ transport                              ┘  BLE GATT · USB CDC (COBS + CRC16) · WebSocket (binary frame)
```

- **Encoding:** CBOR (RFC 8949). **[D]** The map keys are **small integers** to save bytes (~25%). The names in this document are the *symbolic* names. The integer assignment is normative in `protocol/agentlink.cddl` (e.g. `t=0, id=1, re=2, b=3`), and `agentlink decode` prints symbolic names for debugging.
  - Device side: `tinycbor` / `zcbor`.
  - Daemon side: `ciborium` / `minicbor`.
  - The schema is normative in CDDL (`protocol/agentlink.cddl`), with test vectors in `protocol/vectors/`.
- **Max message size:** each device advertises `caps.max_msg` (StopWatch: 4096). The daemon truncates text fields to fit.
- **Transports** are specified in [`protocol/transport/`](../../protocol/transport/), complete enough to
  implement from scratch, each with the constants a device chooses for itself marked as such (split
  stage 2, issue 20261204-ff51):
  - [USB CDC](../../protocol/transport/usb.md): `0x00 ‖ COBS(payload ‖ crc16_be) ‖ 0x00`, CRC-16/CCITT-FALSE,
    log text on the same port, the 5 s / 12 s liveness, the DTR/RTS reset hazard. StopWatch: VID `0x303A`,
    PID `0x1001`.
  - [BLE](../../protocol/transport/ble.md): one GATT service (`rx` write without response, `tx` notify),
    fragments `[FIRST|LAST|seq:6] data…` up to MTU−3 bytes, LE Secure Connections with a passkey. StopWatch:
    service `a9e1f000-7c3b-4d52-9e18-b06a35c4d2f1`, name `AgentLink-XXXX`, MTU 247.
  - [WebSocket](../../protocol/transport/websocket.md): one binary frame per message, the daemon on
    `127.0.0.1:7878`.
- **Base and extensions** (split stage 2, [SPLIT.md](SPLIT.md) §3.3): `protocol/agentlink.cddl` is the base
  every device speaks; `protocol/ext/*.cddl` hold the optional groups (`voice`, `keys`, `usage`, `fw`,
  `power`, `graph`, `pointer`, `debug`). A device claims an extension with its flag in `caps.feats` or `caps.feats_more` and
  builds its codec from the base plus what it claims ([protocol/README.md](../../protocol/README.md)).
  From proto 0.26 the daemon serves an optional group only to a device that claims its flag (voice,
  keys, usage, ota, power, graph, pointer, debug, and `scroll` for `cmd scroll`); a device below 0.26
  gets every group its minor knows, as before (`CAPS_MINOR`).

## 2. Envelope

Every message is a CBOR map:

| key | type | meaning |
|---|---|---|
| `t` | tstr | message type (below) |
| `id` | uint | sender's message counter (monotonic per link; used for acks and replay protection) |
| `re` | uint? | the message `id` this message replies to |
| `b` | map | body |

The daemon ignores an unknown `t` and unknown keys in `b`. The device does not: its zcbor decoder drops a message with a type, key or enum value it does not know. So the sender never sends what the peer's `proto` minor does not know, and every new key, value or type comes with a gate on that minor ([protocol.md](../conventions/protocol.md) §6, PROTO-20). A breaking change means a bump of `proto` major.

### 2a. Text

Every text limit in the CDDL is in UTF-8 bytes, and the daemon keeps them in one table
(`agentlink-proto` `limits`; a daemon test checks that the watch's buffers hold each). The daemon
fits every string it shows on the watch on the way out (`agentlinkd` `watchtext`, issues 9689 and
6b60):

- Common symbols get a stand-in ("→" is "->"), Latin letters outside Latin-1 lose their marks
  ("ł" is "l"), and emoji and other symbols are dropped.
- A run of letters the watch's fonts cannot draw (Cyrillic, Greek, CJK …) is sent as one U+FFFD. The
  watch draws it as the eye-slash glyph: text was here that is not shown. A string with nothing
  drawable left is one U+FFFD, never blank.
- A longer string is cut on a character boundary and ends in "…".

Not touched: the standing rule (granted by its hash), a transcript (typed as sent) and `detail`
chunks (offsets into the reader's text, which `broker::detail_text` already escapes). The watch
copies each string the same way: never half a character, a cut one ends in "…", U+FFFD as the glyph.

**The text capability** (`caps.tc`, key 12, proto 0.33, issue #28). The rules above are the watch's:
its fonts and its buffers. A device with a larger screen or other fonts says what it draws and how
long each field may be, and the daemon fits text to that device alone:

```cddl
text_caps = {
  0 => charset,     ; cs     0 latin1 (the rules above), 1 unicode
  ? 1 => 1..160,    ; title  attention.title (40)
  ? 2 => 1..640,    ; text   attention.text (160)
  ? 3 => 1..96,     ; opt    each of attention.opts (24)
  ? 4 => 1..64,     ; ah     ask_q.h (16)
  ? 5 => 1..640,    ; aq     ask_q.q (160)
  ? 6 => 1..192,    ; al     ask_opt.l (48)
  ? 7 => 1..480,    ; ad     ask_opt.d (120)
  ? 8 => 1..128,    ; repo   session.repo (32)
  ? 9 => 1..128,    ; br     session.br (32)
  ? 10 => 1..320,   ; sum    session.sum (80)
  ? 11 => 1..480    ; sq     session.q (120)
}
```

- Each limit is UTF-8 bytes, at most four times its default (in parentheses, `limits::CEILING`); the
  daemon clamps a larger one. A key left out keeps the default.
- `cs = unicode`: the attention's title, text, options and `note` and the question's parts are tidied
  (control characters dropped, whitespace collapsed) and cut, nothing else: no stand-ins, no folding,
  no U+FFFD. The device draws what its fonts have.
- A longer string is cut on a character boundary and ends in "…", as for the watch.
- A device that raises its limits raises `max_msg` too. With `tc`, the questions of an attention fit
  within max(3000, ¾ `max_msg`) bytes, descriptions shortened to half of `ad` and then dropped (§6e).
- `attention.note` stays at most 120 bytes; only its charset follows `cs`.
- Not covered yet, still watch-sized and Latin-1: `session.lp`, `er`, `qd`, `tool`, `mdl`, `rp`,
  `attention.rule`, `detail`. A later key can add them.
- The daemon reads `tc` only from a device that says minor 33 or later; a daemon before 0.33 skips
  the key and sends the watch's text. A device without `tc` gets the watch's text exactly as before.

## 3. Handshake & lifecycle

```text
device                                 daemon
  │── hello {proto, dev, caps, fw} ───►│
  │◄── welcome {proto, host, time, cfg}│   (version negotiated: min(major) must match)
  │◄── snapshot {sessions[]} ──────────│
  │◄── session / attention / clear ────│   (incremental)
  │── cmd {...} ──────────────────────►│
  │◄── result {ok|err} ────────────────│
  │◄─► ping/pong (device pings after 60 s of quiet, 4 s while another transport is up; §3 Liveness)
```

- **Re-handshake:** a `hello` on a live link is a full re-handshake (device reboot or link timeout). The link's message ids reset, and the daemon replies with `welcome` and a full `snapshot`. The daemon's device registry is keyed by the device `uid`, so a re-handshake updates the same entry.
- **USB timing:** on USB the daemon pings every 5 s and the device re-handshakes after 12 s of silence. The daemon closes a welcomed USB link after 15 s without a frame, which ends the standby of the same device on BLE ([usb.md](../../protocol/transport/usb.md)).
- **Transport arbitration** (device side, `link.c`): the device sends `hello` on every transport that is up, and the first `welcome` claims the link; frames from the other transports are then ignored. **USB is preferred when plugged in** (2026-11-10): while welcomed on BLE or WS with a USB host attached, the device also offers a `hello` on USB, at once and then every 5 s (every 30 s while those sends time out, i.e. a host that is attached but not reading). A `welcome` on USB takes the link over: it is a new link (cards dropped, a snapshot follows) and the old transport is ignored from then on. When the active transport drops, the device falls back to a handshake on whatever is still up. The daemon that loses the device simply stops hearing from it.
- **Liveness** (device side, `link.c`, issue 20261127-9140): a transport can stay up while nobody answers on it (a USB port closed with the cable still in, a BLE central that hangs without a disconnect). So the welcomed link must answer: after a quiet interval without any frame from it the device sends `ping`, again after each unanswered one, and after two unanswered pings it counts the link as lost one interval later. It then drops the welcome and falls back to a handshake on every transport that is up, the silent one included, exactly as when the transport drops. The interval is 60 s while the active transport is the only one up (the idle ping is a power choice, [POWER.md](POWER.md); a lost link has nowhere else to go), so a lone silent link is dropped after 3 min. While another transport is up it is 4 s, so another link takes over 8 to 12 s after the active one goes silent. Any frame counts as an answer, so a busy link never pings; on USB the daemon's own 5 s pings keep it quiet too. The daemon needs no change: it has always answered `ping` with `pong`. A host that comes back answers the new `hello` and is welcomed again; USB is still preferred (offered a `hello` while another transport is active).

### `hello` (device → daemon)

```cddl
hello = {
  proto: [uint, uint],             ; [major, minor] = [0, 33]
  dev: { class: tstr,              ; "watch" | "desk" | "pad" | "sim" | ...
         board: tstr,              ; "m5stopwatch"
         fw: tstr,                 ; semver
         uid: bstr },              ; stable device id (e.g. eFuse MAC hash)
  caps: {
    disp?: { shape: "round"/"rect", w: uint, h: uint, color: bool },
    input: [* ("touch"/"btn"/"rotary"/"imu")],
    nbtn?: uint,
    haptic: bool, spk: bool, mic: bool, batt: bool,
    max_msg: uint,
    feats: [* 0..8],               ; feature flags 0-8 only: a daemon before 0.25 reads them as a closed enum
    ? ext: { * tstr => uint },     ; key 9: an extension's own minor, by namespace
    ? feats_more: [* uint],        ; key 10: flags 9 and up (open list); a receiver unions it with feats
    ? ql: [qn: 1..8, qo: 1..8],    ; key 11 (proto 0.32): the most questions per request and options per
                                   ; question the device shows; absent = [4, 4] (§6e)
    ? tc: text_caps,               ; key 12 (proto 0.33): the characters the device draws and how much of
                                   ; each text field it shows; absent = latin1 and the defaults (§2a)
    ? rich: rich_caps              ; key 13 (proto 0.35): the last message as markdown with images (§6l)
  },
  ? batt: uint                     ; percent
}
```

### `welcome` (daemon → device)

```cddl
welcome = {
  proto: [uint, uint],
  host: { id: bstr, name: tstr, os: "mac"/"win"/"linux" },
  time: { unix: uint, tz_off: int },   ; device RTC sync (RX8130CE)
  cfg: { privacy: "meta"/"preview"/"full",
         alert: "full"/"quiet"/"silent",
         quiet_until?: uint,
         done_buzz?: "armed"/"all" },   ; key 5 (proto 0.25): which finishes buzz (§6j)
  ? replies: [0*6 tstr],      ; quick replies, each ≤ 24 chars (proto 0.4)
  ? pointer: bool             ; key 7 (proto 0.20): the daemon drives its machine's pointer (§6g)
}
```

- `replies` is sent only to a device whose `hello` says proto ≥ 0.4 (an older decoder rejects an unknown key). Its presence means the daemon can type into terminals: `cmd type` and `cmd cancel` (§5). The list is the user's own `~/.agentlink/replies.txt` (one per line, `#` comments, ≤ 6 × 24 chars), and empty without one: there are no built-in defaults.

## 4. State messages (daemon → device)

### Session object

```cddl
session = {
  sid: uint,                 ; short id assigned by daemon (stable for the session lifetime)
  ag: "copilot"/"claude"/"cloud"/"shell"/"pi"/tstr,   ; "shell" = a job, a terminal command (proto 0.9, JOBS.md);
                             ; "pi" = the pi coding agent (proto 0.23; an older device gets "other")
  st: "start"/"work"/"input"/"error"/"done"/"idle"/"ended",
  ? sub: "approval"/"question",      ; when st = input
  repo?: tstr,               ; ≤ 32 chars, ellipsized by daemon; the session's label: the cwd's
                             ; last component, a local Copilot session's app name (issue 14)
  br?: tstr,                 ; ≤ 32 chars; git branch, a local Copilot session's repository
  ? tool: tstr,              ; current tool, e.g. "bash", "edit"
  t0: uint,                  ; start unix time (device computes elapsed)
  tst: uint,                 ; time of last state change
  ? sum: tstr,               ; preview ≤ 80 chars (privacy-dependent)
  seen: bool,
  host: uint,                ; host index: 0 = this PC; 1.. = a remote host (REMOTE.md)
  ? hn: tstr,                ; remote host name (≤ 16 chars), with host != 0 only; sent only to devices
                             ; whose hello proto is ≥ 0.2 (older firmware rejects unknown keys)
  ? snz: uint,               ; snoozed until (unix), 0 = not snoozed          ┐ sent only to devices
  ? ntf: bool,               ; "notify when done" armed                        │ whose hello proto
  ? n: uint,                 ; tool steps in the current turn                  │ is ≥ 0.3
  ? ok: bool,                ; result of step n; absent while it runs          ┘
  ? eta: uint,               ; a job's expected total run time in s; 0 = unknown  ┐ proto ≥ 0.9
  ? exit: uint,              ; a job's exit status, with the delta into done/error ┘
  ? ctx: uint,               ; context window used, percent; 255 = unknown         ┐
  ? mdl: tstr,               ; model short name (≤ 16 chars)                         │ proto ≥ 0.10
  ? pm: perm_mode,           ; default / plan / accept_edits / auto / dont_ask / bypass │ (GAUGES.md)
  ? pr: uint,                ; open pull request number; 0 = none (not under meta)  │
  ? prs: pr_state,           ; none / pending / approved / changes / draft          ┘
  ? hush: bool,              ; only with the delta that enters done / error; proto ≥ 0.12 (PRESENCE.md)
  ? fc: uint,                ; files the turn changed (≥ 1)                          ┐
  ? la: uint,                ; lines added, with lr                                  │ proto ≥ 0.14
  ? lr: uint,                ; lines removed                                          │ (DONE-SUMMARY.md)
  ? tp: bool,                ; the last recognised test run: true passed, false failed │ key 30-34
  ? dur: uint,               ; the turn's length in seconds                           ┘
  ? qd: tstr,                ; the queued message's start, <= 48 chars; "" = none (proto 0.17, key 35, §6d)
  ? lm: uint,                ; the agent's last message: its id, 0 = none        ┐ proto ≥ 0.18, keys 36-38
  ? ll: uint,                ; its length in bytes as cleaned (≤ 4096)           │ (§6e, LAST-MESSAGE.md)
  ? lp: tstr,                ; its start, ≤ 160 bytes; "" under privacy meta     ┘
  ? er: tstr                 ; the error that ended the turn, ≤ 120 bytes; "" = none (proto 0.31, key 39)
}
```

- `q` / `rp` (keys 17, 18, proto 0.5): when an agent's turn ends on a question, the daemon reads it from the turn's last message (Claude Code's Stop hook carries `last_assistant_message`) and sends the question (≤ 120 chars) with up to 3 answers (≤ 24 chars): the options of an "A or B?" question, else `Yes, go ahead` / `No` for a yes/no one, else none. The watch lists them first under Reply, with the question above. They are cleared (`""`, `[]`: a delta cannot remove a key) as soon as the agent works again. Agent content: never sent under privacy `meta`, and only to devices with proto ≥ 0.5.
- `er` (key 39, proto 0.31): the text of the error that ended the turn (Claude Code's `StopFailure`, which
  carries the API error string as `last_assistant_message`; Copilot's `errorOccurred` `error.message`; pi's
  `StopFailure` `error`), whitespace folded, ≤ 120 bytes, sent with the delta that enters `error`. The device's
  ack turns the state to idle but keeps `er`, so a device can still say the last turn failed; the next prompt clears
  it (`""`). Agent content: `"…"` under privacy `meta` (a turn failed, its text withheld). Only to devices with
  proto ≥ 0.31.
- `sum` is the current step: `"<tool> · <argument>"` (the shell command's first line, a file's last two
  path components, a URL or a search pattern), ≤ 80 chars. The daemon sends it only when the device's
  privacy is not `meta`; otherwise the device sees `tool` alone.
- `seen` is the daemon's: it becomes `false` when the session enters `done` or `error`, and every
  device gets the change. It becomes `true` when:
  - a device sends `ack`;
  - the user types a prompt into the session (a Copilot app prompt that is another session's message,
    a notification or a reminder does not count);
  - presence ([PRESENCE.md](PRESENCE.md)) finds the session's terminal focused while the user is there,
    when its turn ends or at a check every 5 s. On macOS only kitty reports focus, and a Copilot app
    chat cannot be told apart, so app sessions become seen by `ack` or a prompt only.

  The daemon keeps `true` across restarts (`~/.agentlink/seen.json`, for 30 days). A Copilot app session
  it finds again is seen only if its log shows no turn that ended after the mark.
- `n` counts `pretooluse` events since the last prompt; `ok` arrives with the matching `posttooluse`
  (false for a failed, denied or rejected tool). The device builds its step timeline (UI-V2 §4.5) from
  these two keys and `sum`.
- **Jobs (proto 0.9, [JOBS.md](JOBS.md)).** A command the user started in a terminal and that has run for
  ten seconds is a session with `ag: "shell"`: `work` while it runs, `done` for exit 0, `error` otherwise.
  `t0` is the command's start and `tst` its end; `tool` is the program, `sum` the command line. `eta` is the
  median of its earlier runs. The daemon sends shell sessions only to devices with proto ≥ 0.9.
- **Gauges (proto 0.10, [GAUGES.md](GAUGES.md)).** `ctx`, `mdl` and `pr` / `prs` come from Claude Code's status
  line (`agentlink-hook statusline`), `pm` from the hooks' `permission_mode`. A status line only updates a session
  the hooks created. `ctx: 255` clears the figure (after `/compact`); `pr: 0` says no pull request is open. The
  pull request is withheld under privacy `meta`.
- `snapshot { sessions: [* session], away?: [* event] }`: a full replacement. It is sent on connect and whenever the daemon thinks the device has drifted (its link fell behind the daemon's update stream). A snapshot replaces sessions only: the device keeps the cards of sessions it still lists. So after a drift the daemon follows it with a `clear` `cancelled` for each request it had sent on this link that ended meanwhile (the real reason is lost), then re-sends every open request; a re-sent `rid` updates its card in place (issue 20261109-2ec5). The `away` list holds the events the device missed while disconnected; the device shows them as "while you were away".
- `session { session }`: an upsert. The daemon sends only the changed keys plus `sid` (a delta).
- `gone { sid }`: the session has been removed.

### Attention

```cddl
attention = {
  rid: uint,                 ; request id; required for approve/deny
  sid: uint,
  kind: "approval"/"question"/"error"/"done",
  ? title: tstr,             ; e.g. "Run shell command"
  ? text: tstr,              ; preview (≤ 160) — full text only via `detail` request
  ? opts: [* tstr],          ; the agent's own choices (≤ 4, each ≤ 24 chars): a question's options, or the
                             ; "Yes" / "No" of a prompt read off a terminal (Copilot). Since 0.13 a Claude Code
                             ; permission has none: "always allow" is the rule below
  acts: [* "approve"/"deny"/"focus"/"reply"/"ack"/"dictate"],
  exp?: uint,                ; unix time after which device must drop it
  grant_mask?: uint,         ; bit i set = opts[i] grants permission (approve-class: the device commits
                             ; it only by a hold); sent whenever opts is (0 for a plain question)
  ? left: uint,              ; ms left in the answer window when sent       ┐ proto ≥ 0.11
  ? win: uint,               ; the whole answer window in ms                 │ (ANSWER-WINDOW.md)
  ? len: uint,               ; the full text's length in bytes, when text is cut ┘
  ? hush: bool,              ; no buzz, glow or reminders for this request; proto ≥ 0.12 (PRESENCE.md)
  ? rule: tstr,              ; the standing rule, exactly as Claude Code saves it   ┐ proto ≥ 0.13,
  ? scope: uint,             ; 0 this session, 1 this project (local settings)      │ always together
  ? wide: bool,              ; the rule ends in a wildcard                           ┘ (STANDING-RULES.md)
  ? qs: [1*4 ask_q],         ; AskUserQuestion's questions; proto ≥ 0.18, key 16 (§6e, LAST-MESSAGE.md)
  ? rv: uint,                ; what there is to review: 1 a diff, 2 a plan     ┐ proto ≥ 0.30, keys 17-21
  ? rl: uint,                ; the review body's length in bytes (≤ 4096)      │ (REVIEW.md)
  ? note: tstr,              ; the agent's own description of the call (≤ 120) │
  ? la: uint,                ; lines the edit adds; with rv 1                  │
  ? lr: uint                 ; lines it removes; with rv 1                     ┘
}
ask_q = { h: tstr, q: tstr, o: [1*4 { l: tstr, ? d: tstr }], ? m: bool }   ; header, question, options, multi
clear = { rid: uint, why: "answered_pc"/"answered_dev"/"expired"/"cancelled"/"handed_back" }
```

- **Answer window (proto 0.11, [ANSWER-WINDOW.md](ANSWER-WINDOW.md)).** `left` and `win` let the device count
  down on its own clock (a re-sent request after a reconnect carries what is left now); `expired` means the
  window ran out and the terminal asks now. `len` says the preview is not the whole text (cut, or reshaped) and
  how long the full text is; past 4096 bytes the device cannot fetch it. `handed_back` answers the device's own
  Open on PC (`focus` with the `rid`). Keys 9-11 and `handed_back` go only to devices with proto ≥ 0.11 (older
  ones get `cancelled`); `len` is sent under privacy `meta` too, the text is not.

- **Presence (proto 0.12, [PRESENCE.md](PRESENCE.md)).** `hush: true` on an `attention`, or on the session delta
  that enters `done` / `error`, says the user is at the keyboard with that session's terminal in front of them:
  the device holds the arrival buzz, the glow and the reminders (attention) or the finished buzz (session) and
  changes nothing else. It is only ever `true`, only sent to devices with proto ≥ 0.12, and never stored (a
  delta without it says nothing). The card, its actions and the answer window are as ever; the window itself is
  shorter when the user is at the keyboard (`left` / `win` say so). An old device buzzes as before.

- **Standing rules (proto 0.13, [STANDING-RULES.md](STANDING-RULES.md)).** `rule` is one of the request's own
  `permission_suggestions`, as Claude Code will save it (`Bash(npm test:*)`, several rules one per line, ≤ 160
  bytes of printable ASCII and line breaks); `scope` says where (`0` session, `1` the user's own
  `.claude/settings.local.json`; no wider scope is ever sent); `wide` that a rule ends in a wildcard. The device
  offers "Always allow" only for a rule it can show whole, and grants it with `approve` carrying `rh`. Keys 13-15
  go only to devices with proto ≥ 0.13, under every privacy setting (the rule is no more than the preview).
  `scope` is a uint, not the CDDL enum, so a value a device does not know drops the rule, not the request.
- **Done summary (proto 0.14, [DONE-SUMMARY.md](DONE-SUMMARY.md)).** `fc`, `la` / `lr`, `tp` and `dur` (keys 30-34)
  say what the turn that just ended did, tallied by the daemon from Claude Code's hooks. Each is optional and an
  absent one is unknown, never zero. They come with the delta that enters done / error (and in a snapshot); a
  delta that changes `st` clears the device's copy and one carrying any of them replaces it whole. Counts and
  seconds only: no file name is sent, and privacy `meta` does not withhold them. Only to devices with proto ≥ 0.14.

- **Review bodies and notes (proto 0.30, [REVIEW.md](REVIEW.md)).** `rv` says the request has a body the device
  may read before it answers (`1` a line diff of an `Edit`, `MultiEdit` or `Write`; `2` the text of a plan from
  `ExitPlanMode`, whose card is then titled "Review plan"), `rl` its length; the device fetches it with
  `cmd review` (§5). `la` / `lr` count the whole diff's lines, even when the body is cut. `note` is the tool
  call's own `description`, flattened and cut to 120 bytes: agent content, sent where `text` is. `rv` is a uint,
  so a kind a device does not know costs the review, not the request. Keys 17-21 only to devices with
  proto ≥ 0.30.

The device must show approve/deny **only if** they are in `acts`. The daemon includes them only for prompts the agent itself raised (DESIGN Q6). An option is answered with `cmd { op: "reply", rid, arg: index }`; the daemon maps the index back to the agent's choice (UI-V2 §7).

## 5. Commands (device → daemon)

```cddl
cmd = {
  op: "focus"/"ack"/"snooze"/"approve"/"deny"/"reply"/"cancel"/"detail"/"notify_done"/"quiet"/"scroll"/"type"/"dictate"/"kb_pick"/"kb_del"/"kb_send"/"kb_end"/"rerun"/"unqueue"/"answer"/"pointer"/"graph"/"review"/"view"/"blob"/"tidy"/"evict"/"restore",
  ? sid: uint,
  ? rid: uint,               ; required for approve/deny/reply
  ? arg: uint / tstr / scroll_arg,  ; snooze minutes (the watch sends 30), reply option index,
                             ; or the scroll argument (the CDDL names the union cmd_arg)
  hold_ms?: uint,            ; for approve: measured hold-to-confirm duration (daemon enforces ≥ 1000); with
                             ; cf = 1, the time between the two gestures
  ? rh: uint,                ; with approve (proto 0.13): also save the request's standing rule. FNV-1a 32 of
                             ; the rule, a 0 byte, scope and wide (0/1) as the device showed them; hold ≥ 1500
  ? q: bool,                 ; with type / dictate (proto 0.17, key 6): queue it if the session can't take input (§6d)
  ? picks: [1*4 uint],       ; with answer (proto 0.18, key 7): per question, the options picked (bit mask)  ┐ §6e
  ? aids: [1*4 uint],        ; with answer (key 8): per question, the recording of a free answer, 0 = none  ┘
  ? ptr: pointer_arg         ; with pointer (proto 0.20, key 9): move / click / scroll (§6g)
  ? bl: blob_arg             ; with blob (proto 0.35, key 11): which image of the last message (§6l)
  ? cf: uint                 ; how the user confirmed (proto 0.38, key 12): 0 hold, 1 two_step; absent = hold
}
scroll_arg = { unit: "lines"/"pages"/"to_end", delta: int, ? seq: uint }   ; delta < 0 = up (older); to_end: sign = top / bottom
result = { ok: bool, ? err: "stale"/"denied"/"unsupported"/"no_window"/"timeout", ? msg: tstr, ? pos: scroll_pos }
scroll_pos = { lines_above: uint, at_bottom: bool, ? total: uint, ? preview: tstr }   ; only in answers to scroll
```

- **Confirmation** (`cf`, proto 0.38). Wherever this document asks for a hold of `hold_ms`, the user confirms in
  one of two ways: `0` hold (also when `cf` is absent), one deliberate hold that lasted `hold_ms`; `1` two_step, two
  different gestures, one that arms the command and another that confirms it, with `hold_ms` the measured time
  between them. A device with a hold gesture uses the hold. The minimum times are the same for both (1000 ms;
  1500 ms to also save a standing rule). A command that needs confirmation and carries any other value is
  `denied`. The audit log records the method by name (an unknown one by number). The key goes from the device to
  the daemon only and a daemon before 0.38 skips it: it applies the same times and records the command as it
  would a hold.
- `focus`: the daemon runs the FocusDriver for that session. On `no_window`, the device shows "Open terminal not found".
  With a `rid` (proto 0.11) it also hands that open request back to the terminal at once: the hook returns no
  decision, the terminal prompt appears, and devices get `clear` `handed_back`. It answers nothing.
- `scroll` (UI-V2 §6): the daemon moves the session's terminal scrollback (tmux copy mode first, else kitty remote control, else wheel events posted to the session's own Terminal.app, iTerm or Windows Terminal window while it is in front (`no_window` when it is not; no `pos.preview`, the position is an estimate); other terminals, or macOS without the Accessibility permission, answer `unsupported` and the device hides the item for that session). The daemon sums a burst into one move while the previous one runs, answers at most one `result` per 250 ms and only when the position changed or the move failed, and clamps `delta` to ±500 lines / ±20 pages. `pos.preview` is the terminal's top visible line, ≤ 48 chars, sent only when the device's privacy is `preview` or `full`; it is never written to the audit log or the trace. Scroll is read-only on the PC and is not audited.
- `type` (proto 0.4, issue b150): `arg` is an index into `welcome.replies`, or, from 100 up, into the session's own answers `session.rp` (proto 0.5: `arg` 101 = `rp[1]`); the daemon types that reply and Enter into the session's terminal (kitty only today, else `unsupported`). The device never sends text. Refused with `denied` while the session has an open request, while it is `input` with `sub` approval or question, or while a numbered selection list is on screen: Enter there would pick the dialog's highlighted option. Audited with the index, not the text.
- `cancel` (proto 0.4): interrupts the session's running turn by sending Esc to its terminal. It needs a hold like `approve` (`hold_ms` ≥ 1000, else `denied`). The daemon checks the state when the command arrives and answers `stale` ("not working") unless the session is `start` or `work` with no open request: after the turn ends Esc lands on the idle prompt, and in a permission or question dialog it picks "No", which is Deny's job (issue 20261126-9ecf). Audited.
- `cancel` on a job (`ag: "shell"`) sends SIGINT to the foreground process group of the shell's tty instead of
  Esc; `stale` when nothing runs there.
- `rerun` (proto 0.9): types a finished job's command line and Enter into its terminal, after a hold
  (`hold_ms` ≥ 1000, else `denied`). `denied` while that shell runs anything, `stale` when the session is not a
  finished job, `unsupported` without a typing driver. Audited without the command text.
- `ack` on a job removes its card (`gone`).
- `ack`: marks the session seen (all devices). On an `error` session it also dismisses the error: the
  session becomes `idle`.
- `snooze`: `arg` minutes (the watch sends 30); `0` cancels. The daemon stores `snz` and sends it to
  every device. A snoozed session's attention and finish events do not buzz or glow and its ring segment
  is dimmed; cards still appear. The snooze lapses by the clock; the daemon does not send a clear.
- `notify_done`: `arg` 1 (or absent) arms, 0 disarms. The daemon sets `ntf`; when the session next
  enters `done` or `error` the same delta carries `ntf: false`, and each device that saw `ntf` true
  buzzes once.
- `detail` (proto 0.11, [ANSWER-WINDOW.md](ANSWER-WINDOW.md) §4): `{sid, rid, arg: offset}` asks for open request
  `rid`'s full text from byte `offset`. The daemon replies with `detail { rid, sid, text, off, total }` chunks of
  at most 1024 bytes, cut on UTF-8 boundaries, in order, then a `result`: `stale` for a request that is not open,
  `denied` under privacy `meta`, past 4096 bytes or for an offset inside a character, `unsupported` from a device
  below 0.11. The text keeps line breaks and spells out control and undrawable characters (`^[`, `\u{a0}`). The
  device keeps a chunk only for the rid it asked for, at the offset it has reached, with the announced total.
  Without a `rid` (proto 0.18, §6e) it asks for session `sid`'s last message.
- `review` (proto 0.30, [REVIEW.md](REVIEW.md)): `{rid, arg: offset}` asks for open request `rid`'s review body
  (attention `rv`) from byte `offset`. Answered as `detail` is: `detail { rid, sid, text, off, total, rv }` chunks
  of at most 1024 bytes cut on UTF-8 boundaries, each carrying the body's kind in `rv` (detail key 6, absent on
  every other chunk), then a `result`: `stale` for a request that is not open, `denied` when it has no review
  body, for an offset inside a character, without a `rid` or under privacy `meta`, `unsupported` from a device
  below 0.30.
- `view` (proto 0.34, §6k): `{sid}`, the user selected or opened session `sid` on this device; the other
  devices follow it. `ok`, or `stale` for a session that is gone.
- `blob` (proto 0.35, §6l): `{sid, bl: {lm, id, ?off}}` asks for image `id` of session `sid`'s last message
  `lm` from byte `off`; answered with `blob` chunks, then a `result`.
- `tidy` (proto 0.36, §6m): `{}`, no sid and no arg: evict the resting sessions from this device's list.
  `ok`; `unsupported` from a device below 0.36.
- `evict` (proto 0.36, §6m): `{sid}`: evict session `sid` from this device's list, whatever its state. `ok`,
  `stale` for a session that is gone; `unsupported` from a device below 0.36.
- `restore` (proto 0.36, §6m): `{}`: bring back every session evicted from this device. `ok`; `unsupported`
  from a device below 0.36.
- `graph` (proto 0.22, §6h): `{sid}` asks for session `sid`'s agent graph. The daemon answers with one `graph`
  message (`re` = the cmd's id); `stale` for a session that is gone, `unsupported` from a device below 0.22.
- `approve` with `rh` (proto 0.13, [STANDING-RULES.md](STANDING-RULES.md)): approve, and have the hook pass the
  request's standing rule back to Claude Code as `updatedPermissions`. `denied` when the request offers no rule,
  when `rh` is not the hash of the rule it offers (another request's, another scope, a broader rule), or when
  `hold_ms` < 1500; the request stays open. Audited as `standing_rule` (rule, scope, destination, session key,
  time). An older daemon ignores `rh` and approves once.
- `approve`/`deny`/`reply` on a `rid` that has already been cleared returns `err: "stale"`, so a race against the terminal answer is safe. The daemon's approval broker holds the agent's blocking hook for that `rid` (DESIGN §6a) for the answer window ([ANSWER-WINDOW.md](ANSWER-WINDOW.md)); the first of {device answer, terminal answer, Open on PC, window over, hook gone} settles it, and only a device answer ever becomes a decision for the agent.

## 6. Audio: voice dictation (proto 0.6, issue 0ea9)

```text
audio_start { aid, codec: "adpcm16k", sid? }   device → daemon
audio       { aid, seq, data: bstr }             device → daemon (≤ 240 B each)
audio_end   { aid }                              device → daemon
transcript  { aid, text, autosend_ms: 0 }        daemon → device
cmd { op: "dictate", sid, rid?, arg: aid, hold_ms }  device → daemon
```

- The daemon offers voice with `welcome.voice: true` (only to devices with proto ≥ 0.6) when whisper.cpp is installed (`AGENTLINK_WHISPER_CLI` / `AGENTLINK_WHISPER_MODEL`, else `~/tools/whisper.cpp` with `ggml-base.en.bin`). A device with a mic advertises `feature_voice`.
- `adpcm16k`: 16 kHz mono IMA ADPCM in self-contained blocks: 4 header bytes (first sample, int16 LE; step index; 0), then two samples per byte, low nibble first; 240 bytes hold 473 samples (~30 ms). A lost block only loses its 30 ms. The device caps a recording at 60 s (15 s before proto 0.16); the daemon drops one past 70 s. The audio is streamed as it is recorded, so the length costs the device no memory.
- On `audio_end` the daemon decodes the blocks in `seq` order, runs whisper (the WAV exists only while it runs, 0600 in `~/.agentlink/voice/`), drops whisper's own annotations (`[BLANK_AUDIO]`, `(music)`), and answers `transcript` with `text` of at most what the device holds: 2047 UTF-8 bytes for proto ≥ 0.16, else 255 (a longer text is cut on a character boundary and ends with `…`), `""` when nothing was heard. The daemon keeps exactly the text it sent, so `dictate` types what the user read. The device pages a long transcript and allows the hold only once its last page has been on screen. `autosend_ms` is always 0: nothing is sent without the user.
- `dictate` types the transcript of `aid` and Enter into the session's terminal, after a hold (`hold_ms` ≥ 1000, else `denied`), with the same refusals as `type` (a selection list on screen). While a request, a question or an approval is waiting, it is held and typed afterwards instead, as with `q` (§6d). A transcript is used once, only for the session it was recorded for, and forgotten after 5 min (`stale`).
- **Dictating an answer (proto 0.8, issue 7941).** An `attention` whose `acts` include `"dictate"` takes a dictated answer, for example a free-text field in a Copilot form. The device offers "Dictate..." on that card, and sends `dictate` with the card's `rid`. The transcript then answers that card instead of being typed as a new prompt, so the refusals for an open request do not apply. An unknown or settled `rid` is `stale`; a card without `"dictate"` is `denied`. The daemon puts `"dictate"` in `acts` only for devices with proto ≥ 0.8 and voice.
- Speech and transcripts never reach the trace or the audit log (the trace replaces `data` and `text` with `<private>`); the daemon logs only the duration and the word count.

## 6a. Keyboard: KEYS swipe input (proto 0.7, issue 1e57)

```text
kb_start  { kid, sid, keys: bstr }                    device → daemon (≤ 64 keys × 10 B)
kb_stroke { kid, seq, pts: bstr }                     device → daemon (≤ 200 points × 6 B)
kb_start  { kid, sid, keys, rid?, qi? }               device → daemon (rid / qi: proto 0.32, §6e)
kb_cands  { kid, seq, cands: [≤ 4 tstr], typed?, err?, line?, tl?, sel? } daemon → device
cmd { op: "kb_pick", sid, arg: index }                device → daemon
cmd { op: "kb_del",  sid, arg?: 1 one char / 0 word }  device → daemon
cmd { op: "kb_send", sid, hold_ms }                   device → daemon
cmd { op: "kb_end",  sid, arg: 1 erase / 0 keep }     device → daemon
kb_replies { kid, tiles: [≤ 8 { g, text }] }          daemon → device (proto 0.28)
cmd { op: "kb_reply", sid, arg: tile index }          device → daemon (proto 0.28)
cmd { op: "kb_sel",  sid, arg?: byte offset }         device → daemon (proto 0.32)
cmd { op: "kb_text", sid, arg: byte offset }          device → daemon (proto 0.32)
kb_text { kid, off, text: ≤ 1024 B, tl, sel? }        daemon → device (proto 0.32)
```

- The daemon offers KEYS with `welcome.keys: true` only to devices that advertise `feature_keys` with proto ≥ 0.7. The device draws the keyboard and owns its geometry; the daemon owns the lexicon and the decoder. The device still never sends text: only key rectangles, touch points and candidate indices.
- `kb_start.keys`: per key 10 bytes LE: u16 code point, i16 x, i16 y, u16 w, u16 h (top-left rectangle, display px). Code points: a letter types itself, `0x20` space, `0x08` backspace (deletes the last word), `0x0E` layer switch (handled on the device, which resends `kb_start` with the same `kid`). Any other printable ASCII code point (the symbols layer: digits, `-_./:~=+@#%&*?!'`) is typed literally and glued to the word before it and the word after it, so `check_dram` `.` `py` gives `check_dram.py` (right after a space tap it starts a new word instead: `cd` space `.` `.` gives `cd ..`); a later `kb_pick` replaces only the part after the symbol. A repeated `kb_start` replaces the layout and keeps the composition.
- `kb_stroke.pts`: per point 6 bytes LE: i16 x, i16 y, u16 ms since touch-down, sampled at the touch rate (~30 Hz). A stroke is one word. A stroke whose extent stays under 18 px is a tap on the key under its first point. A stroke that starts on space, backspace or a symbol key is a press of that key whatever its extent: a device sends words only from letter keys (issue 20261207-45b6). A space press or a swipe always ends the tap run, even a swipe that decodes to no word.
- On each stroke the daemon decodes (SHARK2-style shape and location channels plus a word-frequency and context prior), answers `kb_cands` with up to four words, best first, and types the first one (with a leading space after a previous word) into the session's terminal; `typed` is the index it typed. `kb_pick` replaces the last typed word with candidate `arg` of the latest `kb_cands`; `kb_del` erases the last word (with `arg` 1, one character: below). `kb_send` presses Enter after a hold (`hold_ms` ≥ 1000, else `denied`) and starts a new composition. `kb_end` closes the keyboard and, with `arg` 1, erases what it typed and did not send.
- *Tap runs.* Letter taps since the last word form one run, decoded again on every tap. The literal spelling (the letter key under each tap) is always the first or second candidate. It is first, and so typed, when every tap is inside the key whose centre is nearest to it (measured on the `kb_start` rectangles), when the run is one or two taps, when the run is glued to a symbol (a code token is likely), or when it is a known word that ranks first; the dictionary's words follow it. The one exception among taps inside their keys: a word that differs in one letter whose key touches that tap (the tap within 0.15 key widths of it, on the edge of its own key) and that is much likelier (5 nats, about 150 times) comes first and the literal second. A word with two letters swapped never replaces taps that are on their keys. When a tap is off every key or nearer another key's centre than its own, the best same-length word is first (a swap of two neighbouring letters counts, so `teh` gives `the`) and the literal second. So an identifier missing from the lexicon, such as `dram` in `check_dram.py` or `kbtest`, is typed as tapped (issues 20261206-4c7d, 20261207-ef75). This is daemon behaviour only: no wire change.
- Typing has the same refusals as `type` (an open request, a question or approval waiting, a selection list on screen): then `kb_cands` still carries the candidates but `err: "denied"` and no `typed`. Kitty only today, else `unsupported`. The hook state is checked on every edit; the screen is read when the keyboard opens and again only when the session's state has changed since the last read (each `kitty @ get-text` can take a second), and always right before `kb_send`'s Enter. An edit is one `send-text` (backspaces and text together).
- **Editing (proto 0.27, issues 20261206-e51c, 20261206-7c82).** Between a daemon and a device that both speak 0.27:
  - *Queued strokes.* When strokes of one `kid` have already arrived behind the one being handled, the daemon takes them together: letter taps join the tap run at once, so they cost one decode and one edit, and other strokes are applied in order. It answers with one `kb_cands` for the latest `seq`; the skipped `seq`s get none, and their effect is in that answer. A stroke that fails stops the batch, and the answer carries its `err`. A device must not wait for a `kb_cands` per stroke. Below 0.27 every stroke is answered on its own.
  - *Per-character delete.* `kb_del` with `arg: 1` erases one character. In an open tap run it drops the run's last tap and decodes the rest again, so the word and the candidates follow the taps left (`typed: 0`); the run's only tap after a symbol goes back to the glued word. Right after a space tap it takes back that space: the space was not typed yet (it goes in with the next word), so nothing reaches the terminal and only `line` changes; the last word's candidates come back. Otherwise the last word loses its last character as typed (`cands`: the word as it stands, then the dictionary's, `typed: 0`). After either, the next letter taps extend that word, with no space, and its candidates are for the whole word: the word's trailing letters become the tap run again, its leading symbols and digits are glued before it (issue 20261208-592a). A swipe, a symbol or a tile after it does what it does after any word (a swipe starts a new word after a space, unless the word ends in a symbol). A word that empties goes with the space before it, so no space lingers, and the next stroke starts a new word (issue 20261207-0ffb). `arg` 0 or absent erases the last word, and a space tapped after it, as before. A device sends `arg: 1` only to a daemon with proto ≥ 0.27: an older one ignores `arg` and erases the whole word.
  - *The new state.* After a `kb_pick`, a `kb_del` or a `kb_send` that succeeded, the daemon sends a `kb_cands` before the `result`: `seq` is the latest stroke so far, `cands` the candidates now offered (after a pick, the same list and `typed` = the index picked; after a delete, empty unless a word is left open for more taps).
  - *`line`.* Every `kb_cands` carries `line`, the composed text not yet sent (words joined by one space, and a trailing space after a space tap that no word has followed yet), its last 120 bytes cut on a character boundary; `""` when nothing is composed. A device shows it instead of rebuilding the words from candidates. A device below 0.27 never gets it.
- **Quick replies (proto 0.28, issue 20261207-82c5).** Most replies to an agent are a few stock phrases, so the daemon offers them as tiles on the keyboard:
  - *The list.* After a `kb_start` that opens a keyboard (a new `kid`; not a layer swap), the daemon sends `kb_replies { kid, tiles }`: at most 8 tiles, each a glyph id `g` (1-12 bytes of `[a-z0-9_-]`, also the word drawn under the glyph) and the `text` it puts into the line (1-64 bytes). A device draws the glyph it has for `g` with the word under it, or the word alone. No message when the list is empty, and none to a device below 0.28. The list is the daemon's: `~/.agentlink/tiles.txt` for the session's agent, read each time a keyboard opens, else eight built-in tiles (yes, no, continue, stop, run the tests, commit, explain, undo that); see the daemon's README.
  - *A tap.* `cmd kb_reply { sid, arg: i }` puts tile `i`'s text into the line: alone when the line is empty, otherwise after a space, as one word (a word delete takes it back whole). It is typed into the terminal like a word, with the same refusals, and answered like `kb_pick`: a `kb_cands` with the new `line` (no candidates), then the `result`; `denied` for an index the latest `kb_replies` did not have. Nothing is sent to the agent: `kb_send`'s hold does that, as for typed words. The device still never sends text. A device sends `kb_reply` only to a daemon that sent it a `kb_replies` (an older one does not know the op).
- **Selecting and reviewing (proto 0.32).** Between a daemon and a device that both speak 0.32 with KEYS:
  - *`tl` and `sel`.* Every `kb_cands` also carries `tl`, the whole composition's length in bytes (a pending space included), and `sel` when a word is selected: `[off, len]` of that word in the composition, without the space before it.
  - *Select.* `cmd kb_sel { sid, arg: off }` selects the word at byte `off` (on a space, the word after it); no `arg`, or an `off` past the end, clears the selection. The daemon answers with a `kb_cands` (the selected word's own candidates from when it was typed, `sel` set, no `typed`), then `result ok`; `stale` with no keyboard open for `sid`. Nothing is typed. While a word is selected, `kb_pick i` replaces it with its candidate `i` and `kb_del` deletes it with the space before it; both erase from that word to the end of the line and type the rest again (one `send-text`), and the selection is kept after a pick and cleared after a delete. Letter taps or a swipe respell the selected word the same way (taps since the selection form its new spelling); backspace deletes it; a space tap only clears the selection; a symbol, `kb_reply` or `kb_send` clears it and acts at the end as before.
  - *Review.* `cmd kb_text { sid, arg: off }` answers with one `kb_text { kid, off, text, tl, sel? }`: the composition from byte `off`, at most 1024 bytes cut on a character boundary, then `result ok`. An `off` past `tl` gets an empty page at the end and `stale`. A device pages forward with `off + len(text)` until it reaches `tl`.
  - A device below 0.32, or one without KEYS, gets `unsupported` for `kb_sel` and `kb_text`, and its `kb_cands` never carries `tl` or `sel`.
- Strokes, candidates and typed words never reach the audit log; the trace replaces `keys`, `pts`, `cands`, `line` and `kb_text.text` with `<private>`. The daemon logs only word counts.

## 6b. Usage (proto 0.10, [GAUGES.md](GAUGES.md))

```text
usage { at, h5?, h5r?, h5o?, wk?, wkr?, wko? }      daemon → device (type 23)
```

- The plan's rate-limit windows from Claude Code's status line (`rate_limits.five_hour` / `seven_day`): used
  percent (rounded down), reset time, and the time it runs out at the current pace when that comes first. `at` is
  when the daemon last read them. A full replacement: an absent window is unknown, never zero.
- Sent after the snapshot to a device with proto ≥ 0.10 (unless the last reading is over an hour old), on every
  change of the figures (a projection must move 5 minutes), at least every 5 minutes while readings arrive, and
  after a lag. Only status lines from this machine feed it.
- The device shows a window while the clock is set, the window has not reset and `at` is under an hour old.

## 6c. Firmware update (proto 0.15, [FIRMWARE.md](https://github.com/mrg327/m5-stopwatch-agentlink/blob/main/docs/design/FIRMWARE.md) §9, issue b769)

```text
fw_begin { size, sha: bstr(32), ver?, patch? }   daemon → device (type 24); size 0 stops
fw_patch { psize, base: bstr(32), bsize }        proto 0.21: the chunks carry a patch, not the image
fw_chunk { off, data: bstr(≤ 2048) }             daemon → device (type 25)
fw_ack   { st, next, msg?, win? }                device → daemon (type 26)
st: go 0 | done 1 | busy 2 | bad 3 | fail 4 | stopped 5
```

- Only to a device with proto ≥ 0.15 that claims `ota` (§1, from 0.26), and only when asked
  (`agentlink ota <image.bin> [--device NAME|UID]`); never on its own. Core's daemon runs the transfer
  for any device (`agentlink-core` `ota.rs`); what it checks in an image before sending is the device's
  `FwPolicy` (its module's, or the generic ESP32 one).
- `fw_begin` opens a transfer of a whole app image (`sha` is its SHA-256). The device answers `fw_ack go`
  with `next` = 0, or with the offset it already holds when a transfer of the same `sha` and `size` is open
  (resume after a dropped link). It answers `busy` (recording, low battery and not charging, another link
  updating it) or `bad` (does not fit, or this board cannot update itself) with a short `msg`.
- The daemon then sends `fw_chunk`s in order from `next`, at most `win` unanswered. The device sets `win` in the
  `go` that answers `fw_begin` (new or resumed); without it the window is 4, and the daemon clamps it to 1..32
  (the X4 reader asks for 16 over BLE, 4 over USB). No proto gate: an older daemon ignores the key and keeps 4.
  The device writes each chunk whose `off` equals its `next` and acks `go` with the new `next`; one `go` may
  answer several chunks (cumulative). A chunk at any other offset is not written, and its ack carries the
  expected `next`, from which the daemon resends.
- While the link stays up, the daemon waits up to 5 min for an answer (a BLE link can stall for minutes in a
  bulk transfer without dropping) and then goes on from the device's next `go`; past that it stops the transfer.
- After the last byte the device verifies the image (an app for this chip, the SHA-256, and a signature by
  the key the running firmware was signed with) and acks `done`, then restarts about a second later into
  the new image; or acks `bad` (refused) / `fail` (flash error) and keeps running the old one.
- `fw_begin` with `size` 0 stops the transfer; the device acks `stopped`. The device also sends `stopped`
  on its own when the user cancels (B held) or no chunk has arrived for 30 s.
- The new image runs unconfirmed until a daemon welcomes it; it then keeps itself. If it is not welcomed
  within 5 minutes, or resets before that, the previous image boots again (rollback). The daemon compares the
  `fw` in the next `hello` with the image's version to tell the two apart.
- **Delta update (proto 0.21, issue ef2c).** To a device with proto ≥ 0.21 the daemon may send a patch
  instead of the image: `fw_begin.patch` gives the patch length (`psize`) and the base it applies to, the first
  `bsize` bytes of the device's running app slot, by SHA-256 (`base`). `size` and `sha` still describe the
  rebuilt image. The patch is a detools sequential patch (bsdiff, heatshrink window 11 lookahead 10: the format
  of Espressif's esp_delta_ota with longer matches, so a 1.3 MB image that barely changed costs 4 KB, not 21 KB).
  The device hashes its base before it answers; on a mismatch it acks `bad`
  "Base mismatch" and the daemon starts again with the whole image (also after "Patch too big", "Bad patch",
  "Out of memory", "Too much data" or "Checksum mismatch"; not when the rebuilt image fails its own checks). Otherwise `fw_chunk.off` and `fw_ack.next`
  count patch bytes; the device rebuilds the image into the spare slot as the patch arrives and checks it
  exactly as a whole image (`sha`, signature, rollback). A transfer resumes as before (same `sha`, `size`
  and patch). The daemon picks the base from images it has sent to that device (kept per uid) or a build left
  in its image cache (by the `fw` in `hello`) and sends the whole image when it has none or the patch
  is not smaller.
- Chunks never reach the trace (it shows the size only).

## 6d. Queued messages (proto 0.17)

A quick reply or a dictation can be sent to a session whose agent is working; it is typed at once, mid-turn
(the agent takes it in as it goes). Only while typing would answer something else is it held, and typed later.
Until 2026-11-13 the daemon also held it through `start`/`work` until the turn ended; that made replies stale.

- `type` or `dictate` with `q: true` and no `rid`: when the session can take input now (no open request, not
  `input` with `sub` approval or question; `start` and `work` can), the daemon types it at once, as without `q`.
  Otherwise it keeps the text (a dictation's transcript is taken at once) and answers `ok`. A session holds one
  queued message; a new one is added after it, joined by a space, and the whole is typed as one message (until
  2026-12-17 it replaced it, issue 20261217-8288). `q` with a `rid` is `denied`.
- A `dictate` without `q` and without `rid` that the session can't take now is held the same way, as if `q`
  were set, and answers `ok` (issue 20261217-8288): the device may already have dropped the recording, so a
  refusal would lose the user's words. `type` without `q` is still refused (a reply is one tap to send again).
- The daemon sets `session.qd` to the start of the text (≤ 48 chars, cut with `…`) and sends it to every device
  with proto ≥ 0.17; the device shows it and offers to cancel it. `qd` is agent content: never written to the
  audit log or the trace. Under privacy `meta` it is sent as `"…"` (something is queued, no text).
- When the session can take input again (the approval or question is answered and no request is open), the
  daemon waits about 2 s for the terminal to settle, then types the text and Enter with the same checks as `type` (a numbered selection on screen refuses). On success it clears `qd`
  (`""`); on a refusal or a typing failure it keeps the message and tries again at the session's next change.
- `unqueue` (`sid`): drops the session's queued message and clears `qd`; `stale` when none is queued.
- The message is dropped with its session (`gone`). It lives in the daemon's memory only and is lost when the
  daemon restarts. It never expires otherwise. Audited when typed, with the source (reply index or recording),
  not the text.

## 6e. Last message and questions (proto 0.18, [LAST-MESSAGE.md](LAST-MESSAGE.md))

- **Last message.** When a Claude Code turn ends (`Stop`, `last_assistant_message`), the daemon keeps the final
  message, markdown cleaned to plain text and cut at 4096 bytes, one per session, in memory, and sends `lm` (a new
  id), `ll` (its length) and `lp` (its start, ≤ 160 bytes) with the delta that enters done; a new prompt clears them
  (`0`, `0`, `""`). `cmd detail {sid, arg: off}` **without a rid** asks for it: `detail {sid, text, off, total, lm}`
  chunks of ≤ 1024 bytes, then `result ok`; `stale` with no message, `denied` under privacy `meta`. The device keeps
  a chunk only for the session and `lm` it asked for. Agent content: `lp` and the chunks' text never reach the
  trace or the audit log; under `meta`, `lp` is `""` (`lm` and `ll` still say a message exists). Keys 36-38 and
  `detail.lm` (key 5) only to devices with proto ≥ 0.18.
- **Questions.** Claude Code's `PermissionRequest` for `AskUserQuestion` is a held request (the answer window) of
  kind `question` with `qs`: every question's header (≤ 16 bytes), text (≤ 160), options (label ≤ 48, description
  ≤ 120) and `m` for multi-select. `cmd answer {sid, rid, picks, aids, hold_ms}` (op 19) answers them all at once,
  one entry per question: a bit mask of options, or the recording (`aid`) of a dictated free answer. `denied`
  without a 1000 ms hold, for a wrong count, no or several picks on a single-choice question, a bit past the
  options or both a pick and a recording; `stale` for a request that is not open or a recording without a
  transcript; nothing is used up by a refusal. The hook answers `allow` with `updatedInput` = the tool's input plus
  `answers` (`{question: label}`, several labels joined with `", "`, or the transcript). `PreToolUse` no longer
  holds a question. A device below 0.18 gets no `qs`: one single-choice question keeps `opts` (`reply`, or
  `dictate` with the `rid`), anything else is Open on PC only.
- **Question kinds and typed answers (proto 0.32).** Copilot's `ask_user` form maps to `qs`, one question per
  field (at most 8), headed by the field's title (else its key): `enum` / `oneOf` / `anyOf` strings are choices
  (`oneOf` / `anyOf` labels: `title`, else `const`), `boolean` is `qk: bool` (options Yes, No), an `array` of such
  items is a multi-select (`minItems` default 1, `maxItems` default the option count), a plain `string` is
  `qk: text` and `number` / `integer` is `qk: number`. A field's `default` becomes `df` (choices, matched by value
  or label) or `dt` (text and number, ≤ 48 bytes). Choices also allow a typed "Other" (`ot`). A form with any
  other field type, more than 8 options on a question, or two fields with one question text, is left to the app.
  - *Typed drafts.* `kb_start { kid, sid, keys, rid, qi }` opens an answer keyboard for question `qi` of request
    `rid`, starting from the question's draft, else `dt`, else empty, and sends the device that text as one
    `kb_cands` (`seq` 0, `line` and `tl`, no `cands`). It types nothing into the terminal.
    `kb_send` is Done (no hold): the text becomes the draft and the keyboard closes; `kb_end` keeps the draft
    too, except with `arg` 1 (the earlier draft is left as it was). A `kb_start` for a request that is not open,
    or that belongs to another session, gets a `kb_cands` with `err: stale`; one for a question with no typed
    answer (a choice without `ot`, a bool, a bad `qi`) gets `err: denied`.
  - *Answering.* `cmd answer` gains `tx`: bit `i` means question `i` is answered by its draft. Per question
    exactly one of a pick, an `aid` or a `tx` bit; text and number questions take only `tx`. A number draft must
    be a JSON number (an integer for `integer`). The hold is required as before. A refusal names the question it
    failed on in `result.qi` (key 4). Answers go back typed: bool as `true` / `false`, a multi-select as a JSON
    array of labels, a number as a number, a typed "Other" as its text.
  - *Limits.* A device that speaks 0.32 says in `caps.ql` how many questions and options it shows (default
    [4, 4]). The daemon holds a form only if some linked device can show it, and sends each device only the forms
    it can show; a device below 0.32 never gets `qk`, `df`, `dt` or `ot`, so it gets only forms of choices (a lone
    dictated text field still reaches it as a plain card). Below 0.32, `tx` is not read and `result.qi` is not
    sent. Drafts are agent answers: their text never reaches the trace or the audit log.

## 6f. Power report (proto 0.19, spans 0.29, [POWER.md](POWER.md))

```text
power { mv, mvf, vin, chg, usb, pct, on, dim, off, deep, lk, ble, itvl, seq, nd,
        hi?, pnl?, lt?, ltp?, drf?, tch?, rd?, ag?, radio?, t?, boot?, rst?, bf?, mv0?, pct0? }
                                                                     device → daemon (type 27)
result { ok }   daemon → device, re = the power's id (proto 0.29)
```

- The device sends it only to a daemon whose `welcome` says proto ≥ 0.19: right after the welcome, then every 5
  minutes while welcomed (a send that fails is tried again 30 s later). Nothing is sent, and nothing extra wakes
  the device, while no daemon listens: the figures add up until the next report goes out.
- `mv` is the last raw battery reading and `mvf` the filtered one the device's own percent `pct` comes from (linear
  3.3-4.2 V); `vin` the input voltage, `chg` charging, `usb` external power present. All in mV. Voltage only: the
  device cannot measure current.
- `on`, `dim`, `off` and `deep` are the ms since the previous report with the display on at full look, on and
  dimmed to the ambient face, off (standby), and in deep sleep. Their sum is the time the report covers. Deep sleep
  is measured by the RTC across the wake reboot; the not-yet-sent figures survive it in RTC memory (`nd` deep sleeps
  ended in this span). A power-on or reset loses them: `seq` (the report number since power-on) starts at 0 again.
- `lk` is the ms welcomed by a daemon (any transport), `ble` the ms with a BLE central connected, and `itvl` the BLE
  connection interval in force now in µs (0 = no BLE connection).
- The daemon appends each report to `~/.agentlink/power-reports.csv` and keeps the last one per device for
  `agentlink status`; `agentlink power` reads the file. An older daemon ignores the message type. Core logs it for
  any device that claims `feature_power` (flag 10, in `caps.feats_more` from 0.26) and that no module took first.
- **Spans (proto 0.29, issue 20261208-894f).** A device that keeps its reports durably (the e-ink reader) sends
  keys 15-29, only to a daemon whose `welcome` says proto ≥ 0.29. All times are ms within the span: `hi` at full
  CPU clock, `pnl` with the panel powered (e-ink PON to POF), `lt` with the frontlight on and `ltp` its mean
  brightness while on (0-100), `drf` panel refreshes, `tch` touch presses, `rd` with a book open, `ag` on the
  AgentLink screens, `radio` with the BLE radio up, advertising or connected (`ble` stays "a central connected").
  `t` is the unix s at the span's end (0 = unknown: no welcome time since power-on or reset), `boot` the device's
  persistent boot counter and `rst` that boot's reset reason (ESP-IDF `esp_reset_reason_t`), `bf` true for a
  stored span sent late (backfill), `mv0` and `pct0` the battery at the span's start (`mv` and `pct` are at its
  end). `seq` counts within the boot, and (`boot`, `seq`) names the span: the daemon stores a span once, so one
  sent again after a lost link is harmless. `on + dim + off + deep` is still the span's length.
- **The answer (0.29).** The daemon answers every `power` from a device at 0.29 or later with a `result` whose
  `re` is its message id: `ok` once the span is stored, new or sent before, and `internal` when the log could not
  be written. A device marks a span sent only on `ok`, and sends it again after a refusal or silence (the reader:
  30 s after a refusal, 10 s without an answer). Backfill goes oldest first, one span in flight. A daemon below
  0.29 answers nothing, and a device sends it no backfill. A span with `t` = 0 is placed from the spans of its
  boot that have a time.

## 6g. Trackpad (proto 0.20, [EXPERIMENTS.md](https://github.com/mrg327/m5-stopwatch-agentlink/blob/main/docs/design/EXPERIMENTS.md))

```text
cmd { op: "pointer", ptr: { dx?: int, dy?: int, btn?: "left"/"right", n?: uint, wheel?: int } }   device → daemon
```

- The daemon moves the pointer of **its own machine** (not the host a session runs on): by (`dx`, `dy`) pixels
  (positive = right / down), then presses and releases `btn` once, then scrolls `wheel` notches (positive = down,
  towards newer content). It clamps one command to ±2000 px, click count 3 and ±20 notches.
- `n` is the click count of that press: 1 = a click, 2 = the second click of a double click (default 1). The watch
  sends every tap at once and sets 2 on a tap that follows the last one closely. macOS gets the count as the
  event's click state; Windows and X11 count double clicks themselves from the timing.
- `welcome.pointer` (key 7) is sent to a device with proto ≥ 0.20 when the daemon has a backend: macOS
  (CoreGraphics events), Windows (`SendInput`), Linux on X11 with `xdotool` (not under Wayland).
- No `result` when it works. A failure is answered at most once per second: `unsupported` (no backend) or `denied`
  (the OS refused; on macOS the message asks to allow agentlinkd under Privacy & Security > Accessibility).
- The trace leaves out commands that only move; clicks and scrolls are traced. Nothing is audited.

## 6h. Agent graph (proto 0.22, [GRAPH.md](GRAPH.md))

```text
cmd { op: "graph", sid }                                   device → daemon
graph { sid, nodes: [0*64 uint], ? la: [0*8 uint], ? drop: uint, ? gen: uint }   daemon → device (type 28)
```

- `nodes` are the current turn's tool calls of the session and its sub-agents, oldest first, at most the newest
  64; `drop` counts the older ones. One uint per node, bits low to high: 0-3 kind (0 other, 1 read, 2 edit,
  3 shell, 4 search, 5 web, 6 agent, 7 ask, 8 plan, 9 git, 10 test, 11 mcp), 4-5 state (0 running, 1 ok,
  2 failed), 6-8 lane (0 = the session's own agent), 9 fork, 10 merge.
- `la[lane]` is the sub-agent kind of a lane: 0 unknown, 1 explore, 2 task, 3 general-purpose, 4 code-review,
  5 research, 6 plan, 7 other. Absent when no node is on a sub-agent lane.
- `gen` changes whenever the graph does; a session with no calls yet has `nodes: []`, `gen: 0`.
- The daemon builds it from the hook lines (Claude Code needs `SubagentStop` for merges): a `PreToolUse` adds a
  running node, its result settles it, the parent's prompt clears the graph. Sub-agents fork the lowest free lane
  1-7 (lane 7 is shared past seven) and merge on their stop, or all at once when the parent's turn ends
  (`Stop`, `agentStop`, `StopFailure`, `errorOccurred`), which also settles every call still running as failed.
- No agent content: sent under every privacy level, traced. Only on request; a daemon below 0.22 has no `cmd graph`.
  `agentlink graph SID [--json]` prints the same graph.

## 6i. Bench (proto 0.24, [BENCH.md](https://github.com/mrg327/m5-stopwatch-agentlink/blob/main/docs/design/BENCH.md))

Debug messages for driving the watch as a finger and timing what it draws. The daemon sends them only to a
device with proto ≥ 0.24 that offers `feature_debug`, and only while `agentlink bench` runs.

```text
dbg_touch  (70) daemon → device  { dt, pts: bstr }       one stroke: int16 LE x, y pairs, a point every dt ms,
                                                         lifted dt after the last; replaces a stroke still playing
dbg_bench  (71) daemon → device  { op: start|stop|mark, arg? }
dbg_frames (72) device → daemon  { seq, recs: bstr, last, lost }   after stop: 16-byte records, 64 per message
```

The record layout and kinds (frame, down, up, gesture, mark, cmd) are in BENCH.md §3.

## 6j. Which finishes buzz (proto 0.25, issue 20261126-27b7)

`device_cfg.done_buzz` (key 5, a uint: `0` armed, `1` all) says which sessions buzz when they enter `done` or
`error`. The PC chooses: `~/.agentlink/notify` (or `AGENTLINK_NOTIFY`) holds `all` (the default) or `armed`, and
`agentlink notify [all|armed]` writes it. The daemon puts it in every `welcome` and sends a `cfg` with only
this key before the next finish after the file changed; it reaches only devices with proto ≥ 0.25 (gate
`NOTIFY_MINOR` in `device.rs`).

| Session that enters done / error | `armed` (and every daemon below 0.25) | `all` |
|---|---|---|
| Armed with Notify, a job, or open in WATCH | buzz | buzz, and a dark display glows |
| Error | silent | buzz, and a dark display glows |
| Done after a turn of 30 s or more | silent | buzz, and a dark display glows |
| Done after a shorter turn, or a session first seen finished | silent | silent |

- **Turn length.** The watch reads `session.dur` (key 34, proto 0.14), which comes with the delta that enters
  done; without it, the time since the session's last state change (`tst`). The 30 s minimum is the watch's
  (`DONE_MIN_S` in `app.c`); nothing new is on the wire for it.
- **Unchanged gates.** Quiet, snooze, alert mode, face down and presence `hush` (§4) hold the buzz as before:
  a finish in front of the focused terminal stays silent. Finishes within 3 s of a buzz buzz once (the ring
  shows the rest). No takeover and no reminders for a finish.
- **Compatibility.** A device below 0.25 never gets key 5 and behaves as before. A daemon below 0.25 sends
  none, so the watch resets to `armed` at each welcome and keeps the old rule. A value the watch does not
  know leaves its setting unchanged.

## 6k. Selection follow (proto 0.34)

The user selects a session on one device (read it on the SmartiPi) and the others jump to it (speak the reply
on the StopWatch). Any device can lead, the last selection wins, and it has no timeout: it holds until another
selection, or until its session ends.

```text
cmd { 0: 23 (view), 1: sid }                       device → daemon   the user selected or opened session sid
sel (29) { 0: sid, ?1: by, ?2: uid: bstr .size 8 }   daemon → device   sid 0 = none; by / uid absent then
```

| Example (CBOR diagnostic, vectors in `protocol/vectors/base/`) | |
|---|---|
| `cmd_view` | `{0: 8, 1: 31, 3: {0: 23, 1: 2}}` |
| `sel` | `{0: 29, 1: 64, 3: {0: 2, 1: 1, 2: h'a1b2c3d4e5f60718'}}` (desk `a1b2…`) |
| `sel_none` | `{0: 29, 1: 65, 3: {0: 0}}` |

- **Device → daemon.** Send `cmd view` when the user selects or opens a session: its detail view, its card, a
  pick in a list. Do not send it for a jump made because of a `sel`, nor while scrolling past sessions.
  The daemon answers `result` (`re` = the cmd's id): `ok`, or `stale` ("unknown session"). Sending the selected
  session again is `ok` and sends nothing to the others. Send it only when the welcome's proto minor is ≥ 34: a
  daemon below 0.34 does not know op 23 and drops the cmd unanswered.
- **Daemon → device.** `sel.sid` is the session to show; `by` is the selector's `device_class` (watch 0, desk 1,
  pad 2, sim 3, other 15) and `uid` its hello `dev.uid`, so a device can draw who led (a glyph, not words).
  - *On change*, to every linked device with proto ≥ 0.34 except the link that sent the `view` (no echo).
  - *On link*, after the snapshot, the pending attentions and usage, when there is a selection: to every device
    with proto ≥ 0.34, the selector too (it may have rebooted). After missed updates the resync sends it
    again, `sid` 0 when it cleared meanwhile.
  - *On end*: when the selected session goes (`gone`), the daemon sends `sel {0: 0}` after the `gone`, to every
    device with proto ≥ 0.34. Nothing else clears it.
- **Following.** On `sel` with a sid it has, a device jumps to that session's view at once, as if the user had
  opened it, without sending `view` back. A sid it does not have (not yet in a delta) it keeps and jumps to when
  the session arrives. On `sid` 0 it stays where it is. It need not jump away from a card the user is answering
  or a recording in progress; it then jumps when that ends.
- **State.** The daemon keeps one selection in memory, not on disk; a restart forgets it. `agentlink status`
  prints it (`selected: #sid by class uid`, JSON key `selected`). A device below 0.34 never gets `sel` and
  behaves as before. 0.33 is the text capability (`caps.tc`, key 12).

## 6l. Rich last messages (proto 0.35, [LAST-MESSAGE.md](LAST-MESSAGE.md) §5)

A device with room to draw (the SmartiPi reader) takes the agent's last message as markdown, with the images the
turn showed. It opts in with `caps.rich`; every other device (the StopWatch) gets what it got at 0.34, byte for
byte: the cleaned plain text of §6e.

```text
hello caps  ? 13 => rich_caps
rich_caps = { 0 md_max: uint,            ; markdown bytes; 0 = 16384, clamped to 65536
              ? 1 att_max: uint,         ; bytes per image; absent = 262144, clamped to 1048576
              ? 2 att_n: uint,           ; images per message; absent = 4, clamped to 8
              ? 3 types: [0*8 tstr] }    ; mime types drawn; absent = png, jpeg, gif, webp (svg only if listed)
session     ? 40 lf: uint                ; with lm: 0 plain, 1 markdown
            ? 41 lx: [0*8 att]           ; with lm: the images this device takes; [] = none
att       = { 0 id: tstr, 1 type: tstr, 2 size: uint, ? 3 alt: tstr, ? 4 w: uint, ? 5 h: uint }
cmd         { 0: 24 (blob), 1: sid, 11 bl: { 0 lm: uint, 1 id: tstr, ? 2 off: uint } }   device → daemon
blob (30) { 0 sid, 1 lm, 2 id: tstr, 3 off, 4 total, 5 type: tstr, 6 data: bstr }       daemon → device
```

| Example (CBOR diagnostic, vectors in `protocol/vectors/base/`) | |
|---|---|
| `hello_rich` | `caps` … `13: {0: 16384, 1: 262144, 2: 4, 3: ["image/png", "image/jpeg", "image/webp", "image/svg+xml"]}` |
| `session_last_message_rich` | `{…, 36: 8, 37: 412, 38: "…", 40: 1, 41: [{0: "a1", 1: "image/png", 2: 48213, 3: "Stage diagram", 4: 640, 5: 360}]}` |
| `cmd_blob` | `{0: 8, 1: 32, 3: {0: 24, 1: 3, 11: {0: 8, 1: "a1"}}}` |
| `blob` | `{0: 30, 1: 66, 3: {0: 3, 1: 8, 2: "a1", 3: 0, 4: 48213, 5: "image/png", 6: h'89504e470d0a1a0a'}}` |

- **Gate.** Keys 40-41 go only to a device with proto ≥ 0.35 **and** `caps.rich`; `cmd blob` from any other device
  is `unsupported`. Send `caps.rich` only to a daemon ≥ 0.35: an older one rejects the unknown key. Raise `max_msg`
  with it (the Pi sends 16384).
- **Session keys.** `lf` and `lx` ride with `lm`: on the delta that enters done, and on the snapshot. A new
  prompt clears them with `lf` 0, `lx` []. `lx` lists only what the device takes: a type in its `types`, within
  `att_max`, the first `att_n`. Ids are the same for every device (`a1`, `a2`, … in the order the message shows
  them), so a filtered list may skip one. `w`/`h` are pixels, when the daemon could read them from the header.
- **Markdown.** `cmd detail {sid, arg: off}` without a rid (§6e) answers the raw markdown instead of the cleaned
  text, in the same `detail` chunks (≤ 1024 bytes, UTF-8 boundaries, `lm` set, `total` = the markdown's length),
  cut at `md_max` with "…". An image the device takes is written `![alt](al:<id>)`; any other image, and a
  reference the daemon refused, is its alt text only. No path ever reaches the device. Images the turn published
  without referring to them in the text are added at the end, each in its own paragraph. Code fences, Mermaid and
  chart fences included, are left as text for the device to draw.
- **Images.** `cmd blob` answers `blob` chunks of `data` ≤ `max_msg` − 256 bytes (at least 256), in order from `off`
  to `total`, then a `result` (`re` = the cmd's id). Chunks carry no `re`, like `detail` chunks; keep one only for
  the `sid`, `lm` and `id` asked, at the offset reached. `type` is repeated in every chunk. Errors:
  - `stale`: no last message, `lm` is not the current message ("message moved on"), or the file changed or
    went since ("gone");
  - `denied`: privacy `meta`, an id the device does not take or does not exist, `off` past `total`, no `sid` or `bl`;
  - `unsupported`: below 0.35 or no `caps.rich`.
- **Sources.** A `![alt](path)` in the agent's text, relative to the session's directory; for Copilot also the
  turn's `session.binary_asset` images (inline bytes) and `publish_chat_update` image attachments. Claude Code
  and pi: markdown and `![](path)` only. URLs are not fetched (they stay text).
- **Security.** A file must resolve, after symlinks, inside the session's directory (not `/` or the home
  directory itself) or its Copilot `~/.copilot/session-state/<sid>/files`; a remote session's files are never
  read. Its type is read from its magic bytes (png, jpeg, gif, webp, svg), never its name; anything else, or a file
  over 1 MiB, is refused. Each fetch checks the file again (same path, size and type). Under privacy `meta`: `lf`
  0, no `lx`, no markdown (detail is `denied` as at 0.18) and `blob` `denied`. Image bytes, alt text and the
  markdown never reach the trace or the audit log: a traced `blob` keeps its id, type, offset and total only.

## 6m. Curating the session list (proto 0.36)

After a day of sessions a device's list is crowded. The user curates **each device's** list on that device:
evict the resting sessions at once (`tidy`), evict one session (`evict`), or bring them all back (`restore`).
Every other device's list is unchanged, so two devices can show different sessions. Nothing is evicted
automatically: only these cmds evict.

```text
cmd  { 0: 25 (tidy) }             device → daemon: no sid (key 1), no arg; vector cmd_tidy
     {0: 8, 1: 33, 3: {0: 25}}        = a3000801182103a1001819
cmd  { 0: 26 (evict), 1: sid }    device → daemon: vector cmd_evict
     {0: 8, 1: 34, 3: {0: 26, 1: 2}}  = a3000801182203a200181a0102
cmd  { 0: 27 (restore) }          device → daemon: no sid, no arg; vector cmd_restore
     {0: 8, 1: 35, 3: {0: 27}}        = a3000801182303a100181b
```

- **Answers.** `result` (`re` = the cmd's id) after the `gone`s or `session_upd`s the cmd causes: `ok`;
  `stale` for an `evict` of a session the daemon does not know; `unsupported` from a device below 0.36. Send
  them only to a daemon ≥ 0.36; gate them on the welcome's minor.
- **`tidy`** evicts each *resting* session: its state is not `work` (1) or `input` (2), it has no pending
  request (no open `attention`), and it is not the selection (§6k). The daemon sends `gone {sid}` for each to
  this link only, exactly as when a session ends. Sessions already evicted get no second `gone`, so a burst of
  tidies is harmless.
- **`evict`** evicts session `sid` whatever its state, working or not: `gone {sid}` to this link only. When
  `sid` is the selection, the selection is cleared **for this device only**: it gets `sel {0: 0}` (§6k) after
  the `gone`, and the other devices get nothing. Evicting an evicted session again is `ok` and sends nothing.
- **`restore`** brings back every session evicted from this device: a full `session_upd` for each (every key,
  as for a new session), then the result.
- **What brings one back on its own.** Only a need for the user: the session waits for input (state `input`),
  or gets a request (`attention`); or another device selects it (`sel`, §6k). The daemon then sends a full
  `session_upd` before the attention or `sel`, and the session stays on the list until it is evicted again.
  Work alone does not bring it back: while evicted, the session's deltas are not sent, nor is its real end (the
  device already had its `gone`). A session that starts after an eviction always shows.
- **Per device.** The evicted sessions are kept per hello `uid`, in the daemon's memory: they stay evicted
  across a relink or a reboot of the device, not across a daemon restart.
- **Snapshots.** A snapshot (after hello, or a resync) leaves the evicted sessions out, and puts back any that
  came to need the user while the device was away. When the selection is an evicted session, the device gets
  `sel {0: 0}` on link instead.
- **Devices.** Nothing new to decode: these cmds only produce `gone`, `session_upd`, `sel` and `result`, which
  every device ≥ 0.34 already handles. A device may drop or add the sessions on its own at once; the messages
  confirm it.

- **Nested sessions** (daemon only, no wire change; issue 20261218-cda4, `nested.rs`). A session another
  session started, such as a Copilot app Project's child session, is withheld from a device that hides them
  (the default) the way an evicted one is: no `session_upd`, no `gone`, left out of snapshots, the selection
  sent as `sel {0: 0}`. It comes in, in full, on the same needs (input, a request, another device's `sel`) and
  then stays like any other session (`tidy` may evict it). A session found nested after it was shown gets
  `gone`. Which devices show them is the daemon's setting (`~/.agentlink/nested`, daemon/README.md); it works
  for every proto, as it only withholds messages a device already handles. A snapshot's cap (the 32 newest)
  counts only the sessions the device shows: withheld and evicted ones are left out first.
  While a nested session works, the session that started it (its coordinator, named by the
  `from_session_id` of the child's `<cross_session_message>`) shows `work` if it rests (start, idle or done),
  and its own state comes back once no child works: a bare `st`/`tst` delta, nothing of the child's.
  Back to a `done` it already had, that delta carries `hush: true`: no finished buzz and no narrator
  line. Only the coordinator's own turn ending, also while it showed `work`, is a finish.

## 6n. Agent voice (proto 0.37, [NARRATOR.md](NARRATOR.md))

The narrator's spoken lines go to the devices that want them: extension `say` (`protocol/ext/say.cddl`,
vectors in `vectors/ext/say/`). A device opts in by claiming **feature `say` (32)** in `caps.feats_more`
(key 10), which it sends only while its Agent voice setting is on; the daemon sends `say_*` only to a link at
proto ≥ 0.37 that claims it, and only when the narrator routes the line to the device's class (`speak_to`).
The StopWatch's provisional numbers (mt 40-43, flag 14) were renumbered into the extension ranges (PROTO-13):
mt 34-37 and flag 32; the keys and values are the watch's.

```text
say_start (mt 34) daemon → device  { 0: cid, 1: pri, 2: [1*8 {0: sid, ?1: rid, 2: kind}], 4: text,
                                     5: ms, 6: codec, ?7: source }
  pri   needs 0 (any item approval/question/error), done 1, info 2 (never sent today)
  kind  approval 0, question 1, error 2, done 3      codec adpcm16k 0      source llm 0, template 1
  text  the caption, ≤ 360 bytes      ms  the clip, ≤ 24000; 0 = a caption with no audio
  {0: 34, 1: 50, 3: {0: 7, 1: 0, 2: [{0: 3, 1: 9, 2: 1}, {0: 5, 2: 3}],
                     4: "Core asks which branch to use. Widgets finished.", 5: 2400, 6: 0, 7: 0}}
    = a300182201183203a7000701000282a3000301090201a200050203047830436f72652061736b73207768696368206272
      616e636820746f207573652e20576964676574732066696e69736865642e0519096006000700     (say_start)
say      (mt 35) daemon → device  { 0: cid, 1: seq, 2: data }   data = whole 240-byte IMA ADPCM blocks
                                     (473 samples at 16 kHz, voice.cddl); only the clip's last may be short
  {0: 35, 1: 52, 3: {0: 7, 1: 1, 2: h'0000000012345678'}} = a300182301183403a30007010002480000000012345678
say_end  (mt 36) daemon → device  { 0: cid, ?1: cancel }
  {0: 36, 1: 53, 3: {0: 7}}          = a300182401183503a10007          the device has every chunk
  {0: 36, 1: 54, 3: {0: 7, 1: true}} = a300182401183603a2000701f5      withdrawn: stop it (cut)
said     (mt 37) device → daemon  { 0: cid, 1: st, ?2: next }  st want 0, heard 1, skipped 2, cut 3
  {0: 37, 1: 30, 3: {0: 7, 1: 0, 2: 2}} = a300182501181e03a3000701000202   want, next = seq 2
  {0: 37, 1: 31, 3: {0: 7, 1: 1}}       = a300182501181f03a200070101       heard (final)
```

- **No reply.** None of the four gets a `result`; `said` is the device's only answer.
- **Flow.** The daemon sends `say_start` and no audio until the first `want`. It then keeps at most **4**
  chunks unanswered (it sends seq while seq < next + 4). When a `want` asks for next = the chunk count, the
  device holds every chunk and the daemon sends `say_end`. A line with no clip (`ms` 0) has no chunks: the
  first `want` (next 0) brings `say_end`.
- **Resend.** The same `next` twice, with next below the last chunk sent, means a lost chunk: the daemon
  resends from `next`. The `want`s still due for the chunks in flight at that moment are not taken as another
  loss.
- **Final.** Exactly one final `said` (heard, skipped or cut) per line; it may come at any time, also before
  any audio, and the daemon stops sending that line. A `said` for an older `cid` is ignored.
- **Chunk size.** Whole 240-byte blocks that fit in `caps.max_msg` − 64, at most 16 (3840 bytes); 16 when
  `max_msg` is 0.
- **Stale.** When every item with a `rid` has settled (its `clear`), the daemon sends `say_end {1: true}` and
  is done with the line; it does not wait for the device's `cut`. A line with no `rid` never goes stale.
- **One at a time.** The daemon speaks one line at a time, on every routed device at once. A new `say_start`
  replaces a line still arriving or playing (the device ends that one `cut`).
- **Timeouts.** Until `say_end`, a device that sends no `said` for 10 s since its last one (or since
  `say_start`) has dropped the line: the daemon gives it up and goes on. After `say_end` the device holds the
  clip and may keep it (the watch, up to 20 s while the user dictates) before it plays, so the daemon waits for
  the final `said` until `ms` + 30 s past `say_end`, then gives the line up.
- **Fallback.** When no linked device takes the line (none routed claims `say`), it plays on the PC's speakers
  (`fallback = pc`, the default) or nowhere (`fallback = none`). A device that answers `skipped` does not send
  it to the PC.
- **Privacy.** The trace and the logs never hold the caption or the audio (`text` and `data` are redacted).

## 7. Misc

- `batt { pct, chg: bool }` (device → daemon, on change ≥ 5% or on charge state change) is shown in the tray. The current firmware does not send it; the power report (§6f) carries more.
- `cfg { … }` (daemon → device) is a partial update of the `welcome.cfg` fields.
- `ping {}` / `pong {}`.
- `log { lvl, msg }` (device → daemon) is debug only and is enabled from the daemon.

## 8. Security

1. **Pairing** establishes a long-term shared secret per (device, host).
   - BLE: LE Secure Connections with a passkey shown on the device. An app-level key confirmation (`pair` message) then binds the secret.
   - USB-first: X25519 key exchange over CDC, with a confirmation code shown on both screens.
2. **Per connection:** `hello`/`welcome` carry nonces. The session key is derived as `HKDF(secret, nonces)`. After that, every message is AEAD-sealed. `id` is the nonce counter, so a replay is rejected.
3. A daemon accepts `approve`/`deny`/`reply`/`cancel` only from paired devices, and only for a live `rid`. It logs every action.
4. A simulator (WS on localhost) pairs like USB-first. It is never exposed beyond 127.0.0.1: the
   daemon refuses to start on a WebSocket address that is not loopback.

**As built (2026-11-25), step 1 of the above:** BLE pairing is done by the link layer: LE Secure Connections,
passkey shown on the watch (`BLE_HS_IO_DISPLAY_ONLY`, MITM), bonds in NVS; the watch sends a Security Request
on connect and reports a central to the core only once the link is encrypted with an authenticated key (board
Kconfig `AGENTLINK_BLE_SECURE`). The passkey is typed once per host: `agentlink pair` (2026-11-30, issue
20261127-f77e) bonds the watch, on Linux with its own BlueZ agent (KeyboardOnly) and the digits typed in the
terminal, on macOS and Windows through the OS prompt that the watch's Security Request raises, then trusts
the bond at the OS level and the uid in `trusted-devices.txt` (daemon/README.md §Pairing; the list was
`trusted-watches.txt` before core's BLE transport, issue 20261205-8702, and that file is still read). The
daemon serves a BLE device only when its uid is listed (USB and the first BLE device are added on their own;
`agentlink pair`, `agentlink devices`); an unknown device gets no welcome and no snapshot, and is served as
soon as its uid is listed. Since issue 8702 this is core's, for every BLE device: the StopWatch and a desk
device core serves itself (an Xteink reader) alike. This stops eavesdropping and a stranger's device, but the uid is not a
secret: a device that copies a trusted watch's uid and address is not caught until the app-layer keys of
items 1-2 exist.

**As built (2026-11-30), a watch that is not paired:** without a bond (BlueZ with no agent to enter the
passkey, say) the Security Request fails, the BLE link stays up and the watch never sends `hello`. The
daemon flags such a link as not paired when no `hello` comes within 8 s, when a GATT step fails with
insufficient authentication or encryption, or when the watch drops the link before its `hello`; it logs it
once per watch and `agentlink status` shows `device <name> (BLE) not paired: run agentlink pair` until a
`hello` clears it (`agentlink-core/src/ble/pairing.rs`, issue 20261127-f77e; core's since 20261205-8702). Only the name and address are kept.

**As built (2026-12-06), no connection without a pairing:** connecting to an unbonded device makes it
start pairing and show a passkey (an e-ink reader redrew its page for one every 5 s), so the daemon now
connects on its own only to a BLE device it has linked and admitted before
(`~/.agentlink/known-ble-devices.txt`), plus the one an open `agentlink pair` window names; others are only
listed (`why: unknown`). A known device that refuses the link for missing pairing is retried after 10
minutes or a new `agentlink pair` (protocol/transport/ble.md, Discovery; issue 20261206-69d9). A device
bonded before the list existed is paired once more with `agentlink pair`, keeping its bond.

## 9. Sizing sanity (StopWatch over BLE)

A typical `session` delta is 30–80 B, and a `snapshot` with 10 sessions is about 1.2 KB, which is 5–6 BLE fragments. When idle there is no traffic, apart from the BLE link-layer empty packets at the connection interval (~1 s). This fits the multi-day battery target.

## 10. Open

- **[D]** Integer keys; symbolic names are kept in CDDL and debug tooling.
- **[D]** App-layer AEAD is always on, on every transport.
- **[D]** `zcbor` generates the C encoders/decoders from the CDDL. The Rust side is hand-written (`minicbor` derive with `#[n(k)]` indices). Both sides must pass the shared test vectors in `protocol/vectors/` in CI.
- Enum values (`st`, `op`, `kind`, …) are also encoded as small uints in CDDL.
