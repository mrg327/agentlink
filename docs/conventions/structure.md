---
status: accepted
owner: conventions
issue: 20261122-db53
last_reviewed: 2026-11-22
---

# Structure

Where code lives, which component may depend on which, where new code goes, and which files are
generated. The repository map for newcomers is in [`README.md`](../../README.md); this page holds the
rules behind it. Code-level rules are in [rust.md](rust.md), [python.md](python.md) and
[js.md](js.md); protocol names are in [protocol.md](protocol.md). The tour of the code, with the
data flow of one request and these invariants in one list, is [`ARCHITECTURE.md`](../../ARCHITECTURE.md).

The model is the one Google, Chromium and Kubernetes use: a directory is the unit of build, ownership
and docs, and every allowed dependency direction is written down where a script can check it
([checkdeps](https://chromium.googlesource.com/chromium/src/+/HEAD/buildtools/checkdeps/README.md),
[import-boss](https://pkg.go.dev/k8s.io/kubernetes@v1.31.1/cmd/import-boss)). Each rule below has an
ID; the structure check (`scripts/check structure`, below) prints that ID with every finding.

## Top level

The tree is split by component, not by language. Core has no device: each device is a repository of
its own (the StopWatch's is [m5-stopwatch-agentlink](https://github.com/mrg327/m5-stopwatch-agentlink), with its own structure page for its
firmware layering, S-DEP-\* and S-CORE-\*).

| Path | What it is | Language |
|---|---|---|
| `daemon/` | Rust workspace (`crates/*`), `integrations/` (agent extensions), `tools/` (end-to-end tests) | Rust, TS, Python |
| `protocol/` | The public contract: `agentlink.cddl` (the base), `ext/*.cddl` (extensions), `transport/`, `vectors/{base,ext/<ns>}/`, `tools/`, `conformance/` | CDDL, Python |
| `examples/` | Starting points for a device: `device-ws/` (reference device over WebSocket), `device-template/` (a Rust device module) | Python, Rust |
| `docs/` | `design/` (ours), `research/` (ours), `conventions/` (this), `guide/` | Markdown |
| `issues/` | The shared work log, driven by `scripts/issue` | Markdown |
| `scripts/` | Repo-wide entry points run from the root: `issue`, `check` | sh, Python |
| `tools/` | Standalone developer tools with their own README: `lint/`, `linux/` | JS, C |

- **S-TOP-01** A new top-level directory needs a row in the `README.md` repository map and in this
  table, because an unlisted directory has no owner and no check. `checked: scripts/check structure`. Baseline: none.
- **S-DEV-01** Core has no `devices/` directory and reads no device. A device lives in its own
  repository with core as a git submodule (SPLIT.md D7); it depends on core, never the reverse. So
  nothing is tracked under `devices/`, no `Cargo.toml` path (a workspace member or a `path =`
  dependency) leaves the repository, and no code names a path under `devices/`. Docs (`*.md`) and
  `issues/` may, as history. A device's tools reach core through `$AGENTLINK_CORE_ROOT` (default: its
  `core/` submodule). `checked: scripts/check structure`. Baseline: none.

## Layering

### Daemon crates (Rust)

```text
   agentlinkd (main) ---------> agentlink-core --> agentlink-proto
                                      ^       \--> agentlink-keys
                                      |        \-> agentlink-delta
   agentlink-device-template ---------+-----------> agentlink-proto   (examples/device-template)
   agentlink (CLI) -> agentlink-proto      agentlink-hook   (no workspace deps)
```

A device's crates live in its own repository and depend on `agentlink-core` and `agentlink-proto`
through its `core/` submodule; `examples/device-template` is one, kept in core's workspace so core's
checks build it against every change to the API. Core's CLI runs a device's commands as
`agentlink-<name>` binaries found next to it or on `PATH`, as git runs `git-<name>`, so it links no
device crate.

- **S-CRATE-01** Leaf library crates (`agentlink-proto`, `agentlink-keys`, `agentlink-delta`) depend on
  no workspace crate. `checked: scripts/check structure` (reads each crate's `Cargo.toml`). Baseline: none.
  Two library crates are not leaves ([SPLIT.md](../design/SPLIT.md) §3.2): `agentlink-core`, the
  daemon's logic and the device seam (`DeviceModule`, `Transport`, `Link`), on the leaves; and a device
  module (`agentlink-device-template` here), on core's public API and `agentlink-proto` only, never on
  core's internals. The allowed edges are `CRATE_EDGES` in
  `scripts/check.d/structure.py`.
- **S-CRATE-02** Binary crates depend on library crates, never on another binary; `agentlinkd` and the
  `agentlink` CLI talk over IPC. `checked: cargo` (a binary crate cannot be a dependency) and
  `checked: scripts/check structure`. Baseline: none.
- **S-CRATE-03** `agentlink-hook` depends on no workspace crate. It stays tiny and fail-open, and it
  speaks JSON to the daemon socket, not the wire protocol. `checked: scripts/check structure`. Baseline: none.
- **S-CRATE-04** Workspace crate dependencies are declared through `[workspace.dependencies]`.
  `checked: scripts/check structure`. Baseline: none.

### Scripts and tools (Python, JS)

- **S-TOOL-01** A Python script is a single file run with `uv run` (inline PEP 723 dependencies) or
  `python3` (stdlib only). It never imports another component's Python; it may read other components'
  source files as data, as `protocol/tools/gen_names.py` reads the CDDL. `planned: phase 2`. Baseline: none.

## Where new code goes

S-NEW-01 (a watch screen), S-NEW-02 (a HAL operation) and S-NEW-05 (a board) are the StopWatch's,
on its own structure page.

- **S-NEW-03 Protocol message.** In this order: `protocol/agentlink.cddl` (names per
  [protocol.md](protocol.md)); `python3 protocol/tools/gen_names.py`; the symbolic vector in
  `protocol/tools/gen_vectors.py`, then regenerate `protocol/vectors/`; the hand-written types in
  `daemon/crates/agentlink-proto`; handling in `agentlink-core/src/device.rs`;
  `docs/design/PROTOCOL.md`. Each device then regenerates its codec from the pinned core and handles
  the message in its firmware. `checked: protocol vectors diff`.
- **S-NEW-04 Daemon feature.** A module `daemon/crates/agentlink-core/src/<feature>.rs`; its CLI side in
  `daemon/crates/agentlink/src/<feature>.rs`; an end-to-end test in `daemon/tools/<feature>_e2e.py`; a
  section in `daemon/README.md`. A new library crate only when the logic needs no daemon state, no
  async runtime and no IO (like `agentlink-keys`). `review`.
- **S-NEW-06 Tool or script.** Repo-wide entry point run from the root: `scripts/`. Helper for one
  component: `<component>/tools/`. Standalone tool with its own UI or server: `tools/<name>/` with a
  README. `review`.
- **S-NEW-07 Doc.** A design doc is `docs/design/<NAME>.md` (upper case, hyphens), started from
  [templates/design-doc.md](templates/design-doc.md) with the front matter in [docs.md](docs.md).
  Background research goes in `docs/research/`, a how-to for device authors in `docs/guide/`. Front matter: `checked: scripts/check docs (doc_meta.py)`; the
  rest `review`.
- **S-NEW-08 Device.** A repository of its own, from
  [Build a device](../guide/build-a-device.md): `examples/device-ws` for a device over WebSocket,
  `examples/device-template` for one with code in the daemon. Never a directory in core (S-DEV-01).
  `review`.

## Generated and derived files

- **S-GEN-01** A generated file is never edited by hand: change the generator or its input, rerun it,
  and commit both in one commit. `review`; `planned: phase 2` (regenerate-and-diff for each row below).
- **S-GEN-02** A generated file starts with a `GENERATED by <generator> from <input>. Do not edit.`
  line (or the generator's own banner) and is listed as `linguist-generated` in `.gitattributes`, so
  GitHub collapses its diff ([GitHub docs](https://docs.github.com/en/repositories/working-with-files/managing-files/customizing-how-changed-files-appear-on-github)).
  `checked: scripts/check structure` for the `.gitattributes` half (`.gitattributes` marks every row
  below `linguist-generated`); `review` for the marker line, which JSON files cannot carry. Baseline:
  none.
- **S-GEN-03** Formatters and linters skip generated files. `planned: phase 1`.

| Files | Generator (input) | Check today |
|---|---|---|
| `daemon/crates/agentlink-proto/src/{enums,messages}.rs`, the `MT` region of `protocol/tools/gen_vectors.py` | `python3 protocol/tools/gen_names.py` (the CDDL, PROTO-27); a device writes its C and JS names with `--cddl … --out-dir` | `checked: scripts/check protocol` (`--check`) |
| `protocol/vectors/**/*.json` | `uv run protocol/tools/gen_vectors.py` | `checked: protocol.yml` (regen + `git diff --exit-code`) |
| `daemon/crates/agentlink-keys/data/english.txt` | `data/build_lexicon.py` (a SCOWL checkout) | none (input not in the repo) |
| `protocol/fixtures/ota/{base,new}.bin`, `*.patch` | `uv run gen.py` in that directory (detools 0.53.1); `rust.patch` by `AGENTLINK_DELTA_REGEN=1 cargo test -p agentlink-delta` | `checked: cargo test -p agentlink-delta` |
| `daemon/Cargo.lock` | cargo | tool-maintained |

Hand-kept mirrors, not generated, that must move together: the `agentlink-proto` crate's bodies
(`body.rs`) with the CDDL (held together by the vectors).

## Directory READMEs

- **S-DOC-01** Every build unit (a top-level directory, a crate, an example, a standalone tool) has a `README.md`, or a row in the nearest README above it that names
  it: a table row whose first cell, or a list item whose first code span, is its path. A top-level
  directory's parent row is the `README.md` repository map. `checked: scripts/check structure`. Baseline: none.
- **S-DOC-02** A README says, in this order and briefly: what the directory is (one or two lines); how
  to build and test it (the exact commands, the same as its `scripts/check` area); a file or
  subdirectory → concern table; the dependency rules from this page that bind it, by ID; the generated
  files in it and their generators. `review`.
- **S-DOC-03** A README names paths and symbols rather than linking into source, and every path it
  names exists. `planned: phase 2` (offline link check, phase 1, plus a path-exists check).

## Per-component AGENTS.md

- **S-AGT-01** `daemon/` and `protocol/` have a short `AGENTS.md`, each with a `CLAUDE.md` containing
  `@AGENTS.md` as at the root. Each is at most about 40 lines: the `scripts/check` area to run, the
  three to five rules from this page that are easiest to break there (by ID), and where the design
  doc is. The root `AGENTS.md` stays the map. `review`.

## CODEOWNERS

- **S-OWN-01** Phase 2 adds `.github/CODEOWNERS`, advisory only: merges are local and need no review.
  It serves as a map of who answers for what. Last matching pattern wins, so broad paths come first.
  Every top-level directory gets an entry. `checked: scripts/check structure`. The file is `.github/CODEOWNERS`.

The proposed map uses roles. In the file each role becomes the maintainer's handle until there are
more people.

| Path | Role |
|---|---|
| `*` | maintainer |
| `protocol/`, `examples/`, `daemon/crates/agentlink-proto/`, `docs/design/PROTOCOL.md`, `docs/guide/` | protocol |
| `daemon/` | daemon |
| `daemon/integrations/`, `daemon/crates/agentlink-hook/` | host-integration |
| `scripts/`, `tools/`, `.github/`, `docs/conventions/` | tooling |
| `docs/design/`, `docs/research/`, `issues/` | maintainer |

## The structure check

`scripts/check structure` runs one Python stdlib script, `scripts/check.d/structure.py` (under a
second). Its rule table is at the top of the script, keyed by the IDs above; each finding prints
`path:line: S-ID message - how to fix`, and existing findings are counted in a baseline that may only
shrink ([README](README.md)): `scripts/check.d/baselines/structure.txt`, one `RULE-ID key` per line;
an entry that no longer occurs fails as stale, and `--update-baseline` rewrites the file. It verifies:

1. **Crates** (S-CRATE-01 to 04): each workspace member's `Cargo.toml` (no cargo needed), workspace
   edges only, against the allowed graph; a `path =` dependency is S-CRATE-04.
2. **Generated files** (S-GEN-02): each row of the table above is marked in `.gitattributes`
   (`git check-attr`). Not yet: the marker line (the names and vectors are diffed by
   `scripts/check protocol`).
3. **Maps and READMEs** (S-TOP-01, S-DOC-01, S-OWN-01): every top-level directory is in the
   `README.md` map, this page's Top level table and `CODEOWNERS`; every build unit has a README or a
   parent row. Not yet: every path named in a README exists (S-DOC-03).
4. **No device in core** (S-DEV-01): nothing under `devices/`, no `Cargo.toml` path out of the
   repository, and no code naming a path under `devices/`.
