# daemon/tools

End-to-end tests that run the real `agentlink-hook`, `agentlinkd` and `agentlink` against fake devices
on WebSocket, usually one at a feature's proto minor and one below it, plus the macOS launchd helper.
Each test starts its own daemon on another port with a scratch `AGENTLINK_HOME`; the user's daemon is
not touched.

## Run

```sh
cd daemon && cargo build --workspace && cd ..
uv run --with cbor2 --with websockets python daemon/tools/<name>_e2e.py "$PWD"   # from the repo root
```

The exact line is in the comment at the top of each script. The StopWatch's own end-to-end tests
(its `ota_e2e.py`, `power_e2e.py`, `trust_e2e.py`) are in its repository's `daemon/tools/`
([README](https://github.com/mrg327/m5-stopwatch-agentlink/blob/main/README.md)); they run its `agentlinkd`.

| Script | Feature (design doc) |
|---|---|
| `answer_window_e2e.py` | Answer window and full text ([ANSWER-WINDOW.md](../../docs/design/ANSWER-WINDOW.md)) |
| `device_ws_e2e.py` | The reference device and the conformance runner against a real daemon ([build-a-device.md](../../docs/guide/build-a-device.md)); `python3`, run by `scripts/check daemon` |
| `usb_device_e2e.py` | A desk-class device on a pty through core's USB transport, served with no module: welcome, logs, pings, `detail`, an approve with a hold ([SPLIT.md](../../docs/design/SPLIT.md) §3.13); `uv run`, run by `scripts/check daemon`. Its `PtyDevice`, `frame` and `start_daemon` are reusable |
| `ota_e2e.py` | Firmware updates for a desk device core serves: whole image, resume after a lost chunk, busy, rolled back, Ctrl-C, a patch against the image sent before and the fall back, `--device` ([PROTOCOL.md](../../docs/design/PROTOCOL.md) §6c); `--with detools==0.53.1`, run by `scripts/check daemon` |
| `cloud_sessions_e2e.py` | Claude Code cloud and Remote Control sessions ([integrations/claude-cloud](../integrations/claude-cloud/README.md)) |
| `gauges_e2e.py` | Status line to gauges ([GAUGES.md](../../docs/design/GAUGES.md)) |
| `jobs_e2e.py` | Terminal jobs in a real bash pty ([JOBS.md](../../docs/design/JOBS.md)) |
| `last_message_e2e.py` | Last message and questions ([LAST-MESSAGE.md](../../docs/design/LAST-MESSAGE.md)) |
| `notify_e2e.py` | Which finishes buzz, `agentlink notify` ([PROTOCOL.md](../../docs/design/PROTOCOL.md) §6j) |
| `presence_e2e.py` | Presence and keep-awake ([PRESENCE.md](../../docs/design/PRESENCE.md)) |
| `standing_rules_e2e.py` | Standing rules ([STANDING-RULES.md](../../docs/design/STANDING-RULES.md)) |
| `summary_e2e.py` | Done summary ([DONE-SUMMARY.md](../../docs/design/DONE-SUMMARY.md)) |
| `kokoro_tts.py` | Kokoro-82M voice for the narrator's `tts_cmd`: text on stdin, a WAV to the path given ([NARRATOR.md](../../docs/design/NARRATOR.md)); `uv run --script`, not an e2e test |
| `launchd.sh` | macOS: `cert`, `install`, `status`, `uninstall` the launchd agent |

A new feature adds `<feature>_e2e.py` here (S-NEW-04); follow [python.md](../../docs/conventions/python.md)
(PY-23).
