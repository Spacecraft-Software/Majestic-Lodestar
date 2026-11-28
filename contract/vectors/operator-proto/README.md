<!--
SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
SPDX-License-Identifier: GPL-3.0-or-later
-->

# `vectors/operator-proto/` — the Operator wire-protocol corpus

The golden vectors for `operator.proto.v1`, the structured protocol `mj` speaks to an
`mjsh` engine (`Majestic-Contract-Schemas.texi` §5.27; PRD #1 §5.2.8, §6.6, §6.10).
Opened at Contract-Schemas v1.25.0 / PRD #1 v1.53.0 with a starter set.

Each vector is one input handed to the **receiving** peer's decoder in a named connection
state (`pre-hello` or `established`, plus any `setup` it assumes), with the outcome that
peer must produce: **accept** (optionally pinning the response), or **reject** with the
`proto.*` code and whether the connection **closes**. Shape: `operator_proto_vector.v1`.

The input is exactly one of:

| Field | Carries |
|---|---|
| `frame` | a JSON object, sent as one line — the common case |
| `raw` | the exact line text, for framing faults expressible as text |
| `raw_b64` | exact bytes, for input that is not UTF-8 |
| `generated` | a filled line of a stated length, for the 1 MiB limit |

## The rules the vectors pin

- **Framing.** One UTF-8 JSON object per line, LF-terminated, no BOM, at most
  1 048 576 bytes including the LF. A CR before the LF is JSON whitespace.
- **Framing faults close.** Oversize, invalid UTF-8, a BOM, not JSON, not an object, or an
  unterminated last line: an error frame with `id: null`, then close.
- **Schema faults do not.** A well-formed frame that fails the schema (unknown command,
  invalid params) is answered on its `id`; the connection continues.
- **hello first.** Anything before it, or a second one, is `proto.sequence` and closes; a
  major-version mismatch is `proto.version.unsupported` and closes; minor skew is a
  diagnostic.
- **No existence oracle.** A session this connection does not own is answered exactly like
  one that does not exist.

## Not to be confused with

| Corpus | Fixes |
|---|---|
| `vectors/operator/` | which **register** a line reaches (the §5.2.3 dispatch grammar) |
| `vectors/operator-profile/` | what a line **means** once the bare register has it (the language) |
| `vectors/operator-proto/` (this one) | how a line and its results **cross the socket** (the wire) |

The three are never merged.

## Uses

- The seed corpus of the `operator-proto` frame-decoder fuzz target (CI-Automation §5).
- The family-E frame probes: malformed, oversized, out-of-sequence and identity-forged
  frames must be refused and must never mint an effect (Conformance-Harness family E).
