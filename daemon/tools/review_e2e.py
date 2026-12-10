# /// script
# requires-python = ">=3.11"
# dependencies = ["cbor2>=5.6,<5.10", "websockets>=13"]
# ///
"""Review bodies and notes end to end (docs/design/REVIEW.md, proto 0.30).

Claude Code hook lines piped into the real `agentlink-hook` -> agentlinkd -> fake devices on
WebSocket, one speaking proto 0.30 and one 0.29. Checks that an Edit, a Write and an ExitPlanMode
with a string plan reach the 0.30 device with rv / rl (and la / lr for a diff) and can be read with
`cmd review` in detail chunks marked rv; that the plan's card is titled "Review plan" and shows its
text; that a shell command's description arrives as its note and has no review; that the 0.29
device gets none of keys 17-21 and `unsupported` for the op; and that a request that is gone is
stale. Privacy `meta` cannot be set on a running daemon yet, so it is covered by the unit tests. It
starts its own daemon on another port with a scratch AGENTLINK_HOME and a scratch Claude Code
settings directory; the user's daemon and settings are not touched. Scratch directories are left in
/tmp (printed at the end).

    cd daemon && cargo build --workspace
    uv run --with cbor2 --with websockets python daemon/tools/review_e2e.py "$PWD"   # repo root

Takes about ten seconds. Needs a Unix.
"""

import asyncio
import glob
import json
import os
import signal
import subprocess
import sys
import tempfile
import threading
import time
from collections.abc import Callable
from pathlib import Path
from typing import Any

import cbor2
import websockets

REPO = sys.argv[1]
BIN = f"{REPO}/daemon/target/debug"
HOME = tempfile.mkdtemp(prefix="alr", dir="/tmp")  # short: a unix socket path is <= 108 bytes
CLAUDE = tempfile.mkdtemp(prefix="alrc", dir="/tmp")  # the "user's" Claude Code settings
PROJECT = tempfile.mkdtemp(prefix="alrp", dir="/tmp")  # the agent's working directory
PORT = 7905
env = dict(
    os.environ,
    AGENTLINK_HOME=HOME,
    AGENTLINK_USB="0",
    AGENTLINK_BLE="0",
    AGENTLINK_WS_ADDR=f"127.0.0.1:{PORT}",
    CLAUDE_CONFIG_DIR=CLAUDE,
    AGENTLINK_KEEP_AWAKE="off",
    AGENTLINK_PRESENCE="off",
    PATH=f"{BIN}:{os.environ['PATH']}",
)
for k in list(env):
    if k.startswith("KITTY") or k in (
        "TMUX",
        "TMUX_PANE",
        "AGENTLINK_REMOTE",
        "AGENTLINK_WAIT_MS",
        "AGENTLINK_ANSWER_WINDOW_S",
    ):
        del env[k]
hello_vec = bytes.fromhex(
    json.loads(Path(f"{REPO}/protocol/vectors/base/hello_sim.json").read_text())["cbor_hex"]
)
Path(f"{CLAUDE}/settings.json").write_text(
    json.dumps(
        {
            "hooks": {
                "PermissionRequest": [
                    {
                        "hooks": [
                            {
                                "type": "command",
                                "command": "agentlink-hook claude PermissionRequest",
                                "timeout": 330,
                            }
                        ]
                    }
                ]
            }
        }
    )
)

MT_SNAP, MT_UPD, MT_ATT, MT_CLEAR, MT_CMD, MT_RESULT, MT_DETAIL = 3, 4, 6, 7, 8, 9, 10
OP_FOCUS, OP_REVIEW = 0, 22
ERR_STALE, ERR_DENIED, ERR_UNSUPPORTED = 0, 1, 2
TITLE, TEXT, LEN = 3, 4, 11
RV, RL, NOTE, LA, LR = 17, 18, 19, 20, 21
D_RV = 6
RV_DIFF, RV_PLAN = 1, 2

