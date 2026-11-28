// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! The copy-on-write rope (PRD #1 §6.3).
//!
//! An immutable B-tree of text chunks, every node carrying a
//! [`TextSummary`] (bytes, chars, UTF-16 units, newlines). Cloning a
//! [`Rope`] — taking a snapshot — is an `Arc` bump: O(1), lock-free, and the
//! clone is `Send + Sync`, so a background thread can read it with no
//! locking (§6.4 snapshot ping-pong).
//!
//! # Shape
//!
//! - All leaves sit at the same depth; no leaf is empty (an empty rope has no
//!   root at all).
//! - Every internal node has between two and [`MAX_CHILDREN`] children, so
//!   the height is at most `log2(leaves)`.
//! - An edit rebuilds only the O(log n) nodes on the paths it touches
//!   (split at the edit's two ends, concatenate the three pieces); every
//!   other subtree is shared with the snapshot it came from. A small edit
//!   inside one leaf takes a cheaper path that copies a single root-to-leaf
//!   path. No operation is O(prefix) (MJ-STR-0009).
//!
//! The rope counts newline *bytes*; it does not decide what a line is. That
//! is [`crate::lines`]' job, under the Hashline v1.13.0 rule.

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

/// Largest leaf, in bytes.
///
/// Large enough that per-node overhead is small beside the text, small
/// enough that copying one leaf on an edit stays cheap. Changing it affects
/// performance only, never behavior.
const MAX_LEAF: usize = 2048;

/// A leaf below this size is merged with, or rebalanced against, the leaf it
/// meets at an edit seam, so edits never accumulate fragments.
const MIN_LEAF: usize = MAX_LEAF / 4;

/// B-tree fanout: the most children an internal node holds.
///
/// Sixteen keeps the tree shallow (four levels hold ~128 MiB of text at the
/// leaf size above) while a path copy stays a few hundred bytes per level.
pub const MAX_CHILDREN: usize = 16;

/// The quantities every coordinate conversion needs, kept on every node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TextSummary {
    /// UTF-8 bytes.
    pub bytes: usize,
    /// Unicode scalar values.
    pub chars: usize,
    /// UTF-16 code units (the LSP position encoding).
    pub utf16: usize,
    /// `\n` bytes.
    pub newlines: usize,
}

impl TextSummary {
    /// Summarizes a string.
    #[must_use]
    pub fn of(text: &str) -> Self {
        let mut chars = 0;
        let mut utf16 = 0;
        for c in text.chars() {
            chars += 1;
            utf16 += c.len_utf16();
        }
        Self {
            bytes: text.len(),
            chars,
            utf16,
            newlines: memchr::memchr_iter(b'\n', text.as_bytes()).count(),
        }
    }

    fn add(self, other: Self) -> Self {
        Self {
            bytes: self.bytes + other.bytes,
            chars: self.chars + other.chars,
            utf16: self.utf16 + other.utf16,
            newlines: self.newlines + other.newlines,
        }
    }
}

#[derive(Debug)]
enum Node {
    Leaf {
        summary: TextSummary,
        text: String,
    },
    Internal {
        summary: TextSummary,
        height: u8,
        children: Vec<Arc<Node>>,
    },
}

impl Node {
    fn summary(&self) -> TextSummary {
        match self {
            Node::Leaf { summary, .. } | Node::Internal { summary, .. } => *summary,
        }
    }

    fn len(&self) -> usize {
        self.summary().bytes
    }

    fn height(&self) -> u8 {
        match self {
            Node::Leaf { .. } => 0,
            Node::Internal { height, .. } => *height,
        }
    }

    fn leaf(text: String) -> Arc<Self> {
        debug_assert!(!text.is_empty() && text.len() <= MAX_LEAF);
        Arc::new(Node::Leaf {
            summary: TextSummary::of(&text),
            text,
        })
    }

    fn internal(children: Vec<Arc<Node>>) -> Arc<Self> {
        debug_assert!((2..=MAX_CHILDREN).contains(&children.len()));
        let height = children[0].height() + 1;
        debug_assert!(children.iter().all(|c| c.height() + 1 == height));
        let summary = children
            .iter()
            .fold(TextSummary::default(), |acc, c| acc.add(c.summary()));
        Arc::new(Node::Internal {
            summary,
            height,
            children,
        })
    }
}

