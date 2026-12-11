"""Firmware update end to end (PROTOCOL §6c), for a device core serves itself.

`agentlink ota` -> core's agentlinkd -> a fake desk-class device (the Xteink reader's kind) on
WebSocket that claims the `ota` feature. No module claims it, so it gets the generic ESP32 policy
(FwPolicy::default): any ESP-IDF app image, unsigned allowed, patches allowed, images kept in
fw/<uid>.

Checks: a device without the ota feature, or below proto 0.15, is not offered an update; a file
that is not an app image is refused before anything is sent; a whole transfer with one lost chunk
(the daemon rewinds), the sha the device computes, done, the restart and the CLI's exit 0; a second
update while one runs is refused; a busy device; a rolled-back image; Ctrl-C sends the stop; the
next update of the same device goes as a patch against the image sent before (kept per uid), and
a refused base falls back to the whole image; --device picks one of two devices by name or uid;
no image byte reaches the trace. It starts its own daemon on another port with a scratch
AGENTLINK_HOME; the user's daemon is not touched.

    cd daemon && cargo build --workspace && cd ..
    uv run --with cbor2 --with websockets --with detools==0.53.1 python daemon/tools/ota_e2e.py

Takes about twenty seconds. Needs a Unix.
"""

# uv run --with cbor2 --with websockets --with detools==0.53.1 python daemon/tools/ota_e2e.py
from __future__ import annotations

import asyncio
import hashlib
import io
import os
import signal
import subprocess
import sys
import tempfile
import time
from typing import Any

import cbor2
import detools  # type: ignore[import-untyped]
import websockets

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
BIN = f"{REPO}/daemon/target/debug"
HOME = tempfile.mkdtemp(prefix="otac", dir="/tmp")  # short: a unix socket path is at most 104 bytes
PORT = 7903
env = dict(
    os.environ,
    AGENTLINK_HOME=HOME,
    AGENTLINK_USB="0",
    AGENTLINK_BLE="0",
    AGENTLINK_KEEP_AWAKE="off",
    AGENTLINK_WS_ADDR=f"127.0.0.1:{PORT}",
)
NEW_VER = "2.0.0-ota"
CH = 2048
DESK, OTA = 1, 9  # device_class_desk, feature_ota


