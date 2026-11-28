// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! Hashline — the agent edit primitive (Hashline Specification v1.13.0,
//! `hashline.v1`, Frozen).
//!
//! An agent reads a tagged listing (`LINE:TAG  text`), then submits an edit
//! set naming its targets by `LINE:TAG`. [`apply`] verifies every cited tag
//! against one snapshot and applies the whole set or none of it.
//!
//! # Order of checks
//!
//! 1. **Structure** — line 0 is accepted only by `insert_after`, and a span
//!    runs forward. A malformed set is rejected before freshness is checked
//!    (§3).
//! 2. **Freshness** — any stale tag answers [`Outcome::Stale`] with the
//!    current ref of each affected line, whatever else is wrong (§4, §5).
//! 3. **`col_range`** — each range on its own line, then at most one range
//!    per line (§4, v1.12.0).
//! 4. **Overlap** — two ops whose targets overlap are rejected; the spec
//!    leaves this open, and an all-or-nothing set must never guess which op
//!    wins.
//!
//! # Line endings
//!
//! The §4 rules (final-terminator state preserved; a written line takes the
//! target's terminator; the unterminated last line takes the terminator of
//! the line before it, or LF; an empty buffer written through line 0 gets
//! LF; a set that leaves no lines leaves zero bytes) all follow from one
//! device. When the last line is unterminated, the edit runs on a copy that
//! gives it the terminator those rules assign it, so every line is
//! terminated and every written line simply takes its target's terminator;
//! afterwards that virtual terminator is stripped from whatever line ended
//! up last.
//!
//! # Payloads
//!
//! A payload is split into lines on its embedded LF. `""` written by
//! `replace` or an insert is one empty line; `""` written by `replace_span`
//! is zero lines, so the span is removed — the "0+ lines" the specification
//! gives that op alone.

use std::fmt;
use std::ops::Range;
use std::str::FromStr;

use crate::edit::Edit;
use crate::lines::{self, Ending, Line};
use crate::rope::Rope;

/// Tag length in bytes (`k = 6`, Hashline §2): twelve hex characters.
pub const TAG_BYTES: usize = 6;

/// A line tag: the first [`TAG_BYTES`] bytes of BLAKE3 over the line's exact
/// bytes, terminator excluded, with no normalization.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Tag([u8; TAG_BYTES]);

impl Tag {
    /// The tag of `line_bytes`.
    #[must_use]
    pub fn of(line_bytes: &[u8]) -> Self {
        let digest = blake3::hash(line_bytes);
        let mut tag = [0; TAG_BYTES];
        tag.copy_from_slice(&digest.as_bytes()[..TAG_BYTES]);
        Self(tag)
    }

    /// The tag of a line, hashed straight from the rope's chunks.
    #[must_use]
    pub fn of_line(rope: &Rope, line: &Line) -> Self {
        let mut hasher = blake3::Hasher::new();
        for chunk in rope.chunks_in(line.content()) {
            hasher.update(chunk.as_bytes());
        }
        let mut tag = [0; TAG_BYTES];
        tag.copy_from_slice(&hasher.finalize().as_bytes()[..TAG_BYTES]);
        Self(tag)
    }

    /// The tag of zero bytes (`af1349b9f5f9`): every empty line's tag, and
    /// the tag of the line-0 ref.
    #[must_use]
    pub fn empty() -> Self {
        Self::of(b"")
    }
}

impl fmt::Display for Tag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Tag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Tag({self})")
    }
}

impl FromStr for Tag {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, ParseError> {
        let bytes = s.as_bytes();
        if bytes.len() != TAG_BYTES * 2 {
            return Err(ParseError::new(
                s,
                "a tag is twelve lowercase hex characters",
            ));
        }
        let mut tag = [0; TAG_BYTES];
        for (slot, pair) in tag.iter_mut().zip(bytes.chunks_exact(2)) {
            let hi = hex_digit(pair[0]).ok_or_else(|| ParseError::new(s, "not lowercase hex"))?;
            let lo = hex_digit(pair[1]).ok_or_else(|| ParseError::new(s, "not lowercase hex"))?;
            *slot = hi << 4 | lo;
        }
        Ok(Self(tag))
    }
}

