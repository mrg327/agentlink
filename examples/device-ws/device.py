#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["cbor2>=5.6,<5.10", "websockets>=15,<17"]
# ///
"""A reference agentlink device: the base protocol over WebSocket, in one file.

It is teaching code. It connects to agentlinkd's WebSocket transport, says `hello`, keeps the
session list from the `snapshot` and the `session` deltas that follow, prints sessions and
attentions (requests that wait for an answer) in the terminal, and answers an attention from the
keyboard or by itself with `--auto`.

    uv run examples/device-ws/device.py                       # ws://127.0.0.1:7878/, the default
    uv run examples/device-ws/device.py --auto approve --count 1
    uv run examples/device-ws/device.py --listen 127.0.0.1:7979   # be dialled instead

Keys while it runs: `a [RID]` approve, `d [RID]` deny, `r [RID] N` pick option N, `l` list,
`q` quit. Without RID the newest attention is meant.

The schema is protocol/agentlink.cddl; the meaning of each message is docs/design/PROTOCOL.md.
The walk-through is docs/guide/build-a-device.md.
"""

from __future__ import annotations

import argparse
import asyncio
import sys
import threading
from typing import Any

import cbor2
from websockets.asyncio.client import connect
from websockets.asyncio.server import ServerConnection, serve
from websockets.exceptions import ConnectionClosed

# ---- the wire ----------------------------------------------------------------------------------
# Every message is a CBOR map with small integer keys (the CDDL `envelope`):
#   { 0: type, 1: id, ?2: re, 3: body }
# `id` counts up per link from each side; `re` names the message this one answers.
T, ID, RE, BODY = 0, 1, 2, 3

# Message types (`mt_*` in the CDDL). These are the base ones a device needs.
HELLO, WELCOME, SNAPSHOT, SESSION, GONE, ATTENTION, CLEAR, CMD, RESULT = range(1, 10)
PING, PONG = 13, 14

# The protocol version this device speaks: [major, minor]. The daemon sends a key or a message
# only to a device whose minor knows it. This device decodes leniently (unknown keys and types
# are skipped), so it can claim the daemon's current minor and still declare no extensions.
PROTO = [0, 25]

# Command ops (`cmd_op_*`) and the actions an attention may offer (`action_*`).
OP_APPROVE, OP_DENY, OP_REPLY = 3, 4, 5
ACT_APPROVE, ACT_DENY, ACT_REPLY = 0, 1, 3

# The daemon only accepts an approval that the user confirmed on purpose: a hold of at least one
# second on the watch (`hold_ms`, PROTOCOL.md §5). A keyboard has no hold; typing the command and
# Enter is this device's deliberate act, so it reports the minimum.
HOLD_MS = 1000

# Enum values a person reads (`agent_*`, `sess_state_*`, `att_kind_*`, `clear_why_*`).
AGENTS = {0: "copilot", 1: "claude", 2: "cloud", 3: "shell", 4: "pi", 15: "other"}
STATES = {0: "start", 1: "work", 2: "input", 3: "error", 4: "done", 5: "idle", 6: "ended"}
KINDS = {0: "approval", 1: "question", 2: "error", 3: "done"}
WHY = {0: "answered on the PC", 1: "answered here", 2: "expired", 3: "cancelled", 4: "handed back"}


def label(names: dict[int, str], value: Any) -> str:
    """The name of an enum value, or "?" for one this device does not know."""
    return names.get(value, "?") if isinstance(value, int) else "?"


def hello_body(uid: bytes) -> dict[int, Any]:
    """The `hello` body: who this device is and what it can do (CDDL `hello`, `caps`)."""
    device_info = {0: 15, 1: "device-ws", 2: "0.1.0", 3: uid}  # class other, board, fw, uid
    caps = {
        1: [],  # input kinds: none of touch / buttons / rotary / IMU
        3: False,  # haptic
        4: False,  # speaker
        5: False,  # microphone
        6: False,  # battery
        7: 4096,  # the largest message it takes, in bytes
        8: [],  # feats: no extension claimed, so the daemon sends the base protocol only
    }
    return {0: PROTO, 1: device_info, 2: caps}