/// The copy-on-write rope. A clone is a snapshot.
#[derive(Clone, Default)]
pub struct Rope {
    root: Option<Arc<Node>>,
}

impl fmt::Debug for Rope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = self.summary();
        f.debug_struct("Rope")
            .field("bytes", &s.bytes)
            .field("chars", &s.chars)
            .field("newlines", &s.newlines)
            .finish()
    }
}

impl fmt::Display for Rope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for chunk in self.chunks() {
            f.write_str(chunk)?;
        }
        Ok(())
    }
}

impl From<&str> for Rope {
    fn from(text: &str) -> Self {
        Self { root: build(text) }
    }
}

impl From<String> for Rope {
    fn from(text: String) -> Self {
        Self::from(text.as_str())
    }
}

impl PartialEq for Rope {
    fn eq(&self, other: &Self) -> bool {
        if let (Some(a), Some(b)) = (&self.root, &other.root)
            && Arc::ptr_eq(a, b)
        {
            return true;
        }
        if self.summary() != other.summary() {
            return false;
        }
        // Equal ropes may chunk differently, so compare the byte streams.
        self.chunks()
            .flat_map(str::bytes)
            .eq(other.chunks().flat_map(str::bytes))
    }
}

impl Eq for Rope {}

impl Rope {
    /// An empty rope.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The whole rope's summary.
    #[must_use]
    pub fn summary(&self) -> TextSummary {
        self.root.as_ref().map(|r| r.summary()).unwrap_or_default()
    }