fn hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

/// A `LINE:TAG` reference (§3). Line 0 names the start of an empty buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LineRef {
    /// The 1-based line number; 0 only in the empty-buffer ref.
    pub line: usize,
    /// The tag the caller read at that line.
    pub tag: Tag,
}

impl LineRef {
    /// The line-0 ref `0:af1349b9f5f9`.
    #[must_use]
    pub fn empty_buffer() -> Self {
        Self {
            line: 0,
            tag: Tag::empty(),
        }
    }
}

impl fmt::Display for LineRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.line, self.tag)
    }
}

impl FromStr for LineRef {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, ParseError> {
        let (line, tag) = s
            .split_once(':')
            .ok_or_else(|| ParseError::new(s, "a ref is LINE:TAG"))?;
        if line.is_empty() || !line.bytes().all(|b| b.is_ascii_digit()) {
            return Err(ParseError::new(s, "LINE is one or more ASCII digits"));
        }
        let Ok(number) = line.parse() else {
            return Err(ParseError::new(s, "LINE is out of range"));
        };
        Ok(Self {
            line: number,
            tag: tag
                .parse()
                .map_err(|e: ParseError| ParseError::new(s, e.reason))?,
        })
    }
}

/// An inclusive `LINE:TAG-LINE:TAG` range (§3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Span {
    /// The first line of the range.
    pub first: LineRef,
    /// The last line of the range, inclusive.
    pub last: LineRef,
}

impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.first, self.last)
    }
}

impl FromStr for Span {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, ParseError> {
        let (first, last) = s
            .split_once('-')
            .ok_or_else(|| ParseError::new(s, "a span is LINE:TAG-LINE:TAG"))?;
        Ok(Self {
            first: first.parse()?,
            last: last.parse()?,
        })
    }
}

/// A ref, span or tag that does not parse. Callers answer it with the
/// structured rejection [`RejectionCode::RefMalformed`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("malformed hashline reference {input:?}: {reason}")]
pub struct ParseError {
    /// The text that failed to parse.
    pub input: String,
    /// Why.
    pub reason: &'static str,
}

impl ParseError {
    fn new(input: &str, reason: &'static str) -> Self {
        Self {
            input: input.to_owned(),
            reason,
        }
    }
}

/// One edit operation (§4, S-HASH-2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    /// Replace a line's content; with `col_range`, only that byte range of it.
    Replace {
        /// The target line.
        at: LineRef,
        /// The new content (0+ lines, split on LF).
        text: String,
        /// `[start, end)` byte offsets into the line's content.
        col_range: Option<(usize, usize)>,
    },
    /// Replace an inclusive range of lines.
    ReplaceSpan {
        /// The range.
        span: Span,
        /// The new lines (`""` removes the span).
        text: String,
    },
    /// Insert lines after a line (after line 0 in an empty buffer).
    InsertAfter {
        /// The line to insert after.
        at: LineRef,
        /// The new lines.
        text: String,
    },
    /// Insert lines before a line.
    InsertBefore {
        /// The line to insert before.
        at: LineRef,
        /// The new lines.
        text: String,
    },
    /// Delete a line.
    Delete {
        /// The line.
        at: LineRef,
    },
    /// Delete an inclusive range of lines.
    DeleteSpan {
        /// The range.
        span: Span,
    },
}

