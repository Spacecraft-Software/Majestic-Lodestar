<!--
SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
SPDX-License-Identifier: CC-BY-SA-4.0
-->

# Security Policy

## Reporting a vulnerability

Do **not** open a public issue for a security-sensitive bug. Email
&lt;Mohamed.Hammad@SpacecraftSoftware.org&gt; with a description, the
affected version (`mj --version --json`), and steps to reproduce.

- **Acknowledgement target:** 14 days from receipt.
- **Disclosure:** coordinated, 90 days from acknowledgement by default;
  shortened or lengthened by mutual agreement.
- **Credit:** reporters are credited by name in the advisory and in
  `CHANGELOG.md` unless they ask not to be.

## Scope

In scope: the `mj` binary and every crate in this workspace — the text core
and its journal, the headless and `mj ed` surfaces, the hashline edit
primitive, the Seraph policy broker and audit chain, the extension runtime,
and the daemon socket. Out of scope: the Operator shell (`mjsh`, reported to
its own repository), third-party dependencies (reported upstream; we track
them with `cargo audit`), and the verified Seraph.Kernel proof itself, which
lives in the Majestic specification workspace.

## Supported versions

Pre-1.0, only the latest release receives fixes. There are no backports
(Standard §5.1 personal posture).

## Advisories

A fixed vulnerability is announced in `CHANGELOG.md` with the version that
fixes it and the SBOM entry of any affected dependency.
