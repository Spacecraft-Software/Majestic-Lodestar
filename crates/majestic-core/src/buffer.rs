// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! A buffer: a document bound to a file, its journal and its recovery
//! (PRD #1 §5.3, §5.9).
//!
//! - **Open** reads the file (UTF-8; anything else is refused with a clear
//!   error rather than mangled), opens its journal under the state
//!   directory, and replays any unsaved steps the journal holds for exactly
//!   this content. A recovery or a quarantine is written to the incident
//!   ledger. A journal that cannot be opened never blocks the buffer: the
//!   buffer opens unjournaled and says so.
//! - **Every mutation** is journaled before the call returns, so whatever
//!   surface acknowledges it has the record across the process boundary
//!   first (MJ-STR-0007). The returned [`Ack`] says whether it was.
//! - **Save** writes atomically (a temporary file in the same directory,
//!   synced, renamed over the original, the directory synced) and then
//!   starts a fresh journal whose base is the saved content.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde_json::json;
use stratum::document::HashlineResult;
use stratum::edit::EditError;
use stratum::hashline::Op;
use stratum::journal::{Journal, Recovery, Step, StepKind};
use stratum::{Document, Edit, Rope, SnapshotId};

use crate::ledger::{IncidentKind, Ledger};
use crate::state::StateDir;

/// Errors from opening, editing or saving a buffer.
#[derive(Debug, thiserror::Error)]
pub enum BufferError {
    /// File I/O failed.
    #[error("{path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// The underlying error.
        source: io::Error,
    },
    /// The file is not UTF-8.
    #[error("{path} is not UTF-8 text; this build opens UTF-8 files only")]
    NotUtf8 {
        /// The file.
        path: PathBuf,
    },
    /// An edit group did not fit the buffer.
    #[error(transparent)]
    Edit(#[from] EditError),
    /// The buffer has no file to save to.
    #[error("the buffer has no file")]
    NoFile,
}

/// What opening found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenReport {
    /// The file did not exist; the buffer starts empty and creates it on save.
    pub created: bool,
    /// What journal recovery did.
    pub recovery: Option<Recovery>,
    /// How many unsaved steps were replayed.
    pub replayed: usize,
    /// Why the buffer is unjournaled, when it is.
    pub journal_error: Option<String>,
}

/// The acknowledgement of a mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ack {
    /// The snapshot the buffer moved to.
    pub snapshot: SnapshotId,
    /// True when the step's journal record crossed the process boundary
    /// before this acknowledgement; false when the buffer runs unjournaled.
    pub journaled: bool,
}

/// A buffer bound to a file.
#[derive(Debug)]
pub struct Buffer {
    path: PathBuf,
    doc: Document,
    journal: Option<Journal>,
    journal_path: PathBuf,
    journal_error: Option<String>,
    ledger: Ledger,
    saved_generation: u64,
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> BufferError + '_ {
    move |source| BufferError::Io {
        path: path.to_owned(),
        source,
    }
}

