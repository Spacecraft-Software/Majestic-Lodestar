// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! Stratum — Majestic's text core (PRD #1 §5.3, §6.3).
//!
//! - [`rope`] — the copy-on-write rope: O(log n) edits and coordinate
//!   conversion, O(1) snapshots.
//! - [`lines`] — what a line is (Hashline v1.13.0 §3): a terminator ends a
//!   line and never starts one. Every line number in the product comes from
//!   here.
//! - [`hashline`] — the agent edit primitive: tagged listings and atomic,
//!   tag-verified edit sets.
//! - [`edit`] — invertible edits, the unit undo, the journal and anchors
//!   share.
//! - [`anchor`] — positions that survive edits, and `LINE:TAG` resolution.
//! - [`undo`] — the branching undo tree.
//! - [`document`] — text, generation counter, undo tree and `SnapshotId`.
//! - [`journal`] — the append-only edit journal: every record crosses the
//!   process boundary before an acknowledgement, `fsync` stays off the
//!   interactive path, a torn tail is cut, a corrupt prefix is quarantined.
//!
//! The crate is a reusable library (PRD #1 §6.2): it has no I/O of its own
//! beyond the journal, no global state, and no `unsafe`.

pub mod anchor;
pub mod document;
pub mod edit;
pub mod hashline;
pub mod journal;
pub mod lines;
pub mod rope;
pub mod undo;

pub use document::{Document, SnapshotId};
pub use edit::Edit;
pub use rope::Rope;