class Device:
    """One link to the daemon: the state the device keeps and how it answers.

    Attributes:
        sessions: Session objects by `sid`, merged from the snapshot and each delta.
        attentions: Open requests by `rid`, until the daemon clears them.
        exit_code: 0 unless an answer was refused.
    """

    def __init__(self, ws: Any, auto: str | None, count: int | None) -> None:
        self.ws = ws
        self.auto = auto
        self.count = count
        self.next_id = 1
        self.sessions: dict[int, dict[int, Any]] = {}
        self.attentions: dict[int, dict[int, Any]] = {}
        self.sent: dict[int, int] = {}  # our cmd id -> the rid it answers
        self.answered = 0
        self.exit_code = 0
        self.done = asyncio.Event()

    async def send(self, mtype: int, body: dict[int, Any], re: int | None = None) -> int:
        """Send one message and return its id."""
        msg: dict[int, Any] = {T: mtype, ID: self.next_id}
        if re is not None:
            msg[RE] = re
        msg[BODY] = body
        self.next_id += 1
        await self.ws.send(cbor2.dumps(msg))
        return int(msg[ID])

    # ---- daemon -> device ----------------------------------------------------------------------

    async def handle(self, msg: Any) -> None:
        """React to one message. Anything unknown (a type, a key) is skipped, never an error."""
        if not isinstance(msg, dict) or not isinstance(msg.get(BODY), dict):
            return
        mtype, body = msg.get(T), msg[BODY]
        if mtype == WELCOME:
            host = body.get(1, {})
            print(f"welcome from {host.get(1, '?')}, protocol {body.get(0)}")
        elif mtype == SNAPSHOT:
            # A full replacement of the list: sent on connect and after the link fell behind.
            self.sessions = {s[0]: s for s in body.get(0, []) if isinstance(s, dict) and 0 in s}
            print(f"snapshot: {len(self.sessions)} session(s)")
            for sid in sorted(self.sessions):
                print("  " + self.line(sid))
        elif mtype == SESSION:
            # A delta: only `sid` and the keys that changed. Absent keys keep their value.
            sid = body.get(0)
            if isinstance(sid, int):
                self.sessions.setdefault(sid, {}).update(body)
                print(self.line(sid))
        elif mtype == GONE:
            self.sessions.pop(body.get(0), None)
            print(f"#{body.get(0)} gone")
        elif mtype == ATTENTION:
            await self.on_attention(body)
        elif mtype == CLEAR:
            if self.attentions.pop(body.get(0), None) is not None:
                print(f"request {body.get(0)} closed: {label(WHY, body.get(1))}")
        elif mtype == RESULT:
            self.on_result(msg.get(RE), body)
        elif mtype == PING:
            await self.send(PONG, {}, re=msg.get(ID))
        # Every other type (voice, keyboard, usage, firmware, debug ...) belongs to an extension
        # this device did not claim. The daemon should not send them; if one comes, skip it.

    def line(self, sid: int) -> str:
        """One session as a line: `#sid agent state repo/branch tool summary`."""
        s = self.sessions[sid]
        where = "/".join(x for x in (s.get(4), s.get(5)) if x)
        doing = " ".join(x for x in (s.get(6), s.get(9)) if isinstance(x, str) and x)
        return (
            f"#{sid} {label(AGENTS, s.get(1))} {label(STATES, s.get(2))} {where} {doing}".rstrip()
        )

    async def on_attention(self, att: dict[int, Any]) -> None:
        """A request: show it with the actions it allows, and answer it under --auto."""
        rid, acts, opts = att.get(0), att.get(6, []), att.get(5, [])
        if not isinstance(rid, int):
            return
        self.attentions[rid] = att
        title = " - ".join(x for x in (att.get(3), att.get(4)) if isinstance(x, str) and x)
        print(f"! request {rid} on #{att.get(1)} ({label(KINDS, att.get(2))}): {title}")
        for i, opt in enumerate(opts):
            print(f"    {i}: {opt}")
        # Offer only what `acts` lists: the daemon decides what may be answered from a device.
        offer = [k for k, a in (("a", ACT_APPROVE), ("d", ACT_DENY), ("r", ACT_REPLY)) if a in acts]
        print(f"    answer with: {' '.join(offer) or '(nothing: shown only)'} {rid}")
        if self.auto:
            await self.answer(self.auto, rid)

    def on_result(self, re: Any, body: dict[int, Any]) -> None:
        """The daemon's verdict on one of our commands."""
        rid = self.sent.pop(re, None) if isinstance(re, int) else None
        if rid is None:
            return
        if body.get(0) is True:
            print(f"request {rid}: answer accepted")
            self.answered += 1
            if self.count is not None and self.answered >= self.count:
                self.done.set()
        else:
            print(f"request {rid}: answer refused (err {body.get(1)}, {body.get(2, '')})")
            self.exit_code = 1

    # ---- device -> daemon ----------------------------------------------------------------------

    async def answer(self, how: str, rid: int | None, pick: int | None = None) -> None:
        """Answer request `rid` (the newest when None): approve, deny or reply with an option."""
        if rid is None and self.attentions:
            rid = max(self.attentions)
        att = self.attentions.get(rid) if rid is not None else None
        if att is None or rid is None:
            print("no such open request")
            return
        acts = att.get(6, [])
        body: dict[int, Any] = {0: 0, 1: att.get(1), 2: rid}  # op, sid, rid
        if how == "approve" and ACT_APPROVE in acts:
            body[0], body[4] = OP_APPROVE, HOLD_MS
        elif how == "deny" and ACT_DENY in acts:
            body[0] = OP_DENY
        elif how.startswith("reply") and pick is not None and 0 <= pick < len(att.get(5, [])):
            body[0], body[3] = OP_REPLY, pick
        else:
            print(f"request {rid} does not offer '{how}'")
            return
        self.sent[await self.send(CMD, body)] = rid

    async def keyboard(self) -> None:
        """Read commands from stdin until it closes or `q`."""
        lines: asyncio.Queue[str] = asyncio.Queue()
        loop = asyncio.get_running_loop()

        def read() -> None:  # a daemon thread, so a pending read never holds up the exit
            for line in sys.stdin:
                loop.call_soon_threadsafe(lines.put_nowait, line)
            loop.call_soon_threadsafe(lines.put_nowait, "")

        threading.Thread(target=read, daemon=True).start()
        while True:
            line = await lines.get()
            if not line:
                return  # stdin closed: keep showing, stop reading
            words = line.split()
            nums = [int(w) for w in words[1:] if w.isdigit()]
            cmd = words[0] if words else ""
            if cmd == "q":
                self.done.set()
                return
            if cmd == "l":
                for sid in sorted(self.sessions):
                    print("  " + self.line(sid))
                for rid in sorted(self.attentions):
                    print(f"  request {rid} on #{self.attentions[rid].get(1)}")
            elif cmd in ("a", "d"):
                await self.answer("approve" if cmd == "a" else "deny", nums[0] if nums else None)
            elif cmd == "r" and nums:
                await self.answer("reply", nums[0] if len(nums) > 1 else None, pick=nums[-1])
            else:
                print("a [RID] approve · d [RID] deny · r [RID] N reply · l list · q quit")


