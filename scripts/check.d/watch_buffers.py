#!/usr/bin/env python3
"""Keeps the daemon's copy of the watch's text buffer sizes equal to the firmware's.

Usage: python3 scripts/check.d/watch_buffers.py [--update]   (from anywhere in the repository)

The daemon checks that each text limit in agentlink-proto `limits` fits the watch's buffer for it,
from a fixture (FIXTURE below) instead of reading firmware/ itself (docs/design/SPLIT.md §3.6,
stage 0). Each fixture entry names a firmware file, the text just before the buffer's size, and the
size in bytes. This script reads each size from the firmware and fails when the fixture disagrees;
--update rewrites the sizes from the firmware. Standard library only.
"""

from __future__ import annotations

import json
import os
import re
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
FIXTURE = "daemon/crates/agentlink-stopwatch/tests/watch_buffers.json"


def size(src: str, anchor: str) -> int | None:
    """The number right after `anchor` in `src`, or None when either is missing."""
    at = src.find(anchor)
    if at < 0:
        return None
    m = re.match(r"\d+", src[at + len(anchor) :])
    return int(m.group(0)) if m else None


def main() -> int:
    """Compares (or with --update rewrites) the fixture against the firmware; 1 when they differ."""
    update = "--update" in sys.argv[1:]
    path = os.path.join(ROOT, FIXTURE)
    with open(path, encoding="utf-8") as f:
        fixture = json.load(f)
    bad = []
    for e in fixture["buffers"]:
        with open(os.path.join(ROOT, e["file"]), encoding="utf-8") as f:
            got = size(f.read(), e["anchor"])
        if got is None:
            bad.append(f"{e['file']}: {e['anchor']!r} not found (limit {e['limit']})")
        elif got != e["bytes"]:
            if update:
                e["bytes"] = got
            else:
                bad.append(
                    f"{e['file']}: {e['anchor']!r} holds {got} bytes, "
                    f"{FIXTURE} says {e['bytes']} (limit {e['limit']})"
                )
    if update:
        with open(path, "w", encoding="utf-8") as f:
            json.dump(fixture, f, indent=2)
            f.write("\n")
    for b in bad:
        print(f"watch_buffers: {b} - run python3 scripts/check.d/watch_buffers.py --update")
    n = len(fixture["buffers"])
    print(f"watch_buffers: {'ok' if not bad else 'FAIL'}: {n} buffers, {len(bad)} differ")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