    /// Length in bytes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.summary().bytes
    }

    /// True when the rope holds no text.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    /// The number of `\n` bytes. This is a byte count, not a line count; see
    /// [`crate::lines::count`] for that.
    #[must_use]
    pub fn newlines(&self) -> usize {
        self.summary().newlines
    }

    /// The byte at `offset`, or `None` past the end. O(log n).
    #[must_use]
    pub fn byte(&self, offset: usize) -> Option<u8> {
        let mut node = self.root.as_deref()?;
        let mut offset = offset;
        if offset >= node.len() {
            return None;
        }
        loop {
            match node {
                Node::Leaf { text, .. } => return text.as_bytes().get(offset).copied(),
                Node::Internal { children, .. } => {
                    let (child, local) = child_containing(children, offset);
                    node = child;
                    offset = local;
                }
            }
        }
    }

    /// True when `offset` is the end of the rope or starts a UTF-8 scalar.
    /// O(log n).
    #[must_use]
    pub fn is_char_boundary(&self, offset: usize) -> bool {
        if offset == self.len() {
            return true;
        }
        // UTF-8 continuation bytes are exactly 0b10xx_xxxx.
        self.byte(offset).is_some_and(|b| b & 0xC0 != 0x80)
    }

    /// The number of `\n` bytes before `offset` (exclusive). O(log n).
    ///
    /// # Panics
    ///
    /// Panics if `offset > self.len()` — offsets come from this rope, so a
    /// larger one is a caller bug.
    #[must_use]
    pub fn newlines_before(&self, offset: usize) -> usize {
        assert!(offset <= self.len(), "offset {offset} past rope end");
        let Some(mut node) = self.root.as_deref() else {
            return 0;
        };
        let mut offset = offset;
        let mut count = 0;
        loop {
            match node {
                Node::Leaf { text, .. } => {
                    return count + memchr::memchr_iter(b'\n', &text.as_bytes()[..offset]).count();
                }
                Node::Internal { children, .. } => {
                    let mut next = None;
                    for child in children {
                        let s = child.summary();
                        if offset <= s.bytes {
                            next = Some(child);
                            break;
                        }
                        offset -= s.bytes;
                        count += s.newlines;
                    }
                    match next {
                        Some(child) => node = child,
                        None => return count,
                    }
                }
            }
        }
    }

    /// The byte offset of the `index`-th `\n` (0-based), or `None` when the
    /// rope holds no more than `index` of them. O(log n).
    #[must_use]
    pub fn newline_offset(&self, index: usize) -> Option<usize> {
        let mut node = self.root.as_deref()?;
        let mut index = index;
        let mut base = 0;
        loop {
            match node {
                Node::Leaf { text, .. } => {
                    return memchr::memchr_iter(b'\n', text.as_bytes())
                        .nth(index)
                        .map(|i| base + i);
                }
                Node::Internal { children, .. } => {
                    let mut next = None;
                    for child in children {
                        let s = child.summary();
                        if index < s.newlines {
                            next = Some(child);
                            break;
                        }
                        index -= s.newlines;
                        base += s.bytes;
                    }
                    node = next?;
                }
            }
        }
    }

    /// Converts a byte offset to a char offset. O(log n).
    ///
    /// # Panics
    ///
    /// Panics if `offset` is past the end or not on a char boundary (a
    /// caller bug: offsets come from this rope).
    #[must_use]
    pub fn byte_to_char(&self, offset: usize) -> usize {
        self.byte_to_metric(offset, |s| s.chars, |t| t.chars().count())
    }

    /// Converts a byte offset to a UTF-16 code-unit offset. O(log n).
    ///
    /// # Panics
    ///
    /// Panics if `offset` is past the end or not on a char boundary.
    #[must_use]
    pub fn byte_to_utf16(&self, offset: usize) -> usize {
        self.byte_to_metric(offset, |s| s.utf16, |t| t.encode_utf16().count())
    }

    /// Converts a char offset to a byte offset, clamping to the end. O(log n).
    #[must_use]
    pub fn char_to_byte(&self, chars: usize) -> usize {
        self.metric_to_byte(chars, |s| s.chars, |c| (1, c.len_utf8()))
    }

    /// Converts a UTF-16 offset to a byte offset, clamping to the end. An
    /// offset inside a surrogate pair rounds down to the pair's start.
    /// O(log n).
    #[must_use]
    pub fn utf16_to_byte(&self, units: usize) -> usize {
        self.metric_to_byte(units, |s| s.utf16, |c| (c.len_utf16(), c.len_utf8()))
    }

    fn byte_to_metric(
        &self,
        offset: usize,
        metric: fn(&TextSummary) -> usize,
        leaf_metric: fn(&str) -> usize,
    ) -> usize {
        assert!(offset <= self.len(), "offset {offset} past rope end");
        assert!(
            self.is_char_boundary(offset),
            "offset {offset} splits a char"
        );
        let Some(mut node) = self.root.as_deref() else {
            return 0;
        };
        let mut offset = offset;
        let mut count = 0;
        loop {
            match node {
                Node::Leaf { text, .. } => return count + leaf_metric(&text[..offset]),
                Node::Internal { children, .. } => {
                    let mut next = None;
                    for child in children {
                        let s = child.summary();
                        if offset <= s.bytes {
                            next = Some(child);
                            break;
                        }
                        offset -= s.bytes;
                        count += metric(&s);
                    }
                    match next {
                        Some(child) => node = child,
                        None => return count,
                    }
                }
            }
        }
    }

    fn metric_to_byte(
        &self,
        target: usize,
        metric: fn(&TextSummary) -> usize,
        step: fn(char) -> (usize, usize),
    ) -> usize {
        let Some(mut node) = self.root.as_deref() else {
            return 0;
        };
        if target >= metric(&node.summary()) {
            return node.len();
        }
        let mut target = target;
        let mut base = 0;
        loop {
            match node {
                Node::Leaf { text, .. } => {
                    let mut seen = 0;
                    for (i, c) in text.char_indices() {
                        let (units, _) = step(c);
                        if seen + units > target {
                            return base + i;
                        }
                        seen += units;
                    }
                    return base + text.len();
                }
                Node::Internal { children, .. } => {
                    let mut next = None;
                    for child in children {
                        let s = child.summary();
                        if target < metric(&s) {
                            next = Some(child);
                            break;
                        }
                        target -= metric(&s);
                        base += s.bytes;
                    }
                    match next {
                        Some(child) => node = child,
                        None => return base,
                    }
                }
            }
        }
    }

    /// Iterates the rope's chunks in order; their concatenation is the text.
    #[must_use]
    pub fn chunks(&self) -> Chunks<'_> {
        self.chunks_in(0..self.len())
    }

    /// Iterates the chunks covering `range`, clipped to it. The seek is
    /// O(log n) and iteration touches only the chunks it yields — the §5.11
    /// windowing primitive.
    ///
    /// # Panics
    ///
    /// Panics if the range is reversed, past the end, or splits a char.
    #[must_use]
    pub fn chunks_in(&self, range: Range<usize>) -> Chunks<'_> {
        assert!(
            range.start <= range.end && range.end <= self.len(),
            "range {range:?} outside rope of {} bytes",
            self.len()
        );
        assert!(
            self.is_char_boundary(range.start) && self.is_char_boundary(range.end),
            "range {range:?} splits a char"
        );
        let mut chunks = Chunks {
            stack: Vec::new(),
            first: None,
            remaining: range.len(),
        };
        if let Some(root) = self.root.as_deref()
            && !range.is_empty()
        {
            let mut node = root;
            let mut offset = range.start;
            loop {
                match node {
                    Node::Leaf { text, .. } => {
                        chunks.first = Some(&text[offset..]);
                        break;
                    }
                    Node::Internal { children, .. } => {
                        let mut index = 0;
                        while index + 1 < children.len() && offset >= children[index].len() {
                            offset -= children[index].len();
                            index += 1;
                        }
                        chunks.stack.push((node, index + 1));
                        node = &children[index];
                    }
                }
            }
        }
        chunks
    }

    /// The text in `range`, copied out. O(log n + range length).
    ///
    /// # Panics
    ///
    /// Panics if the range is reversed, past the end, or splits a char.
    #[must_use]
    pub fn slice(&self, range: Range<usize>) -> String {
        let mut out = String::with_capacity(range.len());
        for chunk in self.chunks_in(range) {
            out.push_str(chunk);
        }
        out
    }

    /// Replaces the bytes in `range` with `text`, returning the new rope.
    /// `self` is unchanged and shares every untouched subtree with the
    /// result. O(log n + text length).
    ///
    /// # Panics
    ///
    /// Panics if the range is reversed, past the end, or splits a char —
    /// a caller bug: offsets come from this rope, and every agent-supplied
    /// offset is validated before it reaches here.
    #[must_use]
    pub fn replace(&self, range: Range<usize>, text: &str) -> Self {
        let Range { start, end } = range;
        assert!(
            start <= end && end <= self.len(),
            "range {start}..{end} outside rope of {} bytes",
            self.len()
        );
        assert!(
            self.is_char_boundary(start) && self.is_char_boundary(end),
            "range {start}..{end} splits a char"
        );
        if start == end && text.is_empty() {
            return self.clone();
        }
        if let Some(root) = &self.root
            && let Some(edited) = edit_in_leaf(root, start, end, text)
        {
            return Self { root: Some(edited) };
        }
        let (left, rest) = split(self.root.clone(), start);
        let (_, right) = split(rest, end - start);
        Self {
            root: concat(concat(left, build(text)), right),
        }
    }

    /// The tree's height (0 for a single leaf or an empty rope).
    #[must_use]
    pub fn height(&self) -> u8 {
        self.root.as_ref().map_or(0, |r| r.height())
    }

    /// Checks every structural invariant in the module docs, returning the
    /// first violation. O(n); for tests and diagnostics.
    ///
    /// # Errors
    ///
    /// Describes the first invariant found broken.
    pub fn check_invariants(&self) -> Result<(), String> {
        match &self.root {
            None => Ok(()),
            Some(root) => check_node(root).map(|_| ()),
        }
    }
}

