#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["zcbor==0.9.1", "cbor2>=5.6,<5.7"]
# ///
"""Validate every vector against the CDDL (type `envelope`).

vectors/base/*.json against agentlink.cddl alone, so the base stands on its own, and
vectors/ext/<ns>/*.json against agentlink.cddl plus ext/<ns>.cddl.

Usage: uv run protocol/tools/validate_vectors.py
"""

import json
import os
import sys
from pathlib import Path

import zcbor
from zcbor.zcbor.zcbor import DataTranslator

ROOT = Path(__file__).resolve().parent.parent
PRELUDE = Path(os.path.dirname(zcbor.__file__)) / "zcbor" / "prelude.cddl"


def schema(ns: str | None) -> DataTranslator:
    """The envelope type of the base CDDL, plus extension `ns` when given."""
    parts = [ROOT / "agentlink.cddl"] + ([ROOT / "ext" / f"{ns}.cddl"] if ns else [])
    cddl = "\n".join(p.read_text() for p in parts) + "\n" + PRELUDE.read_text()
    return DataTranslator.from_cddl(cddl, 3).my_types["envelope"]


def main() -> int:
    groups: list[tuple[str | None, Path]] = [(None, ROOT / "vectors" / "base")]
    groups += [
        (p.stem, ROOT / "vectors" / "ext" / p.stem) for p in sorted((ROOT / "ext").glob("*.cddl"))
    ]
    failures = 0
    for ns, folder in groups:
        envelope = schema(ns)
        for f in sorted(folder.glob("*.json")):
            data = bytes.fromhex(json.loads(f.read_text())["cbor_hex"])
            rel = f.relative_to(ROOT / "vectors")
            try:
                envelope.validate_str(data)
                print(f"ok    {rel}")
            except Exception as e:  # zcbor raises plain Exceptions
                failures += 1
                print(f"FAIL  {rel}: {str(e).splitlines()[0][:160]}")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
