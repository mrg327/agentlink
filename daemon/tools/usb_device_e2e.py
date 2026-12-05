#!/usr/bin/env python3
# /// script
# requires-python = ">=3.11"
# dependencies = ["cbor2>=5.6,<5.10"]
# ///
"""A USB device end to end: core's agentlinkd serves a fake serial device on a pseudo-terminal.

The device is what an Xteink reader (CrossPoint firmware) is on its USB Serial/JTAG port: COBS +
CRC-16 frames delimited by 0x00 (protocol/transport/usb.md) with log text between them, a hello
with `dev.class` desk (1), proto [0, 26] and feats [focus, ack, approve, reply]. No module claims a
desk, so core serves it on its generic path (docs/design/SPLIT.md §3.13).

Builds and starts core's agentlinkd with a scratch AGENTLINK_HOME, a free WebSocket port and
`AGENTLINK_USB_PORT` set to the pty, then checks: welcome and snapshot after the hello, a `#` log
line in the daemon's log, pings answered, a Claude Code permission (through the real
`agentlink-hook`) shown as an attention, its full text through `cmd detail`, an approve with too
short a hold refused, and an approve with `hold_ms` 1000 reaching the hook as allow. The user's
daemon is left alone; ours is stopped by its PID.

    uv run daemon/tools/usb_device_e2e.py        # from anywhere; needs cargo and a Unix
    uv run daemon/tools/usb_device_e2e.py --daemon PATH   # another agentlinkd (a device's build)

Reusable parts, for a device of your own on a pty (`from usb_device_e2e import ...` with this
directory on `sys.path`): `frame` / `Unframer` (the wire), `PtyDevice` (a fake device on a
pseudo-terminal: `send`, `recv`, `log`), `start_daemon` (agentlinkd on a pty).
"""

from __future__ import annotations

import argparse
import json
import os
import select
import socket
import subprocess
import sys
import tempfile
import threading
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import cbor2

REPO = Path(__file__).resolve().parents[2]
BIN = REPO / "daemon" / "target" / "debug"

# ---- the wire (protocol/transport/usb.md) -------------------------------------------------------
MAX_PAYLOAD = 4096
T, ID, RE, BODY = 0, 1, 2, 3  # envelope keys
HELLO, WELCOME, SNAPSHOT, SESSION, GONE, ATTENTION, CLEAR, CMD, RESULT, DETAIL = range(1, 11)
PING, PONG = 13, 14
OP_APPROVE, OP_DETAIL = 3, 7
DESK = 1  # device_class_desk
FEATS = [0, 1, 2, 3]  # focus, ack, approve, reply


def crc16(data: bytes) -> int:
    """CRC-16/CCITT-FALSE: poly 0x1021, init 0xFFFF, no reflection (`123456789` -> 0x29B1)."""
    crc = 0xFFFF
    for b in data:
        crc ^= b << 8
        for _ in range(8):
            crc = ((crc << 1) ^ 0x1021) if crc & 0x8000 else (crc << 1)
            crc &= 0xFFFF
    return crc


def cobs_encode(data: bytes) -> bytes:
    """Consistent Overhead Byte Stuffing: the output has no 0x00."""
    out = bytearray([0])
    code_at, code = 0, 1
    for b in data:
        if b == 0:
            out[code_at] = code
            code_at, code = len(out), 1
            out.append(0)
        else:
            out.append(b)
            code += 1
            if code == 0xFF:
                out[code_at] = code
                code_at, code = len(out), 1
                out.append(0)
    out[code_at] = code
    return bytes(out)


def cobs_decode(data: bytes) -> bytes | None:
    """The decoded block, or None when `data` is not valid COBS."""
    out = bytearray()
    i = 0
    while i < len(data):
        code = data[i]
        end = i + code
        if code == 0 or end > len(data) or 0 in data[i + 1 : end]:
            return None
        out += data[i + 1 : end]
        i = end
        if code != 0xFF and i < len(data):
            out.append(0)
    return bytes(out)