OLD = "fn next_delay(&self) -> Duration {\n    Duration::from_secs(1)\n}\n"
NEW = (
    "fn next_delay(&self) -> Duration {\n"
    "    let step = self.tries.min(6);\n"
    "    Duration::from_millis(250 << step)\n"
    "}\n"
)
EDIT_BODY = (
    "src/net/retry.rs\n@\n fn next_delay(&self) -> Duration {\n-    Duration::from_secs(1)\n"
    "+    let step = self.tries.min(6);\n+    Duration::from_millis(250 << step)\n }\n"
)
CONTENT = "".join(f"line {i}\twith a tab  \r\n" for i in range(300))  # cut, counted whole
PLAN = "# Retry with backoff\n\n1. Add a **step** counter to the client\n2. Run the tests\n" * 20


def hook(event: str, payload: dict[str, Any], timeout: int = 10) -> None:
    """Run agentlink-hook claude <event> to its end."""
    subprocess.run(
        [f"{BIN}/agentlink-hook", "claude", event],
        env=env,
        cwd=PROJECT,
        timeout=timeout,
        input=json.dumps(dict(payload, session_id="e2e", cwd=PROJECT, hook_event_name=event)),
        capture_output=True,
        text=True,
        check=False,
    )


class Hook:
    """agentlink-hook claude PermissionRequest, running until the daemon releases it."""

    def __init__(self, payload: dict[str, Any]) -> None:
        """Start the hook with `payload` on its stdin."""
        self.p = subprocess.Popen(
            [f"{BIN}/agentlink-hook", "claude", "PermissionRequest"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=env,
            cwd=PROJECT,
        )
        assert self.p.stdin is not None
        self.p.stdin.write(
            json.dumps(
                dict(
                    payload,
                    session_id="e2e",
                    cwd=PROJECT,
                    hook_event_name="PermissionRequest",
                    permission_mode="default",
                )
            )
        )
        self.p.stdin.close()
        self.out: str | None = None
        self.done_at: float | None = None
        threading.Thread(target=self._wait, daemon=True).start()

    def _wait(self) -> None:
        assert self.p.stdout is not None
        self.out = self.p.stdout.read()
        self.p.wait()
        self.done_at = time.time()

    async def done(self, timeout: float) -> bool:
        """Wait up to `timeout` s for the hook to end; whether it did."""
        end = time.time() + timeout
        while self.done_at is None and time.time() < end:
            await asyncio.sleep(0.05)
        return self.done_at is not None


ok = True


def check(name: str, cond: object) -> None:
    """Print PASS or FAIL for one check."""
    global ok
    print(("PASS " if cond else "FAIL ") + name)
    ok &= bool(cond)


Msg = dict[int, Any]


class Dev:
    """A fake device on the WebSocket that speaks proto 0.`minor`."""

    def __init__(self, ws: Any, minor: int) -> None:
        """Wrap the connection `ws`."""
        self.ws, self.minor = ws, minor
        self.got: list[Msg] = []
        self.next_id = 10

    async def hello(self) -> None:
        """Send the simulator's hello at this device's minor."""
        h = cbor2.loads(hello_vec)
        h[3][0] = [0, self.minor]
        await self.ws.send(cbor2.dumps(h))

    async def rx(self, want: Callable[[Msg], bool], timeout: float) -> Msg | None:
        """The next message `want` accepts within `timeout` s, keeping every one received."""
        end = time.time() + timeout
        while time.time() < end:
            try:
                m: Msg = cbor2.loads(await asyncio.wait_for(self.ws.recv(), end - time.time()))
            except TimeoutError:
                break
            self.got.append(m)
            if want(m):
                return m
        return None

    async def cmd(self, op: int, sid: int, rid: int | None = None, arg: int | None = None) -> int:
        """Send a cmd; its message id."""
        self.next_id += 1
        b = {0: op, 1: sid}
        if rid is not None:
            b[2] = rid
        if arg is not None:
            b[3] = arg
        await self.ws.send(cbor2.dumps({0: MT_CMD, 1: self.next_id, 3: b}))
        return self.next_id

    async def review(self, sid: int, rid: int, off: int = 0) -> tuple[list[Msg], Msg]:
        """Return the detail chunks of `cmd review` from `off`, and the result."""
        i = await self.cmd(OP_REVIEW, sid, rid, off)
        chunks: list[Msg] = []
        while True:
            m = await self.rx(lambda m: m.get(0) in (MT_DETAIL, MT_RESULT), 5)
            if m is None:
                return chunks, {}
            if m[0] == MT_DETAIL:
                chunks.append(m[3])
            elif m.get(2) == i:
                return chunks, m[3]


def attention(m: Msg) -> bool:
    """Whether `m` is an attention."""
    return m.get(0) == MT_ATT


def clear_of(rid: int) -> Callable[[Msg], bool]:
    """Match the clear of request `rid`."""
    return lambda m: m.get(0) == MT_CLEAR and m[3].get(0) == rid


daemon_log = Path(f"{HOME}/daemon.log").open("w")  # noqa: SIM115 - open while the daemon runs
daemon = subprocess.Popen(
    [f"{BIN}/agentlinkd"], env=env, stdout=daemon_log, stderr=subprocess.STDOUT
)
time.sleep(1.0)


async def open_request(new: Dev, old: Dev, payload: dict[str, Any]) -> tuple[Hook, Msg, Msg]:
    """Holds a PermissionRequest; its attention as the 0.30 and the 0.29 device see it."""
    h = Hook(payload)
    a = await new.rx(attention, 5)
    a29 = await old.rx(attention, 3)
    return h, (a[3] if a else {}), (a29[3] if a29 else {})


async def hand_back(new: Dev, sid: int, h: Hook, rid: int) -> None:
    """Open on PC: the hook ends with no decision, the card clears."""
    await new.cmd(OP_FOCUS, sid, rid)
    await h.done(5)
    await new.rx(clear_of(rid), 3)


async def main() -> None:
    """Run every check against the daemon."""
    async with (
        websockets.connect(f"ws://127.0.0.1:{PORT}/") as w30,
        websockets.connect(f"ws://127.0.0.1:{PORT}/") as w29,
    ):
        new, old = Dev(w30, 30), Dev(w29, 29)
        for d in (new, old):
            await d.hello()
            await d.rx(lambda m: m.get(0) == MT_SNAP, 3)
        hook("SessionStart", {})
        s = await new.rx(lambda m: m.get(0) == MT_UPD, 3)
        sid = s[3][0] if s else 0
        check("the hook made a session", sid > 0)
        hook("UserPromptSubmit", {"prompt": "add a backoff"})

        # ── 1. an Edit: a diff with counts and a note ──
        edit = {
            "tool_name": "Edit",
            "tool_input": {
                "file_path": "src/net/retry.rs",
                "old_string": OLD,
                "new_string": NEW,
                "description": "Back off\texponentially",
            },
        }
        h, b, b29 = await open_request(new, old, edit)
        rid = int(b.get(0, 0))
        check(
            f"0.30: an edit with rv 1, rl {b.get(RL)}, la 2, lr 1",
            b.get(RV) == RV_DIFF
            and b.get(RL) == len(EDIT_BODY.encode())
            and (b.get(LA), b.get(LR)) == (2, 1),
        )
        check("the note is the description, flattened", b.get(NOTE) == "Back off exponentially")
        check(
            "the card is as before: Edit file and the path",
            (b.get(TITLE), b.get(TEXT)) == ("Edit file", "src/net/retry.rs"),
        )
        check(
            "0.29: the same card with none of keys 17-21",
            b29.get(0) == rid and not any(k in b29 for k in (RV, RL, NOTE, LA, LR)),
        )
        chunks, r = await new.review(sid, rid)
        check(
            "cmd review: one chunk marked rv 1, then ok",
            r.get(0) is True
            and len(chunks) == 1
            and chunks[0].get(D_RV) == RV_DIFF
            and chunks[0].get(0) == rid
            and chunks[0].get(1) == sid,
        )
        check("the body is the line diff", chunks and chunks[0][2] == EDIT_BODY)
        chunks, r = await old.review(sid, rid)
        check("0.29: cmd review is unsupported", not chunks and r.get(1) == ERR_UNSUPPORTED)
        await hand_back(new, sid, h, rid)
        chunks, r = await new.review(sid, rid)
        check("a request that is gone: stale", not chunks and r.get(1) == ERR_STALE)

        # ── 2. a Write of 300 lines: cut at 4096 bytes, counted whole ──
        write = {
            "tool_name": "Write",
            "tool_input": {"file_path": "notes/log.txt", "content": CONTENT},
        }
        h, b, _ = await open_request(new, old, write)
        rid = int(b.get(0, 0))
        check(
            f"a write: rv 1, la 300, lr 0, rl {b.get(RL)} <= 4096",
            b.get(RV) == RV_DIFF
            and (b.get(LA), b.get(LR)) == (300, 0)
            and 0 < b.get(RL, 0) <= 4096,
        )
        chunks, r = await new.review(sid, rid)
        body = "".join(c[2] for c in chunks)
        lines = body.split("\n")[:-1]
        shown = [ln for ln in lines if ln.startswith("+")]
        tail = lines[-1] if lines else ""
        check(
            f"{len(chunks)} chunks of <= 1024 bytes, in order, all rv 1, adding up to rl",
            r.get(0) is True
            and len(chunks) >= 4
            and all(len(c[2].encode()) <= 1024 and c.get(D_RV) == RV_DIFF for c in chunks)
            and [c[3] for c in chunks]
            == [sum(len(x[2].encode()) for x in chunks[:k]) for k in range(len(chunks))]
            and len(body.encode()) == b.get(RL),
        )
        check(
            f"tabs as two spaces, no CR or trailing space: {shown[0] if shown else ''!r}",
            shown and shown[0] == "+line 0  with a tab",
        )
        check(
            f"cut with a last {tail!r} for the lines dropped",
            tail.startswith("~ ") and len(shown) + int(tail[2:] or 0) == 300,
        )
        more, r = await new.review(sid, rid, chunks[1][3] if len(chunks) > 1 else 0)
        check(
            "resumed from an offset",
            r.get(0) is True
            and more
            and "".join(c[2] for c in more) == body.encode()[chunks[1][3] :].decode(),
        )
        await hand_back(new, sid, h, rid)

        # ── 3. a plan: its text, "Review plan" ──
        plan = {"tool_name": "ExitPlanMode", "tool_input": {"plan": PLAN}}
        h, b, b29 = await open_request(new, old, plan)
        rid = int(b.get(0, 0))
        check(
            f"a plan: rv 2, rl {b.get(RL)}, no line counts",
            b.get(RV) == RV_PLAN and b.get(RL, 0) > 0 and LA not in b and LR not in b,
        )
        check(
            f"titled Review plan, its text the plan's start: {b.get(TEXT, '')[:40]!r}",
            b.get(TITLE) == "Review plan"
            and b.get(TEXT, "").startswith("Retry with backoff")
            and b.get(LEN, 0) > 160,
        )
        check(
            "0.29: the plan's card too, without the review",
            b29.get(TITLE) == "Review plan" and RV not in b29,
        )
        chunks, r = await new.review(sid, rid)
        body = "".join(c[2] for c in chunks)
        check(
            "the plan's body, cleaned of markdown, every chunk rv 2",
            r.get(0) is True
            and all(c.get(D_RV) == RV_PLAN for c in chunks)
            and body.startswith("Retry with backoff\n")
            and "**" not in body
            and len(body.encode()) == b.get(RL),
        )
        await hand_back(new, sid, h, rid)

        # ── 4. a shell command: a note, no review ──
        bash = {
            "tool_name": "Bash",
            "tool_input": {"command": "cargo test --workspace", "description": "Run the tests"},
        }
        h, b, b29 = await open_request(new, old, bash)
        rid = int(b.get(0, 0))
        check(
            "a shell command: its note, no rv",
            b.get(NOTE) == "Run the tests" and RV not in b and RL not in b,
        )
        check("0.29: no note", NOTE not in b29 and b29.get(TEXT) == "cargo test --workspace")
        chunks, r = await new.review(sid, rid)
        check("cmd review on it: denied", not chunks and r.get(1) == ERR_DENIED)
        await hand_back(new, sid, h, rid)

    # ── 5. the trace records review chunks as it records a request's text ──
    time.sleep(0.3)
    trace = "".join(Path(f).read_text() for f in glob.glob(f"{HOME}/trace/*.jsonl"))
    check(
        f"the trace has the review chunks, marked rv ({len(trace)} bytes read)",
        '"rv":1' in trace and "Duration::from_millis" in trace,
    )


asyncio.run(main())
daemon.send_signal(signal.SIGTERM)
daemon.wait(5)
daemon_log.close()
print("scratch:", HOME, CLAUDE, PROJECT)
sys.exit(0 if ok else 1)
