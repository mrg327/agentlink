---
status: accepted
owner: conventions
issue: 20261122-db53
last_reviewed: 2026-11-22
---

# Rust: the `daemon/` workspace

How Rust is written in `daemon/`. Issue 20261122-db53 (phase 0). We follow the
[Rust API Guidelines](https://rust-lang.github.io/api-guidelines/checklist.html), the official
[Rust Style Guide](https://doc.rust-lang.org/style-guide/) through rustfmt, and clippy. On top of them
we adopt Microsoft's [Pragmatic Rust Guidelines](https://microsoft.github.io/rust-guidelines/) lint
table and its `#[expect(..., reason)]` rule. This page lists only our choices and deltas, so read the
upstream guides for everything else.

Each rule ends with how it is checked: `checked: <tool>`, `review`, or `planned: phase N`
([README](README.md#how-a-rule-becomes-enforced)). CI (`.github/workflows/daemon.yml`) runs
`cargo test --workspace` on Linux, macOS and Windows, and `scripts/check.d/lint_rust.py` (clippy with
the [lint table](#8-lint-table), against a baseline that only shrinks) once for all three targets.
`cargo fmt --check` runs in `scripts/check format`.

## 1. Base

- **RS-1. Format with rustfmt defaults.** There is no `rustfmt.toml`, and we keep it that way. The
  default `max_width = 100` already matches the 100-column C limit and Google's Rust guide. Use
  `#[rustfmt::skip]` only for hand-aligned tables or generated code. `checked: cargo fmt --check`
- **RS-2. Clippy's default groups are clean.** `clippy::all` (correctness, suspicious, style,
  complexity, perf) gives no warnings in the workspace beyond the baseline. `checked: scripts/check lint (lint_rust.py, baseline 765)`
- **RS-3. Follow the API Guidelines checklist.** These are the sections that matter most here:
  - Naming: **C-CASE** (RFC 430 casing), **C-CONV** (`as_` is free and borrowed, `to_` is costly,
    `into_` consumes), **C-GETTER** (no `get_` prefix), **C-ITER** / **C-ITER-TY**,
    **C-WORD-ORDER**.
  - Interoperability: **C-COMMON-TRAITS** (derive `Debug`, `Clone`, `PartialEq`, `Eq`, `Default`
    where they make sense), **C-GOOD-ERR**, **C-DEBUG**.
  - Type safety: **C-NEWTYPE**, **C-CUSTOM-TYPE** (an enum instead of a `bool` or `Option`
    argument), **C-STRUCT-PRIVATE** in library crates.
  - Docs: **C-CRATE-DOC**, **C-FAILURE** (`# Errors`, `# Panics`, `# Safety`),
    **C-QUESTION-MARK**, **C-LINK**.
  - We skip C-METADATA, C-RELNOTES, C-HTML-ROOT and C-STABLE, as Fuchsia does: nothing here is
    published to crates.io.

  `review`; partly `checked: scripts/check lint (lint_rust.py, baseline 765)` (pedantic covers some of C-CONV and C-GETTER)
- **RS-4. Names are short and say what the thing is.** Use at most two short words, and don't repeat
  the module name (`focus::Error`, not `focus::FocusError`, in new code). Avoid `Manager`,
  `Service` and `Factory` (Microsoft M-SHORT-NAMES, M-WEASEL-WORDS). Constructors are `new`, and
  `try_new` when they return `Result`. Spell the protocol's words the way
  [glossary.md](glossary.md) and [protocol.md](protocol.md) do. `review`

```rust
// bad                                  // good
fn get_battery(&self) -> u8             fn battery(&self) -> u8
fn send(msg: &Msg, urgent: bool)        fn send(msg: &Msg, prio: Prio)
struct SessionManager { .. }            struct Registry { .. }
```

## 2. Crate layout and dependency direction

The workspace is eight crates under `daemon/crates/` (Microsoft M-CRATES-FLAT-FOLDER). Shared versions
and metadata live in the root `daemon/Cargo.toml` (`[workspace.package]`,
`[workspace.dependencies]`). The edition is 2021 and the MSRV is 1.88.

| Crate | Kind | Role | Internal deps |
|---|---|---|---|
| `agentlink-proto` | lib | Wire protocol types and CBOR codec, mirroring `protocol/agentlink.cddl` | none |
| `agentlink-keys` | lib | Gesture-typing (SHARK2) decoder for the round keyboard | none |
| `agentlink-delta` | lib | Applies detools sequential firmware patches (bsdiff + heatshrink) | none |
| `agentlink-hook` | bin | Tiny shim run by agent hooks; forwards hook JSON to the daemon and never blocks | none |
| `agentlink` | bin | CLI: status, trace, decode, hooks, device, OTA, remotes | proto |
| `agentlink-core` | lib | Core agentlink: session registry, hook IPC, the protocol host, trace, and the device seam (`DeviceModule`, `Transport`, `Link`) | proto, keys, delta |
| `agentlink-stopwatch` | lib | The M5 StopWatch's device module: USB, BLE, pairing, trust, OTA, power, bench, glyph filter | core, proto, delta |
| `agentlinkd` | bin | The daemon: a thin main that runs core with the device modules built in (`stopwatch` feature) | core, stopwatch |

The allowed direction is **binaries → libraries, never the reverse**, and library → library only for
the device seam ([SPLIT.md](../design/SPLIT.md) §3.2): core on the leaves, a device module on core's
public API and the leaves, so a device can live in its own repository and core never depends on it:

```text
agentlinkd ──► agentlink-stopwatch ──► agentlink-core ──► agentlink-proto ◄── agentlink
     └───────────────────────────────►       │      ├──► agentlink-keys
                                             └──────┴──► agentlink-delta
agentlink-hook (no internal deps)
```

- **RS-5. `agentlink-proto`, `agentlink-keys` and `agentlink-delta` depend on no workspace crate.**
  Each is a leaf that can be tested, fuzzed or reused alone. `planned: phase 2` (a
  `cargo metadata` assertion in the structure check)
- **RS-6. `agentlink-hook` depends on no workspace crate, and has only `serde_json` and
  platform deps.** It runs on every agent hook, so it must start fast and stay tiny. Adding a
  dependency to it needs a reason in the issue. `planned: phase 2`
- **RS-7. No binary crate depends on another binary crate.** Code that two binaries share moves
  into a library crate, or into `agentlink-proto` if it is protocol. `planned: phase 2`
- **RS-8. Refer to sibling crates through `[workspace.dependencies]`** (`agentlink-keys.workspace =
  true`), not `path = "../…"` (M-CRATES-IN-WORKSPACE). `review`; `checked: scripts/check structure`
  (S-CRATE-04)
- **RS-9. A new crate goes under `daemon/crates/`, is named `agentlink-<word>`, inherits
  `version`, `edition` and `license` from the workspace, and has a one-line `description`.** Its
  row goes into the table above and into [structure.md](structure.md). `review`

## 3. Modules, files and tests

This is what the code does today, written down so new code matches.

- **RS-10. A module is a file: `foo.rs`, with children in `foo/`.** Don't add new `mod.rs` files.
  `agentlink-core/src/focus/mod.rs` is the one existing exception, and moves to `focus.rs` when that
  module is next touched. `review`
- **RS-11. Binary crates declare their modules in `main.rs`, library crates in `lib.rs`.**
  `agentlinkd`'s main is thin: the daemon's code is in `agentlink-core`, whose modules are private
  except the documented public API (RS-14). `review`
- **RS-12. Unit tests sit at the bottom of the file they test, in `#[cfg(test)] mod tests`**
  (53 files do this today). Cross-module and end-to-end tests go in `tests/` (`agentlinkd/tests/
  smoke.rs`, `agentlink-keys/tests/gate.rs`, `agentlink-proto/tests/vectors.rs`). Tools that are run
  by hand go in `examples/`. `review`
- **RS-13. Every file starts with `//!` saying what it is for** in one to three lines, and why if
  that is not obvious. Most files already do (see `pointer.rs`). `review`; in library crates also
  `missing_docs` (RS-31)
- **RS-14. Keep `pub` narrow.** Use `pub(crate)` for items shared inside a crate. Library crates
  re-export their API from `lib.rs`, and each item has one public path (M-SINGLE-ITEM-PATH).
  `review`

## 4. Errors

- **RS-15. Library crates return a typed error built with `thiserror`.** These are `proto`, `keys`
  and `delta`. The error is an enum when callers need to match on the cause, otherwise a struct. It
  implements `std::error::Error` and `Display`, and keeps its source with `#[source]` (C-GOOD-ERR).
  Never return `Result<_, String>` from a library. `review`; `planned: phase 3`
- **RS-16. Binary crates use `anyhow::Result` at the edges**, which means `main`, command handlers
  and task loops. Add context with `.context("what we were doing")`. One error style per binary
  (M-APP-ERROR). `review`
- **RS-17. Inside a binary, a module whose callers match on the cause gets its own error enum.**
  `pointer::PointerError` and `focus::FocusError` are the model. A module whose callers only log the
  error uses `anyhow`. New code does not add `Result<_, String>`. `review`
- **RS-18. Don't swallow errors silently.** `let _ = fallible();` and `.ok();` need a comment that
  says why ignoring is right (for example, "best effort: the window may be gone"). `review`

```rust
// bad: a library error the caller cannot match on
pub fn apply_patch(base: &[u8], patch: &[u8]) -> Result<Vec<u8>, String>
// good
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("patch ends early")] Truncated,
    #[error("patch reads outside the base image")] OutOfBounds,
}
```

Where we are today: no crate depends on `thiserror`. `agentlink-delta` (`Error(&'static str)`) and
`agentlink-keys` (`layout::Error`) implement `std::error::Error` by hand. `agentlink-proto` re-exports
`minicbor`'s error types as `DecodeError` and `EncodeError`, which is acceptable because they are
already typed errors. `agentlinkd` has 27 functions that return `Result<_, String>`. Moving to
`thiserror` is a baseline item, done crate by crate when each crate is touched. It does not block
CI.

## 5. Panics

A panic in `agentlinkd` takes down the link to the watch for every session, so we treat it as a bug
(Microsoft M-PANIC-IS-STOP, M-PANIC-ON-BUG).

- **RS-19. No `unwrap()` and no `expect()` outside tests.** Use `?`, `ok_or`, `let … else`,
  `unwrap_or` / `unwrap_or_default`, or a `match`. `checked: scripts/check lint (lint_rust.py, baseline 142)` (`clippy::unwrap_used` 128,
  `clippy::expect_used` 14)
- **RS-20. Tests may unwrap and expect.** `daemon/clippy.toml` carries:

  ```toml
  allow-unwrap-in-tests = true
  allow-expect-in-tests = true
  allow-panic-in-tests = true
  allow-indexing-slicing-in-tests = true
  ```

  `checked: daemon/clippy.toml`
- **RS-21. A justified exception uses `#[expect]` with a reason**, on the smallest item that
  needs it, never `#[allow]`. If the reason goes away, `#[expect]` warns that it is no longer
  needed. `checked: scripts/check lint (lint_rust.py, baseline 57)` (`clippy::allow_attributes` 28,
  `clippy::allow_attributes_without_reason` 29)

  ```rust
  #[expect(clippy::expect_used, reason = "the regex is a literal; a bad one is a build-time bug")]
  static TITLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+ ").expect("valid regex"));
  ```

- **RS-22. Mutex poisoning is not a reason to unwrap.** Most of today's unwraps are `.lock()
  .unwrap()` (69 of the 105 in `agentlinkd`). New code uses `.lock().unwrap_or_else(PoisonError::
  into_inner)` or the crate's small `lock()` helper once one exists. Converting the existing calls is
  a mechanical baseline item. `review`; counted in `clippy::unwrap_used` (RS-19)
- **RS-23. `panic!`, `unreachable!`, `todo!` and `unimplemented!`.** `todo!` and `unimplemented!`
  never reach `main` (`clippy::todo`, `clippy::unimplemented` at deny, `checked: scripts/check lint (lint_rust.py, baseline 0)`).
  `unreachable!` is allowed for a state the types cannot rule out, and carries a message that says
  why it cannot happen. An explicit `panic!` is allowed only for a broken invariant, with the values
  in the message (M-PANIC-MESSAGE). `review`
- **RS-24. Indexing and slicing (`v[i]`, `&b[a..c]`) are allowed when the bound has just been
  checked or is fixed by the type** (a `[u8; 16]` indexed by a constant). Data that comes from the
  watch, the hook or a file uses `get()` and returns an error. We do not enable
  `clippy::indexing_slicing` workspace-wide because it is too noisy for codec loops, but
  `agentlink-proto` and `agentlink-delta`, which parse untrusted bytes, may turn it on locally.
  `review`
- **RS-25. Arithmetic on lengths and offsets that come from outside uses `checked_*`** (as
  `agentlink-delta` already does), so a crafted patch or frame cannot overflow. `review`

## 6. Unsafe

`unsafe` exists only for OS calls: CoreGraphics and `SendInput` in `agentlink-core/src/pointer.rs`, Win32
in `agentlink-core/src/focus/windows_terminal.rs` and `agentlink-hook/src/main.rs`, and `libc::kill` in
`agentlink-core/src/keepawake.rs`.

- **RS-26. `proto`, `keys`, `delta` and `agentlink` forbid unsafe** with `#![forbid(unsafe_code)]`
  in their crate root (`tests/` may use `libc` for timing, under `#[expect(unsafe_code, reason)]`).
  `checked: rustc`
- **RS-27. In `agentlinkd` and `agentlink-hook`, unsafe lives only in OS-binding modules**, which
  carry `#![expect(unsafe_code, reason = "…")]` at the top of the module (`pointer::mac`,
  `pointer::win`, `focus::windows_terminal`), or `#[expect]` on the one function when the module is
  mostly safe code (`keepawake`, `agentlink-hook`'s `process_table`). Workspace
  `unsafe_code = "deny"`: `checked: scripts/check lint (lint_rust.py, baseline 0)`
- **RS-28. Every `unsafe` block has a `// SAFETY:` comment just above it** that says why the call
  is sound. Every `unsafe fn` has a `# Safety` doc section, and its body still wraps each unsafe
  operation in an `unsafe` block. `checked: scripts/check lint (lint_rust.py, baseline 5)` (`clippy::undocumented_unsafe_blocks` 2,
  `unsafe_op_in_unsafe_fn` 3)
- **RS-29. Wrap unsafe in a small safe function**, so callers never write `unsafe` themselves.
  `review`

## 7. Docs

- **RS-30. Every library crate starts `lib.rs` with `//!` crate docs**: one sentence saying what the
  crate is and where it sits, then a short example (C-CRATE-DOC). `proto`, `keys` and `delta`
  already have crate docs. `review`
- **RS-31. Every `pub` item in a library crate has `///` docs.** The first line is a summary of
  about 15 words or fewer (M-FIRST-DOC-SENTENCE), and the comment says what the code does not.
  `checked: scripts/check lint (lint_rust.py, baseline 59)` (`#![warn(missing_docs)]` in each library's `lib.rs`)
- **RS-32. A `pub fn` that returns `Result` has `# Errors`, and one that can panic has
  `# Panics`.** `unsafe fn` has `# Safety`. `checked: scripts/check lint (lint_rust.py, baseline 6)` (pedantic
  `missing_errors_doc` 5, `missing_panics_doc` 1; `missing_safety_doc` is on by default)
- **RS-33. Examples in docs are doc tests that compile and run, and use `?` instead of `unwrap`**
  (C-QUESTION-MARK). `checked: cargo test --workspace` (runs doc tests)
- **RS-34. Link related items with intra-doc links** (`` [`Envelope::from_bytes`] ``) rather than
  bare names (C-LINK). `review`; `planned: phase 4` (`cargo doc` with
  `-D rustdoc::broken_intra_doc_links`)
- **RS-35. No design essays or work logs in doc comments.** Design goes in `docs/design/`, and
  history goes in commits and issues (M-NO-META-DESIGN-DOCUMENTATION). `review`

## 8. Lint table

This is `[workspace.lints]` in `daemon/Cargo.toml`, and each crate opts in with
`[lints] workspace = true`. It is Microsoft's
[M-STATIC-VERIFICATION](https://microsoft.github.io/rust-guidelines/guidelines/universal/) table, plus
our panic, unsafe and doc lints, and minus the pedantic lints that fight this codebase. Existing
hits are counted per lint and file in a baseline that only shrinks (see [Lint
baseline](#lint-baseline)).

```toml
[workspace.lints.rust]
ambiguous_negative_literals = "warn"
missing_debug_implementations = "warn"
redundant_imports = "warn"
redundant_lifetimes = "warn"
trivial_numeric_casts = "warn"
unsafe_op_in_unsafe_fn = "warn"
unused_lifetimes = "warn"
unsafe_code = "deny"            # OS-binding modules opt out with #![expect(unsafe_code, reason = "…")]
# missing_docs: set per library crate with #![warn(missing_docs)] in lib.rs (phase 4); a workspace
# setting would also hit the three binaries, whose items are not an API.

[workspace.lints.clippy]
# groups, overridden by the single lints below
all = { level = "warn", priority = -1 }
pedantic = { level = "warn", priority = -1 }
cargo = { level = "warn", priority = -1 }
# pedantic lints that cost more than they give here
module_name_repetitions = "allow"   # existing names; RS-4 covers new ones in review
must_use_candidate = "allow"
missing_fields_in_debug = "allow"
cast_possible_truncation = "allow"  # wire and pixel maths; we review casts instead
cast_sign_loss = "allow"
cast_precision_loss = "allow"
cast_possible_wrap = "allow"
too_many_lines = "allow"            # function size is a review rule, not a lint, for Rust
similar_names = "allow"
# cargo lints that do not fit an unpublished workspace
cargo_common_metadata = "allow"
multiple_crate_versions = "allow"
# panics (RS-19, RS-23); tests are exempt through daemon/clippy.toml
unwrap_used = "warn"
expect_used = "warn"
todo = "deny"
unimplemented = "deny"
dbg_macro = "warn"
# unsafe (RS-28)
undocumented_unsafe_blocks = "warn"
unnecessary_safety_comment = "warn"
unnecessary_safety_doc = "warn"
# overrides must say why (RS-21)
allow_attributes = "warn"
allow_attributes_without_reason = "warn"
# Microsoft's restriction picks
as_pointer_underscore = "warn"
assertions_on_result_states = "warn"
clone_on_ref_ptr = "warn"
deref_by_slicing = "warn"
disallowed_script_idents = "warn"
empty_drop = "warn"
empty_enum_variants_with_brackets = "warn"
empty_structs_with_brackets = "warn"
fn_to_numeric_cast_any = "warn"
if_then_some_else_none = "warn"
map_err_ignore = "warn"
redundant_type_annotations = "warn"
renamed_function_params = "warn"
semicolon_outside_block = "warn"
unneeded_field_pattern = "warn"
unused_result_ok = "warn"
too_long_first_doc_paragraph = "warn"
literal_string_with_formatting_args = "allow"
```

Notes:

- `nursery` stays off, because its lints are still being developed.
- `restriction` is never enabled as a group (the clippy README says so). Lints from it are picked
  one at a time, as above.
- Clippy runs with `--all-targets`, so tests, examples and build scripts are linted too. That is
  safe because `clippy.toml` exempts tests from the panic lints.
- Each `#[allow]` that exists today becomes an `#[expect(..., reason = "…")]` as its file is
  touched; they are in the baseline under `clippy::allow_attributes`.

### Lint baseline

`scripts/check.d/lint_rust.py` (run by `scripts/check lint` and the `clippy` job of
`.github/workflows/daemon.yml`) runs `cargo clippy --workspace --all-targets --message-format=json`
in `daemon/` for `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin` and `x86_64-pc-windows-msvc`, and
counts each finding once per lint and file, whichever targets report it. It compares the counts with
`scripts/check.d/baselines/lint_rust.txt` (`RULE<TAB>path<TAB>count`). It fails on:

- a compile error or a deny-level lint, which is never baselined;
- a new (lint, file) pair, or a count that went up, and it prints those findings. This replaces
  `cargo clippy -- -D warnings`;
- a count that went down: run `python3 scripts/check.d/lint_rust.py --update-baseline` and commit
  the smaller baseline with the fix.

Why all three targets in one run: about 40 `cfg(target_os)` blocks mean each OS compiles different
code, and some warnings exist on one OS only (25 `dead_code`, 3 `unused_imports` and the
`unsafe_op_in_unsafe_fn` hits are Windows-only). Cross-checking all three from one host keeps a
single exact baseline, the same on every machine. `cargo clippy` does not link, so it needs only the
targets' standard libraries: `rustup target add aarch64-apple-darwin x86_64-pc-windows-msvc`.
The lint set changes with the clippy version, so the script needs clippy 0.1.95 (Rust 1.95) and CI
pins `dtolnay/rust-toolchain@1.95.0`. Raising the pin means re-running `--update-baseline`. Build
output goes to `$CARGO_TARGET_DIR`, or `~/.cache/agentlink-check/cargo-lint` (honouring
`XDG_CACHE_HOME`).

Baseline on 2026-11-22: 765 findings in 310 (lint, file) pairs, by crate `agentlinkd` 526,
`agentlink` 100, `agentlink-keys` 54, `agentlink-proto` 42, `agentlink-hook` 25, `agentlink-delta` 18.

| Lint | Findings | Files |
|---|--:|--:|
| `clippy::unwrap_used` | 128 | 25 |
| `clippy::clone_on_ref_ptr` | 85 | 14 |
| `missing_docs` | 59 | 9 |
| `clippy::doc_markdown` | 54 | 22 |
| `clippy::cast_lossless` | 36 | 7 |
| `clippy::allow_attributes_without_reason` | 29 | 13 |
| `clippy::allow_attributes` | 28 | 13 |
| `clippy::assertions_on_result_states` | 25 | 13 |
| `dead_code` | 25 | 9 |
| `clippy::redundant_closure_for_method_calls` | 23 | 17 |
| `clippy::unreadable_literal` | 20 | 7 |
| `clippy::duration_suboptimal_units` | 19 | 10 |
| `clippy::format_push_string` | 19 | 5 |
| `clippy::ignored_unit_patterns` | 15 | 7 |
| `clippy::map_unwrap_or` | 15 | 10 |
| `clippy::expect_used` | 14 | 7 |
| `clippy::many_single_char_names` | 13 | 8 |
| `clippy::semicolon_outside_block` | 13 | 8 |
| `clippy::needless_pass_by_value` | 12 | 11 |
| `clippy::wildcard_imports` | 10 | 6 |
| `clippy::items_after_statements` | 9 | 6 |
| `clippy::map_err_ignore` | 9 | 5 |
| `clippy::borrow_as_ptr` | 8 | 4 |
| `clippy::renamed_function_params` | 8 | 7 |
| `clippy::semicolon_if_nothing_returned` | 8 | 3 |
| `clippy::deref_by_slicing` | 7 | 5 |
| `clippy::assigning_clones` | 6 | 3 |
| `clippy::match_same_arms` | 6 | 4 |
| `clippy::missing_errors_doc` | 5 | 3 |
| `clippy::single_match_else` | 5 | 5 |
| `clippy::default_trait_access` | 4 | 2 |
| `clippy::needless_continue` | 4 | 4 |
| `clippy::ignore_without_reason` | 3 | 3 |
| `clippy::unnecessary_wraps` | 3 | 3 |
| `unsafe_op_in_unsafe_fn` | 3 | 1 |
| `unused_imports` | 3 | 3 |
| `clippy::checked_conversions` | 2 | 2 |
| `clippy::float_cmp` | 2 | 1 |
| `clippy::option_option` | 2 | 1 |
| `clippy::ref_option` | 2 | 1 |
| `clippy::struct_field_names` | 2 | 2 |
| `clippy::too_long_first_doc_paragraph` | 2 | 1 |
| `clippy::undocumented_unsafe_blocks` | 2 | 2 |
| `clippy::unnested_or_patterns` | 2 | 2 |
| `missing_debug_implementations` | 2 | 2 |
| `clippy::decimal_bitwise_operands` | 1 | 1 |
| `clippy::drop_non_drop` | 1 | 1 |
| `clippy::enum_glob_use` | 1 | 1 |
| `clippy::format_collect` | 1 | 1 |
| `clippy::if_not_else` | 1 | 1 |
| `clippy::manual_let_else` | 1 | 1 |
| `clippy::manual_midpoint` | 1 | 1 |
| `clippy::missing_panics_doc` | 1 | 1 |
| `clippy::needless_raw_string_hashes` | 1 | 1 |
| `clippy::range_plus_one` | 1 | 1 |
| `clippy::unnecessary_safety_comment` | 1 | 1 |
| `clippy::unused_async` | 1 | 1 |
| `clippy::unused_result_ok` | 1 | 1 |
| `clippy::unused_self` | 1 | 1 |
| **Total** | **765** | **310** |

## Where the code stands today

Measured 2026-11-22 on branch `conventions` with rustc/clippy 1.95.

**How measured.** We ran `cargo clippy --workspace --message-format=short -- -W clippy::unwrap_used
-W clippy::expect_used -W clippy::panic -W clippy::todo -W clippy::unimplemented
-W clippy::indexing_slicing -W missing_docs -W clippy::undocumented_unsafe_blocks
-W clippy::missing_errors_doc -W clippy::missing_panics_doc`, with `CARGO_TARGET_DIR` set to a
scratch directory, and counted unique `file:line:col` warnings per crate and lint. This is CI's
invocation, without `--all-targets`, so `#[cfg(test)]` modules, `tests/` and `examples/` are left
out, which is exactly the scope of RS-19. Build scripts are included (`agentlinkd/build.rs`
accounts for 2 of its unwraps). As a cross-check, a grep of `.unwrap()` / `.expect(` in `src/`
up to each file's first `#[cfg(test)]` gives similar totals (105 / 11). It overcounts in
`agentlink`, where some test helpers sit outside the test module. `unsafe` was counted by grep
for `unsafe {` and `unsafe … fn`.

| Crate | `unwrap_used` | `expect_used` | `indexing_slicing` (index + slice) | `missing_docs` | `missing_errors_doc` | `missing_panics_doc` | `unsafe` blocks | `undocumented_unsafe_blocks` |
|---|--:|--:|--:|--:|--:|--:|--:|--:|
| `agentlink-proto` | 0 | 0 | 7 (4 + 3) | 23 | 2 | 0 | 0 | 0 |
| `agentlink-keys` | 2 | 0 | 55 (54 + 1) | 35 | 2 | 1 | 0 | 0 |
| `agentlink-delta` | 1 | 1 | 37 (23 + 14) | 1 | 1 | 0 | 0 | 0 |
| `agentlink-hook` | 0 | 0 | 30 (28 + 2) | n/a (bin) | 0 | 0 | 1 | 0 |
| `agentlink` | 0 | 3 | 132 (124 + 8) | n/a (bin) | 0 | 0 | 0 | 0 |
| `agentlinkd` | 105 | 9 | 163 (129 + 34) | n/a (bin) | 0 | 0 | 15 + 1 `unsafe fn` | 1 |
| **Total** | **108** | **13** | **424** | **59** | **5** | **1** | **17** | **1** |

`clippy::panic`, `clippy::todo` and `clippy::unimplemented` report nothing. The only unsafe block
without a `// SAFETY:` comment is the second `libc::kill` at `agentlink-core/src/keepawake.rs:325`.
`missing_docs` applies only to library crates, because binaries export nothing. The 424 indexing
hits are why RS-24 keeps `indexing_slicing` out of the workspace table.

What this means for phase 3:

- The panic baseline is 121 sites, and 69 of them are `Mutex::lock().unwrap()` in `agentlinkd`
  (RS-22), so it can shrink quickly.
- Library crates can ban unwrap and expect almost at once (4 sites).
- `missing_docs` on the three library crates is 59 items.

Other baseline items:

- No crate depends on `thiserror`. There are two hand-written library errors (`delta`, `keys`) and 27
  `Result<_, String>` functions in `agentlinkd` (RS-15, RS-17).
- `agentlinkd` refers to `agentlink-keys` and `agentlink-delta` by path, not through
  `[workspace.dependencies]` (RS-8).
- One `mod.rs` (`agentlink-core/src/focus/mod.rs`) (RS-10).
- 8 `#[allow]` attributes, of which 3 have a reason comment (RS-21).
- `daemon/clippy.toml` and `[workspace.lints]` landed in phase 3 (section 8); the table above was
  measured before them, with tests left out, so its numbers differ from the lint baseline.
