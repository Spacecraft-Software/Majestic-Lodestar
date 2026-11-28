// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! A document: the rope, its generation counter, its undo tree, and the
//! external identity of each snapshot (`SnapshotId`, PRD #1 §5.12).
//!
//! The generation increments by exactly one on every applied change —
//! edit, hashline set, undo and redo alike — and never repeats, so a
//! `LINE:TAG` listing pinned to a generation can tell when it went stale
//! (`vectors/snapshot/`).

use crate::edit::{EditError, apply_all};
use crate::hashline::{self, Op, Outcome};
use crate::rope::Rope;
use crate::undo::UndoTree;

pub use crate::edit::Edit;

/// The external identity of one snapshot (`snapshot_id.v1`).
///
/// `content_hash` is optional in the contract and must be consistently
/// present or absent within a concept; this build leaves it absent, because
/// hashing a whole buffer on every change would put O(n) work on the
/// interactive path (§5.11).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SnapshotId {
    /// The buffer, stable for the session.
    pub buffer_id: String,
    /// The change counter.
    pub generation: u64,
    /// When the snapshot was taken, as ISO 8601 UTC with a `Z` suffix.
    pub ts: String,
}

/// What a hashline set did to a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HashlineResult {
    /// Applied; the document moved to this snapshot through these edits
    /// (none for an empty set, which is a no-op: the generation stays).
    Applied(SnapshotId, Vec<Edit>),
    /// Stale or rejected; the document did not change.
    Refused(Outcome),
}

/// A document: text, generation, undo tree.
#[derive(Debug, Clone)]
pub struct Document {
    buffer_id: String,
    rope: Rope,
    generation: u64,
    ts: jiff::Timestamp,
    undo: UndoTree,
    clock: fn() -> jiff::Timestamp,
}

impl Document {
    /// A document holding `text`, at generation 0, on the system clock.
    #[must_use]
    pub fn new(buffer_id: impl Into<String>, text: Rope) -> Self {
        Self::with_clock(buffer_id, text, jiff::Timestamp::now)
    }

    /// A document on an explicit clock (tests pin timestamps with this).
    #[must_use]
    pub fn with_clock(
        buffer_id: impl Into<String>,
        text: Rope,
        clock: fn() -> jiff::Timestamp,
    ) -> Self {
        Self {
            buffer_id: buffer_id.into(),
            rope: text,
            generation: 0,
            ts: clock(),
            undo: UndoTree::new(),
            clock,
        }
    }

    /// The current text. Cloning it is a snapshot.
    #[must_use]
    pub fn text(&self) -> &Rope {
        &self.rope
    }

    /// The current snapshot's identity.
    #[must_use]
    pub fn snapshot_id(&self) -> SnapshotId {
        SnapshotId {
            buffer_id: self.buffer_id.clone(),
            generation: self.generation,
            ts: self.ts.to_string(),
        }
    }

    /// The current generation.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The undo tree.
    #[must_use]
    pub fn undo_tree(&self) -> &UndoTree {
        &self.undo
    }

    /// Applies an edit group — edits in order, each against the previous
    /// result — as one undoable step. All or nothing: if any edit does not
    /// fit, the document is unchanged.
    ///
    /// # Errors
    ///
    /// The first edit that does not fit.
    pub fn edit(&mut self, edits: Vec<Edit>) -> Result<SnapshotId, EditError> {
        let rope = apply_all(&self.rope, &edits)?;
        self.undo.push(edits);
        Ok(self.advance(rope))
    }

    /// Applies a hashline edit set as one undoable step.
    pub fn apply_hashline(&mut self, ops: &[Op]) -> HashlineResult {
        match hashline::apply(&self.rope, ops) {
            Outcome::Applied(applied) if applied.edits.is_empty() => {
                // An empty set changes nothing (Hashline §8): no undo step,
                // no new generation.
                HashlineResult::Applied(self.snapshot_id(), Vec::new())
            }
            Outcome::Applied(applied) => {
                let edits = applied.edits.clone();
                self.undo.push(applied.edits);
                HashlineResult::Applied(self.advance(applied.rope), edits)
            }
            refused => HashlineResult::Refused(refused),
        }
    }

    /// Undoes one step, or returns `None` at the root. The tree moves only
    /// once the step has applied to the text, so a step that does not fit
    /// (the tree and the text would disagree) is refused and both stay put.
    pub fn undo(&mut self) -> Option<SnapshotId> {
        let rope = apply_all(&self.rope, &self.undo.peek_undo()?).ok()?;
        let _ = self.undo.undo();
        Some(self.advance(rope))
    }

    /// Redoes one step, or returns `None` when there is no future; the same
    /// verify-then-move rule as [`Document::undo`].
    pub fn redo(&mut self) -> Option<SnapshotId> {
        let rope = apply_all(&self.rope, &self.undo.peek_redo()?).ok()?;
        let _ = self.undo.redo();
        Some(self.advance(rope))
    }

    fn advance(&mut self, rope: Rope) -> SnapshotId {
        self.rope = rope;
        self.generation += 1;
        // Timestamps never run backwards within a document.
        self.ts = (self.clock)().max(self.ts);
        self.snapshot_id()
    }
}