/// Iterator over a rope's chunks (see [`Rope::chunks_in`]).
#[derive(Debug)]
pub struct Chunks<'a> {
    stack: Vec<(&'a Node, usize)>,
    first: Option<&'a str>,
    remaining: usize,
}

impl<'a> Iterator for Chunks<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        if self.remaining == 0 {
            return None;
        }
        let chunk = match self.first.take() {
            Some(first) => first,
            None => loop {
                let (node, index) = self.stack.pop()?;
                match node {
                    Node::Leaf { text, .. } => break text.as_str(),
                    Node::Internal { children, .. } => {
                        if let Some(child) = children.get(index) {
                            self.stack.push((node, index + 1));
                            self.stack.push((child, 0));
                        }
                    }
                }
            },
        };
        // Leaves split on char boundaries and the range end is a char
        // boundary, so the clip below never splits a char.
        let take = chunk.len().min(self.remaining);
        self.remaining -= take;
        Some(&chunk[..take])
    }
}

/// The child holding byte `offset` (strictly inside it) and the offset
/// local to that child. `offset` must be less than the node's length.
fn child_containing(children: &[Arc<Node>], offset: usize) -> (&Node, usize) {
    let mut offset = offset;
    let last = children.len() - 1;
    for (index, child) in children.iter().enumerate() {
        if offset < child.len() || index == last {
            return (child, offset);
        }
        offset -= child.len();
    }
    (&children[last], offset)
}