/// The path a file is journaled under: canonical where it exists, else its
/// canonical parent joined with its name.
fn canonical(path: &Path) -> PathBuf {
    if let Ok(c) = fs::canonicalize(path) {
        return c;
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = fs::canonicalize(parent).unwrap_or_else(|_| parent.to_owned());
    match path.file_name() {
        Some(name) => parent.join(name),
        None => parent,
    }
}

impl Buffer {
    /// Opens `path`, recovering any unsaved steps its journal holds.
    ///
    /// # Errors
    ///
    /// The file exists but cannot be read, or is not UTF-8. Journal trouble
    /// is never an error here: it is reported in [`OpenReport`].
    pub fn open(path: &Path, state: &StateDir) -> Result<(Self, OpenReport), BufferError> {
        let path = canonical(path);
        let (bytes, created) = match fs::read(&path) {
            Ok(bytes) => (bytes, false),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (Vec::new(), true),
            Err(e) => return Err(io_error(&path)(e)),
        };
        let text = String::from_utf8(bytes)
            .map_err(|_not_utf8| BufferError::NotUtf8 { path: path.clone() })?;
        let ledger = Ledger::in_state_dir(state.root());
        let journal_path = state.journal_for(&path);
        let id = path.display().to_string();
        let mut buffer = Self {
            doc: Document::new(id.clone(), Rope::from(text.as_str())),
            path,
            journal: None,
            journal_path,
            journal_error: None,
            ledger,
            saved_generation: 0,
        };
        let mut report = OpenReport {
            created,
            recovery: None,
            replayed: 0,
            journal_error: None,
        };
        match Journal::open(&buffer.journal_path, text.as_bytes(), &id) {
            Ok((journal, recovered)) => {
                report.replayed = buffer.replay(&recovered.steps);
                buffer.journal = Some(journal);
                buffer.log_recovery(&recovered.recovery, report.replayed);
                report.recovery = Some(recovered.recovery);
            }
            Err(e) => {
                let why = e.to_string();
                buffer.journal_error = Some(why.clone());
                report.journal_error = Some(why);
            }
        }
        Ok((buffer, report))
    }

    /// Replays recovered steps, rebuilding the undo tree too. Stops at the
    /// first step that does not fit, keeping what replayed.
    fn replay(&mut self, steps: &[Step]) -> usize {
        let mut replayed = 0;
        for step in steps {
            let ok = match step.kind {
                StepKind::Edit => self.doc.edit(step.edits.clone()).is_ok(),
                StepKind::Undo => self.doc.undo().is_some(),
                StepKind::Redo => self.doc.redo().is_some(),
            };
            if !ok {
                break;
            }
            replayed += 1;
        }
        replayed
    }

    fn log_recovery(&self, recovery: &Recovery, replayed: usize) {
        let (kind, detail) = match recovery {
            Recovery::Absent | Recovery::Clean if replayed == 0 => return,
            Recovery::Absent | Recovery::Clean => {
                (IncidentKind::Recovery, json!({"replayed": replayed}))
            }
            Recovery::TornTail { discarded } => (
                IncidentKind::Recovery,
                json!({"replayed": replayed, "torn_tail_bytes": discarded}),
            ),
            Recovery::Quarantined {
                moved_to,
                stopped_at,
            } => (
                IncidentKind::Quarantine,
                json!({"replayed": replayed, "moved_to": moved_to.display().to_string(), "stopped_at": stopped_at, "reason": "corrupt-prefix"}),
            ),
            Recovery::BaseMismatch { moved_to } => (
                IncidentKind::Quarantine,
                json!({"moved_to": moved_to.display().to_string(), "reason": "base-mismatch"}),
            ),
        };
        // The ledger is evidence, not a dependency: a failed write is
        // surfaced by `mj doctor` finding the gap, never by refusing to
        // open the file.
        let _ = self.ledger.record(kind, Some(&self.path), &detail);
    }

    /// The file this buffer edits.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The journal file.
    #[must_use]
    pub fn journal_path(&self) -> &Path {
        &self.journal_path
    }

    /// The document.
    #[must_use]
    pub fn document(&self) -> &Document {
        &self.doc
    }

    /// The current text.
    #[must_use]
    pub fn text(&self) -> &Rope {
        self.doc.text()
    }

    /// True when the text differs from the last save (or open).
    #[must_use]
    pub fn is_modified(&self) -> bool {
        self.doc.generation() != self.saved_generation
    }

    /// Why the buffer runs unjournaled, when it does.
    #[must_use]
    pub fn journal_error(&self) -> Option<&str> {
        self.journal_error.as_deref()
    }

    /// Journals a step; on failure the buffer degrades to unjournaled and
    /// keeps editing (PRD #1 §5.9), and the acknowledgement says so.
    fn journal(&mut self, kind: StepKind, edits: Vec<Edit>) -> bool {
        let Some(journal) = self.journal.as_mut() else {
            return false;
        };
        let step = Step {
            kind,
            generation: self.doc.generation(),
            edits,
        };
        match journal.append(&step) {
            Ok(()) => {
                if journal.sync_due() {
                    // The interactive caller hands this to a background
                    // thread; the buffer has no thread of its own, so it
                    // starts one per sync. A failed sync leaves the record
                    // with the OS, which is what SIGKILL needs.
                    if let Ok(syncer) = journal.syncer() {
                        std::thread::spawn(move || {
                            let _ = syncer.sync();
                        });
                    }
                }
                true
            }
            Err(e) => {
                self.journal_error = Some(e.to_string());
                self.journal = None;
                false
            }
        }
    }

    /// Applies an edit group as one undoable, journaled step.
    ///
    /// # Errors
    ///
    /// [`BufferError::Edit`] when the group does not fit; nothing changes.
    pub fn edit(&mut self, edits: Vec<Edit>) -> Result<Ack, BufferError> {
        let snapshot = self.doc.edit(edits.clone())?;
        let journaled = self.journal(StepKind::Edit, edits);
        Ok(Ack {
            snapshot,
            journaled,
        })
    }

    /// Applies a hashline set as one undoable, journaled step.
    ///
    /// # Errors
    ///
    /// The refusal — a stale or rejected set — which changes nothing and
    /// journals nothing.
    pub fn apply_hashline(&mut self, ops: &[Op]) -> Result<Ack, HashlineResult> {
        match self.doc.apply_hashline(ops) {
            HashlineResult::Applied(snapshot) => {
                // The step just pushed onto the undo tree holds the exact
                // byte edits the set produced; those are what replay needs.
                let edits = self
                    .doc
                    .undo_tree()
                    .current_edits()
                    .map(<[Edit]>::to_vec)
                    .unwrap_or_default();
                let journaled = self.journal(StepKind::Edit, edits);
                Ok(Ack {
                    snapshot,
                    journaled,
                })
            }
            refused @ HashlineResult::Refused(_) => Err(refused),
        }
    }

    /// Undoes one step, journaled; `None` at the root.
    pub fn undo(&mut self) -> Option<Ack> {
        let snapshot = self.doc.undo()?;
        let journaled = self.journal(StepKind::Undo, Vec::new());
        Some(Ack {
            snapshot,
            journaled,
        })
    }

    /// Redoes one step, journaled; `None` without a future.
    pub fn redo(&mut self) -> Option<Ack> {
        let snapshot = self.doc.redo()?;
        let journaled = self.journal(StepKind::Redo, Vec::new());
        Some(Ack {
            snapshot,
            journaled,
        })
    }

    /// Saves atomically, then starts a fresh journal for the saved content.
    ///
    /// # Errors
    ///
    /// Any failure to write, sync or rename; the file on disk is then the
    /// old one, untouched.
    pub fn save(&mut self) -> Result<(), BufferError> {
        let text = self.doc.text().to_string();
        let dir = self
            .path
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .to_owned();
        let name = self
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or(BufferError::NoFile)?;
        let tmp = dir.join(format!(".{name}.mj-save-{}", std::process::id()));
        let result = (|| -> io::Result<()> {
            let mut file = File::create(&tmp)?;
            file.write_all(text.as_bytes())?;
            if let Ok(meta) = fs::metadata(&self.path) {
                fs::set_permissions(&tmp, meta.permissions())?;
            }
            file.sync_all()?;
            fs::rename(&tmp, &self.path)?;
            File::open(&dir)?.sync_all()
        })();
        if let Err(e) = result {
            let _ = fs::remove_file(&tmp);
            return Err(io_error(&self.path)(e));
        }
        self.saved_generation = self.doc.generation();
        let id = self.path.display().to_string();
        match Journal::create(&self.journal_path, text.as_bytes(), &id) {
            Ok(journal) => {
                self.journal = Some(journal);
                self.journal_error = None;
            }
            Err(e) => {
                self.journal = None;
                self.journal_error = Some(e.to_string());
            }
        }
        Ok(())
    }
}
