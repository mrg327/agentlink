# /// script
# requires-python = ">=3.11"
# dependencies = ["cbor2", "websockets"]
# ///
"""Cloud and Remote Control sessions end to end (agentlink-core/src/cloud_sessions.rs).

The lists the Claude Code mod passes on, piped into the real `agentlink-hook claude CloudSessions`
-> agentlinkd -> a fake device on WebSocket. Checks that a running cloud session shows as working
with its title, that it finishes when it turns idle, that an offline Remote Control session does
not, that a command on one is refused as unsupported, and that no title reaches the trace.
It starts its own daemon on another port with a scratch AGENTLINK_HOME; the user's daemon is not
touched. The scratch directory is left in /tmp (printed at the end).

  cd daemon && cargo build --workspace
  uv run --with cbor2 --with websockets python daemon/tools/cloud_sessions_e2e.py "$PWD/.."

The argument is the repo root. Takes about 5 s. Needs a Unix.
"""

import asyncio
import json
import os
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any

import cbor2
import websockets

REPO = sys.argv[1]
BIN = f"{REPO}/daemon/target/debug"
HOME = tempfile.mkdtemp(prefix="alcs", dir="/tmp")  # short: a unix socket path is <= 104 bytes
PORT = 7897
env = dict(
    os.environ,
    AGENTLINK_HOME=HOME,
    AGENTLINK_USB="0",
    AGENTLINK_BLE="0",
    AGENTLINK_WS_ADDR=f"127.0.0.1:{PORT}",
)
hello_vec = bytes.fromhex(
    json.loads(Path(f"{REPO}/protocol/vectors/base/hello_sim.json").read_text())["cbor_hex"]
)
MT_SNAPSHOT, MT_SESSION, MT_CMD, MT_RESULT = 3, 4, 8, 9
OP_FOCUS = 0
K_SID, K_AGENT, K_STATE, K_REPO = 0, 1, 2, 4
AG_CLAUDE, AG_CLOUD = 1, 2
ST_WORK, ST_DONE, ST_IDLE = 1, 4, 5
TITLE = "Secret plan"

ok = True


def check(name: str, cond: object) -> None:
    """Print one PASS/FAIL line; any FAIL makes the run fail."""
    global ok
    print(("PASS " if cond else "FAIL ") + name)
    ok &= bool(cond)


def report(*rows: tuple[str, str, str]) -> None:
    """Pass on a list of (title, kind, status), as the mod does."""
    body = [{"name": n, "ref": f"ref-{n}", "kind": k, "status": s} for n, k, s in rows]
    subprocess.run(
        [f"{BIN}/agentlink-hook", "claude", "CloudSessions"],
        input=json.dumps({"rows": body}).encode(),
        env=env,
        check=True,
    )


async def sessions(ws: Any, known: dict[int, dict[int, Any]], wait: float = 0.8) -> list[Any]:
    """Every message of the next `wait` s, with the session objects and deltas merged in `known`."""
    end, got = time.time() + wait, []
    while (left := end - time.time()) > 0:
        try:
            m = cbor2.loads(await asyncio.wait_for(ws.recv(), left))
        except TimeoutError:
            break
        got.append(m)
        if m[0] == MT_SESSION:
            known.setdefault(m[3][K_SID], {}).update(m[3])
    return got


async def main() -> None:
    """Run the cases in order on one link."""
    async with websockets.connect(f"ws://127.0.0.1:{PORT}") as ws:
        await ws.send(hello_vec)
        known: dict[int, dict[int, Any]] = {}
        await sessions(ws, known)
        report((TITLE, "cloud", "running"), ("desk", "remote", "running"))
        await sessions(ws, known)
        by = {s.get(K_REPO): s for s in known.values()}
        cloud, desk = by.get(TITLE, {}), by.get("desk", {})
        check("a cloud session shows with its title", cloud)
        check("with the cloud mark", cloud.get(K_AGENT) == AG_CLOUD)
        check("working", cloud.get(K_STATE) == ST_WORK)
        check("a Remote Control session shows as Claude Code", desk.get(K_AGENT) == AG_CLAUDE)
        report((TITLE, "cloud", "idle"), ("desk", "remote", "offline"))
        await sessions(ws, known)
        check("turning idle is a finish", cloud.get(K_STATE) == ST_DONE)
        check("going offline is not", desk.get(K_STATE) == ST_IDLE)
        if cloud:
            cmd = {0: MT_CMD, 1: 11, 3: {0: OP_FOCUS, 1: cloud[K_SID]}}
            await ws.send(cbor2.dumps(cmd))
            res = [m for m in await sessions(ws, known) if m[0] == MT_RESULT]
            check(f"open on PC is refused {res}", res and res[0][3].get(0) is not True)
    traces = [p for p in Path(HOME).rglob("*") if p.is_file() and p.suffix in (".jsonl", ".ndjson")]
    hooks = [ln for p in traces for ln in p.read_text().splitlines() if "CloudSessions" in ln]
    check("the reports are traced", hooks)
    check("without a title", not any(TITLE in ln for ln in hooks))


with Path(f"{HOME}/daemon.log").open("w") as log:
    daemon = subprocess.Popen([f"{BIN}/agentlinkd"], env=env, stdout=log, stderr=subprocess.STDOUT)
    time.sleep(1.0)
    try:
        asyncio.run(main())
    finally:
        daemon.send_signal(signal.SIGTERM)
        daemon.wait(5)
print("scratch:", HOME)
sys.exit(0 if ok else 1)
