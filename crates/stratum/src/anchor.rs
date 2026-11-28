// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! Anchors — positions that survive edits (PRD #1 §5.12), and `LINE:TAG`
//! resolution to a position (Hashline §6).
//!
//! The rebase rule, pinned by `vectors/anchor/`:
//!
//! - before the edit: unchanged;
//! - after the removed range: shifted by the size change;
//! - strictly inside the removed range, or at the start of a non-empty
//!   one: collapsed to the edit's start, whatever the bias (a cursor at the
//!   start of a replaced line stays at the line's start);
//! - at a pure insertion point, or at the end of a removed range: `Before`
//!   stays at the start, `After` lands after the inserted text.
//!
//! Edits in a sequence rebase in order, each against the previous result.

use crate::edit::Edit;
use crate::hashline::{LineRef, Tag};
use crate::lines;
use crate::rope::Rope;

/// Which side of an insertion at its position an anchor keeps to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Bias {
    /// Stays before text inserted at its position (a selection start).
    Before,
    /// Moves past text inserted at its position (a cursor).
    After,
}

/// A position that survives edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Anchor {
    /// The byte offset.
    pub offset: usize,
    /// The bias at an edit point.
    pub bias: Bias,
}

impl Anchor {
    /// The anchor after `edit`.
    #[must_use]
    pub fn rebase(self, edit: &Edit) -> Self {
        let (start, end) = (edit.start, edit.end());
        let offset = if self.offset < start {
            self.offset
        } else if self.offset > end {
            self.offset - edit.removed.len() + edit.inserted.len()
        } else if self.offset < end {
            // Inside the removed range, or at the start of a non-empty one.
            start
        } else {
            match self.bias {
                Bias::Before => start,
                Bias::After => start + edit.inserted.len(),
            }
        };
        Self {
            offset,
            bias: self.bias,
        }
    }

    /// The anchor after a sequence of edits, applied in order.
    #[must_use]
    pub fn rebase_all(self, edits: &[Edit]) -> Self {
        edits.iter().fold(self, Anchor::rebase)
    }
}

/// The result of resolving a `LINE:TAG` to a position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    /// The line's start offset; the tag was fresh.
    Position(usize),
    /// The tag is stale; this is the line's current ref.
    Stale(LineRef),
    /// The buffer has no such line.
    LineOutOfRange,
    /// The text is not a `LINE:TAG` ref (a bare line number is not one).
    MalformedRef,
}

/// Resolves a `LINE:TAG` to the start of its line (Hashline §6). Line 0
/// resolves to offset 0 while the buffer is empty, and is stale otherwise.
#[must_use]
pub fn resolve(rope: &Rope, reference: &str) -> Resolution {
    let Ok(r) = reference.parse::<LineRef>() else {
        return Resolution::MalformedRef;
    };
    if r.line == 0 {
        return if lines::count(rope) == 0 && r.tag == Tag::empty() {
            Resolution::Position(0)
        } else {
            Resolution::Stale(LineRef::empty_buffer())
        };
    }
    let Some(line) = lines::line(rope, r.line) else {
        return Resolution::LineOutOfRange;
    };
    let tag = Tag::of_line(rope, &line);
    if tag == r.tag {
        Resolution::Position(line.start)
    } else {
        Resolution::Stale(LineRef { line: r.line, tag })
    }
}
