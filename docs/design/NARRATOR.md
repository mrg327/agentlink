---
status: implemented
owner: daemon
issue: 20261218-3f98
last_reviewed: 2026-12-18
summary: Hear what needs you and what finished, in one short spoken line (agent mode Phases 0-1)
---

# Narrator: hear what needs you and what finished

Code: `daemon/crates/agentlink-core/src/narrator.rs`, `say.rs`, `daemon/tools/kokoro_tts.py`.
Phase 0 of agent mode: the daemon writes the lines and speaks them on the PC's speakers. Phase 1
(proto 0.37, issue 20261218-9715): it sends them to the linked devices that claim `say` and match
`speak_to`, as extension `say` (PROTOCOL.md §6n); the PC's speakers are the fallback.

## 1. Problem

Away from the screen, the user learns that a session needs them, or has finished, only from a buzz
and a glance at a device. Agent mode speaks it instead: "smarti pi asks which port the dashboard
should use. agentlink finished: 3 files changed, tests passed."

Goals:

- Speak the events that need the user (a question, an approval, an error) and finished turns.
- Combine the events of a 10-20 s window into one line.
- A local LLM writes the line from the events' facts; a template writes it when the LLM is
  unavailable, slow, or names something the facts do not.
- Never speak two lines at once; drop a line whose requests were answered before it was spoken.
- Shape each line (text, clip, sid/rid) so a later phase can send it to a device.

Not goals:

- Progress (tool calls, a session starting work). It is never spoken.
- Any remote LLM or TTS. The endpoint must be loopback.
- Pre-rendered audio on a device, captions, or answering by voice: Phase 1, the StopWatch's work.

## 2. Decisions

- Decided (user, 2026-12-18): speak needs-you events and finished turns, not progress.
- Decided (user, 2026-12-18): batch events within a 10-20 s window into one line (default 15 s).
- Decided (user, 2026-12-18): a local narrator LLM writes the line from the agent's own summary and
  the done-summary facts, over a template only, because the template cannot combine events
  naturally. The template is the fallback: LLM unavailable, slow or ungrounded.
- Decided (user, 2026-12-18): a small model in Ollama through its OpenAI-compatible API, endpoint and
  model configurable, loopback only.
- Decided (daemon, 2026-12-18): `qwen3:4b-instruct` over `qwen3:4b`, because the latter is the
  thinking build: it reasons in the reply even with `/no_think`, `think: false` or a reasoning
  effort of none, and runs out of tokens before it answers. The instruct build answers in about
  0.3 s warm and 2.7 s from cold on this Mac.
- Decided (user, 2026-12-18): Kokoro-82M for speech, installed locally (kokoro-onnx).
- Decided (user, 2026-12-18): routing is configuration; the example rule is "Only the watch gets
  spoken responses". Phase 0 plays every routed line on the Mac as the stand-in.
- Decided (user, 2026-12-18): Phase 1 sends routed lines to the devices that claim feature `say`
  (the watch's Fun > Agent voice) and match `speak_to`; the Mac plays a line only when no such device
  is linked (configurable). A line is withdrawn (`say_end` cancel) once all its requests settle.
- Decided (daemon, 2026-12-18): the StopWatch's provisional frames keep their keys, but take the
  extension numbers (PROTO-13): mt 34-37 and flag 32, not 40-43 and 14.
- Decided (user, 2026-12-18): drop a queued line whose request settled before it was spoken; never
  speak two lines at once.
- Decided (user, 2026-12-18): off by default, turned on in the configuration.

## 3. Design

```text
registry updates ─▶ intake (mirror, open rids, batch) ─window─▶ worker ─▶ compose ─▶ TTS ─▶ sink
                                                                 one at a time; re-check settled
```

**Events.** The narrator subscribes to the registry like a device link and keeps its own copy of
the sessions and the open requests.

| Update | Event | Settled when |
|---|---|---|
| `attention` approval / question / error | needs you, keyed by rid | `clear` of that rid |
| upsert entering `input` or `error` with no open request for the session | needs you, keyed by sid | the session leaves that state |
| upsert entering `done` | finished | the session starts again (`start`, `work`, `input`, `error`) or is gone |
| anything else | nothing | |

A request replaces its session's state event in the same batch; an attention sent again (a refit, a
new link) is not a new event.