def make_image(ver: str = NEW_VER, size: int = 40 * 4096, seed: bytes | None = None) -> bytes:
    """An ESP-IDF app image: magic, app description with `ver`, an unsigned tail."""
    d = bytearray(os.urandom(size) if seed is None else (seed * (size // len(seed) + 1))[:size])
    d[0] = 0xE9
    d[12:14] = (5).to_bytes(2, "little")  # ESP32-C3
    d[32:36] = bytes([0x32, 0x54, 0xCD, 0xAB])
    d[48:80] = ver.encode().ljust(32, b"\0")
    d[80:112] = b"crosspoint".ljust(32, b"\0")
    return bytes(d)


def hello(minor: int, fw: str, uid: str, ota: bool = True) -> bytes:
    """A desk's hello, proto [0, minor], claiming the ota feature (key 10, feats_more) or not."""
    caps: dict[int, Any] = {1: [1], 3: False, 4: False, 5: False, 6: True, 7: 4096, 8: [0, 1, 2, 3]}
    if ota:
        caps[10] = [OTA]
    dev = {0: DESK, 1: "xteink-x4", 2: fw, 3: bytes.fromhex(uid)}
    return cbor2.dumps({0: 1, 1: 1, 3: {0: [0, minor], 1: dev, 2: caps}})


ok = True


def check(name: str, cond: object) -> None:
    """Print PASS or FAIL for `name`; a failure fails the run."""
    global ok
    print(("PASS " if cond else "FAIL ") + name, flush=True)
    ok &= bool(cond)


async def cli(*args: str) -> asyncio.subprocess.Process:
    """Start `agentlink ARGS` against the scratch daemon."""
    return await asyncio.create_subprocess_exec(
        f"{BIN}/agentlink",
        *args,
        env=env,
        stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.PIPE,
    )


async def finish(p: asyncio.subprocess.Process, t: float = 60) -> tuple[int | None, str, str]:
    """Wait for a CLI run: its exit status, stdout and stderr."""
    out, err = await asyncio.wait_for(p.communicate(), t)
    return p.returncode, out.decode(), err.decode()


class Device:
    """A fake device: answers fw_begin / fw_chunk like PROTOCOL §6c says. `running` is its image."""

    def __init__(self, ws: Any, running: bytes) -> None:
        self.ws, self.running = ws, running
        self.patch: list[Any] | None = None
        self.mid = 100
        self.buf = bytearray()
        self.begun: tuple[int, bytes, str | None] | None = None
        self.begins: list[Any] = []
        self.dropped = False
        self.drop_at = 5 * CH
        self.chunks = 0

    async def ack(self, st: int, nxt: int, msg: str | None = None) -> None:
        """Send `fw_ack` with status `st` and `next`."""
        self.mid += 1
        b: dict[int, Any] = {0: st, 1: nxt}
        if msg:
            b[2] = msg
        await self.ws.send(cbor2.dumps({0: 26, 1: self.mid, 3: b}))

    async def serve(self, mode: str = "ok") -> str | None:
        """Answer one update. Mode ok takes it, busy refuses, nobase refuses a patch's base."""
        while True:
            try:
                m = cbor2.loads(await self.ws.recv())
            except websockets.ConnectionClosed:
                return None
            if m[0] == 24:
                size = m[3][0]
                self.begins.append(size)
                if size == 0:
                    await self.ack(5, len(self.buf))
                    continue
                if mode == "busy":
                    await self.ack(2, 0, "low battery")
                    continue
                patch = m[3].get(3)
                if patch and (
                    mode == "nobase"
                    or hashlib.sha256(self.running[: patch[2]]).digest() != patch[1]
                ):
                    self.begins.append("patch refused")
                    await self.ack(3, 0, "Base mismatch")
                    continue
                self.begun = (size, m[3][1], m[3].get(2))
                self.patch = patch
                self.buf = bytearray()
                await self.ack(0, 0)
            elif m[0] == 25:
                off, data = m[3][0], m[3][1]
                self.chunks += 1
                if off == self.drop_at and not self.dropped:
                    self.dropped = True  # lost on the way: nothing, not even an ack
                    continue
                if off == len(self.buf):
                    self.buf += data
                assert self.begun is not None
                if len(self.buf) == (self.patch[0] if self.patch else self.begun[0]):
                    if self.patch:
                        out = io.BytesIO()
                        detools.apply_patch(
                            io.BytesIO(self.running[: self.patch[2]]),
                            io.BytesIO(bytes(self.buf)),
                            out,
                        )
                        self.buf = bytearray(out.getvalue())
                    good = hashlib.sha256(self.buf).digest() == self.begun[1]
                    await self.ack(1 if good else 3, len(self.buf), None if good else "sha")
                    return "done"
                await self.ack(0, len(self.buf))


async def connect(minor: int, fw: str, uid: str, ota: bool = True) -> Any:
    """Connect a device on the WebSocket, say hello and read the welcome and snapshot."""
    ws = await websockets.connect(f"ws://127.0.0.1:{PORT}/")
    await ws.send(hello(minor, fw, uid, ota))
    for _ in range(3):  # welcome, snapshot, ...
        try:
            await asyncio.wait_for(ws.recv(), 1.0)
        except TimeoutError:
            break
    return ws


async def update(
    uid: str, running: bytes, path: str, mode: str = "ok", ver: str = NEW_VER
) -> tuple[Device, int | None, str, str]:
    """One update of the device `uid` that runs `running`, which then restarts into `ver`."""
    old_ver = running[48:80].rstrip(b"\0").decode()
    ws = await connect(27, old_ver, uid)
    d = Device(ws, running)
    p = await cli("ota", path)
    await d.serve(mode)
    await ws.close()  # the device restarts
    await asyncio.sleep(1.0)
    ws2 = await connect(27, ver, uid)
    rc, out, err = await finish(p)
    await ws2.close()
    await asyncio.sleep(0.3)
    return d, rc, out, err


async def main() -> None:
    """Every check, in order, against one daemon."""
    old_img = make_image("1.0.0")
    img = make_image()
    img_path = f"{HOME}/x4.bin"
    with open(img_path, "wb") as f:
        f.write(img)
    junk_path = f"{HOME}/junk.bin"
    with open(junk_path, "wb") as f:
        f.write(os.urandom(8192))

    # no ota feature, then an old protocol: not offered
    ws = await connect(27, "1.0.0", "aa00000000000001", ota=False)
    rc, _, err = await finish(await cli("ota", img_path))
    check("a device without the ota feature: CLI fails", rc != 0 and "no device" in err)
    await ws.close()
    ws = await connect(14, "1.0.0", "aa00000000000001")
    rc, _, err = await finish(await cli("ota", img_path))
    check("proto 0.14 device: CLI fails", rc != 0 and "0.15" in err)
    await ws.close()
    await asyncio.sleep(0.3)

    uid = "bb00000000000002"
    ws = await connect(27, "1.0.0", uid)
    d = Device(ws, old_img)
    rc, _, err = await finish(await cli("ota", junk_path))
    check("not an app image: refused before sending", rc != 0 and "magic" in err and not d.begins)
    task = asyncio.create_task(d.serve("busy"))
    rc, _, err = await finish(await cli("ota", img_path))
    check("busy device: CLI fails with its message", rc != 0 and "low battery" in err)
    check("busy: no chunk was sent", d.chunks == 0)
    await ws.close()
    await task

    # the whole image, one lost chunk; a second update meanwhile is refused
    ws = await connect(27, "1.0.0", uid)
    d = Device(ws, old_img)
    p = await cli("ota", img_path)
    r = await d.serve("ok")
    check("device received the whole image intact (sha)", r == "done" and bytes(d.buf) == img)
    check("begin carried the version", d.begun is not None and d.begun[2] == NEW_VER)
    check("the dropped chunk was resent", d.chunks > len(img) // CH)
    rc2, _, err2 = await finish(await cli("ota", img_path))
    check("a second update is refused while one runs", rc2 != 0 and "already running" in err2)
    await ws.close()
    await asyncio.sleep(1.0)
    ws2 = await connect(27, NEW_VER, uid)
    rc, out, err = await finish(p)
    check("CLI exits 0 and reports the new version", rc == 0 and NEW_VER in out)
    check("CLI showed progress", "%" in err or "KB" in err)
    sent = f"{HOME}/fw/{uid}/{hashlib.sha256(img).hexdigest()}.bin"
    check("the sent image is kept per device (fw/<uid>)", os.path.exists(sent))
    await ws2.close()
    await asyncio.sleep(0.3)

    # rolled back: it comes back on the old version
    _, rc, _, err = await update(uid, old_img, img_path, ver="1.0.0")
    check("old fw after the update: CLI fails (rolled back)", rc != 0 and "rolled back" in err)

    # Ctrl-C mid-transfer: the daemon sends the stop
    ws = await connect(27, "1.0.0", uid)
    d = Device(ws, old_img)
    p = await cli("ota", img_path)

    async def silent() -> None:
        while True:
            try:
                m = cbor2.loads(await ws.recv())
            except websockets.ConnectionClosed:
                return
            if m[0] == 24:
                d.begins.append(m[3][0])
                if m[3][0]:
                    await d.ack(0, 0)

    t = asyncio.create_task(silent())
    await asyncio.sleep(1.0)
    p.send_signal(signal.SIGINT)
    await p.wait()
    await asyncio.sleep(1.0)
    check("closing the CLI makes the daemon send fw_begin size 0", d.begins and d.begins[-1] == 0)
    await ws.close()
    await t

    # the device runs the image sent before: the next one goes as a patch against it
    newer = bytearray(img)
    newer[48:80] = b"2.0.1-delta".ljust(32, b"\0")
    newer[20000:23000] = os.urandom(3000)
    newer_path = f"{HOME}/x4-2.bin"
    with open(newer_path, "wb") as f:
        f.write(bytes(newer))
    d, rc, out, err = await update(uid, img, newer_path, ver="2.0.1-delta")
    check(
        "delta: a patch against the image sent before",
        d.patch is not None
        and d.patch[1] == hashlib.sha256(img).digest()
        and d.patch[0] < len(newer) // 10,
    )
    check("delta: the device rebuilt the new image", bytes(d.buf) == bytes(newer))
    check("delta: CLI exits 0, says it sent a delta", rc == 0 and "delta" in err and NEW_VER in err)

    # it reports that version but refuses the base: the whole image follows
    d, rc, out, err = await update(uid, img, newer_path, mode="nobase", ver="2.0.1-delta")
    check(
        "Base mismatch: refused, then the whole image",
        "patch refused" in d.begins and d.patch is None and bytes(d.buf) == bytes(newer),
    )
    check("Base mismatch: CLI exits 0 and reports the fall back", rc == 0 and "whole image" in err)

    # two devices: --device picks one, by uid prefix
    a = await connect(27, "1.0.0", "cc00000000000003")
    b = await connect(27, "1.0.0", "dd00000000000004")
    rc, _, err = await finish(await cli("ota", img_path))
    check("two devices: CLI asks for --device", rc != 0 and "--device" in err)
    db = Device(b, old_img)
    p = await cli("ota", img_path, "--device", "dd00")
    r = await db.serve("ok")
    check("--device by uid: that device got the image", r == "done")
    await b.close()
    await asyncio.sleep(1.0)
    b = await connect(27, NEW_VER, "dd00000000000004")
    rc, _, _ = await finish(p)
    check("--device: CLI exits 0", rc == 0)
    await a.close()
    await b.close()

    # nothing of the image in the trace (fw/ is the image cache)
    needle = img[5000:5032]
    leak, seen_len = False, False
    for root, _, files in os.walk(HOME):
        if "/fw" in root or root.endswith("fw"):
            continue
        for name in files:
            if name.endswith((".bin", ".sock")):
                continue
            with open(os.path.join(root, name), "rb") as fh:
                data = fh.read()
            leak |= needle.hex().encode() in data or needle in data
            seen_len |= b"fw_chunk" in data and b'"len"' in data
    check("no image byte reached the trace", not leak)
    check("fw_chunk lines are in the trace with their length", seen_len)
    audit = ""
    if os.path.exists(f"{HOME}/audit.jsonl"):
        with open(f"{HOME}/audit.jsonl") as af:
            audit = af.read()
    check("audit log has the start and the end", "ota_start" in audit and "ota_end" in audit)


with open(f"{HOME}/daemon.log", "w") as log:
    daemon = subprocess.Popen([f"{BIN}/agentlinkd"], env=env, stdout=log, stderr=subprocess.STDOUT)
    time.sleep(1.0)
    try:
        asyncio.run(main())
    finally:
        daemon.send_signal(signal.SIGTERM)
        daemon.wait(5)
print("scratch:", HOME)
sys.exit(0 if ok else 1)
