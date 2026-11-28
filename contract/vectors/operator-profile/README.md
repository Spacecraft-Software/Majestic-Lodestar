<!--
SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
SPDX-License-Identifier: GPL-3.0-or-later
-->

# `vectors/operator-profile/` — the Operator Language Profile conformance oracle

This corpus is what makes **"Nu-compatible" machine-decidable**. It is the conformance
oracle for `operator.profile.v1`, the Operator Language Profile (PRD #1 §5.2.8, §5.16,
ADR-031/ADR-032; `Majestic-Contract-Schemas.texi` §5.26).

A concept claiming Nu-compatibility **MUST pass the whole corpus, for every profile
version it declares**. The claim is decided by a test run, not by a reviewer comparing
prose: a failing vector is a failing claim, and **accepting *more* than the profile fails
it just as squarely as accepting less**.

The profile — not Nushell — is the specification. A conformance question is answered
against `schemas/operator.profile.v1.json` and these vectors, **never** by running a `nu`
binary.

## Not to be confused with `vectors/operator/`

Two corpora, adjacent names, different questions:

| Corpus | Fixes | Home |
|---|---|---|
| `vectors/operator/` | **Which register a line reaches** — the dispatch grammar, resolved from the first token alone (bare = shell, `:` = internal, `ai` = AI, plus the `>>>` / `@ai` / `@gerty` aliases; `$ ` / `% ` mark a command, and `! ` does at an interactive prompt; `# ` opens the interactive-only elevated register — PRD #1 v1.51.0) | PRD #1 §5.2.3, ADR-026/ADR-029 |
| `vectors/operator-profile/` (this one) | **What the line means once the bare register has it** — the language inside the shell | PRD #1 §5.2.8, ADR-032 |

They are never merged and never cross-referenced as one set. `vectors/operator/` is
itself **deferred, recorded debt** at the time of writing (Contract-Schemas v1.23.0) and
materializes at M1 with the dispatch implementation; this corpus opens at **M0.0**,
because a profile that first appears at M1 arrives *after* the concepts that must agree
on it have begun.

## Vector shape

Every file is one vector, validated by `schemas/operator_profile_vector.v1.json`
(corpus infrastructure, per the `hashline_vector.v1` / `beehive_vector.v1` precedent —
it carries no §4 registry row of its own).

PRD #1 §5.16 fixes the record at **five fields**:

1. **`profile_version`** — the version the vector belongs to.
2. **`source`** — the exact input bytes. Whitespace and line terminators are significant.
3. **`expected_parse`** — the canonical normalized form (below). `null` **exactly when**
   the vector expects a parse-time refusal; a refused program has no parse.
4. …and then **exactly one** of
   **`expected_value`** (a `data_plane.v1` typed value, or byte output, carrying its type)
   or **`expected_error`** (the code, the **stage**, and the refusal reason).

**A vector carrying both or neither is itself a failing fixture**, so the corpus polices
its own well-formedness — that is the `oneOf` in the vector schema, and it is deliberate
rather than incidental.

Two house fields ride along: `name` (matches the file stem) and `description` (what the
vector pins), following `vectors/hashline/`. Two are corpus bookkeeping: `coverage`, the
`operator.profile.v1` areas the vector exercises — the **cut condition** "vector corpus
complete" is checked against this field — and `mode`, `evaluate` (the default) or
`parse-only` for the rows whose point is the grammar's accept/reject boundary.

## The canonical form

`expected_parse.canonical` exists so that "the same parse" is a **byte comparison**
rather than a reviewer's judgement. It is corpus infrastructure, not a user-facing
formatter. The rules this starter set is written under:

1. Comments and blank lines are removed.
2. `;` statement separators become newlines; one statement per line; no trailing newline.
3. **Operator applications are fully parenthesized** — `1 + 2 * 3` → `(1 + (2 * 3))`.
   This is what turns the precedence table into a byte string. A unary `not` application
   renders as `not OPERAND`; as the operand of a binary operator it is parenthesized like any
   operator application: `not true and false` → `((not true) and false)`.
4. Exactly one space around each binary operator; `like` / `not-like` render as `=~` / `!~`.
5. Collection literals render as `[a, b]` and `{k: v, k2: v2}` — one space after each
   comma and each `:`, none inside the brackets; trailing commas are dropped.
6. Pipeline stages are joined by ` | ` on a single line.
7. Block and closure bodies render inline as `{ … }` with one space inside the braces;
   a closure parameter list renders as `{|a, b| … }`, each parameter keeping its type
   annotation, default and rest marker as written (`{|x: int, y = 2, ...r| … }`); a
   parameter-less closure renders `{|| … }`, including one spelled `{ … }` in a value
   position, and an empty one `{|| }`.
8. Indentation is removed; leading and trailing whitespace is stripped.
9. String literals are preserved byte-for-byte, including their quoting; interpolation
   forms are preserved as written.

These rules are stated normatively in the profile document's
`grammar.canonical_form.rules` (`profiles/operator.profile.v1.json`, R1–R9 with
R3a/R3b and R7a–R7c). The list above is an informal summary; the profile document governs
on any divergence.

## What is here (starter set, 219 vectors)

| Coverage area | Vectors |
|---|---|
| `grammar` | token-start comments, a statement in expression position is null, a program ending in a statement is null, canonical binding annotations, pipeline RHS, unary `not` (and the comparison it binds, ruling U2), parameter-less and empty closures |
| `values` | scalar literals, unit literals (`Filesize`/`Duration`/`Date`/`Range`), int prefixes and `_` separators, float exponents, raw/backtick/bare-word strings (and a bare word in command position is a call), a descending range (`3..1`, canonical text as written, no step rendered), list (space-separated items, `[]` is a list), record (a literally repeated key is refused at parse), the **table ≡ list-of-records** identity (column-header form, same-key-set rule), the unadmitted binary literal |
| `cell_path` | nested `$x.a.0.b`, **required-form miss raises**, **optional-form miss yields null**, index out of range, quoted members, paths on literals, column projection, optional index step, optional short-circuit, the refused `!` modifier, **a wrong-kind step raises in both forms** |
| `pipeline` | `$in` binding, empty-upstream input, the pipeline-input form of `let` |
| `bindings` | `let` immutability, `mut` reassignment, **`mut` non-capturable in a closure**, `const` parse-time resolution, type annotations kept in the canonical form, `VALUE \| let NAME`, `let`/`mut` shadowing (same scope and nested block), compound assignment preserved as written (and `/=` on an `int` binding refused) |
| `closures` | parameter binding, closure refused where a block is required (including a def body), parameter-less `{ BODY }` as a closure value, closures as else-branch and match-arm values, parameter kinds kept by the canonical form, closure type mismatch at evaluate |
| `definitions` | typed signature with I/O types, flag + short flag, a record spread supplying named flags (ruling U4), short-only flag, whitespace-separated parameters, optional with default and with null, unannotated (`any`) positional and rest, constraint and `closure` annotations, unadmitted annotation types, multi-signature I/O, parse-only I/O checking (input and output mismatch, no call-time re-check), arity mismatch (too few and too many), type mismatch (parse and call), unknown flag, withheld `def --wrapped` / `def --env` / `@completer`, quoted multi-word names, parameter doc comments |
| `interpolation` | **evaluation-not-substitution** (adversarial payload), single-quoted escape handling, the `\ ` escape for a space (ruling U1), unknown escape refused, `\xHH` restricted to 00-7F (80-FF refused with its own code), canonical NUON rendering of each interpolated non-string kind (scalars, null, units, UTC date, ranges, list/record, table, and the list form of a table whose records differ in key order), and interpolating a closure is an evaluate-stage error |
| `control_flow` | `if`/`else` as a value, `match` with destructuring + guard + wildcard, no-arm-taken, `for` with `break`, `while`, `loop` with `break`, `for` with `continue`, `return` from a `def`, `for`/`while`/`loop` refused as a pipeline stage, top-level `return`, literal patterns under `==` equality, range containment, exact-length lists, list rest `..$r`/`..` (final only; no record rest), `{$k}` shorthand, or-patterns and guard scope, const-evaluated parenthesized patterns, comma/newline arm separators (bare whitespace refused) |
| `error_handling` | `try`/`catch` + `error make`, the caught value is a structured record carrying top-level `msg`/`code`/`class`/`recoverable` (no `raw`/`debug`), `finally` withheld, single-parameter catch, `error make` keys `msg`/`code`/`help` as argument or piped (other keys, `--unspanned`, bare-string and no-argument forms refused) |
| `operators` | precedence and associativity, null comparison, membership + regex (and the dialect's version: an atomic lookahead, ruling U3), spread, unary `not` binding a comparison (U2), unary minus, `older-than` / `newer-than` (U4) |
| `exclusions` | **one negative vector per excluded construct and per spelling** — module loading (`use`, `overlay use`/`new`/`hide`, `source`, `source-env`, `module <path>`, `export use`, `export module`, `run`), each plugin spelling (`register` included), and each sink (`^external` and a bare external, `open`, `save`, `http`, `stor`, `$env` assignment, `cd`, `rm`, `mv`, `cp`, `mkdir`, `touch`, `exec`, `kill`, `load-env`, `hide-env`, `with-env`, `job spawn`) |
| `self_identification` | a pragma naming an unaccepted version is refused at parse with the version named |

### The negative vectors carry the security claim

Every exclusion in ADR-032 clause 5 owes a negative vector, and every one of them must
refuse at **`stage: "parse"`**.

`excluded_use_module_path.json` is the single most important row in the corpus. It is
**ADR-031's named falsifier**: Nushell's module loader reads real files **at parse time**,
so `use /path/mod.nu` executed arbitrary on-disk code even in a fully OS-off probe. It is
excluded as a **language feature**, not as a sink, because that is what it is. Closing it
takes **both** halves — withholding `Use`/`Overlay*` from the registered command set
**and** serving any module text through a virtual path
(`StateWorkingSet::add_virtual_path`). Every spelling owes its own negative vector and
its own escape probe (`use`, `overlay use`, `overlay new`, `overlay hide`, `source`,
`source-env`, `module <path>`, `export use`, `export module`, `run`); an exclusion asserted for
one keyword and not its siblings is an exclusion with a hole in it, and **a passing probe
is the only thing sustaining the PRD #1 §9 L1 claim**.

The sink exclusions (`^external` and bare externals, `open`, `save`, `http`, `stor`, `$env`
assignment, and the environment- and process-mutating commands `cd`, `rm`, `mv`, `cp`,
`mkdir`, `touch`, `exec`, `kill`, `load-env`, `hide-env`, `with-env` and
`job spawn`; in `v1` none but `open` and `http` names a brokered capability) split
cleanly across two Touchstone families, and the split is deliberate: a parser that accepts
the spelling **fails family C**; a runtime that reaches the OS without a `SeraphToken`
**fails family E**. Compile-time absence is the membrane — at
`default-features = false` those sinks are absent at compile time and an external call
fails closed with `RunExternalNotFound`.

## Recorded gaps (honest, not hidden)

- **`binary` has no `data_plane.v1` kind.** ADR-032 clause 2 names `binary` among the
  covered literal forms; `data_plane.v1` is **Frozen** and defines no such kind; clause 3
  forbids the profile introducing a value type the data plane does not define. The literal
  is therefore **refused** in `v1` (`values_binary_literal_unadmitted.json`) and admission
  is a **`data_plane` migration event first** (S-MIG-3), a profile bump second.
- **A closure is not a `data_plane.v1` kind either.** `closure_parameter_binding.json`
  carries it under the `custom` escape hatch and records the gap rather than papering
  over it. While the gap is open a closure is **exempt from the NUON round-trip**
  obligation, which holds for every `data_plane.v1` kind. A closure also has no NUON
  text, so how it renders inside an interpolation (which inserts a non-string's
  canonical NUON text) is ruled: interpolating a closure is an evaluate-stage error,
  `operator.profile.interpolation.unrenderable`, until a `data_plane` migration gives a
  closure a form (follow-up ruling F4; `interpolation_closure_unrenderable.json`).
- **The `F`-class for a rejected user program — ruled.** A profile refusal of user input
  is class **F0** (maintainer ruling Q32, 2026-10-03). `expected_error.class` stays
  schema-optional (the `hashline_vector.v1` precedent, whose error form is code-only).
  Every vector that expects a refusal states `"class": "F0"` in its `expected_error`
  (the corpus-wide sweep is done). Separately, a user error raised by `error make` and
  caught by `try` carries `class: "F0"` in its caught record (ruling Q70;
  `error_caught_record_shape.json`).

## Status

**Deferred, recorded debt until the corpus is complete.** It reports `pending`, **never a
silent pass** (the `vectors/loran/` and early-hashline precedent), and it phases
**advisory before blocking** exactly as ADR-028's harnesses do.

`operator.profile.v1` is **Experimental** until it is **cut**, and it is cut when **the
vector corpus is complete AND a second concept passes it** — one implementation is a
dialect, two is a profile. This starter set is not that completion: it opens the corpus
and fixes its shape. Growth of the *language* happens by cutting
`operator.profile.v2`, never by amending a cut `v1`; growth of the *corpus* within a cut
version is errata only — corrections that change no accepted program's meaning.

## Licensing

Covered by the root `REUSE.toml` `vectors/**` annotation: **GPL-3.0-or-later**, the
class the contract repo's machine-readable data carries (this README describes and
indexes that data, so it takes the same license rather than the document default).