impl Op {
    /// The op's wire name (`hashline.v1` `op` field).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Op::Replace { .. } => "replace",
            Op::ReplaceSpan { .. } => "replace_span",
            Op::InsertAfter { .. } => "insert_after",
            Op::InsertBefore { .. } => "insert_before",
            Op::Delete { .. } => "delete",
            Op::DeleteSpan { .. } => "delete_span",
        }
    }

    /// Every ref the op cites, in order.
    #[must_use]
    pub fn refs(&self) -> Vec<LineRef> {
        match self {
            Op::Replace { at, .. }
            | Op::InsertAfter { at, .. }
            | Op::InsertBefore { at, .. }
            | Op::Delete { at } => vec![*at],
            Op::ReplaceSpan { span, .. } | Op::DeleteSpan { span } => vec![span.first, span.last],
        }
    }
}

/// A cited ref whose tag no longer matches, with what the line holds now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StaleRef {
    /// The cited line number.
    pub line: usize,
    /// The line's current tag; `None` when the buffer no longer has that
    /// line, so there is nothing current to report.
    pub current: Option<Tag>,
}

impl StaleRef {
    /// The current `LINE:TAG` for the agent to re-read, when the line exists.
    #[must_use]
    pub fn current_ref(&self) -> Option<LineRef> {
        self.current.map(|tag| LineRef {
            line: self.line,
            tag,
        })
    }
}

/// Why a set was rejected without being stale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RejectionCode {
    /// A ref that does not parse, line 0 outside `insert_after`, or a span
    /// running backwards.
    RefMalformed,
    /// A `col_range` outside the line or splitting a UTF-8 scalar.
    ColRangeInvalid,
    /// Two `col_range` replaces on one line.
    ColRangeAmbiguous,
    /// Two ops whose targets overlap.
    EditOverlap,
}

impl RejectionCode {
    /// The stable, namespaced code (`error_envelope.v1` `code`).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            RejectionCode::RefMalformed => "hashline.ref.malformed",
            RejectionCode::ColRangeInvalid => "hashline.col_range.invalid",
            RejectionCode::ColRangeAmbiguous => "hashline.col_range.ambiguous",
            RejectionCode::EditOverlap => "hashline.edit.overlap",
        }
    }
}

impl fmt::Display for RejectionCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A structured rejection: the code, and which op caused it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejection {
    /// The code.
    pub code: RejectionCode,
    /// A human-readable explanation naming the op.
    pub message: String,
}

/// A clean apply: the new buffer, and the byte edits that produced it from
/// the old one, in application order (each against the previous result),
/// so the undo tree and the journal record exactly what changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    /// The buffer after the set.
    pub rope: Rope,
    /// The edits, in the order they were applied.
    pub edits: Vec<Edit>,
}

/// The result of [`apply`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Every tag was fresh; this is the new buffer.
    Applied(Applied),
    /// At least one tag was stale; nothing changed.
    Stale(Vec<StaleRef>),
    /// The set itself is invalid; nothing changed.
    Rejected(Rejection),
}

/// The tagged listing entry for a line: `LINE:TAG`, two spaces, the content.
#[must_use]
pub fn entry(rope: &Rope, line: &Line) -> String {
    format!(
        "{}:{}  {}",
        line.number,
        Tag::of_line(rope, line),
        rope.slice(line.content())
    )
}

/// The tagged listing (§3, §7): one entry per line, no phantom line after a
/// final terminator, nothing at all for an empty buffer.
#[must_use]
pub fn listing(rope: &Rope) -> Vec<String> {
    lines::iter(rope).map(|line| entry(rope, &line)).collect()
}

/// Checks refs for freshness without editing (`mj hashline verify`),
/// returning the stale ones — each line once, in the order first cited.
#[must_use]
pub fn verify(rope: &Rope, refs: &[LineRef]) -> Vec<StaleRef> {
    let total = lines::count(rope);
    let mut stale: Vec<StaleRef> = Vec::new();
    for r in refs {
        let found = if r.line == 0 {
            // `0:af1349b9f5f9` is fresh only while the buffer has no lines
            // (§3, line 0); on any other buffer, or cited with another tag,
            // it answers stale like any changed line.
            (total > 0 || r.tag != Tag::empty()).then(|| StaleRef {
                line: 0,
                current: Some(Tag::empty()),
            })
        } else {
            match lines::line(rope, r.line) {
                Some(line) => {
                    let tag = Tag::of_line(rope, &line);
                    (tag != r.tag).then_some(StaleRef {
                        line: r.line,
                        current: Some(tag),
                    })
                }
                None => Some(StaleRef {
                    line: r.line,
                    current: None,
                }),
            }
        };
        if let Some(entry) = found
            && !stale.iter().any(|s| s.line == entry.line)
        {
            stale.push(entry);
        }
    }
    stale
}

