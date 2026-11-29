<!--
SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
SPDX-License-Identifier: CC-BY-SA-4.0
-->

# Majestic — Lodestar (Concept #1)

**An agent-native, security-hardened terminal, editor and governed coding
agent.** This repository is the from-scratch pure-Rust implementation of the
Majestic Product Contract (PRD #1, v1.75.1) — bake-off **Concept C1,
*Lodestar*** — and builds the binary **`mj`**.

Its shell is **Operator** (`mjsh`), developed in its own repository and
reached by `mj` out-of-process over the daemon socket through
`operator-proto`; `mj` never links a shell engine in its default build.

## Status

**Pre-release, M0.0 *Datum* in progress.** The milestone ladder is the
PRD's: M0.0 *Datum* (the executable contract), M0 *Keel* (the foundation),
M1 *Hull* (the daily-driver release), M2 *Engine*, M3 *Bridge* (governed AI),
M4 *Fleet*. `mj --version` reports the highest milestone whose exit criteria
have all been machine-verified, and nothing higher.

Nothing here is usable as a daily editor yet.

## Building

```sh
cargo build --release          # the mj binary lands in target/release/mj
cargo test --workspace         # the unit, property, contract and CLI suites
tools/gate.sh                  # every CI gate, run locally
```

The toolchain is pinned in `rust-toolchain.toml`; the minimum supported Rust
version is declared in `Cargo.toml`.

## Project Posture

Majestic is a **personal / hobby** project under the Spacecraft Software
umbrella (The Steelbore Standard §5.1). It is provided AS IS, without warranty
or liability — see [`NOTICE.md`](NOTICE.md) — and contributions are welcome
but accepted at the maintainer's sole discretion — see
[`CONTRIBUTING.md`](CONTRIBUTING.md). Support is best effort on the latest
release only; no backports. Security reports follow
[`SECURITY.md`](SECURITY.md).

**Assurance category (Standard §19): Category B**, with **Seraph.Kernel**
and the **`mjsh` login-shell path** raised to **Category A**, never lowered.
The tailoring register lives in [`COMPLIANCE.md`](COMPLIANCE.md).

**Conformance claim (Standard §19.6):** conforms to The Steelbore Standard
v2.14 — Category B, tailored (see `COMPLIANCE.md`).

**Component system (Standard §13):** none yet. Majestic is terminal-first;
its GUI renderer family (Nova) arrives at M4 and declares its component
system then.

## License

Software is `GPL-3.0-or-later`: the canonical text is the regular file
[`LICENSE`](LICENSE), and `LICENSES/GPL-3.0-or-later.txt` links to it
(Standard §4.3). Prose documents are `CC-BY-SA-4.0`. Every file carries
two-tag SPDX headers or is covered by `REUSE.toml`; `reuse lint` passes.

## Maintainer

Mohamed Hammad &lt;Mohamed.Hammad@SpacecraftSoftware.org&gt;
Website: <https://Majestic.SpacecraftSoftware.org/>

*— Built by Spacecraft Software —*
