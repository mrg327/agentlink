#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["cbor2>=5.6,<5.10", "websockets>=15,<17"]
# ///
"""Check that a device speaks the agentlink base protocol, by playing the daemon's side.

The device under test connects to this runner over WebSocket as it would to agentlinkd, or the
runner dials it with --connect. The runner then drives one scripted link and reports each step:

  hello        the device sends a well-formed `hello` (proto, dev, caps; flags 0-8 in `feats`,
               later ones in `feats_more`)
  welcome      it takes a `welcome` and still answers `ping`
  snapshot     it takes a `snapshot` (protocol/vectors snapshot_two)
  delta        it takes a `session` delta
  attention    it shows a request and answers it (approve or deny, as `acts` allows)
  answer       the answer names the request, its session and, for approve, a hold of >= 1 s
  unknown      it survives unknown keys, an unknown key in the envelope and unknown message types
  unclaimed    it survives messages of extensions it did not claim
  resync       after a fresh `snapshot` it answers a request on a session only that snapshot has
  envelopes    every message it sent was an envelope, with ids that only go up

"Survives" means the link stays up and the device answers the next `ping`: dropping a message it
cannot decode is fine (the StopWatch's decoder drops it whole), closing the link is not.

    uv run protocol/conformance/conformance.py                    # wait on 127.0.0.1:7878
    uv run protocol/conformance/conformance.py --listen 127.0.0.1:7990
    uv run protocol/conformance/conformance.py --connect ws://127.0.0.1:7979/

Exit status 0 when every step passed, 1 otherwise, 2 on bad usage.
"""

from __future__ import annotations

import argparse
import asyncio
import json
import sys
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import cbor2
from websockets.asyncio.client import connect
from websockets.asyncio.server import ServerConnection, serve
from websockets.exceptions import ConnectionClosed

# The shared test vectors. Looked up by name anywhere below this directory, so the runner keeps
# working when they move into base/ and ext/<ns>/ subdirectories.
VECTORS = Path(__file__).resolve().parent.parent / "vectors"

# Envelope keys and message types (protocol/agentlink.cddl).
T, ID, RE, BODY = 0, 1, 2, 3
HELLO, WELCOME, SNAPSHOT, SESSION, ATTENTION, CLEAR, CMD, RESULT = 1, 2, 3, 4, 6, 7, 8, 9
PING, PONG = 13, 14
OP_APPROVE, OP_DENY, OP_REPLY = 3, 4, 5
ACT_APPROVE, ACT_DENY = 0, 1
CLEAR_ANSWERED_DEV = 1
SERVER_PROTO = [0, 31]  # what this runner answers in `welcome`, as agentlinkd does today
MIN_HOLD_MS = 1000  # agentlinkd refuses an approval held for less (PROTOCOL.md §5)
FEATS_LAST = 8  # caps.feats (key 8) holds flags 0-8 only; later ones go in feats_more (key 10)

# Optional groups by their flag number (`feats` / `feats_more`), with one vector each. A device
# that does not claim a group must still survive one of its messages arriving. Only numbers that
# exist today.
EXTENSIONS = {4: ("voice", "transcript"), 6: ("debug", "dbg_ui_state_req"), 8: ("keys", "kb_cands")}
# Unassigned types: the top of the base range, of the extension range and of the debug range.
UNKNOWN_TYPES = (31, 63, 95)
# The steps in order, as the module docstring lists them.
STEPS: tuple[str, ...] = ("hello", "welcome", "snapshot", "delta", "attention", "answer")
STEPS += ("unknown", "unclaimed", "resync")


def vector(name: str) -> dict[int, Any]:
    """Decode the vector `name` (its `cbor_hex`) wherever it lives below VECTORS."""
    hits = sorted(VECTORS.rglob(f"{name}.json"))
    if not hits:
        raise FileNotFoundError(f"vector {name}.json not found below {VECTORS}")
    msg = cbor2.loads(bytes.fromhex(json.loads(hits[0].read_text())["cbor_hex"]))
    if not isinstance(msg, dict):
        raise ValueError(f"vector {name} is not an envelope")
    return msg


@dataclass
class Report:
    """Each step's verdict, printed as it is decided."""

    rows: list[tuple[str, bool, str]] = field(default_factory=list)

    def add(self, step: str, ok: bool, detail: str) -> bool:
        """Record and print one verdict; returns `ok`."""
        self.rows.append((step, ok, detail))
        print(f"{'PASS' if ok else 'FAIL'} {step:<10} {detail}", flush=True)
        return ok