/// Builds a balanced tree from `text`, or `None` for empty text.
fn build(text: &str) -> Option<Arc<Node>> {
    if text.is_empty() {
        return None;
    }
    // Spread the text evenly over the fewest leaves that fit, so no leaf
    // is a sliver.
    let leaves = text.len().div_ceil(MAX_LEAF);
    let target = text.len().div_ceil(leaves);
    let mut level = Vec::with_capacity(leaves + 1);
    let mut rest = text;
    while !rest.is_empty() {
        let mut take = target.min(rest.len());
        while !rest.is_char_boundary(take) {
            take += 1;
        }
        if take > MAX_LEAF {
            // A multi-byte char straddled the even target near MAX_LEAF;
            // step back to the boundary below instead.
            take = target.min(rest.len());
            while !rest.is_char_boundary(take) {
                take -= 1;
            }
        }
        let (chunk, tail) = rest.split_at(take);
        level.push(Node::leaf(chunk.to_owned()));
        rest = tail;
    }
    while level.len() > 1 {
        let groups = level.len().div_ceil(MAX_CHILDREN);
        let mut next = Vec::with_capacity(groups);
        let mut items = level.into_iter();
        let (base, extra) = (items.len() / groups, items.len() % groups);
        for g in 0..groups {
            let size = base + usize::from(g < extra);
            next.push(Node::internal(items.by_ref().take(size).collect()));
        }
        level = next;
    }
    level.pop()
}

/// Edits inside a single leaf, copying only its root-to-leaf path, when the
/// whole range falls in one leaf and the result fits it. `None` sends the
/// caller to the general split-and-concatenate path.
fn edit_in_leaf(node: &Arc<Node>, start: usize, end: usize, text: &str) -> Option<Arc<Node>> {
    match node.as_ref() {
        Node::Leaf { text: leaf, .. } => {
            let len = leaf.len() - (end - start) + text.len();
            if len == 0 || len > MAX_LEAF {
                return None;
            }
            let mut edited = String::with_capacity(len);
            edited.push_str(&leaf[..start]);
            edited.push_str(text);
            edited.push_str(&leaf[end..]);
            Some(Node::leaf(edited))
        }
        Node::Internal { children, .. } => {
            let mut offset = 0;
            for (index, child) in children.iter().enumerate() {
                let len = child.len();
                if start >= offset && end <= offset + len {
                    let edited = edit_in_leaf(child, start - offset, end - offset, text)?;
                    let mut kids = children.clone();
                    kids[index] = edited;
                    return Some(Node::internal(kids));
                }
                if start < offset + len {
                    // The range starts here but ends in a later child.
                    return None;
                }
                offset += len;
            }
            None
        }
    }
}

/// Splits a tree at byte `at` into the parts before and after it.
fn split(node: Option<Arc<Node>>, at: usize) -> (Option<Arc<Node>>, Option<Arc<Node>>) {
    let Some(node) = node else {
        return (None, None);
    };
    if at == 0 {
        return (None, Some(node));
    }
    if at >= node.len() {
        return (Some(node), None);
    }
    match node.as_ref() {
        Node::Leaf { text, .. } => (
            Some(Node::leaf(text[..at].to_owned())),
            Some(Node::leaf(text[at..].to_owned())),
        ),
        Node::Internal { children, .. } => {
            let mut offset = 0;
            for (index, child) in children.iter().enumerate() {
                let len = child.len();
                if at < offset + len {
                    if at == offset {
                        return (group(&children[..index]), group(&children[index..]));
                    }
                    let (l, r) = split(Some(Arc::clone(child)), at - offset);
                    return (
                        concat(group(&children[..index]), l),
                        concat(r, group(&children[index + 1..])),
                    );
                }
                offset += len;
            }
            (Some(node), None)
        }
    }
}

/// A run of siblings as one tree: none, the single child, or a new parent.
fn group(children: &[Arc<Node>]) -> Option<Arc<Node>> {
    match children {
        [] => None,
        [one] => Some(Arc::clone(one)),
        many => Some(Node::internal(many.to_vec())),
    }
}

