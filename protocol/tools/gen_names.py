#!/usr/bin/env python3
"""Generate every language's protocol names from the CDDL (docs/conventions/protocol.md PROTO-27).

Reads protocol/agentlink.cddl and protocol/ext/*.cddl (rule names, `name = N` constants and the
`envelope` union; it fails on a map key without its PROTO-3 `; name` comment) and writes:

  daemon/crates/agentlink-proto/src/enums.rs     Rust enums (`uint_enum!`)
  daemon/crates/agentlink-proto/src/messages.rs  Rust message table (`messages!`, envelope.rs)
  atlas/js/proto/names.generated.js              JS `ENUMS`, `MSG_TYPES`, `MSG_NS`
  protocol/tools/gen_vectors.py                  Python `MT` and `MT_NS` (between GENERATED lines)
  <device>/firmware/components/agentlink_proto/include/agentlink_names.h   C enums (`al_*_t`)

<device> is the device root (scripts/device-root, or $AGENTLINK_DEVICE_ROOT).

  python3 protocol/tools/gen_names.py           regenerate every output
  python3 protocol/tools/gen_names.py --check   exit 1 if a committed output differs
                                                (run by scripts/check protocol)

Python 3.11 stdlib only.
"""

from __future__ import annotations

import argparse
import os
import re
import sys
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SELF = "protocol/tools/gen_names.py"
BASE = "protocol/agentlink.cddl"
EXT_GLOB = "protocol/ext/*.cddl"

OUT_RUST_ENUMS = "daemon/crates/agentlink-proto/src/enums.rs"
OUT_RUST_MESSAGES = "daemon/crates/agentlink-proto/src/messages.rs"
OUT_JS = "atlas/js/proto/names.generated.js"
OUT_PY = "protocol/tools/gen_vectors.py"
OUT_C = "firmware/components/agentlink_proto/include/agentlink_names.h"

PY_BEGIN = "# BEGIN GENERATED"
PY_END = "# END GENERATED"

# Rust type names that are not the UpperCamelCase of the CDDL rule (PROTO-7).
RUST_TYPE = {"result": "CmdResult"}
RUST_WIDTH = 100


class CddlError(ValueError):
    """The CDDL does not have the shape the generator reads."""


def device_root() -> str:
    """The device root (scripts/device-root, or $AGENTLINK_DEVICE_ROOT) as a path prefix.

    Relative to the repository root: "" for the root itself, else e.g. "devices/stopwatch/".
    """
    val = os.environ.get("AGENTLINK_DEVICE_ROOT", "")
    if not val:
        for line in (ROOT / "scripts/device-root").read_text(encoding="utf-8").splitlines():
            if line.strip() and not line.lstrip().startswith("#"):
                val = line.strip()
                break
    p = Path(val or ".")
    if p.is_absolute():
        p = p.resolve().relative_to(ROOT)
    rel = p.as_posix().strip("/")
    return "" if rel in ("", ".") else rel + "/"


@dataclass
class Enum:
    """A CDDL union of named constants, `<name> = <name>_a / <name>_b`.

    Attributes:
        name: The CDDL rule name, e.g. "sess_state".
        values: (short name, number) in CDDL order; the short name drops the enum's prefix.
        ns: The namespace of the file that defines it: "base" or the extension's name.
    """

    name: str
    values: list[tuple[str, int]]
    ns: str


@dataclass
class Msg:
    """One message type.

    Attributes:
        name: The `mt_` name without the prefix, e.g. "session_upd".
        num: Its type id.
        body: The CDDL rule of its body, e.g. "session".
        ns: "base" or the extension that defines it.
    """

    name: str
    num: int
    body: str
    ns: str


@dataclass
class Schema:
    """What the generator reads from the CDDL files."""

    sources: list[str]
    enums: list[Enum] = field(default_factory=list)
    msgs: list[Msg] = field(default_factory=list)


