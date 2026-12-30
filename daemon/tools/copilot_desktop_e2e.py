# /// script
# requires-python = ">=3.11"
# dependencies = ["cbor2", "websockets"]
# ///
"""Copilot desktop end to end (STANDING-RULES.md §7, agentlink-core/src/copilot_desktop.rs).

Copilot hook lines piped into the real `agentlink-hook copilot <event>` -> agentlinkd -> a fake
device on WebSocket, for a Copilot CLI with no terminal (the GitHub Copilot desktop app runs
`copilot --server` with none). Checks that a permissionRequest the daemon has not seen prompt is let
through at once, that a permission_prompt notification right after it teaches the daemon to hold
that tool next time, that a held request answered on the watch prints Copilot's
{"behavior": "allow"|"deny"}, that an unanswered one is no decision and, when the tool then runs
with no prompt, is not held again, and that a session with a terminal or no watch is never held.
Copilot's ask_user (LAST-MESSAGE.md §3.4) waits on its preToolUse the same way: an answer picked on
the watch comes back as a deny whose reason carries it; a terminal session or no watch is not held.
It starts its own daemon on another port with a scratch AGENTLINK_HOME and COPILOT_HOME; the user's
daemon and settings are not touched. Scratch directories are left in /tmp (printed at the end).

  cd daemon && cargo build --workspace
  uv run --with cbor2 --with websockets python daemon/tools/copilot_desktop_e2e.py "$PWD/.."

The argument is the repo root. Takes about 25 s. Needs a Unix.
"""

import asyncio
import json
import os
import signal
import socket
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
HOME = tempfile.mkdtemp(prefix="alcd", dir="/tmp")  # short: a unix socket path is <= 104 bytes
USER = tempfile.mkdtemp(prefix="alcc", dir="/tmp")  # the "user's" home, for the installed hooks
PROJECT = tempfile.mkdtemp(prefix="alcp", dir="/tmp")
PORT = 7898
Path(f"{HOME}/replies.txt").write_text("keep going\n")  # the watch's quick replies
env = dict(
    os.environ,
    AGENTLINK_HOME=HOME,
    AGENTLINK_USB="0",
    AGENTLINK_BLE="0",
    AGENTLINK_WS_ADDR=f"127.0.0.1:{PORT}",
    AGENTLINK_ANSWER_WINDOW_S="6",
    COPILOT_HOME=f"{USER}/.copilot",
    PATH=f"{BIN}:{os.environ['PATH']}",
)
for k in list(env):
    if k.startswith("KITTY") or k in ("TMUX", "TMUX_PANE", "AGENTLINK_REMOTE", "AGENTLINK_WAIT_MS"):
        del env[k]
hello_vec = bytes.fromhex(
    json.loads(Path(f"{REPO}/protocol/vectors/base/hello_sim.json").read_text())["cbor_hex"]
)
# the hooks `agentlink hooks install copilot` writes (timeoutSec 330 on permissionRequest)
subprocess.run(
    [f"{BIN}/agentlink", "hooks", "install", "copilot"],
    env=dict(env, HOME=USER),
    capture_output=True,
    check=True,
)

MT_SNAPSHOT, MT_SESSION, MT_ATT, MT_CLEAR, MT_CMD = 3, 4, 6, 7, 8
OP_APPROVE, OP_DENY, OP_REPLY, OP_TYPE = 3, 4, 5, 11
ACT_APPROVE, ACT_DENY = 0, 1
CLEAR_EXPIRED = 2
SESSION = "desk-1"

ok = True


def check(name: str, cond: object) -> None:
    """Print one PASS/FAIL line; any FAIL makes the run fail."""
    global ok
    print(("PASS " if cond else "FAIL ") + name)
    ok &= bool(cond)


def payload(event: str, **extra: Any) -> str:
    """A Copilot hook payload for `event`, as the CLI writes it on stdin."""
    p: dict[str, Any] = {"sessionId": SESSION, "timestamp": int(time.time() * 1000), "cwd": PROJECT}
    if event == "permissionRequest":
        p["hookName"] = "permissionRequest"
        p["permissionSuggestions"] = []
    p.update(extra)
    return json.dumps(p)


def perm(cmd: str) -> str:
    """A permissionRequest for a bash command."""
    return payload("permissionRequest", toolName="bash", toolInput={"command": cmd})


def ran(cmd: str, result: str = "success") -> str:
    """The postToolUse after a bash command ran (or was denied)."""
    return payload(
        "postToolUse",
        toolName="bash",
        toolArgs={"command": cmd},
        toolResult={"resultType": result},
    )


