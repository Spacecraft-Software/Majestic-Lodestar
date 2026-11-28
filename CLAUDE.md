<!--
SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
SPDX-License-Identifier: CC-BY-SA-4.0
-->

# CLAUDE.md

@AGENTS.md

> Record project knowledge in `AGENTS.md`, not here. This file holds only
> Claude-Code-only context (Standard §5.7).

## Skills to load

- **`microsoft-rust-guidelines`** before writing or modifying any `.rs` file,
  then **`spacecraft-rust-guidelines`** for concurrency or latency work.
- **`spacecraft-steelbore-standard`** governs everything here.
- **`spacecraft-cli-standard`** and **`spacecraft-agentic-cli`** for the `mj`
  CLI surface; **`spacecraft-tui-protocols`** for Penumbra's terminal
  protocols; **`steelbore-color-palette`** before any theme token work;
  **`spacecraft-accessibility-support`** for the accessible mode.
- **`spacecraft-missing-pkg`** when a tool is missing — never `sudo`.

## Reviews

Run the `oc-glm-review` agent on each committed branch before merging, and
`oc-glm-security` as well for sensitive changes.