def _rules(text: str) -> list[tuple[str, str, str]]:
    """Split CDDL text into (name, operator, value) rules, comments removed.

    A rule starts at a line that begins with a name and `=` or `/=`; indented lines continue it.
    """
    rules: list[tuple[str, str, str]] = []
    for raw in text.splitlines():
        line = raw.split(";", 1)[0].rstrip()
        if not line.strip():
            continue
        m = re.match(r"^([A-Za-z_$][\w$]*)\s*(/?=)\s*(.*)$", line)
        if m and not raw[0].isspace():
            rules.append((m.group(1), m.group(2), m.group(3)))
        elif rules:
            name, op, val = rules[-1]
            rules[-1] = (name, op, f"{val} {line.strip()}")
    return rules


def _short(enum: str, names: list[str]) -> list[str]:
    """Drop the enum's prefix from its value names (PROTO-2), or the word they share instead."""
    if all(n.startswith(enum + "_") for n in names):
        return [n[len(enum) + 1 :] for n in names]
    words = [n.split("_") for n in names]
    cut = 0
    while all(len(w) > cut + 1 and w[cut] == words[0][cut] for w in words):
        cut += 1
    return ["_".join(w[cut:]) for w in words]


def check_key_names(rel: str, text: str) -> None:
    """PROTO-3: every map key line ends with `; <name>`, the key's symbolic name."""
    for i, line in enumerate(text.splitlines(), 1):
        if re.match(r"^\s*(\?\s*)?\d+\s*=>", line) and not re.search(r";\s*[a-z_][a-z0-9_]*", line):
            raise CddlError(f"{rel}:{i}: map key has no `; name` comment (PROTO-3)")


def parse(files: list[tuple[str, str]]) -> Schema:
    """Read enums and messages from (namespace, path) CDDL files, base first."""
    consts: dict[str, int] = {}
    unions: list[tuple[str, list[str], str]] = []
    bodies: dict[str, str] = {}
    envelope: list[str] = []
    for ns, rel in files:
        text = (ROOT / rel).read_text(encoding="utf-8")
        check_key_names(rel, text)
        for name, op, val in _rules(text):
            if re.fullmatch(r"\d+", val):
                if name in consts:
                    raise CddlError(f"{rel}: {name} defined twice")
                consts[name] = int(val)
            elif name == "envelope":
                if (op == "=") != (ns == "base"):
                    raise CddlError(f"{rel}: base defines `envelope =`, an extension `envelope /=`")
                envelope += [v.strip() for v in val.split("/")]
            elif re.fullmatch(r"\w+(\s*/\s*\w+)*", val) and op == "=":
                unions.append((name, [v.strip() for v in val.split("/")], ns))
            elif name.startswith("msg_"):
                m = re.fullmatch(r"\{\s*0 => mt_(\w+), hdr, 3 => (\w+) \}", val)
                if not m or m.group(1) != name[4:]:
                    raise CddlError(f"{rel}: {name} is not {{ 0 => mt_X, hdr, 3 => body }}")
                bodies[name[4:]] = f"{m.group(2)}\0{ns}"
    schema = Schema(sources=[rel for _, rel in files])
    for name, members, ns in unions:
        if not all(m in consts for m in members):
            continue  # a union of types (cmd_arg), not an enum
        shorts = _short(name, members)
        values = [(s, consts[m]) for s, m in zip(shorts, members, strict=True)]
        schema.enums.append(Enum(name, values, ns))
    for entry in envelope:
        mt = entry[4:]
        if not entry.startswith("msg_") or mt not in bodies or f"mt_{mt}" not in consts:
            raise CddlError(f"envelope member {entry} has no msg_ rule or mt_ constant")
        body, ns = bodies[mt].split("\0")
        schema.msgs.append(Msg(mt, consts[f"mt_{mt}"], body, ns))
    schema.msgs.sort(key=lambda m: m.num)
    nums = [m.num for m in schema.msgs]
    if len(set(nums)) != len(nums):
        raise CddlError("two message types share a number")
    return schema


def camel(name: str) -> str:
    """UpperCamelCase of a snake_case name: `btn_a_long` -> `BtnALong` (PROTO-7)."""
    return "".join(p[:1].upper() + p[1:] for p in name.split("_"))