class Hook:
    """agentlink-hook copilot <event>, run as the desktop app runs it: with no terminal above it.

    It is started orphaned (its parent shell exits first), so its parent is init and the hook finds
    no tty. With terminal=True a raw line naming a tty goes to the socket instead, as the hook sends
    one under a terminal.
    """

    def __init__(self, event: str, stdin: str, terminal: bool = False) -> None:
        self.t0 = time.time()
        self.took = 0.0
        d = Path(tempfile.mkdtemp(dir=HOME))
        self.out_path, self.done_path = d / "out", d / "done"
        (d / "in").write_text(stdin)
        if terminal:
            line = {
                "agent": "copilot",
                "event": event,
                "ts": int(time.time()),
                "cwd": PROJECT,
                "tty": "/dev/ttys099",
                "payload": json.loads(stdin),
                "await": {"wait_ms": 15000, "window": True, "pinned": False},
            }
            threading.Thread(target=self._raw, args=(line,), daemon=True).start()
            return
        hook = f"{BIN}/agentlink-hook copilot {event} < {d}/in > {self.out_path}"
        script = f"( sleep 0.2; {hook}; touch {self.done_path} ) >/dev/null 2>&1 &"
        subprocess.run(
            ["/bin/sh", "-c", script],
            env=env,
            cwd=PROJECT,
            stdin=subprocess.DEVNULL,
            start_new_session=True,
            check=True,
        )

    def _raw(self, line: dict[str, Any]) -> None:
        got = b""
        with socket.socket(socket.AF_UNIX) as s:
            s.connect(f"{HOME}/hook.sock")
            s.sendall((json.dumps(line) + "\n").encode())
            s.shutdown(socket.SHUT_WR)
            s.settimeout(20)
            try:
                while c := s.recv(4096):
                    got += c
            except OSError:
                pass
        self.out_path.write_bytes(got)
        self.done_path.touch()

    async def done(self, timeout: float) -> bool:
        """Wait for the hook to exit; True if it did within `timeout` s."""
        end = time.time() + timeout
        while not self.done_path.exists() and time.time() < end:
            await asyncio.sleep(0.05)
        self.took = time.time() - self.t0
        return self.done_path.exists()

    @property
    def out(self) -> str | None:
        """What the hook printed for Copilot."""
        return self.out_path.read_text() if self.out_path.exists() else None


class Dev:
    """A fake watch on the daemon's WebSocket, speaking proto 0.11."""

    def __init__(self, ws: Any) -> None:
        self.ws, self.next_id = ws, 10

    async def hello(self) -> None:
        """Send hello as a proto 0.11 device, so attention carries the answer window."""
        h = cbor2.loads(hello_vec)
        h[3][0] = [0, 11]
        await self.ws.send(cbor2.dumps(h))

    async def rx(self, want: Callable[[Any], bool], timeout: float) -> Any:
        """The first message `want` accepts within `timeout` s, else None."""
        end = time.time() + timeout
        while time.time() < end:
            try:
                m = cbor2.loads(await asyncio.wait_for(self.ws.recv(), end - time.time()))
            except TimeoutError:
                break
            if want(m):
                return m
        return None

    async def cmd(self, op: int, sid: int, rid: int, arg: int | None = None) -> None:
        """Answer request `rid` of session `sid` with `op` (and `arg`: a Reply's option index)."""
        self.next_id += 1
        b = {0: op, 1: sid, 2: rid}
        if arg is not None:
            b[3] = arg
        if op in (OP_APPROVE, OP_REPLY):
            b[4] = 1250
        await self.ws.send(cbor2.dumps({0: MT_CMD, 1: self.next_id, 3: b}))


def dying_hook() -> dict[str, Any]:
    """A postToolUse hook that reads the daemon's reply and dies without confirming it."""
    line = {
        "agent": "copilot",
        "event": "postToolUse",
        "cwd": PROJECT,
        "tty": None,
        "inbox": True,
        "ack": True,
        "payload": json.loads(ran("ls")),
    }
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(5)
        s.connect(f"{HOME}/hook.sock")
        s.sendall((json.dumps(line) + "\n").encode())
        reply: dict[str, Any] = json.loads(s.makefile().readline())
    return reply


def shell_card(m: Any) -> bool:
    """An attention for a shell command."""
    return bool(m.get(0) == MT_ATT and m[3].get(3) == "Run shell command")