class Link:
    """The runner's end of one WebSocket link: sends envelopes, queues what the device sends.

    It answers the device's `ping` by itself and records every frame for the envelope check.
    """

    def __init__(self, ws: Any) -> None:
        self.ws = ws
        self.inbox: asyncio.Queue[dict[int, Any] | None] = asyncio.Queue()
        self.next_id = 1
        self.closed = False
        self.problems: list[str] = []
        self.count = 0
        self.last_id = -1

    async def pump(self) -> None:
        """Read frames until the link closes."""
        try:
            async for frame in self.ws:
                msg = self.take(frame)
                if msg is not None and msg.get(T) == PING:
                    await self.send(PONG, {}, re=msg.get(ID))
                elif msg is not None:
                    await self.inbox.put(msg)
        except ConnectionClosed:
            pass
        self.closed = True
        await self.inbox.put(None)

    def take(self, frame: Any) -> dict[int, Any] | None:
        """Check one frame's envelope shape and its id; the message, or None if it is not one."""
        self.count += 1
        if not isinstance(frame, bytes):
            self.problems.append("a text frame (the protocol uses binary frames)")
            return None
        try:
            msg = cbor2.loads(frame)
        except cbor2.CBORDecodeError:
            self.problems.append("a frame that is not CBOR")
            return None
        if not (
            isinstance(msg, dict)
            and isinstance(msg.get(T), int)
            and isinstance(msg.get(ID), int)
            and isinstance(msg.get(BODY), dict)
        ):
            self.problems.append(f"not an envelope {{0: type, 1: id, 3: body}}: {msg!r:.60}")
            return None
        if msg[T] == HELLO:
            self.last_id = -1  # a hello starts the link over, ids included (PROTOCOL.md §3)
        if msg[ID] <= self.last_id:
            self.problems.append(f"id {msg[ID]} after id {self.last_id}: ids must go up")
        self.last_id = msg[ID]
        return msg

    async def send(self, mtype: int, body: dict[int, Any], re: Any = None) -> int:
        """Send one envelope; returns its id."""
        msg: dict[int, Any] = {T: mtype, ID: self.next_id}
        if isinstance(re, int):
            msg[RE] = re
        msg[BODY] = body
        return await self.send_raw(msg)

    async def send_raw(self, msg: dict[int, Any]) -> int:
        """Send a prepared envelope under this link's next id."""
        msg = {**msg, ID: self.next_id}
        self.next_id += 1
        await self.ws.send(cbor2.dumps(dict(sorted(msg.items()))))
        return int(msg[ID])

    async def expect(self, want: Any, timeout: float) -> dict[int, Any] | None:
        """The first message `want(msg)` accepts within `timeout` s; others are passed over."""
        end = time.monotonic() + timeout
        while not self.closed or not self.inbox.empty():
            try:
                msg = await asyncio.wait_for(self.inbox.get(), max(0.0, end - time.monotonic()))
            except TimeoutError:
                return None
            if msg is None:
                return None
            if want(msg):
                return msg
        return None

    async def alive(self, timeout: float = 5.0) -> bool:
        """Ping the device; True when its pong comes back on an open link."""
        if self.closed:
            return False
        try:
            i = await self.send(PING, {})
        except ConnectionClosed:
            return False
        pong = await self.expect(lambda m: m[T] == PONG and m.get(RE, i) == i, timeout)
        return pong is not None


def check_hello(body: Any) -> list[str]:
    """What is wrong with a `hello` body (CDDL `hello`); empty when nothing."""
    bad = []
    proto, dev, caps = (body.get(k) for k in (0, 1, 2))
    if not (isinstance(proto, list) and len(proto) == 2 and all(isinstance(x, int) for x in proto)):
        bad.append("proto is not [major, minor]")
    elif proto[0] != SERVER_PROTO[0]:
        bad.append(f"major {proto[0]}, this runner speaks {SERVER_PROTO[0]}")
    if not (
        isinstance(dev, dict)
        and isinstance(dev.get(0), int)
        and isinstance(dev.get(1), str)
        and isinstance(dev.get(2), str)
        and isinstance(dev.get(3), bytes)
        and len(dev[3]) == 8
    ):
        bad.append("dev is not {0: class, 1: board, 2: fw, 3: uid of 8 bytes}")
    if not isinstance(caps, dict):
        return [*bad, "caps missing"]
    for k, name in ((3, "haptic"), (4, "spk"), (5, "mic"), (6, "batt")):
        if not isinstance(caps.get(k), bool):
            bad.append(f"caps.{name} (key {k}) is not a bool")
    if not isinstance(caps.get(7), int):
        bad.append("caps.max_msg (key 7) missing")
    if not isinstance(caps.get(1), list):
        bad.append("caps.input (key 1) is not a list")
    feats = caps.get(8)
    if not (
        isinstance(feats, list) and all(isinstance(f, int) and 0 <= f <= FEATS_LAST for f in feats)
    ):
        bad.append(
            f"caps.feats (key 8) is not a list of flags 0-{FEATS_LAST}: a daemon before 0.25 "
            "refuses the hello, so later flags go in feats_more (key 10)"
        )
    more = caps.get(10, [])
    if not (isinstance(more, list) and all(isinstance(f, int) and f >= 0 for f in more)):
        bad.append("caps.feats_more (key 10) is not a list of unsigned integers")
    tc = caps.get(12)
    if tc is not None and not (
        isinstance(tc, dict)
        and tc.get(0) in (0, 1)
        and all(isinstance(k, int) and 1 <= k <= 11 for k in tc if k != 0)
        and all(isinstance(v, int) and v >= 1 for k, v in tc.items() if k != 0)
    ):
        bad.append(
            "caps.tc (key 12) is not {0: charset 0-1, 1-11: limits of at least 1 byte} "
            "(PROTOCOL.md §2a)"
        )
    return bad


