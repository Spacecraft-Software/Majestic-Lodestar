// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! What a line is — the one place this build decides it.
//!
//! Hashline Specification v1.13.0 §3 (maintainer ruling, 2026-11-28): a
//! terminator (`\n` or `\r\n`) **ends** the line before it and never starts
//! one. So:
//!
//! | Buffer   | Lines                            |
//! |----------|----------------------------------|
//! | `""`     | none                             |
//! | `"\n"`   | one empty line, terminated       |
//! | `"a"`    | `a`, unterminated                |
//! | `"a\n"`  | `a`, terminated — no phantom line |
//! | `"a\n\n"`| `a`, then one empty line          |
//!
//! This is how `ed` and `wc -l` count. Every surface that numbers lines —
//! the hashline listing, `mj ed` addresses, the gutter — reads its numbers
//! from here, so none of them can drift into the "newlines + 1" convention
//! the donor builds used. A lone `\r` is content, not a terminator.
//!
//! Lines are numbered from 1. Every function is O(log n).

use crate::rope::Rope;

/// How a line ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Ending {
    /// The unterminated last line of a buffer that does not end in a
    /// terminator.
    None,
    /// `\n`.
    Lf,
    /// `\r\n`.
    CrLf,
}

impl Ending {
    /// The terminator's bytes (empty for [`Ending::None`]).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Ending::None => "",
            Ending::Lf => "\n",
            Ending::CrLf => "\r\n",
        }
    }

    /// The terminator's length in bytes.
    #[must_use]
    pub fn byte_len(self) -> usize {
        self.as_str().len()
    }

    /// True for [`Ending::None`].
    #[must_use]
    pub fn is_none(self) -> bool {
        self == Ending::None
    }
}

/// One line's place in a buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    /// The 1-based line number.
    pub number: usize,
    /// Byte offset of the line's first byte.
    pub start: usize,
    /// Byte offset just past the line's content, before its terminator.
    pub content_end: usize,
    /// How the line ends.
    pub ending: Ending,
}

impl Line {
    /// The content's byte range — exactly the `line_bytes` a hashline tag
    /// hashes.
    #[must_use]
    pub fn content(&self) -> std::ops::Range<usize> {
        self.start..self.content_end
    }

    /// Byte offset just past the terminator (where the next line starts).
    #[must_use]
    pub fn end(&self) -> usize {
        self.content_end + self.ending.byte_len()
    }
}

/// The number of lines in `rope`.
#[must_use]
pub fn count(rope: &Rope) -> usize {
    if rope.is_empty() {
        return 0;
    }
    let newlines = rope.newlines();
    if ends_with_terminator(rope) {
        newlines
    } else {
        newlines + 1
    }
}

/// True when the buffer's last byte is `\n` — its last line is terminated.
/// False for an empty buffer, which has no last line.
#[must_use]
pub fn ends_with_terminator(rope: &Rope) -> bool {
    rope.len()
        .checked_sub(1)
        .and_then(|last| rope.byte(last))
        .is_some_and(|b| b == b'\n')
}

/// Line `number` (1-based), or `None` when the buffer has fewer lines.
#[must_use]
pub fn line(rope: &Rope, number: usize) -> Option<Line> {
    if number == 0 || number > count(rope) {
        return None;
    }
    let start = if number == 1 {
        0
    } else {
        rope.newline_offset(number - 2)? + 1
    };
    let line = match rope.newline_offset(number - 1) {
        Some(newline) => {
            let crlf = newline > start && rope.byte(newline - 1) == Some(b'\r');
            Line {
                number,
                start,
                content_end: if crlf { newline - 1 } else { newline },
                ending: if crlf { Ending::CrLf } else { Ending::Lf },
            }
        }
        None => Line {
            number,
            start,
            content_end: rope.len(),
            ending: Ending::None,
        },
    };
    Some(line)
}