def banner(schema: Schema, comment: str) -> str:
    """The GENERATED line, in the target language's comment syntax."""
    src = BASE if len(schema.sources) == 1 else f"{BASE} and {EXT_GLOB}"
    return f"{comment} GENERATED by {SELF} from {src}. Do not edit."


def _wrap(head: str, items: list[str], tail: str, indent: str, width: int) -> str:
    """`head items… tail` on one line when it fits in width, else items wrapped and indented."""
    one = f"{head}{', '.join(items)}{tail}"
    if len(one) <= width:
        return one
    lines = [head.rstrip()]
    cur = indent
    for it in items:
        piece = f"{it},"
        if cur.strip() and len(cur) + 1 + len(piece) > width:
            lines.append(cur)
            cur = indent
        cur = f"{cur} {piece}" if cur.strip() else f"{cur}{piece}"
    lines.append(cur)
    lines.append(tail.strip())
    return "\n".join(lines)


def gen_rust_enums(schema: Schema) -> str:
    """The Rust `enums.rs`: one `uint_enum!` per CDDL enum."""
    out = [
        f"// {banner(schema, '').strip()}",
        "",
        "//! Integer-coded enums (CDDL named constants), encoded as plain uints (PROTO-7 names).",
        "//! Methods on them are in `enum_impls.rs`.",
        "",
        "use minicbor::{Decode, Encode};",
        "use serde::Serialize;",
        "",
        "macro_rules! uint_enum {",
        "    ($(#[$m:meta])* $name:ident { $($var:ident = $n:literal),+ $(,)? }) => {",
        "        $(#[$m])*",
        "        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Encode, Decode)]",
        '        #[serde(rename_all = "snake_case")]',
        "        #[cbor(index_only)]",
        "        pub enum $name { $(#[n($n)] $var),+ }",
        "    };",
        "}",
        "",
    ]
    for e in schema.enums:
        items = [f"{camel(s)} = {n}" for s, n in e.values]
        where = "" if e.ns == "base" else f" (extension `{e.ns}`)"
        out.append(f"// CDDL `{e.name}`{where}.")
        out.append(_wrap(f"uint_enum!({camel(e.name)} {{ ", items, " });", "    ", RUST_WIDTH))
    return "\n".join(out) + "\n"


def gen_rust_messages(schema: Schema) -> str:
    """The Rust message table, included by envelope.rs into its `messages!` macro."""
    out = [
        f"// {banner(schema, '').strip()}",
        "// The message table: type id, `Message` variant and body type (PROTO-7). Included by",
        "// envelope.rs.",
        "",
        "messages! {",
    ]
    for m in schema.msgs:
        out.append(f"    {m.num} {camel(m.name)}({RUST_TYPE.get(m.body, camel(m.body))}),")
    out.append("}")
    return "\n".join(out) + "\n"


def _js_obj(name: str, pairs: list[tuple[str, str]], indent: str) -> str:
    """One JS object property `name: { a: 1, … }`, expanded when it passes 100 columns."""
    one = f"{indent}{name}: {{ {', '.join(f'{k}: {v}' for k, v in pairs)} }},"
    if len(one) <= 100:
        return one
    inner = "\n".join(f"{indent}  {k}: {v}," for k, v in pairs)
    return f"{indent}{name}: {{\n{inner}\n{indent}}},"


def gen_js(schema: Schema) -> str:
    """The JS names module: `ENUMS`, `MSG_TYPES` and `MSG_NS`."""
    out = [
        f"// {banner(schema, '').strip()}",
        "// Protocol names for messages.js: enums by CDDL name, message type ids, and the",
        "// namespace (base or an extension, protocol/ext/) of each message type.",
        "",
        "export const ENUMS = {",
    ]
    out += [_js_obj(e.name, [(s, str(n)) for s, n in e.values], "  ") for e in schema.enums]
    out.append("};")
    out.append("")
    out.append("export const MSG_TYPES = {")
    out += [f"  {m.name}: {m.num}," for m in schema.msgs]
    out.append("};")
    out.append("")
    out.append("export const MSG_NS = {")
    out += [f"  {m.name}: '{m.ns}'," for m in schema.msgs]
    out.append("};")
    return "\n".join(out) + "\n"