/// Applies an edit set atomically (§4, §5).
#[must_use]
pub fn apply(rope: &Rope, ops: &[Op]) -> Outcome {
    // An empty set is a no-op (§8): no edits at all, not even the
    // virtual-terminator pair an unterminated buffer's write would make.
    if ops.is_empty() {
        return Outcome::Applied(Applied {
            rope: rope.clone(),
            edits: Vec::new(),
        });
    }
    if let Some(rejection) = malformed(ops) {
        return Outcome::Rejected(rejection);
    }
    let cited: Vec<LineRef> = ops.iter().flat_map(Op::refs).collect();
    let stale = verify(rope, &cited);
    if !stale.is_empty() {
        return Outcome::Stale(stale);
    }
    if let Some(rejection) = bad_col_range(rope, ops) {
        return Outcome::Rejected(rejection);
    }
    if let Some(rejection) = overlapping(ops) {
        return Outcome::Rejected(rejection);
    }
    Outcome::Applied(write(rope, ops))
}

fn reject(code: RejectionCode, index: usize, op: &Op, why: &str) -> Rejection {
    Rejection {
        code,
        message: format!("op {index} ({}): {why}", op.name()),
    }
}

fn malformed(ops: &[Op]) -> Option<Rejection> {
    for (index, op) in ops.iter().enumerate() {
        let why = match op {
            Op::Replace { at, .. } | Op::InsertBefore { at, .. } | Op::Delete { at }
                if at.line == 0 =>
            {
                Some("line 0 is accepted only by insert_after")
            }
            Op::ReplaceSpan { span, .. } | Op::DeleteSpan { span }
                if span.first.line == 0 || span.last.line == 0 =>
            {
                Some("line 0 is accepted only by insert_after")
            }
            Op::ReplaceSpan { span, .. } | Op::DeleteSpan { span }
                if span.first.line > span.last.line =>
            {
                Some("a span's first line comes after its last")
            }
            _ => None,
        };
        if let Some(why) = why {
            return Some(reject(RejectionCode::RefMalformed, index, op, why));
        }
    }
    None
}

fn bad_col_range(rope: &Rope, ops: &[Op]) -> Option<Rejection> {
    let mut ranged_lines: Vec<usize> = Vec::new();
    for (index, op) in ops.iter().enumerate() {
        let Op::Replace {
            at,
            col_range: Some((start, end)),
            ..
        } = op
        else {
            continue;
        };
        // Freshness already proved the line exists.
        let line = lines::line(rope, at.line)?;
        let len = line.content().len();
        let valid = start <= end
            && *end <= len
            && rope.is_char_boundary(line.start + start)
            && rope.is_char_boundary(line.start + end);
        if !valid {
            return Some(reject(
                RejectionCode::ColRangeInvalid,
                index,
                op,
                &format!(
                    "col_range [{start}, {end}) is not within the line's {len} bytes on char boundaries"
                ),
            ));
        }
        ranged_lines.push(at.line);
    }
    ranged_lines.sort_unstable();
    if let Some(pair) = ranged_lines.windows(2).find(|w| w[0] == w[1]) {
        let line = pair[0];
        let (index, op) = ops.iter().enumerate().rfind(
            |(_, op)| matches!(op, Op::Replace { at, col_range: Some(_), .. } if at.line == line),
        )?;
        return Some(reject(
            RejectionCode::ColRangeAmbiguous,
            index,
            op,
            &format!("a second col_range replace on line {line}; send one whole-line replace"),
        ));
    }
    None
}