def ask_card(m: Any) -> bool:
    """An attention for the ask_user question below."""
    return bool(m.get(0) == MT_ATT and m[3].get(3) == "Color")


def ask_user() -> str:
    """Copilot's preToolUse for an ask_user question with three choices."""
    schema = {"properties": {"color": {"type": "string", "title": "Color", "enum": COLORS}}}
    return payload(
        "preToolUse",
        toolName="ask_user",
        toolArgs={"message": "Which color?", "requestedSchema": schema},
    )


COLORS = ["Red", "Green", "Blue"]


def clear_of(rid: int) -> Callable[[Any], bool]:
    """A clear of request `rid`."""
    return lambda m: m.get(0) == MT_CLEAR and m[3].get(0) == rid


def lessons() -> str:
    """The daemon's copilot_lesson trace lines, as text."""
    out: list[str] = []
    for f in sorted(Path(f"{HOME}/trace").glob("*.jsonl")):
        out += [line for line in f.read_text().splitlines() if '"copilot_lesson"' in line]
    return "\n".join(out)


async def step(event: str, stdin: str) -> Hook:
    """Run a hook that does not block (preToolUse, notification, postToolUse...) to its end."""
    h = Hook(event, stdin)
    await h.done(5)
    return h


async def held(dev: Dev, cmd: str) -> tuple[Hook, Any]:
    """Start a permissionRequest for `cmd` and wait for its card; (hook, card or None)."""
    h = Hook("permissionRequest", perm(cmd))
    return h, await dev.rx(shell_card, 5)


