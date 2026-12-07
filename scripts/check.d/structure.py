#!/usr/bin/env python3
"""The structure check: dependency, layout and map rules from docs/conventions/structure.md.

Usage: python3 scripts/check.d/structure.py [--update-baseline]   (from anywhere in the repository)

It verifies, each finding tagged with its rule ID:
  1. Crates (S-CRATE-01..04): the workspace edges in daemon/crates/*/Cargo.toml and the device
     template's (examples/device-template).
  2. Generated files (S-GEN-02): each is marked in .gitattributes.
  3. Maps and READMEs (S-TOP-01, S-DOC-01, S-OWN-01): each top-level directory is in the README.md
     map, the structure.md table and .github/CODEOWNERS; each build unit has a README.md or a row
     naming it in the nearest README above it.
  4. No device in core (S-DEV-01, docs/design/SPLIT.md D7): nothing under devices/, no Cargo path
     that leaves the repository, and no code that names a path under devices/.

A device's firmware layering (S-DEP-*, S-CORE-*) is checked in the device's repository.

Prints `path:line: RULE-ID message - how to fix` per finding and a one-line summary. Existing
findings are listed in scripts/check.d/baselines/structure.txt (one stable key per line, no line
numbers). Exit 1 on a finding not in the baseline, or a baseline entry that no longer occurs (the
baseline only shrinks). --update-baseline rewrites the baseline from the current findings.
Standard library only (Python 3.11).
"""

from __future__ import annotations

import fnmatch
import os
import re
import subprocess
import sys
import tomllib
from dataclasses import dataclass

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
BASELINE = os.path.join(ROOT, "scripts", "check.d", "baselines", "structure.txt")

DEVICES_DIR = "devices"  # core has none (S-DEV-01)

# ----------------------------------------------------------------------------------------------
# The rule table. Change it together with docs/conventions/structure.md.
# ----------------------------------------------------------------------------------------------

# Rust crates (S-CRATE-*): library crates, binary crates, and the allowed workspace edges.
CRATE_LIBS = {"agentlink-proto", "agentlink-keys"}
CRATE_BINS = {"agentlinkd", "agentlink", "agentlink-hook"}
CRATE_EDGES = {
    # A thin main: core with no device module (WebSocket devices).
    "agentlinkd": {"agentlink-core", "agentlink-proto"},
    # The CLI's core commands; `agentlink <name>` runs a device's `agentlink-<name>` from PATH.
    "agentlink": {"agentlink-proto"},
    "agentlink-hook": set(),
    "agentlink-proto": set(),
    "agentlink-keys": set(),
    # Delta firmware patches (bsdiff, heatshrink): pure logic, no IO (S-NEW-04).
    "agentlink-delta": set(),
    # Core agentlink as a library (docs/design/SPLIT.md §3.2): the daemon's logic and the device
    # seam (DeviceModule, Transport, Link) that device modules build on.
    "agentlink-core": {"agentlink-proto", "agentlink-keys", "agentlink-delta"},
    # The device template: a device module on core's public API only, as in a device's repository.
    "agentlink-device-template": {"agentlink-core", "agentlink-proto"},
}

# Generated files (structure.md "Generated and derived files").
GENERATED = [
    "daemon/crates/agentlink-proto/src/enums.rs",
    "daemon/crates/agentlink-proto/src/messages.rs",
    "protocol/vectors/**/*.json",
    "daemon/crates/agentlink-keys/data/english.txt",
    "daemon/Cargo.lock",
    "protocol/fixtures/ota/base.bin",
    "protocol/fixtures/ota/new.bin",
    "protocol/fixtures/ota/*.patch",
]
VENDORED: list[str] = []

# S-DEV-01: files that may name a path under devices/ - prose and records, not code core runs.
DEVICE_REF_EXEMPT = (
    "scripts/check.d/structure.py",
    "scripts/check.d/baselines/*",
    "issues/*",
    "*.md",
)
DEVICE_REF_RE = re.compile(rf"(?<![\w.-]){DEVICES_DIR}/\w")
CARGO_PATH_RE = re.compile(r'(?:\bpath\s*=\s*|^\s*)"(\.\./[^"]*)"')