/// The lines an op removes or rewrites (`start..end`, 1-based), or the
/// boundary it inserts at (`k` = between line `k` and line `k + 1`).
enum Footprint {
    Lines(Range<usize>),
    Boundary(usize),
}

fn footprint(op: &Op) -> Footprint {
    match op {
        Op::Replace { at, .. } | Op::Delete { at } => Footprint::Lines(at.line..at.line + 1),
        Op::ReplaceSpan { span, .. } | Op::DeleteSpan { span } => {
            Footprint::Lines(span.first.line..span.last.line + 1)
        }
        Op::InsertAfter { at, .. } => Footprint::Boundary(at.line),
        Op::InsertBefore { at, .. } => Footprint::Boundary(at.line - 1),
    }
}

fn overlapping(ops: &[Op]) -> Option<Rejection> {
    let mut spans: Vec<(Range<usize>, usize)> = Vec::new();
    let mut boundaries: Vec<(usize, usize)> = Vec::new();
    for (index, op) in ops.iter().enumerate() {
        match footprint(op) {
            Footprint::Lines(range) => spans.push((range, index)),
            Footprint::Boundary(k) => boundaries.push((k, index)),
        }
    }
    spans.sort_by_key(|(range, _)| (range.start, range.end));
    for pair in spans.windows(2) {
        if pair[1].0.start < pair[0].0.end {
            let index = pair[0].1.max(pair[1].1);
            return Some(reject(
                RejectionCode::EditOverlap,
                index,
                &ops[index],
                "its lines overlap another op's",
            ));
        }
    }
    for (k, index) in boundaries {
        // A boundary strictly inside a rewritten range has no place left
        // to insert at. Spans are disjoint and sorted, so the only
        // candidate is the last span starting at or before line k.
        let candidate = spans.partition_point(|(range, _)| range.start <= k);
        if let Some((range, _)) = candidate.checked_sub(1).map(|i| &spans[i])
            && range.start <= k
            && k + 1 < range.end
        {
            return Some(reject(
                RejectionCode::EditOverlap,
                index,
                &ops[index],
                "it inserts inside lines another op rewrites",
            ));
        }
    }
    None
}

/// One byte-level edit on the fully terminated working copy.
struct ByteEdit {
    range: Range<usize>,
    text: String,
    /// The terminator that ends `text`, for an edit that writes whole lines
    /// (`None` for a `col_range` write and for a deletion).
    ending: Ending,
    seq: usize,
}

/// Writes a validated, fresh, non-overlapping set.
#[expect(
    clippy::expect_used,
    reason = "apply() proved every cited line exists before calling write; a missing line here is a bug in apply, not bad input"
)]
fn write(rope: &Rope, ops: &[Op]) -> Applied {
    let total = lines::count(rope);
    let virtual_end = total > 0 && !lines::ends_with_terminator(rope);
    // The terminator the §4 rules assign the unterminated last line. It is
    // appended to make every line terminated, and it is the ending every
    // line written at that target takes — read from the rules, never back
    // from the working copy, where a last line whose content ends in a lone
    // CR would re-read as CRLF-terminated.
    let assigned = if virtual_end {
        assigned_ending(
            rope,
            &lines::line(rope, total).expect("count() lines exist"),
        )
    } else {
        Ending::None
    };
    let mut applied: Vec<Edit> = Vec::new();
    let work = if virtual_end {
        applied.push(Edit {
            start: rope.len(),
            removed: String::new(),
            inserted: assigned.as_str().to_owned(),
        });
        rope.replace(rope.len()..rope.len(), assigned.as_str())
    } else {
        rope.clone()
    };

    let geometry = Geometry {
        work: &work,
        total,
        virtual_end,
        assigned,
    };
    let mut edits: Vec<ByteEdit> = ops
        .iter()
        .enumerate()
        .map(|(seq, op)| geometry.compile(seq, op))
        .collect();

    // Apply from the end so earlier offsets stay valid. At one offset, the
    // removal goes first, then the insertions, the last-submitted first, so
    // insertions land in submission order ahead of any rewritten text.
    edits.sort_by(|a, b| {
        b.range
            .start
            .cmp(&a.range.start)
            .then_with(|| a.range.is_empty().cmp(&b.range.is_empty()))
            .then_with(|| b.seq.cmp(&a.seq))
    });
    let final_ending = if virtual_end {
        last_ending(rope, total, assigned, work.len(), &edits)
    } else {
        Ending::None
    };
    let mut out = work;
    for edit in edits {
        applied.push(Edit {
            start: edit.range.start,
            removed: out.slice(edit.range.clone()),
            inserted: edit.text.clone(),
        });
        out = out.replace(edit.range, &edit.text);
    }

    if !out.is_empty() && !final_ending.is_none() {
        // The final-terminator state is preserved: the buffer ended
        // unterminated, so the line that is last now ends unterminated.
        // Exactly that line's terminator is cut — never a byte guessed from
        // the content, which may itself end in a lone CR.
        let cut = out.len() - final_ending.byte_len()..out.len();
        applied.push(Edit {
            start: cut.start,
            removed: out.slice(cut.clone()),
            inserted: String::new(),
        });
        out = out.replace(cut, "");
    }
    Applied {
        rope: out,
        edits: applied,
    }
}