async def with_watch() -> None:
    """Every case with a watch linked."""
    async with websockets.connect(f"ws://127.0.0.1:{PORT}/") as ws:
        dev = Dev(ws)
        await dev.hello()
        await dev.rx(lambda m: m.get(0) == MT_SNAPSHOT, 3)
        await step("sessionStart", payload("sessionStart", source="new"))
        s = await dev.rx(lambda m: m.get(0) == MT_SESSION, 3)
        sid = s[3][0] if s else 0
        check("the hook made a session", sid > 0)

        # 1. an allowed call: let through at once, nothing on the watch, nothing learned
        await step(
            "preToolUse", payload("preToolUse", toolName="bash", toolArgs={"command": "pwd"})
        )
        h = Hook("permissionRequest", perm("pwd"))
        await h.done(5)
        check(f"an unlearned request is let through at once ({h.took:.1f} s)", h.took < 3)
        check("with no output: Copilot's own rules decide", h.out == "")
        await step("postToolUse", ran("pwd"))
        check("no card for it", await dev.rx(shell_card, 1) is None)

        # 2. a call that prompts in the app: let through, then the prompt's notification teaches
        h = Hook("permissionRequest", perm("ls -la /tmp"))
        await h.done(5)
        check("the first ls is let through (the app prompts)", h.out == "" and h.took < 3)
        note = payload(
            "notification",
            notification_type="permission_prompt",
            title="Permission needed",
            message="Path permission needed: /tmp",
        )
        await step("notification", note)
        await step("postToolUse", ran("ls -la /tmp"))
        await asyncio.sleep(0.3)
        check("the daemon learned bash:ls", 'Learned(\\"bash:ls\\")' in lessons())

        # 3. the next ls is held on the watch; Approve prints {"behavior": "allow"}
        h, a = await held(dev, "ls /private/var/log")
        text = a[3].get(4) if a else None
        check(f"held: a card for the command ({text!r})", text == "ls /private/var/log")
        acts = a[3].get(6, []) if a else []
        check(
            f"the card offers Approve and Deny ({acts})", ACT_APPROVE in acts and ACT_DENY in acts
        )
        await dev.cmd(OP_APPROVE, sid, a[3][0] if a else 0)
        await h.done(5)
        check(
            f"the hook prints allow ({h.out!r})",
            h.out and json.loads(h.out) == {"behavior": "allow"},
        )
        await step("postToolUse", ran("ls /private/var/log"))

        # 4. Deny prints a deny with its message
        h, a = await held(dev, "ls /etc")
        await dev.cmd(OP_DENY, sid, a[3][0] if a else 0)
        await h.done(5)
        out = json.loads(h.out) if h.out else {}
        check(f"the hook prints deny ({out})", out.get("behavior") == "deny" and out.get("message"))
        await step("postToolUse", ran("ls /etc", "denied"))

        # 5. a terminal session is never held: its prompt is typed into the terminal instead
        h = Hook("permissionRequest", perm("ls /var"), terminal=True)
        await h.done(5)
        check(
            f"a terminal session: no decision at once ({h.out!r})", h.out == '{"decision":"none"}\n'
        )

        # 6. silence: no decision when the window ends; the tool then runs unprompted -> unlearned
        h, a = await held(dev, "ls /usr")
        win = a[3].get(10) if a else None
        check(f"held for the 6 s window ({win} ms)", win == 6000)
        c = await dev.rx(clear_of(a[3][0] if a else 0), 10)
        check("cleared as expired", c is not None and c[3].get(1) == CLEAR_EXPIRED)
        await h.done(5)
        check(f"no output: the app decides ({h.out!r})", h.out == "")
        await step("postToolUse", ran("ls /usr"))
        await asyncio.sleep(0.3)
        check("no prompt came: bash:ls is unlearned", "Unlearned" in lessons())
        h = Hook("permissionRequest", perm("ls /opt"))
        await h.done(5)
        check(f"so the next ls is let through at once ({h.took:.1f} s)", h.out == "" and h.took < 3)

        # 7. ask_user: held on the watch; the picked answer rides the preToolUse deny reason
        h = Hook("preToolUse", ask_user())
        a = await dev.rx(ask_card, 5)
        opts = a[3].get(5) if a else None
        check(f"ask_user held: a card with its choices ({opts})", opts == COLORS)
        await dev.cmd(OP_REPLY, sid, a[3][0] if a else 0, 2)
        await h.done(5)
        out = json.loads(h.out) if h.out else {}
        reason = out.get("permissionDecisionReason", "")
        check(
            f"the hook prints a deny carrying the answer ({reason[:60]!r}...)",
            out.get("permissionDecision") == "deny" and '"Which color?":"Blue"' in reason,
        )

        # 8. unanswered: no output, the app asks
        h = Hook("preToolUse", ask_user())
        a = await dev.rx(ask_card, 5)
        check("a second ask_user is held too", a is not None)
        await h.done(12)
        check(f"unanswered: no output, the app asks ({h.out!r})", h.out == "")

        # 9. a reply whose hook dies before it confirms goes to the next hook, once
        await step("postToolUse", ran("ls"))
        await dev.cmd(OP_TYPE, sid, 0, 0)
        await asyncio.sleep(0.5)
        first = await asyncio.to_thread(dying_hook)
        check(f"a hook is handed the reply ({first})", first.get("reply") and first.get("ack"))
        h = await step("postToolUse", ran("ls"))
        check(
            f"it died: the next hook prints it ({h.out!r})",
            first.get("reply", "?") in (h.out or ""),
        )
        h = await step("postToolUse", ran("ls"))
        check(f"confirmed: it is not printed again ({h.out!r})", h.out == "")

        # 10. a terminal session: released at once (the answer is typed into the terminal)
        h = Hook("preToolUse", ask_user(), terminal=True)
        await h.done(5)
        check(
            f"ask_user with a terminal: no decision at once ({h.out!r})",
            h.out == '{"decision":"none"}\n' and h.took < 3,
        )


async def main() -> None:
    """Install check, the watch cases, then one with no watch linked."""
    hooks = json.loads(Path(f"{USER}/.copilot/hooks/agentlink.json").read_text())
    timeout = hooks["hooks"]["permissionRequest"][0]["timeoutSec"]
    check(f"hooks install copilot adds permissionRequest (timeoutSec {timeout})", timeout == 330)
    timeout = hooks["hooks"]["preToolUse"][0]["timeoutSec"]
    check(f"preToolUse waits as long, for ask_user (timeoutSec {timeout})", timeout == 330)
    await with_watch()
    await asyncio.sleep(0.5)
    h = Hook("permissionRequest", perm("rm -rf build"))
    await h.done(5)
    check("no watch: let through at once", h.out == "" and h.took < 3)
    h = Hook("preToolUse", ask_user())
    await h.done(5)
    check("no watch: ask_user let through at once", h.out == "" and h.took < 3)


with Path(f"{HOME}/daemon.log").open("w") as log:
    daemon = subprocess.Popen([f"{BIN}/agentlinkd"], env=env, stdout=log, stderr=subprocess.STDOUT)
    time.sleep(1.0)
    try:
        asyncio.run(main())
    finally:
        daemon.send_signal(signal.SIGTERM)
        daemon.wait(5)
print("scratch:", HOME, USER, PROJECT)
sys.exit(0 if ok else 1)