**Batch.** The first event opens the window; at its end the unsettled events go to the worker as
one batch, with their facts read from the session then: its name (the session label with `-`, `_`
and `.` as spaces, else "session N"), the question, approval title or error, and for a finished turn what the
agent returned and the done summary (`fc`, `la`, `lr`, `tp`, `dur`). What it returned is its final
message, the registry's cleaned `last` text (LAST-MESSAGE.md), else the preview `lp`, as running
sentences: code blocks, tables and list markers dropped, at most 400 characters. It is never `sum`:
that is the last tool step, and a line built on it named the tools, not the result. Words that are
file names, paths or code are left out of the agent text, since they read badly aloud. The LLM is
told to say what the agent concluded or returned and never to list its tools or steps; words from
the message are grounded like any other fact.

**Write.** One worker takes a batch at a time. With an LLM it posts the facts to
`{llm_url}/chat/completions` (`stream: false`, temperature 0.2, at most 80 tokens) with a
`llm_timeout_ms` limit. The reply has any `<think>` block and quotes removed, then is checked:

- at most 300 bytes and 40 words; no `/ \ ` { } < > * # [ ] | _` and no dotted word (a file name);
- every number, in digits or as a word above one, is in the facts or is the count of events;
- every capitalized word inside a sentence, and every word with a digit, is in the facts.

A reply that fails, an error or a timeout: the template writes the line instead.

| Events | Template |
|---|---|
| one question | "{name} asks: {question}", private "{name} has a question." |
| one approval | "{name} needs approval for {title}.", private "{name} needs approval." |
| one error | "{name} hit an error." |
| one finish | "{name} finished: 3 files changed, tests passed. {first sentences it returned}", private without the sentences |
| several | "{a} and {b} need you." then "{c}, {d} and 2 more finished." |

**Speak.** The worker synthesizes the line (`tts_cmd`, else macOS `say`), then checks the events
again. All settled: the line is dropped. Some settled: the template rewrites it for the rest and it
is synthesized again. Then the sink plays it and the worker waits until it has finished before it
takes the next batch, so lines never overlap.

**Line.** What the worker hands the sink, and what a device gets in `say_start` (all but `to`):

| Field | Meaning |
|---|---|
| `text` | The spoken line (a caption) |
| `clip` | WAV, or none when synthesis failed |
| `items` | `{sid, rid?, kind}` of each event it says: what "answer this" would answer |
| `source` | `llm` or `template` |
| `to` | The device classes in `speak_to` |

### 3.1 Configuration

`~/.agentlink/narrator` (under `AGENTLINK_HOME` if set), `key = value` lines, `#` comments, read at
start. `AGENTLINK_NARRATOR=1` or `0` overrides `enabled`.

| Key | Default | Meaning |
|---|---|---|
| `enabled` | `false` | Turn the narrator on |
| `window_s` | `15` | The batch window, clamped to 10-20 |
| `llm_url` | `http://127.0.0.1:11434/v1` | OpenAI-compatible base URL; loopback only; `off` = templates only |
| `llm_model` | `qwen3:4b-instruct` | The model name the server knows |
| `llm_timeout_ms` | `4000` | Past this the template speaks |
| `tts_cmd` | (macOS `say`) | Text on stdin; the WAV path is appended as the last argument |
| `tts_timeout_ms` | `20000` | Past this the line has no clip |
| `play_cmd` | `afplay` | Plays a WAV; its path is appended |
| `speak_to` | `watch` | Device classes that get spoken lines (`watch`, `desk`, `pad`, `sim`); `none` = nothing is spoken |
| `fallback` | `pc` | With no routed device linked that claims `say`: `pc` plays the line on `play_cmd`, `none` drops it |
| `speak` | `needs, done` | Which events: `needs`, `done` or both |
| `private` | `false` | Names, kinds and counts only: no question, title, error or summary text |

### 3.2 Setup on macOS

```sh
brew install ollama && brew services start ollama
ollama pull qwen3:4b-instruct
# Kokoro-82M: the model files, about 350 MB
mkdir -p ~/tools/kokoro && cd ~/tools/kokoro
base=https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.0
curl -LO "$base/kokoro-v1.0.onnx" && curl -LO "$base/voices-v1.0.bin"
```

The helper `daemon/tools/kokoro_tts.py` runs with `uv` and brings its own packages (kokoro-onnx
bundles espeak-ng). `KOKORO_DIR`, `KOKORO_VOICE` (`af_heart`) and `KOKORO_SPEED` (1.1) set it up.
Then `~/.agentlink/narrator`, with absolute paths because launchd's `PATH` is short:

