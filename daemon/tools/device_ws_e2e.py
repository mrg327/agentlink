#!/usr/bin/env python3
"""The reference device end to end: agentlinkd, a Claude Code permission and examples/device-ws.

Builds and starts a real agentlinkd on a free WebSocket port with a scratch AGENTLINK_HOME (USB and
BLE off), connects the reference device with `--auto approve --count 1`, raises a permission
request through the real `agentlink-hook`, and checks that the device saw the session and the
request and that its approval reached the hook. Then it runs the conformance runner
(protocol/conformance/) against the reference device. The user's daemon and Claude Code settings
are not touched; the daemon is stopped by its PID. Scratch directories are left in /tmp (printed).

    python3 daemon/tools/device_ws_e2e.py        # from anywhere; needs cargo and uv, a Unix

Takes about ten seconds once built. Standard library only: the device and the runner bring their
own dependencies through `uv run`.
"""

from __future__ import annotations

import json
import os
import socket
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
BIN = REPO / "daemon" / "target" / "debug"
DEVICE = REPO / "examples" / "device-ws" / "device.py"
RUNNER = REPO / "protocol" / "conformance" / "conformance.py"


class Proc:
    """A child process whose stdout is collected line by line on a thread."""

    def __init__(self, cmd: list[str], env: dict[str, str], cwd: Path | str = REPO) -> None:
        self.p = subprocess.Popen(
            cmd,
            env=env,
            cwd=cwd,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        )
        self.lines: list[str] = []
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self) -> None:
        assert self.p.stdout is not None
        for line in self.p.stdout:
            self.lines.append(line.rstrip("\n"))

    def saw(self, text: str, timeout: float) -> bool:
        """Whether a line containing `text` appears within `timeout` s."""
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            if any(text in line for line in self.lines):
                return True
            time.sleep(0.05)
        return False

    def wait(self, timeout: float) -> int | None:
        """The exit status, or None if it is still running after `timeout` s."""
        try:
            return self.p.wait(timeout)
        except subprocess.TimeoutExpired:
            return None

    def stop(self) -> None:
        """Terminate it by its own PID if it still runs."""
        if self.p.poll() is None:
            self.p.terminate()
            try:
                self.p.wait(5)
            except subprocess.TimeoutExpired:
                self.p.kill()


def free_port() -> int:
    """A loopback TCP port nobody listens on right now."""
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def listening(port: int, timeout: float) -> bool:
    """Wait until something accepts connections on `port`."""
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        with socket.socket() as s:
            if s.connect_ex(("127.0.0.1", port)) == 0:
                return True
        time.sleep(0.1)
    return False


def main() -> int:
    """Run both parts; 0 when every expectation held, 1 otherwise."""
    ok = True

    def check(name: str, cond: bool) -> None:
        nonlocal ok
        print(("PASS " if cond else "FAIL ") + name, flush=True)
        ok &= cond

    build = subprocess.run(
        ["cargo", "build", "-q", "-p", "agentlinkd", "-p", "agentlink-hook"],
        cwd=REPO / "daemon",
        capture_output=True,
        text=True,
        check=False,
    )
    if build.returncode != 0:
        print(build.stderr[-4000:])
        sys.exit("device_ws_e2e: cargo build failed")
    home = tempfile.mkdtemp(prefix="ald", dir="/tmp")  # short: a socket path is at most 108 bytes
    claude = tempfile.mkdtemp(prefix="aldc", dir="/tmp")  # no user Claude Code settings
    project = tempfile.mkdtemp(prefix="aldp", dir="/tmp")
    port = free_port()
    env = {
        k: v
        for k, v in os.environ.items()
        if not k.startswith("KITTY") and k not in ("TMUX", "TMUX_PANE", "AGENTLINK_REMOTE")
    }
    env.update(
        AGENTLINK_HOME=home,
        AGENTLINK_USB="0",
        AGENTLINK_BLE="0",
        AGENTLINK_KEEP_AWAKE="off",
        AGENTLINK_WS_ADDR=f"127.0.0.1:{port}",
        CLAUDE_CONFIG_DIR=claude,
        PATH=f"{BIN}{os.pathsep}{env['PATH']}",
    )

    def hook(event: str, payload: dict[str, object]) -> subprocess.Popen[str]:
        payload.update(session_id="e2e-device", cwd=project, hook_event_name=event)
        p = subprocess.Popen(
            [str(BIN / "agentlink-hook"), "claude", event],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
            env=env,
            cwd=project,
        )
        assert p.stdin is not None
        p.stdin.write(json.dumps(payload))
        p.stdin.close()
        return p

    daemon = Proc([str(BIN / "agentlinkd")], env)
    procs = [daemon]
    try:
        check(f"agentlinkd listens on ws port {port}", listening(port, 15))
        # ── 1. the reference device against the real daemon ──
        uv = ["uv", "run", "-q", str(DEVICE), "--url", f"ws://127.0.0.1:{port}/"]
        dev = Proc([*uv, "--auto", "approve", "--count", "1"], env)
        procs.append(dev)
        check("the device is welcomed and gets a snapshot", dev.saw("snapshot:", 60))
        hook("SessionStart", {}).wait(10)
        check("the device shows the new session", dev.saw("claude start", 10))
        cmd = {"command": "npm test"}
        asked = hook(
            "PermissionRequest",
            {"tool_name": "Bash", "tool_input": cmd, "permission_mode": "default"},
        )
        check("the device shows the request", dev.saw("! request", 10))
        out, _ = asked.communicate(timeout=20)
        decision = json.loads(out or "{}").get("hookSpecificOutput", {}).get("decision", {})
        check("the hook receives the device's allow", decision.get("behavior") == "allow")
        check("the daemon accepted the answer", dev.saw("answer accepted", 10))
        check("the device exits 0 after --count 1", dev.wait(10) == 0)

        # ── 2. the conformance runner against the reference device ──
        cport = free_port()
        runner = Proc(["uv", "run", "-q", str(RUNNER), "--listen", f"127.0.0.1:{cport}"], env)
        procs.append(runner)
        check("the conformance runner listens", listening(cport, 60))
        url = f"ws://127.0.0.1:{cport}/"
        dev2 = Proc(["uv", "run", "-q", str(DEVICE), "--url", url, "--auto", "approve"], env)
        procs.append(dev2)
        status = runner.wait(90)
        for line in runner.lines:
            if line.startswith(("PASS", "FAIL", "conformance:")):
                print("    " + line)
        check("the reference device passes the conformance runner", status == 0)
        check("the device exits 0 when the runner closes the link", dev2.wait(10) == 0)
    finally:
        for p in reversed(procs):
            p.stop()
    if not ok:
        print("daemon log:", *daemon.lines[-20:], sep="\n    ")
    print("scratch:", home, claude, project)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