def claimed(caps: Any) -> set[int]:
    """The device's flags: caps.feats and caps.feats_more as one set (PROTO-13b)."""
    if not isinstance(caps, dict):
        return set()
    flags = [*caps.get(8, []), *caps.get(10, [])]
    return {f for f in flags if isinstance(f, int)}


def is_answer(rid: int) -> Any:
    """A matcher for a `cmd` that answers request `rid`."""
    return lambda m: (
        m[T] == CMD and m[BODY].get(2) == rid and m[BODY].get(0) in (OP_APPROVE, OP_DENY, OP_REPLY)
    )


def judge_answer(cmd: dict[int, Any], att: dict[int, Any]) -> list[str]:
    """What is wrong with `cmd` as an answer to attention body `att`."""
    b, acts, bad = cmd[BODY], att[6], []
    op = b.get(0)
    offered = {OP_APPROVE: ACT_APPROVE in acts, OP_DENY: ACT_DENY in acts}
    if not offered.get(op, True):
        bad.append(f"op {op} is not offered by acts {acts}")
    if op == OP_REPLY and not (isinstance(b.get(3), int) and 0 <= b[3] < len(att.get(5, []))):
        bad.append("reply without a valid option index (this request has no opts)")
    if 1 in b and b[1] != att[1]:
        bad.append(f"sid {b[1]}, the request is on {att[1]}")
    if op == OP_APPROVE and not (isinstance(b.get(4), int) and b[4] >= MIN_HOLD_MS):
        bad.append(f"approve with hold_ms {b.get(4)}: the daemon needs >= {MIN_HOLD_MS}")
    return bad


async def ask(link: Link, att: dict[int, Any], wait: float) -> tuple[dict[int, Any] | None, str]:
    """Send one attention and wait for its answer; then settle it as the daemon would."""
    await link.send(ATTENTION, att)
    print(f"     waiting up to {wait:.0f} s for an answer to request {att[0]}", flush=True)
    cmd = await link.expect(is_answer(att[0]), wait)
    if cmd is None:
        return None, "link closed" if link.closed else "no answer"
    await link.send(RESULT, {0: True}, re=cmd[ID])
    await link.send(CLEAR, {0: att[0], 1: CLEAR_ANSWERED_DEV})
    names = {OP_APPROVE: "approve", OP_DENY: "deny", OP_REPLY: "reply"}
    return cmd, f"{names[cmd[BODY][0]]} {dict(sorted(cmd[BODY].items()))}"