/// Line geometry on the fully terminated working copy.
struct Geometry<'a> {
    work: &'a Rope,
    total: usize,
    virtual_end: bool,
    assigned: Ending,
}

#[expect(
    clippy::expect_used,
    reason = "apply() proved every cited line exists before compiling; a missing line here is a bug in apply, not bad input"
)]
impl Geometry<'_> {
    fn line(&self, n: usize) -> Line {
        lines::line(self.work, n).expect("freshness proved the line exists")
    }

    /// The terminator a line written at target `n` takes (§4).
    fn ending_of(&self, n: usize) -> Ending {
        if self.virtual_end && n == self.total {
            self.assigned
        } else {
            self.line(n).ending
        }
    }

    fn start_of(&self, n: usize) -> usize {
        if n > self.total {
            self.work.len()
        } else {
            self.line(n).start
        }
    }

    fn lines(&self, first: usize, last: usize) -> Range<usize> {
        self.start_of(first)..self.start_of(last + 1)
    }

    fn compile(&self, seq: usize, op: &Op) -> ByteEdit {
        let whole = |range: Range<usize>, text: &str, ending: Ending| ByteEdit {
            range,
            text: terminated(text, ending),
            ending,
            seq,
        };
        let removal = |range: Range<usize>| ByteEdit {
            range,
            text: String::new(),
            ending: Ending::None,
            seq,
        };
        match op {
            Op::Replace {
                at,
                text,
                col_range: Some((s, e)),
            } => {
                let start = self.line(at.line).start;
                ByteEdit {
                    range: start + s..start + e,
                    text: text.replace('\n', self.ending_of(at.line).as_str()),
                    ending: Ending::None,
                    seq,
                }
            }
            Op::Replace { at, text, .. } => {
                whole(self.lines(at.line, at.line), text, self.ending_of(at.line))
            }
            Op::ReplaceSpan { span, text } if text.is_empty() => {
                removal(self.lines(span.first.line, span.last.line))
            }
            Op::ReplaceSpan { span, text } => whole(
                self.lines(span.first.line, span.last.line),
                text,
                self.ending_of(span.last.line),
            ),
            Op::InsertAfter { at, text } => {
                let at_end = self.start_of(at.line + 1);
                // Line 0 writes into an empty buffer: LF (§3, v1.13.0).
                let ending = if at.line == 0 {
                    Ending::Lf
                } else {
                    self.ending_of(at.line)
                };
                whole(at_end..at_end, text, ending)
            }
            Op::InsertBefore { at, text } => {
                let at_start = self.start_of(at.line);
                whole(at_start..at_start, text, self.ending_of(at.line))
            }
            Op::Delete { at } => removal(self.lines(at.line, at.line)),
            Op::DeleteSpan { span } => removal(self.lines(span.first.line, span.last.line)),
        }
    }
}

