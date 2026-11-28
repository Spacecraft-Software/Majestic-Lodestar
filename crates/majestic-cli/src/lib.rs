// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! The CLI Standard plumbing every Majestic binary shares (PRD #1 §6.10):
//! agent-environment detection ([`agent_env`]), the output-mode cascade
//! ([`mode`]), the machine envelopes and error object ([`envelope`]), the
//! diagnostic ladder ([`diag`]), and the exit map and failure taxonomy
//! ([`exit`]).
//!
//! The surface is inherited verbatim by `mj`, `mjsh`, `mj ed` and `mj ai`;
//! the first four modules are ported from the Operator shell, which
//! implements the same surface, so the two binaries cannot drift apart.

pub mod agent_env;
pub mod diag;
pub mod envelope;
pub mod exit;
pub mod mode;
