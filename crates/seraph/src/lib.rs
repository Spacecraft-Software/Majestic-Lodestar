// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! Seraph — the policy engine's host side (PRD #1 §5.2.4, §9).
//!
//! The M0.0 floor the contract freezes before any concept fans out:
//!
//! - [`capability`] — the fourteen `cap:*` capabilities (`capability.v1`).
//! - [`record`] — `seraph.decision.v1`, one record per decision, and the
//!   canonical bytes its hash covers.
//! - [`chain`] — the per-session hash chain and its verifier.
//! - [`gate`] — a decision emits exactly one chained record; an allow
//!   yields a [`gate::Permit`] that cannot exist without it; every record
//!   pins the policy version it was decided under; a record that cannot be
//!   persisted fails the gate closed.
//!
//! The verified brain (Seraph.Kernel) arrives at M3 behind the same gate.

pub mod capability;
pub mod chain;
pub mod gate;
pub mod record;

pub use capability::Capability;
pub use gate::{Gate, Permit, Policy, Request, Verdict};
pub use record::{DecisionRecord, PolicyResult};
