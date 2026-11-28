// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! Invertible edits: the unit the undo tree, the journal and anchor rebase
//! all share.

use crate::rope::Rope;

/// One replacement, with the removed text captured so it can be inverted.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Edit {
    /// Byte offset the replacement starts at.
    pub start: usize,
    /// The bytes it removed.
    pub removed: String,
    /// The bytes it inserted.
    pub inserted: String,
}

/// An edit that does not fit the rope it was applied to.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EditError {
    /// The range runs past the end or splits a UTF-8 scalar.
    #[error("edit at {start}..{end} does not fit a {len}-byte buffer on char boundaries")]
    OutOfBounds {
        /// The edit's start.
        start: usize,
        /// The edit's end.
        end: usize,
        /// The buffer's length.
        len: usize,
    },
    /// The bytes at the range are not the ones the edit says it removes —
    /// it was made against different content.
    #[error("edit at {start} expects different removed text than the buffer holds")]
    Mismatch {
        /// The edit's start.
        start: usize,
    },
}

impl Edit {
    /// The end of the removed range (saturating: an edit whose range would
    /// overflow ends at `usize::MAX`, past any buffer, and so never fits).
    #[must_use]
    pub fn end(&self) -> usize {
        self.start.saturating_add(self.removed.len())
    }

    /// The edit that undoes this one.
    #[must_use]
    pub fn inverse(&self) -> Self {
        Self {
            start: self.start,
            removed: self.inserted.clone(),
            inserted: self.removed.clone(),
        }
    }

    /// Applies the edit, first checking that the bytes it removes are the
    /// ones the rope holds there. O(log n + edit size).
    ///
    /// # Errors
    ///
    /// [`EditError`] when the range does not fit or its bytes differ.
    pub fn apply(&self, rope: &Rope) -> Result<Rope, EditError> {
        let (start, end) = (self.start, self.end());
        if end > rope.len() || !rope.is_char_boundary(start) || !rope.is_char_boundary(end) {
            return Err(EditError::OutOfBounds {
                start,
                end,
                len: rope.len(),
            });
        }
        let holds = rope
            .chunks_in(start..end)
            .flat_map(str::bytes)
            .eq(self.removed.bytes());
        if !holds {
            return Err(EditError::Mismatch { start });
        }
        Ok(rope.replace(start..end, &self.inserted))
    }
}

/// Applies edits in order, each against the result of the one before.
///
/// # Errors
///
/// The first edit that does not fit; the input rope is unchanged.
pub fn apply_all(rope: &Rope, edits: &[Edit]) -> Result<Rope, EditError> {
    edits.iter().try_fold(rope.clone(), |r, e| e.apply(&r))
}

/// The edits that undo `edits`: each inverted, in reverse order.
#[must_use]
pub fn invert_all(edits: &[Edit]) -> Vec<Edit> {
    edits.iter().rev().map(Edit::inverse).collect()
}