def frame(payload: bytes) -> bytes:
    """`0x00 ‖ COBS(payload ‖ crc16_be(payload)) ‖ 0x00`."""
    if not 1 <= len(payload) <= MAX_PAYLOAD:
        raise ValueError(f"payload of {len(payload)} bytes")
    return b"\0" + cobs_encode(payload + crc16(payload).to_bytes(2, "big")) + b"\0"


@dataclass
class Unframer:
    """Splits a byte stream into frames (payloads) and text lines (logs), like the daemon does."""

    buf: bytearray = field(default_factory=bytearray)

    def feed(self, data: bytes) -> list[bytes | str]:
        """Payloads (bytes) and text lines (str) completed by `data`, in order."""
        out: list[bytes | str] = []
        for b in data:
            if b != 0:
                self.buf.append(b)
                continue
            chunk, self.buf = bytes(self.buf), bytearray()
            if not chunk:
                continue
            body = cobs_decode(chunk)
            if body is not None and len(body) >= 3:
                payload = body[:-2]
                if crc16(payload) == int.from_bytes(body[-2:], "big"):
                    out.append(payload)
                    continue
            out += [ln for ln in chunk.decode(errors="replace").splitlines() if ln]
        return out


# ---- a fake device on a pseudo-terminal ---------------------------------------------------------


class PtyDevice:
    """A serial device on a pty: the daemon opens `path` (`AGENTLINK_USB_PORT`), we hold the master.

    Attributes:
        path: The slave's path, for the daemon.
        next_id: The id of the next envelope this device sends.
        texts: Text lines the daemon wrote between frames (none expected).
    """

    def __init__(self) -> None:
        import pty  # Unix only, so imported where it is used
        import tty

        self.master, self.slave = pty.openpty()
        tty.setraw(self.slave)  # no echo, no CR/LF translation before the daemon sets raw itself
        os.set_blocking(self.master, False)
        self.path = os.ttyname(self.slave)
        self.next_id = 1
        self.texts: list[str] = []
        self._unframer = Unframer()
        self._inbox: list[dict[int, Any]] = []

    def close(self) -> None:
        """Close both ends: the daemon sees the port go away."""
        for fd in (self.master, self.slave):
            os.close(fd)

    def _write(self, data: bytes) -> None:
        view = memoryview(data)
        while view:
            select.select([], [self.master], [], 1.0)
            try:
                n = os.write(self.master, view)
            except BlockingIOError:
                continue
            view = view[n:]

    def send(self, mtype: int, body: dict[int, Any], re: int | None = None) -> int:
        """Send one envelope as a frame; returns its id."""
        env: dict[int, Any] = {T: mtype, ID: self.next_id, BODY: body}
        if re is not None:
            env[RE] = re
        self.next_id += 1
        self._write(frame(cbor2.dumps(env)))
        return int(env[ID])

    def log(self, line: str) -> None:
        """Write a console line between frames, as firmware logs do (`#` lines are forwarded)."""
        self._write(line.encode() + b"\r\n")

    def recv(self, timeout: float, answer_pings: bool = True) -> dict[int, Any] | None:
        """The next envelope from the daemon, or None after `timeout` s. Pings are answered."""
        end = time.monotonic() + timeout
        while True:
            while self._inbox:
                env = self._inbox.pop(0)
                if answer_pings and env.get(T) == PING:
                    self.send(PONG, {}, re=env.get(ID))
                    continue
                return env
            left = end - time.monotonic()
            if left <= 0:
                return None
            ready, _, _ = select.select([self.master], [], [], left)
            if not ready:
                continue
            try:
                data = os.read(self.master, 4096)
            except (BlockingIOError, OSError):
                time.sleep(0.05)  # EIO while the daemon has the port closed
                continue
            for item in self._unframer.feed(data):
                if isinstance(item, str):
                    self.texts.append(item)
                else:
                    env = cbor2.loads(item)
                    if isinstance(env, dict):
                        self._inbox.append(env)

    def recv_result(self, re: int, timeout: float) -> dict[int, Any] | None:
        """The `result` body answering our envelope `re`, skipping others, or None on timeout."""
        end = time.monotonic() + timeout
        while (left := end - time.monotonic()) > 0:
            env = self.recv(left)
            if env is not None and env.get(T) == RESULT and env.get(RE) == re:
                body = env.get(BODY)
                return body if isinstance(body, dict) else {}
        return None

    def recv_type(self, mtype: int, timeout: float) -> dict[int, Any] | None:
        """The next envelope of type `mtype`, skipping others, or None after `timeout` s."""
        end = time.monotonic() + timeout
        while (left := end - time.monotonic()) > 0:
            env = self.recv(left)
            if env is not None and env.get(T) == mtype:
                return env
        return None


