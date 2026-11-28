// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! The branching undo tree (PRD #1 §5.3, §6.3).
//!
//! Every node carries the forward edit group that leads to it from its
//! parent, so undo applies the group's inverse and redo the group itself.
//! Undoing and then editing starts a new branch; the old future stays in
//! the tree, and redo follows the most recently visited child. Because a
//! node holds its own edits rather than a journal offset, the tree can be
//! written into a checkpoint whole (§6.3 compaction never orphans a node).

use crate::edit::{Edit, invert_all};

/// A node's index in the tree. The root is node 0.
pub type NodeId = usize;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Node {
    parent: NodeId,
    edits: Vec<Edit>,
    children: Vec<NodeId>,
    /// The child redo follows: the one most recently left by undo, or the
    /// one most recently created.
    redo_child: Option<NodeId>,
}

/// The branching undo tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoTree {
    nodes: Vec<Node>,
    current: NodeId,
}

impl Default for UndoTree {
    fn default() -> Self {
        Self::new()
    }
}

impl UndoTree {
    /// A tree holding only the root (the buffer as opened).
    #[must_use]
    pub fn new() -> Self {
        Self {
            nodes: vec![Node {
                parent: 0,
                edits: Vec::new(),
                children: Vec::new(),
                redo_child: None,
            }],
            current: 0,
        }
    }

    /// The node the buffer is at.
    #[must_use]
    pub fn current(&self) -> NodeId {
        self.current
    }

    /// True at the root, where there is nothing to undo.
    #[must_use]
    pub fn at_root(&self) -> bool {
        self.current == 0
    }

    /// How many nodes the tree holds, the root included.
    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// True when the tree holds only the root.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.len() == 1
    }

    /// The edit group that leads to the current node from its parent —
    /// `None` at the root.
    #[must_use]
    pub fn current_edits(&self) -> Option<&[Edit]> {
        (!self.at_root()).then(|| self.nodes[self.current].edits.as_slice())
    }

    /// How many futures redo could take from the current node.
    #[must_use]
    pub fn branches(&self) -> usize {
        self.nodes[self.current].children.len()
    }

    /// Records an applied edit group as a new child of the current node and
    /// moves there. An empty group records nothing.
    pub fn push(&mut self, edits: Vec<Edit>) -> NodeId {
        if edits.is_empty() {
            return self.current;
        }
        let id = self.nodes.len();
        self.nodes.push(Node {
            parent: self.current,
            edits,
            children: Vec::new(),
            redo_child: None,
        });
        let parent = &mut self.nodes[self.current];
        parent.children.push(id);
        parent.redo_child = Some(id);
        self.current = id;
        id
    }

    /// The edits [`UndoTree::undo`] would return, without moving.
    #[must_use]
    pub fn peek_undo(&self) -> Option<Vec<Edit>> {
        (!self.at_root()).then(|| invert_all(&self.nodes[self.current].edits))
    }

    /// The edits [`UndoTree::redo`] would return, without moving.
    #[must_use]
    pub fn peek_redo(&self) -> Option<Vec<Edit>> {
        let child = self.nodes[self.current].redo_child?;
        Some(self.nodes[child].edits.clone())
    }

    /// Steps back to the parent, returning the edits that undo the step —
    /// or `None` at the root.
    pub fn undo(&mut self) -> Option<Vec<Edit>> {
        if self.at_root() {
            return None;
        }
        let node = &self.nodes[self.current];
        let edits = invert_all(&node.edits);
        let (child, parent) = (self.current, node.parent);
        self.nodes[parent].redo_child = Some(child);
        self.current = parent;
        Some(edits)
    }

    /// Steps forward along the redo child, returning the edits that redo the
    /// step — or `None` when there is no future.
    pub fn redo(&mut self) -> Option<Vec<Edit>> {
        let child = self.nodes[self.current].redo_child?;
        self.current = child;
        Some(self.nodes[child].edits.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::UndoTree;
    use crate::edit::{Edit, apply_all};
    use crate::rope::Rope;

    fn insert(at: usize, text: &str) -> Vec<Edit> {
        vec![Edit {
            start: at,
            removed: String::new(),
            inserted: text.into(),
        }]
    }

    #[test]
    fn undo_and_redo_walk_one_branch() {
        let mut tree = UndoTree::new();
        let mut rope = Rope::from("a");
        for (at, text) in [(1, "b"), (2, "c")] {
            let edits = insert(at, text);
            rope = apply_all(&rope, &edits).unwrap();
            tree.push(edits);
        }
        rope = apply_all(&rope, &tree.undo().unwrap()).unwrap();
        assert_eq!(rope.to_string(), "ab");
        rope = apply_all(&rope, &tree.redo().unwrap()).unwrap();
        assert_eq!(rope.to_string(), "abc");
        assert!(tree.redo().is_none());
    }

    #[test]
    fn editing_after_undo_keeps_the_old_future() {
        let mut tree = UndoTree::new();
        let mut rope = Rope::from("x");
        let first = insert(1, "1");
        rope = apply_all(&rope, &first).unwrap();
        tree.push(first);
        rope = apply_all(&rope, &tree.undo().unwrap()).unwrap();
        let second = insert(1, "2");
        rope = apply_all(&rope, &second).unwrap();
        tree.push(second);
        assert_eq!(rope.to_string(), "x2");
        rope = apply_all(&rope, &tree.undo().unwrap()).unwrap();
        assert_eq!(tree.branches(), 2);
        rope = apply_all(&rope, &tree.redo().unwrap()).unwrap();
        assert_eq!(rope.to_string(), "x2", "redo follows the newest branch");
        assert_eq!(tree.len(), 3);
    }

    #[test]
    fn the_root_has_nothing_to_undo() {
        let mut tree = UndoTree::new();
        assert!(tree.undo().is_none());
        assert!(tree.at_root());
        assert_eq!(tree.push(Vec::new()), 0, "an empty group records nothing");
    }
}
