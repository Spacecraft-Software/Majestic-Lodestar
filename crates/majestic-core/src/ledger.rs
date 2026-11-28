// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! The incident ledger (PRD #1 §8, M0 instrumentation): an append-only
//! JSON-lines file of `panic`, `recovery` and `quarantine` events under the
//! state directory, which `mj doctor` summarizes. It is the evidence the M0
//! daily-driver week is judged on, so it never drops an event silently:
//! a write failure is returned to the caller, which reports it.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// The kinds of event the ledger records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IncidentKind {
    /// The process panicked.
    Panic,
    /// Unsaved edits were recovered from a journal.
    Recovery,
    /// A journal was moved aside (a corrupt prefix, or written for other
    /// content).
    Quarantine,
}

impl IncidentKind {
    /// The wire spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            IncidentKind::Panic => "panic",
            IncidentKind::Recovery => "recovery",
            IncidentKind::Quarantine => "quarantine",
        }
    }
}

/// The ledger file.
#[derive(Debug, Clone)]
pub struct Ledger {
    path: PathBuf,
}

impl Ledger {
    /// The ledger under `state_dir`.
    #[must_use]
    pub fn in_state_dir(state_dir: &Path) -> Self {
        Self {
            path: state_dir.join("incidents.jsonl"),
        }
    }

    /// The ledger file's path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends one event, with an ISO 8601 UTC timestamp.
    ///
    /// # Errors
    ///
    /// Any failure to create the state directory or append the line.
    pub fn record(
        &self,
        kind: IncidentKind,
        file: Option<&Path>,
        detail: &Value,
    ) -> io::Result<()> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut entry = json!({
            "ts": jiff::Timestamp::now().to_string(),
            "kind": kind.as_str(),
            "detail": detail,
        });
        if let Some(file) = file {
            entry["file"] = Value::String(file.display().to_string());
        }
        let mut line = serde_json::to_string(&entry).unwrap_or_default();
        line.push('\n');
        let mut handle = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        handle.write_all(line.as_bytes())?;
        handle.sync_data()
    }

    /// Every event, oldest first. A line that does not parse is returned as
    /// a `{"unreadable": <line>}` object rather than dropped.
    ///
    /// # Errors
    ///
    /// Any read error other than the ledger being absent.
    pub fn read(&self) -> io::Result<Vec<Value>> {
        match fs::read_to_string(&self.path) {
            Ok(text) => Ok(text
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(|l| serde_json::from_str(l).unwrap_or_else(|_| json!({"unreadable": l})))
                .collect()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }
}