def hello_body(uid: bytes, dev_class: int = DESK, feats: list[int] | None = None) -> dict[int, Any]:
    """A reader's hello: proto [0, 26], base protocol, the given class and feats."""
    caps = {
        1: [1],  # input: buttons
        2: 5,  # nbtn
        3: False,  # haptic
        4: False,  # speaker
        5: False,  # mic
        6: True,  # battery
        7: 4096,  # max_msg
        8: FEATS if feats is None else feats,
    }
    return {0: [0, 26], 1: {0: dev_class, 1: "xteink-x4", 2: "0.1.0", 3: uid}, 2: caps}


# ---- the daemon ---------------------------------------------------------------------------------


class Proc:
    """A child process whose output is collected line by line on a thread."""

    def __init__(self, cmd: list[str], env: dict[str, str]) -> None:
        self.p = subprocess.Popen(
            cmd,
            env=env,
            cwd=REPO,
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


def build() -> None:
    """Build agentlinkd, agentlink-hook and agentlink (debug), or exit."""
    r = subprocess.run(
        ["cargo", "build", "-q", "-p", "agentlinkd", "-p", "agentlink-hook", "-p", "agentlink"],
        cwd=REPO / "daemon",
        capture_output=True,
        text=True,
        check=False,
    )
    if r.returncode != 0:
        print(r.stderr[-4000:])
        sys.exit("usb_device_e2e: cargo build failed")


def daemon_env(home: str, port_path: str) -> dict[str, str]:
    """The environment for a scratch agentlinkd that serves the serial port `port_path` only."""
    env = {
        k: v
        for k, v in os.environ.items()
        if not k.startswith("KITTY") and k not in ("TMUX", "TMUX_PANE", "AGENTLINK_REMOTE")
    }
    env.update(
        AGENTLINK_HOME=home,
        AGENTLINK_USB_PORT=port_path,
        AGENTLINK_BLE="0",
        AGENTLINK_KEEP_AWAKE="off",
        AGENTLINK_WS_ADDR=f"127.0.0.1:{free_port()}",
        RUST_LOG="info",
        PATH=f"{BIN}{os.pathsep}{env['PATH']}",
    )
    return env


def start_daemon(port_path: str, binary: Path = BIN / "agentlinkd") -> tuple[Proc, dict[str, str]]:
    """Start `binary` with a scratch home on the serial port `port_path`; returns it and its env."""
    home = tempfile.mkdtemp(prefix="alu", dir="/tmp")  # short: a socket path is at most 108 bytes
    env = daemon_env(home, port_path)
    return Proc([str(binary)], env), env


# ---- the test -----------------------------------------------------------------------------------


def main(argv: list[str] | None = None) -> int:
    """Run the checks; 0 when every expectation held, 1 otherwise."""
    ap = argparse.ArgumentParser(description="A fake USB device on a pty against agentlinkd.")
    ap.add_argument(
        "--daemon",
        type=Path,
        default=BIN / "agentlinkd",
        help="the agentlinkd to test (default: core's debug build)",
    )
    args = ap.parse_args(argv)
    if os.name != "posix":
        print("usb_device_e2e: needs a Unix pseudo-terminal; skipped")
        return 0
    ok = True

    def check(name: str, cond: bool) -> None:
        nonlocal ok
        print(("PASS " if cond else "FAIL ") + name, flush=True)
        ok &= cond

    build()
    dev = PtyDevice()
    daemon, env = start_daemon(dev.path, args.daemon.resolve())
    claude = tempfile.mkdtemp(prefix="aluc", dir="/tmp")  # no user Claude Code settings
    project = tempfile.mkdtemp(prefix="alup", dir="/tmp")
    env["CLAUDE_CONFIG_DIR"] = claude

    def hook(event: str, payload: dict[str, object]) -> subprocess.Popen[str]:
        payload.update(session_id="e2e-usb", cwd=project, hook_event_name=event)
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

    try:
        check("agentlinkd opens the pty", daemon.saw(f"usb: opened {dev.path}", 20))
        dev.log("I (120) boot: reader up")
        dev.log('#{"cat":"e2e","msg":"hello from the reader"}')
        hid = dev.send(HELLO, hello_body(bytes.fromhex("a1b2c3d4e5f60708")))
        welcome = dev.recv(10)
        check(
            "a welcome answers the hello",
            welcome is not None and welcome.get(T) == WELCOME and welcome.get(RE) == hid,
        )
        snap = dev.recv(5)
        check("then a snapshot", snap is not None and snap.get(T) == SNAPSHOT)
        check("the # log line reaches the daemon's log", daemon.saw("hello from the reader", 5))
        check("core serves it, no module", daemon.saw("(usb, served by core)", 5))

        hook("SessionStart", {}).wait(10)
        check("the new session arrives", dev.recv_type(SESSION, 10) is not None)
        asked = hook(
            "PermissionRequest",
            {
                "tool_name": "Bash",
                "tool_input": {"command": "npm test -- --runInBand " + "x" * 300},
                "permission_mode": "default",
            },
        )
        att_env = dev.recv_type(ATTENTION, 10)
        att = att_env.get(BODY, {}) if att_env else {}
        rid, sid = att.get(0), att.get(1)
        check("the request arrives as an attention offering approve", 0 in att.get(6, []))

        dev.send(CMD, {0: OP_DETAIL, 1: sid, 2: rid, 3: 0})
        text = ""
        while (chunk := dev.recv_type(DETAIL, 5)) is not None:
            text += chunk[BODY].get(2, "")
            if len(text.encode()) >= chunk[BODY].get(4, 0):
                break
        check("cmd detail gives the full text", "x" * 300 in text)

        short = dev.send(CMD, {0: OP_APPROVE, 1: sid, 2: rid, 4: 400})
        res = dev.recv_result(short, 5)
        check("an approve held 400 ms is refused", res is not None and res.get(0) is False)
        good = dev.send(CMD, {0: OP_APPROVE, 1: sid, 2: rid, 4: 1000})
        res = dev.recv_result(good, 5)
        check("an approve held 1000 ms is accepted", res is not None and res.get(0) is True)
        asked.wait(20)
        out = asked.stdout.read() if asked.stdout else ""
        decision = json.loads(out or "{}").get("hookSpecificOutput", {}).get("decision", {})
        check("the hook receives allow", decision.get("behavior") == "allow")

        # the reader re-handshakes after 12 s without a frame: a new hello on the open port
        again = dev.send(HELLO, hello_body(bytes.fromhex("a1b2c3d4e5f60708")))
        w2 = dev.recv_type(WELCOME, 10)
        check("a second hello is welcomed again", w2 is not None and w2.get(RE) == again)
        check("and gets a fresh snapshot", dev.recv_type(SNAPSHOT, 5) is not None)

        # pings start once welcomed (every 5 s); recv answers them
        end = time.monotonic() + 7
        pinged = False
        while time.monotonic() < end and not pinged:
            env_ = dev.recv(end - time.monotonic(), answer_pings=False)
            if env_ is not None and env_.get(T) == PING:
                pinged = True
                dev.send(PONG, {}, re=env_.get(ID))
        check("the daemon pings the device", pinged)

        status = subprocess.run(
            [str(BIN / "agentlink"), "--json", "status"],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        if status.returncode == 0:
            devices = json.loads(status.stdout).get("devices", [])
            check(
                "agentlink status lists it on usb",
                any(d.get("transport") == "usb" for d in devices),
            )
    finally:
        daemon.stop()
        dev.close()
    if not ok:
        print("daemon log:", *daemon.lines[-30:], sep="\n    ")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