async def drive(link: Link, args: argparse.Namespace, report: Report) -> None:
    """Run the steps in order; a step that loses the link fails the rest."""
    hello = await link.expect(lambda m: m[T] == HELLO, args.hello_timeout)
    if hello is None:
        report.add("hello", False, f"no hello within {args.hello_timeout:.0f} s")
        return
    bad = check_hello(hello[BODY])
    dev, caps = hello[BODY].get(1, {}), hello[BODY].get(2, {})
    feats = sorted(claimed(caps))
    report.add(
        "hello",
        not bad,
        "; ".join(bad)
        or f"board {dev.get(1)} fw {dev.get(2)} proto {hello[BODY][0]} feats {feats}",
    )
    now = int(time.time())

    welcome = {
        0: SERVER_PROTO,
        1: {0: bytes(8), 1: "conformance", 2: 2},  # host id, name, os linux
        2: {0: now, 1: 0},  # time: unix, tz offset in minutes
        3: {0: 1, 1: 0},  # cfg: privacy preview, alert full
    }
    await link.send(WELCOME, welcome, re=hello[ID])
    report.add("welcome", await link.alive(), "pong after welcome")

    snap = vector("snapshot_two")
    sessions = snap[BODY][0]
    await link.send_raw(snap)
    report.add("snapshot", await link.alive(), f"pong after a snapshot of {len(sessions)} sessions")

    await link.send_raw(vector("session_delta_done"))
    report.add("delta", await link.alive(), "pong after a session delta")

    att = vector("attention_approval")[BODY]
    att[7] = now + 600  # the vector's expiry is long past; a device would drop it
    cmd, said = await ask(link, att, args.answer_timeout)
    report.add("attention", cmd is not None, said)
    if cmd is not None:
        bad = judge_answer(cmd, att)
        alive = await link.alive()
        report.add("answer", not bad and alive, "; ".join(bad) or "names its request and session")
    else:
        report.add("answer", False, "not run: no answer")

    await link.send(SESSION, {0: 1, 2: 1, 99: "unknown key", 4096: {0: [1, 2]}})
    await link.send_raw({T: SESSION, BODY: {0: 2}, 7: "unknown envelope key"})
    for t in UNKNOWN_TYPES:
        await link.send(t, {0: 1, 1: "unknown type"})
    report.add("unknown", await link.alive(), f"pong after unknown keys and types {UNKNOWN_TYPES}")

    sent = []
    for flag, (group, name) in EXTENSIONS.items():
        if flag not in feats:
            await link.send_raw(vector(name))
            sent.append(group)
    report.add("unclaimed", await link.alive(), f"pong after messages of {sent or 'none'}")

    # A resync is a full snapshot after the link fell behind, then the open requests again.
    fresh = {0: 3, 1: 1, 2: 2, 3: 0, 4: "resync", 7: now - 60, 8: now, 10: False, 11: 0}
    await link.send(SNAPSHOT, {0: [fresh]})
    again = {**att, 0: att[0] + 1, 1: 3}
    cmd, said = await ask(link, again, args.answer_timeout)
    bad = judge_answer(cmd, again) if cmd is not None else [said]
    report.add("resync", not bad and await link.alive(), "; ".join(bad) or said)


async def run(link: Link, args: argparse.Namespace) -> Report:
    """Drive one link and add the envelope verdict."""
    report = Report()
    pump = asyncio.create_task(link.pump())
    try:
        await drive(link, args, report)
    except ConnectionClosed:
        done = {step for step, _, _ in report.rows}
        rest = [step for step in STEPS if step not in done]
        report.add("link", False, f"closed by the device; not run: {', '.join(rest)}")
    report.add(
        "envelopes",
        not link.problems,
        "; ".join(link.problems[:3]) or f"{link.count} frames, ids going up",
    )
    await link.ws.close()
    await pump
    return report


async def main_async(args: argparse.Namespace) -> Report:
    """Dial the device, or wait for it to connect."""
    if args.connect:
        async with connect(args.connect, max_size=None) as ws:
            return await run(Link(ws), args)
    host, _, port = args.listen.rpartition(":")
    done: asyncio.Future[Report] = asyncio.get_running_loop().create_future()

    async def one(ws: ServerConnection) -> None:
        if done.done():
            await ws.close()
            return
        print(f"device connected from {ws.remote_address}", flush=True)
        done.set_result(await run(Link(ws), args))

    async with serve(one, host, int(port), max_size=None):
        print(f"waiting for a device on ws://{args.listen}/", flush=True)
        return await asyncio.wait_for(done, args.connect_timeout)


def main(argv: list[str] | None = None) -> int:
    """Parse the arguments, run the steps and print the verdict."""
    p = argparse.ArgumentParser(
        description=(__doc__ or "").splitlines()[0],
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    p.add_argument("--listen", default="127.0.0.1:7878", metavar="HOST:PORT")
    p.add_argument("--connect", metavar="URL", help="dial a device that listens instead")
    p.add_argument("--connect-timeout", type=float, default=120, help="s to wait for the device")
    p.add_argument("--hello-timeout", type=float, default=10, help="s from connect to hello")
    p.add_argument(
        "--answer-timeout", type=float, default=30, help="s to wait for each answer (a person)"
    )
    args = p.parse_args(argv)
    try:
        report = asyncio.run(main_async(args))
    except (OSError, TimeoutError) as e:
        sys.exit(f"conformance: no device: {e or 'timed out'}")
    failed = [step for step, ok, _ in report.rows if not ok]
    print(f"conformance: {len(report.rows) - len(failed)} passed, {len(failed)} failed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
