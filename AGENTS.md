<!--
SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
SPDX-License-Identifier: CC-BY-SA-4.0
-->

# AGENTS.md — Majestic (Lodestar, Concept C1)

The authoritative context file for any coding agent working in this repository
(Standard §5.7), and the only one: there is no `CLAUDE.md`. Claude-specific
notes sit in their own section at the end.

## What this is

The from-scratch pure-Rust implementation of the Majestic Product Contract —
bake-off **Concept C1, *Lodestar*** — building the binary **`mj`**. It was
started on 2026-11-28 against **PRD #1 v1.74.0**. Earlier Majestic builds
(Majestic-Fable-C1, Majestic-Rust-Fable, Majestic-Rust-Steel, majestic4) are
**donors**: read them, borrow from them, copy from them where the code still
matches the current contract — but every crate here is written anew and every
borrowed piece is re-checked against the current PRD before it lands.

**Assurance category: Category B**, with **Seraph.Kernel** and the **`mjsh`
login-shell path** raised to **Category A**, never lowered (`COMPLIANCE.md`).

## Authority order

1. PRD #1 (`Majestic-PRD-01-Rust.texi`) in the Majestic specification
   workspace, and through it The Steelbore Standard where that is stricter.
2. The Tier-1 contracts and Frozen schemas: Contract-Schemas, Hashline,
   Headless-Surface, Security-Posture, Conformance-Harness, CI-Automation.
3. The accepted ADRs in PRD #1 Appendix A.
4. This file and the code.

A disagreement between the code and the contract is a defect in the code. A
disagreement between the PRD and a vendored schema or vector is a **failing
test**, never a comment.

## The contract corpus (`contract/`)

`contract/schemas/` and `contract/vectors/` are byte-identical copies of the
specification workspace's `schemas/` and `vectors/`; `contract/VENDORED.md`
records the commit they were taken from. Never edit them here: fix the
upstream file, then re-vendor. The `contract` test crate validates every
vector against its schema and runs every applicable vector against the
implementation; it is the M0.0 in-repo Touchstone equivalent, and the
milestone-exit documents call it exactly that — never "passes Touchstone".

## Commands

```sh
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
tools/gate.sh            # every gate: fmt, clippy, tests, deny, reuse, CRLF, lints
tools/gate.sh --quick    # fmt + clippy + tests only
```

## Invariants that bite

- **No `unsafe`.** `unsafe_code = "forbid"` is a workspace lint. An exception
  is a documented, reviewed, narrowly scoped module (PRD #1 §6.1) — none
  exists today.
- **No panic on a fallible path.** No `unwrap`/`expect` on input, I/O, or
  anything an agent sends; those return the error envelope. `expect` is for
  programming bugs only, with the invariant in its message.
- **No tokio in the core** (ADR-003). Executors are `smol`/`async-task`
  lineage in `trainman`.
- **The interactive path is bounded** (PRD #1 §5.11): no fsync, network I/O,
  blocking subprocess, full-buffer reparse, or lock held across I/O on the
  keypress-to-paint path; no operation whose cost grows with the bytes before
  the visible window.
- **An acknowledged mutation is journaled first.** Any surface that tells a
  caller a mutation succeeded has pushed its journal record across the
  process boundary before the reply (MJ-STR-0007).
- **What a line is** (Hashline v1.13.0 §3): a terminator ends a line and never
  starts one. `""` has no lines; `"\n"` is one empty line; `"a\n"` is one
  line. The hashline listing never shows a phantom line after a final
  terminator. Line `0` (`0:af1349b9f5f9`) is accepted only by `insert_after`
  and only while the buffer is empty.
- **The tagged listing is `LINE:TAG` + two spaces + text** — never a tab.
- **No bare hex colors and no literal icon glyphs in UI logic.** Colors go
  through the named `steelbore` theme tokens, icons through semantic tokens.
- **Timestamps are ISO 8601 UTC with a `Z` suffix** everywhere (`jiff`).
- **The identity is single-sourced** in `mj/src/ident.rs`; the banner, the
  JSON version output and the adapter `hello` must agree, and a disagreement
  is a failing test.

## Change workflow

Branch → signed commits → pull request → `oc-glm-review` (plus
`oc-glm-security` for changes touching sandboxing, secrets, the socket,
downloads, or `unsafe`) → fix or decline each finding in the pull request →
squash-merge on a green `tools/gate.sh` → delete the branch. Never push to
`main`; never force-push.

## Progress

Progress is read off the requirement set, not estimated: `contract/trace.toml`
maps each `MJ-*` requirement identifier from the specification's SDD index to
the tests that verify it, and `tools/progress.py` prints the Standard §17.1
block from it.

## Claude Code

Only Claude Code acts on this section; other harnesses can skip it.

### Skills to load

- **`microsoft-rust-guidelines`** before writing or modifying any `.rs` file,
  then **`spacecraft-rust-guidelines`** for concurrency or latency work.
- **`spacecraft-steelbore-standard`** governs everything here.
- **`spacecraft-cli-standard`** and **`spacecraft-agentic-cli`** for the `mj`
  CLI surface; **`spacecraft-tui-protocols`** for Penumbra's terminal
  protocols; **`steelbore-color-palette`** before any theme token work;
  **`spacecraft-accessibility-support`** for the accessible mode.
- **`spacecraft-missing-pkg`** when a tool is missing — never `sudo`.

### Reviews

Run the `oc-glm-review` agent on each committed branch before merging, and
`oc-glm-security` as well for sensitive changes.