async def run_link(ws: Any, args: argparse.Namespace) -> int:
    """Speak to one daemon until the link closes, `q`, or --count answers were accepted."""
    dev = Device(ws, args.auto, args.count)
    await dev.send(HELLO, hello_body(bytes.fromhex(args.uid)))
    keyboard = None if args.auto else asyncio.create_task(dev.keyboard())

    async def receive() -> None:
        try:
            async for frame in ws:
                if isinstance(frame, bytes):  # text frames are not protocol
                    try:
                        await dev.handle(cbor2.loads(frame))
                    except cbor2.CBORDecodeError:
                        print("skipped a frame that is not CBOR")
        except ConnectionClosed:
            pass
        print("link closed")

    # Run until the link closes, or until `q` / --count say this device is done.
    waiting = [asyncio.create_task(receive()), asyncio.create_task(dev.done.wait())]
    _, rest = await asyncio.wait(waiting, return_when=asyncio.FIRST_COMPLETED)
    for t in [*rest, keyboard]:
        if t is not None:
            t.cancel()
    await ws.close()
    if args.count is not None and dev.answered < args.count:
        return 1
    return dev.exit_code


async def main_async(args: argparse.Namespace) -> int:
    """Dial the daemon, or wait to be dialled with --listen."""
    if not args.listen:
        async with connect(args.url, max_size=None) as ws:
            return await run_link(ws, args)
    host, _, port = args.listen.rpartition(":")
    result: asyncio.Future[int] = asyncio.get_running_loop().create_future()

    async def one(ws: ServerConnection) -> None:
        if not result.done():
            result.set_result(await run_link(ws, args))

    async with serve(one, host, int(port), max_size=None):
        print(f"waiting on ws://{args.listen}/")
        return await result


def main(argv: list[str] | None = None) -> int:
    """Parse the arguments and run the device."""
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("--url", default="ws://127.0.0.1:7878/", help="the daemon's WebSocket")
    p.add_argument("--listen", metavar="HOST:PORT", help="wait for one connection instead")
    p.add_argument(
        "--auto",
        metavar="HOW",
        help="answer every request by itself: approve, deny, or reply:N (option N)",
    )
    p.add_argument("--count", type=int, help="exit after this many accepted answers")
    p.add_argument("--uid", default="d0d0d0d0d0d0d0d0", help="8-byte device id, in hex")
    args = p.parse_args(argv)
    if args.auto and not (args.auto in ("approve", "deny") or args.auto.startswith("reply:")):
        p.error("--auto takes approve, deny or reply:N")
    try:
        code = asyncio.run(main_async(args))
    except (OSError, ConnectionClosed) as e:
        sys.exit(f"device: {e}")
    except KeyboardInterrupt:
        code = 0
    return code


if __name__ == "__main__":
    sys.exit(main())
