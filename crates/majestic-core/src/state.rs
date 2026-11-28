// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! The state directory: journals and the incident ledger live here, never
//! beside the user's files (PFA: local storage, minimal footprint).
//!
//! `$MAJESTIC_STATE_DIR` when set (the harness's hermetic per-run state
//! directory), else `$XDG_STATE_HOME/majestic`, else
//! `$HOME/.local/state/majestic`.

use std::path::{Path, PathBuf};

/// The state directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateDir {
    root: PathBuf,
}

impl StateDir {
    /// A state directory at an explicit root.
    #[must_use]
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Resolves the state directory from an environment lookup, or `None`
    /// when no candidate is set.
    pub fn from_env(env: impl Fn(&str) -> Option<String>) -> Option<Self> {
        let set = |k: &str| env(k).filter(|v| !v.trim().is_empty());
        if let Some(dir) = set("MAJESTIC_STATE_DIR") {
            return Some(Self::at(dir));
        }
        if let Some(xdg) = set("XDG_STATE_HOME") {
            return Some(Self::at(Path::new(&xdg).join("majestic")));
        }
        set("HOME").map(|home| Self::at(Path::new(&home).join(".local/state/majestic")))
    }

    /// The root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The journal file for a (canonical) file path: named by a BLAKE3 of
    /// the path, so no user path text appears in the state directory's
    /// file names.
    #[must_use]
    pub fn journal_for(&self, file: &Path) -> PathBuf {
        let digest = blake3::hash(file.as_os_str().as_encoded_bytes()).to_hex();
        self.root
            .join("journal")
            .join(format!("{}.mjjournal", &digest[..32]))
    }

    /// The journal directory.
    #[must_use]
    pub fn journal_dir(&self) -> PathBuf {
        self.root.join("journal")
    }
}