/// Concatenates two trees.
fn concat(a: Option<Arc<Node>>, b: Option<Arc<Node>>) -> Option<Arc<Node>> {
    match (a, b) {
        (None, x) | (x, None) => x,
        (Some(a), Some(b)) => Some(wrap(join(a, b))),
    }
}

/// One node as itself; two siblings under a new parent.
fn wrap(mut nodes: Vec<Arc<Node>>) -> Arc<Node> {
    if nodes.len() == 1 {
        return nodes.swap_remove(0);
    }
    Node::internal(nodes)
}

/// Joins two non-empty trees into one or two nodes of the taller height.
fn join(a: Arc<Node>, b: Arc<Node>) -> Vec<Arc<Node>> {
    let (ha, hb) = (a.height(), b.height());
    if ha == hb {
        return join_equal(&a, &b);
    }
    if ha > hb {
        let Node::Internal { children, .. } = a.as_ref() else {
            unreachable!("a taller node is internal");
        };
        let mut kids = children.clone();
        let Some(last) = kids.pop() else {
            unreachable!("an internal node has at least two children");
        };
        kids.extend(join(last, b));
        return split_children(kids);
    }
    let Node::Internal { children, .. } = b.as_ref() else {
        unreachable!("a taller node is internal");
    };
    let mut kids = join(a, Arc::clone(&children[0]));
    kids.extend(children[1..].iter().cloned());
    split_children(kids)
}

/// Joins two nodes of one height, merging the leaves at their seam so that
/// edits never leave fragments behind.
fn join_equal(a: &Arc<Node>, b: &Arc<Node>) -> Vec<Arc<Node>> {
    match (a.as_ref(), b.as_ref()) {
        (Node::Leaf { text: ta, .. }, Node::Leaf { text: tb, .. }) => {
            let total = ta.len() + tb.len();
            if total <= MAX_LEAF {
                vec![Node::leaf(format!("{ta}{tb}"))]
            } else if ta.len() < MIN_LEAF || tb.len() < MIN_LEAF {
                let joined = format!("{ta}{tb}");
                let mut mid = total / 2;
                while !joined.is_char_boundary(mid) {
                    mid += 1;
                }
                vec![
                    Node::leaf(joined[..mid].to_owned()),
                    Node::leaf(joined[mid..].to_owned()),
                ]
            } else {
                vec![Arc::clone(a), Arc::clone(b)]
            }
        }
        (Node::Internal { children: ca, .. }, Node::Internal { children: cb, .. }) => {
            let mut kids: Vec<Arc<Node>> = ca[..ca.len() - 1].to_vec();
            kids.extend(join_equal(&ca[ca.len() - 1], &cb[0]));
            kids.extend(cb[1..].iter().cloned());
            split_children(kids)
        }
        _ => unreachable!("nodes of equal height are both leaves or both internal"),
    }
}

/// Wraps a run of siblings in one parent, or two when it overflows.
fn split_children(mut kids: Vec<Arc<Node>>) -> Vec<Arc<Node>> {
    debug_assert!(kids.len() >= 2 && kids.len() <= 2 * MAX_CHILDREN);
    if kids.len() <= MAX_CHILDREN {
        return vec![Node::internal(kids)];
    }
    let right = kids.split_off(kids.len() / 2);
    vec![Node::internal(kids), Node::internal(right)]
}

/// Recomputes a subtree's summary and checks its shape, returning the
/// summary and height.
fn check_node(node: &Node) -> Result<(TextSummary, u8), String> {
    match node {
        Node::Leaf { summary, text } => {
            if text.is_empty() {
                return Err("empty leaf".into());
            }
            if text.len() > MAX_LEAF {
                return Err(format!("leaf of {} bytes exceeds {MAX_LEAF}", text.len()));
            }
            if *summary != TextSummary::of(text) {
                return Err("stale leaf summary".into());
            }
            Ok((*summary, 0))
        }
        Node::Internal {
            summary,
            height,
            children,
        } => {
            if !(2..=MAX_CHILDREN).contains(&children.len()) {
                return Err(format!("internal node with {} children", children.len()));
            }
            let mut total = TextSummary::default();
            for child in children {
                let (s, h) = check_node(child)?;
                if h + 1 != *height {
                    return Err(format!("child height {h} under node height {height}"));
                }
                total = total.add(s);
            }
            if total != *summary {
                return Err("stale internal summary".into());
            }
            Ok((total, *height))
        }
    }
}