# ----------------------------------------------------------------------------------------------


@dataclass
class Finding:
    path: str
    line: int
    rule: str
    key: str  # the stable part after the rule ID, for the baseline
    msg: str

    def baseline_key(self) -> str:
        return f"{self.rule} {self.key}"


def git(*args: str) -> str:
    return subprocess.run(
        ["git", "-C", ROOT, *args], check=True, capture_output=True, text=True
    ).stdout


def read(rel: str) -> str:
    with open(os.path.join(ROOT, rel), encoding="utf-8", errors="replace") as f:
        return f.read()


def files() -> list[str]:
    """Tracked files plus untracked ones not ignored, so a new file is checked before `git add`."""
    out = git("ls-files", "-z", "--cached", "--others", "--exclude-standard")
    return sorted(p for p in set(out.split("\0")) if p and os.path.isfile(os.path.join(ROOT, p)))


# ---- 1. crates -------------------------------------------------------------------------------


def check_crates(all_files: list[str], out: list[Finding]) -> None:
    ws = tomllib.loads(read("daemon/Cargo.toml"))
    members = ws.get("workspace", {}).get("members", [])
    crates: dict[str, tuple[str, dict]] = {}
    for mem in members:
        rel = os.path.normpath(f"daemon/{mem}/Cargo.toml").replace(os.sep, "/")
        if rel in all_files:
            data = tomllib.loads(read(rel))
            crates[data["package"]["name"]] = (rel, data)
    for name, (rel, data) in sorted(crates.items()):
        if name not in CRATE_EDGES:
            out.append(
                Finding(
                    rel,
                    1,
                    "S-CRATE-01",
                    f"{name} unclassified",
                    f"crate {name} is not in CRATE_EDGES - add it to the table in "
                    "scripts/check.d/structure.py and structure.md",
                )
            )
            continue
        tables = [data.get(k, {}) for k in ("dependencies", "build-dependencies")]
        for tgt in data.get("target", {}).values():
            tables += [tgt.get(k, {}) for k in ("dependencies", "build-dependencies")]
        lines = read(rel).splitlines()
        for table in tables:
            for dep, spec in table.items():
                real = spec.get("package", dep) if isinstance(spec, dict) else dep
                if real not in crates:
                    continue
                dep_re = re.compile(rf"^\s*(\[[\w.'\"()-]*\.)?{re.escape(dep)}\b")
                line = next((i for i, l in enumerate(lines, 1) if dep_re.match(l)), 1)
                if isinstance(spec, dict) and "path" in spec:
                    out.append(
                        Finding(
                            rel,
                            line,
                            "S-CRATE-04",
                            f"{name} {real}",
                            f"{dep} uses path = - declare it in [workspace.dependencies] "
                            f"and write `{dep}.workspace = true`",
                        )
                    )
                if real in CRATE_EDGES[name]:
                    continue
                if real in CRATE_BINS:
                    rule, why = "S-CRATE-02", "a binary crate is never a dependency; talk over IPC"
                elif name == "agentlink-hook":
                    rule, why = "S-CRATE-03", "agentlink-hook stays tiny and speaks JSON"
                elif name in CRATE_LIBS:
                    rule, why = "S-CRATE-01", "library crates depend on no workspace crate"
                else:
                    rule, why = "S-CRATE-02", "add the edge to CRATE_EDGES and structure.md"
                out.append(Finding(rel, line, rule, f"{name} {real}", f"{name} -> {real}: {why}"))


# ---- 2. generated files ----------------------------------------------------------------------


def check_attributes(all_files: list[str], out: list[Finding]) -> None:
    want: dict[str, str] = {}
    for pats, attr in ((GENERATED, "linguist-generated"), (VENDORED, "linguist-vendored")):
        for rel in all_files:
            if any(fnmatch.fnmatchcase(rel, p) for p in pats):
                want[rel] = attr
    if not want:
        return
    for attr in ("linguist-generated", "linguist-vendored"):
        paths = [p for p, a in want.items() if a == attr]
        res = subprocess.run(
            ["git", "-C", ROOT, "check-attr", "--stdin", "-z", attr],
            input="\0".join(paths),
            capture_output=True,
            text=True,
            check=True,
        )
        parts = res.stdout.split("\0")
        for i in range(0, len(parts) - 2, 3):
            path, _, val = parts[i : i + 3]
            if val not in ("set", "true"):
                out.append(
                    Finding(
                        ".gitattributes",
                        1,
                        "S-GEN-02",
                        f"{path} {attr}",
                        f"{path} is not marked {attr} - add a pattern to .gitattributes",
                    )
                )