/// The line holding byte `offset`, or `None` for an offset no line holds:
/// any offset in an empty buffer, and the end-of-buffer offset after a
/// final terminator. A terminator's bytes belong to the line they end.
///
/// # Panics
///
/// Panics if `offset > rope.len()` (a caller bug: offsets come from the
/// rope).
#[must_use]
pub fn line_at(rope: &Rope, offset: usize) -> Option<Line> {
    assert!(offset <= rope.len(), "offset {offset} past rope end");
    let number = rope.newlines_before(offset) + 1;
    line(rope, number)
}

/// The text of a line's content, copied out.
#[must_use]
pub fn content(rope: &Rope, line: &Line) -> String {
    rope.slice(line.content())
}

/// Iterates every line in order. Each step is O(log n); iterating the whole
/// buffer is O(lines · log n).
#[must_use]
pub fn iter(rope: &Rope) -> Lines<'_> {
    Lines {
        rope,
        next: 1,
        total: count(rope),
    }
}

/// Iterator over a buffer's lines (see [`iter`]).
#[derive(Debug)]
pub struct Lines<'a> {
    rope: &'a Rope,
    next: usize,
    total: usize,
}

impl Iterator for Lines<'_> {
    type Item = Line;

    fn next(&mut self) -> Option<Line> {
        if self.next > self.total {
            return None;
        }
        let line = line(self.rope, self.next)?;
        self.next += 1;
        Some(line)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let left = (self.total + 1).saturating_sub(self.next);
        (left, Some(left))
    }
}

impl ExactSizeIterator for Lines<'_> {}

#[cfg(test)]
mod tests {
    use super::{Ending, count, iter, line, line_at};
    use crate::rope::Rope;

    fn shape(text: &str) -> Vec<(String, Ending)> {
        let rope = Rope::from(text);
        iter(&rope)
            .map(|l| (rope.slice(l.content()), l.ending))
            .collect()
    }

    #[test]
    fn a_terminator_ends_a_line_and_never_starts_one() {
        assert_eq!(count(&Rope::from("")), 0);
        assert_eq!(shape("\n"), vec![(String::new(), Ending::Lf)]);
        assert_eq!(shape("a"), vec![("a".into(), Ending::None)]);
        assert_eq!(shape("a\n"), vec![("a".into(), Ending::Lf)]);
        assert_eq!(
            shape("a\n\n"),
            vec![("a".into(), Ending::Lf), (String::new(), Ending::Lf)]
        );
        assert_eq!(
            shape("a\nb"),
            vec![("a".into(), Ending::Lf), ("b".into(), Ending::None)]
        );
    }

    #[test]
    fn crlf_is_one_terminator_and_a_lone_cr_is_content() {
        assert_eq!(
            shape("a\r\nb\r\n"),
            vec![("a".into(), Ending::CrLf), ("b".into(), Ending::CrLf)]
        );
        assert_eq!(shape("a\rb"), vec![("a\rb".into(), Ending::None)]);
        assert_eq!(shape("\r\n"), vec![(String::new(), Ending::CrLf)]);
    }

    #[test]
    fn line_at_has_no_line_after_a_final_terminator() {
        let rope = Rope::from("ab\ncd\n");
        assert_eq!(line_at(&rope, 0).map(|l| l.number), Some(1));
        assert_eq!(line_at(&rope, 2).map(|l| l.number), Some(1));
        assert_eq!(line_at(&rope, 3).map(|l| l.number), Some(2));
        assert_eq!(line_at(&rope, 6), None);
        assert_eq!(line_at(&Rope::new(), 0), None);
        let open = Rope::from("ab\ncd");
        assert_eq!(line_at(&open, 5).map(|l| l.number), Some(2));
    }

    #[test]
    fn out_of_range_lines_are_none() {
        let rope = Rope::from("a\n");
        assert!(line(&rope, 0).is_none());
        assert!(line(&rope, 2).is_none());
        assert!(line(&Rope::new(), 1).is_none());
    }
}