def gen_py_region(schema: Schema) -> str:
    """The generated region of gen_vectors.py: `MT` (type ids) and `MT_NS` (namespaces)."""
    out = [
        f"{PY_BEGIN} by {SELF} from the CDDL. Do not edit.",
        "# message type ids (mt_*) and the namespace (base or protocol/ext/<ns>.cddl) of each",
        "MT = {",
    ]
    out += [f'    "{m.name}": {m.num},' for m in schema.msgs]
    out.append("}")
    out.append("MT_NS = {")
    out += [f'    "{m.name}": "{m.ns}",' for m in schema.msgs]
    out.append("}")
    out.append(PY_END)
    return "\n".join(out)


def gen_py(schema: Schema, current: str) -> str:
    """gen_vectors.py with its generated region replaced."""
    start = current.find(PY_BEGIN)
    end = current.find(PY_END)
    if start < 0 or end < start:
        raise CddlError(f"{OUT_PY}: no '{PY_BEGIN}' ... '{PY_END}' region")
    return current[:start] + gen_py_region(schema) + current[end + len(PY_END) :]


def gen_c(schema: Schema) -> str:
    """The C header: message types and every enum, as `al_<enum>_t` / `AL_<ENUM>_<VALUE>`."""
    out = [
        f"/* {banner(schema, '').strip()} */",
        "/* Protocol names for C (PROTO-8): message type ids and every CDDL enum, numbered as on",
        " * the wire. The core's short hand enums (SESS_*, LINK_OP_*, ...) move onto these one at",
        " * a time. */",
        "#pragma once",
        "",
        "/** Message types (`mt_*`). */",
        "typedef enum {",
    ]
    out += [f"    AL_MT_{m.name.upper()} = {m.num}, /**< {m.ns} */" for m in schema.msgs]
    out.append("} al_mt_t;")
    for e in schema.enums:
        out.append("")
        out.append(f"/** CDDL `{e.name}` ({e.ns}). */")
        out.append("typedef enum {")
        out += [f"    AL_{e.name.upper()}_{s.upper()} = {n}," for s, n in e.values]
        out.append(f"}} al_{e.name}_t;")
    return "\n".join(out) + "\n"


def cddl_files() -> list[tuple[str, str]]:
    """(namespace, path) of the base CDDL and every extension, base first."""
    files = [("base", BASE)]
    for p in sorted(ROOT.glob(EXT_GLOB)):
        files.append((p.stem, p.relative_to(ROOT).as_posix()))
    return files


def outputs(schema: Schema) -> dict[str, str]:
    """Every generated file, by path relative to the repository root."""
    py = (ROOT / OUT_PY).read_text(encoding="utf-8")
    return {
        OUT_RUST_ENUMS: gen_rust_enums(schema),
        OUT_RUST_MESSAGES: gen_rust_messages(schema),
        OUT_JS: gen_js(schema),
        OUT_PY: gen_py(schema, py),
        device_root() + OUT_C: gen_c(schema),
    }


def main() -> int:
    """Regenerate the outputs, or with --check report the stale ones."""
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--check", action="store_true", help="exit 1 if an output is out of date")
    args = ap.parse_args()
    try:
        files = outputs(parse(cddl_files()))
    except CddlError as e:
        print(f"gen_names: {e}", file=sys.stderr)
        return 1
    stale = []
    for rel, data in files.items():
        p = ROOT / rel
        if p.exists() and p.read_text(encoding="utf-8") == data:
            continue
        stale.append(rel)
        if not args.check:
            p.write_text(data, encoding="utf-8")
    if args.check:
        for rel in stale:
            print(f"{rel}: out of date; run python3 {SELF}", file=sys.stderr)
        if not stale:
            print(f"protocol names up to date ({len(files)} files)")
        return 1 if stale else 0
    print(f"wrote {len(stale)} of {len(files)} files")
    return 0


if __name__ == "__main__":
    sys.exit(main())