# ---- 3. maps and READMEs ---------------------------------------------------------------------

TOKEN_RE = re.compile(r"`([^`]+)`")


def first_tokens(md: str, section: str | None = None) -> list[str]:
    """Path-like tokens that name a row: backticked tokens in a table row's first cell, or the
    backticked token a list item starts with."""
    toks, active = [], section is None
    for line in md.splitlines():
        if section is not None and line.startswith("#"):
            active = line.lstrip("#").strip().lower() == section.lower()
        if not active:
            continue
        s = line.strip()
        if s.startswith("|"):
            cells = s.strip("|").split("|")
            toks += TOKEN_RE.findall(cells[0])
        elif re.match(r"[-*] `", s):
            toks += TOKEN_RE.findall(s)[:1]
    return [t.strip().rstrip("/") for t in toks]


def top_dirs(all_files: list[str]) -> list[str]:
    return sorted({p.split("/")[0] for p in all_files if "/" in p and not p.startswith(".")})


def check_maps(all_files: list[str], out: list[Finding]) -> None:
    tops = top_dirs(all_files)
    readme_map = set(first_tokens(read("README.md"), "Repository map"))
    struct = set(first_tokens(read("docs/conventions/structure.md"), "Top level"))
    owners_rel = ".github/CODEOWNERS"
    owners = set()
    if os.path.isfile(os.path.join(ROOT, owners_rel)):
        for line in read(owners_rel).splitlines():
            if line.strip() and not line.lstrip().startswith("#"):
                owners.add(line.split()[0].strip("/").split("/")[0])
    for d in tops:
        if d not in readme_map:
            out.append(
                Finding(
                    "README.md",
                    1,
                    "S-TOP-01",
                    f"{d} README.md",
                    f"top-level {d}/ is not in the README.md repository map - add a row",
                )
            )
        if d not in struct:
            out.append(
                Finding(
                    "docs/conventions/structure.md",
                    1,
                    "S-TOP-01",
                    f"{d} structure.md",
                    f"top-level {d}/ is not in structure.md's Top level table - add a row",
                )
            )
        if d not in owners:
            out.append(
                Finding(
                    owners_rel,
                    1,
                    "S-OWN-01",
                    d,
                    f"top-level {d}/ has no entry in {owners_rel} - add one",
                )
            )

    # Build units (S-DOC-01).
    dirs = {os.path.dirname(p) for p in all_files}
    units = set()
    for p in all_files:
        parts = p.split("/")
        if len(parts) >= 4 and parts[:2] == ["daemon", "crates"]:
            units.add("/".join(parts[:3]))
        if len(parts) >= 3 and parts[0] == "daemon" and parts[1] in ("integrations", "tools"):
            units.add("daemon/" + parts[1])
        if len(parts) >= 3 and parts[0] in ("tools", "examples"):
            units.add("/".join(parts[:2]))
    units |= set(tops)
    readmes = {os.path.dirname(p) for p in all_files if os.path.basename(p) == "README.md"}
    for u in sorted(units):
        if u in readmes or u not in dirs and not any(d.startswith(u + "/") for d in dirs):
            continue
        parent = os.path.dirname(u)
        while parent and parent not in readmes:
            parent = os.path.dirname(parent)
        readme = f"{parent}/README.md" if parent else "README.md"
        rel_name = u[len(parent) + 1 :] if parent else u
        toks = set(first_tokens(read(readme)))
        # A row may name the unit or, for a plain container like tools/linux/, a directory in it.
        if not any(t in (rel_name, u) or t.startswith((rel_name + "/", u + "/")) for t in toks):
            out.append(
                Finding(
                    u,
                    1,
                    "S-DOC-01",
                    u,
                    f"{u}/ has no README.md and no row naming `{rel_name}` in {readme} - "
                    "add one or the other",
                )
            )