/// The terminator of the line that ends the output, found by walking back
/// from the working copy's end through the edits that reach it: the
/// last-submitted insertion there, else the rewrite ending there, else (when
/// that rewrite wrote nothing) the same question one edit further back,
/// else the untouched line that ends there. `edits` is in application
/// order (descending start). `Ending::None` means nothing is left.
fn last_ending(
    rope: &Rope,
    total: usize,
    assigned: Ending,
    work_len: usize,
    edits: &[ByteEdit],
) -> Ending {
    let mut end = work_len;
    loop {
        // An insertion at `end` lands after any rewrite ending there; of
        // several, the last-submitted is last. In application order the
        // insertions at one offset run last-submitted first. Offset 0 is no
        // exception: lines inserted before line 1 may be all that is left.
        if let Some(insertion) = edits
            .iter()
            .find(|e| e.range.is_empty() && e.range.start == end && !e.text.is_empty())
        {
            return insertion.ending;
        }
        if end == 0 {
            return Ending::None;
        }
        match edits
            .iter()
            .find(|e| !e.range.is_empty() && e.range.end == end)
        {
            Some(rewrite) if !rewrite.text.is_empty() => return rewrite.ending,
            Some(rewrite) => end = rewrite.range.start,
            None if end == work_len => return assigned,
            None => {
                // An untouched line of the original ends here; it is not
                // the last line (that one ends at `work_len`), so its own
                // terminator is real.
                let number = rope.newlines_before(end);
                debug_assert!(number < total);
                return lines::line(rope, number).map_or(Ending::Lf, |l| l.ending);
            }
        }
    }
}

/// The terminator the §4 rules assign a line: its own, or for the
/// unterminated last line the line before it's, or LF.
fn assigned_ending(rope: &Rope, line: &Line) -> Ending {
    if !line.ending.is_none() {
        return line.ending;
    }
    match line
        .number
        .checked_sub(1)
        .and_then(|n| lines::line(rope, n))
    {
        Some(previous) => previous.ending,
        None => Ending::Lf,
    }
}

/// A payload as lines, each ending with `ending`.
fn terminated(text: &str, ending: Ending) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    for piece in text.split('\n') {
        out.push_str(piece);
        out.push_str(ending.as_str());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{LineRef, Span, Tag};

    #[test]
    fn the_empty_tag_is_blake3_of_zero_bytes() {
        assert_eq!(Tag::empty().to_string(), "af1349b9f5f9");
        assert_eq!(LineRef::empty_buffer().to_string(), "0:af1349b9f5f9");
    }

    #[test]
    fn refs_and_spans_round_trip() {
        let r: LineRef = "42:a1b2c3d4e5f6".parse().unwrap();
        assert_eq!(r.line, 42);
        assert_eq!(r.to_string(), "42:a1b2c3d4e5f6");
        let s: Span = "1:17762fddd969-2:10e5cf3d3c8a".parse().unwrap();
        assert_eq!(s.to_string(), "1:17762fddd969-2:10e5cf3d3c8a");
    }

    #[test]
    fn malformed_refs_do_not_parse() {
        for bad in [
            "",
            "42",
            ":a1b2c3d4e5f6",
            "x:a1b2c3d4e5f6",
            "-1:a1b2c3d4e5f6",
            "+1:a1b2c3d4e5f6",
            "1:A1B2C3D4E5F6",
            "1:a1b2c3d4e5f",
            "1:a1b2c3d4e5f67",
            "1:a1b2c3d4e5fg",
            "1 :a1b2c3d4e5f6",
        ] {
            assert!(bad.parse::<LineRef>().is_err(), "{bad:?} parsed");
        }
    }
}
