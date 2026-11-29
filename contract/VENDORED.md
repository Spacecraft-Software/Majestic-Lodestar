<!--
SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
SPDX-License-Identifier: CC-BY-SA-4.0
-->

# contract/ — the vendored Product Contract corpus

The machine-readable half of the Majestic Product Contract that this build
is tested against, copied **byte-identical** from the Majestic specification
workspace. Never edit these files here: fix the upstream file, then
re-vendor with `tools/vendor-contract.sh <spec-checkout>`.

| Path | Upstream | What it is |
|---|---|---|
| `schemas/` | `schemas/` | 38 JSON Schemas, Draft 2020-12 |
| `vectors/` | `vectors/` | the golden vectors (hashline, reticle, anchor, snapshot, beehive, capability projection, operator-profile, operator-proto) |
| `sdd/requirements.json` | `sdd/index/requirements.json` | the generated requirement index (580 `MJ-*` requirements), the denominator `tools/progress.py` reads |

## Provenance

| Date | Upstream commit | Contract versions |
|---|---|---|
| 2026-11-28 | `f95c10e` | PRD #1 v1.74.0, Hashline Spec v1.13.0, Contract-Schemas v1.34.0 |
| 2026-11-29 | `8d3b47f` | PRD #1 v1.75.0 (Scribe command naming, MJ-SCR-0026..0028), Hashline Spec v1.13.0, Contract-Schemas v1.34.0 |
| 2026-11-29 | `3e3110f` | PRD #1 v1.75.1 (`@` + a word is never `ex`'s execute-buffer, MJ-SCR-0028), Hashline Spec v1.13.0, Contract-Schemas v1.34.0 |

`tools/gate.sh` proves the copy is still byte-identical when
`MAJESTIC_SPEC` names a checkout of the specification workspace.

## What is not vendored

`trace.toml` beside this file is **this build's own** requirement-to-evidence
map (Standard §21.3), not upstream data.