# ---- 4. no device in core ----------------------------------------------------------------------


def check_no_device(all_files: list[str], out: list[Finding]) -> None:
    """S-DEV-01: core has no devices/ directory and reads no device.

    A device lives in its own repository and builds on core (docs/design/SPLIT.md D7). So nothing
    is tracked under devices/, no workspace member or path dependency leaves the repository, and
    no code names a path under devices/ (docs and the tracker's history may, as history).
    """
    for rel in all_files:
        if rel.startswith(DEVICES_DIR + "/"):
            out.append(
                Finding(
                    rel,
                    1,
                    "S-DEV-01",
                    DEVICES_DIR,
                    f"core has a {DEVICES_DIR}/ directory - a device lives in its own repository "
                    "(docs/guide/build-a-device.md)",
                )
            )
            break
    for rel in all_files:
        if not rel.endswith("Cargo.toml"):
            continue
        base = os.path.dirname(rel)
        for no, line in enumerate(read(rel).splitlines(), 1):
            for m in CARGO_PATH_RE.finditer(line):
                target = os.path.normpath(os.path.join(base, m.group(1))).replace(os.sep, "/")
                if target == ".." or target.startswith("../"):
                    out.append(
                        Finding(
                            rel,
                            no,
                            "S-DEV-01",
                            f"{rel} {m.group(1)}",
                            f"{m.group(1)} leaves the repository - core builds only its own "
                            "crates; a device depends on core, never the reverse",
                        )
                    )
    for rel in all_files:
        if any(fnmatch.fnmatchcase(rel, p) for p in DEVICE_REF_EXEMPT):
            continue
        try:
            with open(os.path.join(ROOT, rel), encoding="utf-8") as f:
                text = f.read()
        except (UnicodeDecodeError, OSError):
            continue
        for no, line in enumerate(text.splitlines(), 1):
            if DEVICE_REF_RE.search(line):
                out.append(
                    Finding(
                        rel,
                        no,
                        "S-DEV-01",
                        rel,
                        f"core names a path under {DEVICES_DIR}/ - a device is reached over the "
                        "protocol or through the DeviceModule seam, never by path",
                    )
                )
                break


# ---- driver ----------------------------------------------------------------------------------


def load_baseline() -> dict[str, int]:
    """Baseline key -> its line number."""
    if not os.path.isfile(BASELINE):
        return {}
    with open(BASELINE, encoding="utf-8") as f:
        return {l.strip(): no for no, l in enumerate(f, 1) if l.strip() and not l.startswith("#")}


def main(argv: list[str]) -> int:
    all_files = files()
    out: list[Finding] = []
    check_crates(all_files, out)
    check_attributes(all_files, out)
    check_maps(all_files, out)
    check_no_device(all_files, out)

    keys = sorted({f.baseline_key() for f in out})
    if "--update-baseline" in argv:
        os.makedirs(os.path.dirname(BASELINE), exist_ok=True)
        with open(BASELINE, "w", encoding="utf-8") as f:
            f.write(
                "# Known findings of scripts/check.d/structure.py: `RULE-ID key`, one per line.\n"
                "# This list only shrinks. Fix one, then delete its line (or --update-baseline).\n"
            )
            f.writelines(k + "\n" for k in keys)
        print(f"structure: baseline rewritten with {len(keys)} entries")
        return 0

    base = load_baseline()
    new = [f for f in out if f.baseline_key() not in base]
    stale = sorted(set(base) - set(keys))
    for f in sorted(new, key=lambda f: (f.path, f.line, f.rule)):
        print(f"{f.path}:{f.line}: {f.rule} {f.msg}")
    rel_base = os.path.relpath(BASELINE, ROOT)
    for k in stale:
        print(
            f"{rel_base}:{base[k]}: {k.split()[0]} baseline is stale: remove "
            f"'{k}' (it no longer occurs)"
        )
    ok = not new and not stale
    print(
        f"structure: {'ok' if ok else 'FAIL'}: {len(new)} new, {len(stale)} stale, "
        f"{len(out) - len(new)} baselined"
    )
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