```ini
enabled = true
tts_cmd = /Users/YOU/.local/bin/uv run -q --script /PATH/TO/core/daemon/tools/kokoro_tts.py
```

Check the LLM and the voice without the daemon (`NARRATOR_PLAY=1` also plays the line):

```sh
cd daemon && cargo test -p agentlink-core narrator_setup -- --ignored --nocapture
```

Then restart the daemon. Its log says `narrator: on, window 15 s, llm qwen3:4b-instruct, to
["watch"]` and, for each line, how many events it says, who wrote it and how long it took.

Ollama on this Mac runs with `OLLAMA_MAX_LOADED_MODELS=1`, so another model in use means a swap: the
first line after one takes seconds and usually falls back to the template. `brew upgrade ollama`
followed by `brew services restart ollama` rewrites the service plist without that variable; put it
back with `plutil -replace EnvironmentVariables.OLLAMA_MAX_LOADED_MODELS -string 1
~/Library/LaunchAgents/sh.brew.ollama.plist` and restart the service.

### 3.2a Setup on Linux

Not yet tried on a Linux machine; the steps follow 3.2. Ollama's installer adds a systemd service:

```sh
curl -fsSL https://ollama.com/install.sh | sh
ollama pull qwen3:4b-instruct
```

Kokoro and `daemon/tools/kokoro_tts.py` are as on macOS. Linux has no `say` or `afplay`, so set
both commands in `~/.agentlink/narrator`. `play_cmd` plays the line on the PC only when no routed
device takes it; `paplay` (PulseAudio or PipeWire) or `aplay` (ALSA) both play a WAV:

```ini
enabled = true
tts_cmd = /home/YOU/.local/bin/uv run -q --script /PATH/TO/core/daemon/tools/kokoro_tts.py
play_cmd = paplay
```

Check it with the same `narrator_setup` test, then restart the daemon.

### 3.3 Safety and limits

- The LLM endpoint must be plain `http` to `127.0.0.1`, `::1` or `localhost`, which is never looked
  up; any other host is refused at start and the narrator uses templates only.
- Traces carry counts, sources and timings, never a line or agent text.
- A TTS or play command is killed at its timeout (play: 120 s); scratch WAVs are removed.
- The narrator only reads registry updates: it cannot answer, focus or change a session.
- On a device the clip is cut to 24 s; the caption to 360 bytes. Neither reaches a trace or a log
  (`say_start.text` and `say.data` are redacted).

### 3.4 Devices (Phase 1)

`say.rs` keeps the links whose hello claims feature `say` (32) at proto ≥ 0.37, with their class and
`max_msg`. For each line it sends the clip, converted to 16 kHz mono and IMA ADPCM, to every routed
link at once and waits for each one's final `said` (10 s of silence while the clip arrives; after
`say_end`, at most `ms` + 30 s, so a long or held line is not cut), withdrawing the line once its
requests settle. The flow (4 chunks in flight, resend, `say_end`) is in PROTOCOL.md §6n. When no link
takes the line, the sink plays it on the PC (`fallback`); a device that skips it does not.

## 4. Checks

| Size | Test | Command |
|---|---|---|
| small | Configuration, loopback URLs, HTTP replies (length and chunked), grounding, templates | `cargo test -p agentlink-core narrator` |
| medium | Batching, the fallback (ungrounded, slow, failed LLM), drop on settle, no overlap, stale while playing, the PC fallback, a local HTTP server; fake LLM, TTS and sink on tokio's paused clock | `cargo test -p agentlink-core narrator` |
| medium | The `say` flow on fake links: pacing, a lost chunk, an early `said`, replace, cancel on settle, silence, routing; WAV to ADPCM | `cargo test -p agentlink-core say::` |
| medium | A device claiming `say` at 0.37 takes a line end to end; below 0.37 or without the flag it does not | `cargo test -p agentlink-core from_0_37` |
| large | The real Ollama and Kokoro | `cargo test -p agentlink-core narrator_setup -- --ignored --nocapture` |

## 5. Later

- Answer a spoken line by voice on the watch.
- Keep Kokoro loaded between lines (a small local server) if 1-3 s per line is too slow.
- Per-kind routing (`needs` to the watch, `done` to the speaker) if one `speak_to` is not enough.
