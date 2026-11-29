// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! A buffer: a document bound to a file, its journal and its recovery
//! (PRD #1 §5.3, §5.9).
//!
//! - **Open** reads the file (UTF-8; anything else is refused with a clear
//!   error rather than mangled), recovers its journal under the state
//!   directory, and replays the unsaved steps the journal holds for exactly
//!   this content. Each repair — a torn tail cut, a corrupt or stale
//!   journal moved aside, a replay that stopped early — is written to the
//!   incident ledger before the next step can fail. A journal that cannot
//!   be opened never blocks the buffer: it opens unjournaled and says so.
//! - **Every mutation** is journaled before the call returns, so whatever
//!   surface acknowledges it has the record across the process boundary
//!   first (MJ-STR-0007). The returned [`Ack`] says whether it was.
//! - **Save** refuses to overwrite a file that changed on disk since it was
//!   read (unless forced), writes a fresh, exclusively created temporary
//!   file beside it, syncs it, renames it over the original, and syncs the
//!   directory; then it starts a fresh journal based on the saved content.
//!
//! # Declared limits
//!
//! Save replaces the file's inode. Mode bits are kept, and ownership is
//! restored where the process may; ACLs, extended attributes and security
//! labels are not carried over.

use std::collections::hash_map::RandomState;
use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use serde_json::{Value, json};
use stratum::document::HashlineResult;
use stratum::edit::EditError;
use stratum::hashline::Op;
use stratum::journal::{self, Journal, JournalError, Recovery, Step, StepKind};
use stratum::{Document, Edit, Rope, SnapshotId};

use crate::ledger::{IncidentKind, Ledger};
use crate::state::StateDir;

/// How many symbolic links [`canonical`] follows before giving up, as the
/// kernel does (`MAXSYMLINKS`).
const MAX_LINKS: usize = 40;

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
    /// The path names something other than a regular file (a directory, a
    /// FIFO, a device): it is refused before anything reads from it.
    #[error("{path} is not a regular file")]
    NotRegular {
        /// The path.
        path: PathBuf,
    },
    /// The buffer was opened for a dry run ([`Buffer::preview`]): it is
    /// never written.
    #[error("{path} was opened for a dry run; nothing is written")]
    DryRun {
        /// The file.
        path: PathBuf,
    },
    /// The file changed on disk since the buffer read it; saving would
    /// overwrite those changes. [`Buffer::save_over`] saves anyway.
    #[error("{path} changed on disk since it was opened; saving would overwrite that change")]
    ChangedOnDisk {
        /// The file.
        path: PathBuf,
    },
}

/// A fault the buffer degraded around: why it runs unjournaled, or an
/// incident the ledger could not record. Editing goes on; the caller
/// reports it in the `error_envelope.v1` shape under its stable `code`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fault {
    /// The stable code: `journal.locked`, `journal.io`,
    /// `journal.sync_failed` or `ledger.unwritable`.
    pub code: &'static str,
    /// What happened, for a person.
    pub message: String,
}

impl Fault {
    /// The fault a journal error leaves the buffer in.
    fn journal(e: &JournalError) -> Self {
        match e {
            JournalError::Locked(_) => Fault {
                code: "journal.locked",
                message: e.to_string(),
            },
            _ => Fault {
                code: "journal.io",
                message: e.to_string(),
            },
        }
    }

    /// An incident the ledger could not record.
    fn ledger(message: String) -> Self {
        Fault {
            code: "ledger.unwritable",
            message,
        }
    }
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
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
    /// How many recovered steps did not fit and were set aside with their
    /// journal.
    pub unreplayable: usize,
    /// Why the buffer is unjournaled, when a fault made it so. `None` for
    /// a dry run ([`Buffer::preview`]), which journals nothing by design.
    pub journal_error: Option<Fault>,
    /// Every incident the ledger could not record, with why: each event
    /// happened, and the caller must report it.
    pub ledger_errors: Vec<Fault>,
    /// For a dry run ([`Buffer::preview`]), what a real open would find in
    /// the journal — `clean`, `torn-tail`, `quarantined` or
    /// `base-mismatch` — where `recovery` is `None` because nothing was
    /// repaired. `None` for a real open, or when there is no journal.
    pub would_recover: Option<&'static str>,
}

/// What a save did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveReport {
    /// The directory entry was synced. When false the content is on disk,
    /// but a power loss could still revert the rename.
    pub directory_synced: bool,
    /// The original owner and group could be restored (always true when
    /// the file is new or already the process's).
    pub ownership_kept: bool,
    /// Every incident the save caused that the ledger could not record,
    /// with why: each event happened, and the caller must report it (the
    /// same contract, and spelling, as [`OpenReport::ledger_errors`]).
    pub ledger_errors: Vec<Fault>,
}

/// The acknowledgement of a mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ack {
    /// The snapshot the buffer moved to.
    pub snapshot: SnapshotId,
    /// True when the step's journal record crossed the process boundary
    /// before this acknowledgement; false when the buffer runs unjournaled
    /// or the step changed nothing.
    pub journaled: bool,
}

/// A buffer bound to a file.
#[derive(Debug)]
pub struct Buffer {
    path: PathBuf,
    doc: Document,
    journal: Option<Journal>,
    journal_path: PathBuf,
    journal_error: Option<Fault>,
    ledger: Ledger,
    saved_generation: u64,
    /// BLAKE3 of the content on disk when it was last read or written.
    disk_hash: Option<[u8; 32]>,
    /// Set by a background fsync that failed; the next append retries.
    sync_failed: Arc<AtomicBool>,
    /// Opened by [`Buffer::preview`]: never journaled, logged or saved.
    dry_run: bool,
    /// The exclusive hold on this file's journal, while the buffer has it;
    /// held for its `Drop`, which releases the lock with the buffer.
    journal_lock: Option<journal::Lock>,
    /// Tickets for background fsyncs: only the latest-issued may clear
    /// `sync_failed`, so an older sync finishing late cannot erase a newer
    /// failure.
    sync_issued: Arc<AtomicU64>,
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> BufferError + '_ {
    move |source| BufferError::Io {
        path: path.to_owned(),
        source,
    }
}

/// The path a file is journaled and saved under: canonical where it
/// exists; for a symbolic link whose target is missing, the target (so a
/// save writes through the link rather than replacing it); otherwise the
/// canonical parent joined with the name.
fn canonical(path: &Path) -> PathBuf {
    let mut current = path.to_owned();
    for _ in 0..MAX_LINKS {
        if let Ok(c) = fs::canonicalize(&current) {
            return c;
        }
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let Ok(target) = fs::read_link(&current) else {
                    break;
                };
                current = match current.parent() {
                    Some(dir) if target.is_relative() => dir.join(target),
                    _ => target,
                };
            }
            _ => break,
        }
    }
    let parent = current
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = fs::canonicalize(parent).unwrap_or_else(|_| parent.to_owned());
    match current.file_name() {
        Some(name) => parent.join(name),
        None => parent,
    }
}

/// Reads a regular file and nothing else. The path is checked before it is
/// opened, so a FIFO or a device is refused without blocking or reading;
/// the opened handle is checked again, so a swap between the two cannot
/// slip one through; and the open never blocks.
fn read_regular(path: &Path) -> Result<Vec<u8>, BufferError> {
    use std::io::Read as _;
    let not_regular = || BufferError::NotRegular {
        path: path.to_owned(),
    };
    let meta = fs::metadata(path).map_err(io_error(path))?;
    if !meta.is_file() {
        return Err(not_regular());
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
    let mut file = options.open(path).map_err(io_error(path))?;
    if !file.metadata().map_err(io_error(path))?.is_file() {
        return Err(not_regular());
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(io_error(path))?;
    Ok(bytes)
}

fn hash_of(bytes: &[u8]) -> [u8; 32] {
    *blake3::hash(bytes).as_bytes()
}

/// An unpredictable temporary name beside `name`, from the process's
/// random hashing keys, the time and a counter.
fn temp_name(name: &str, attempt: u32) -> String {
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u32(std::process::id());
    hasher.write_u32(attempt);
    hasher.write_i128(jiff::Timestamp::now().as_nanosecond());
    format!(".{name}.mj-save-{:016x}", hasher.finish())
}

impl Buffer {
    /// Opens `path`, recovering any unsaved steps its journal holds.
    ///
    /// # Errors
    ///
    /// The file exists but cannot be read, or is not UTF-8. Journal and
    /// ledger trouble is never an error here: it is reported in
    /// [`OpenReport`].
    pub fn open(path: &Path, state: &StateDir) -> Result<(Self, OpenReport), BufferError> {
        let (mut buffer, mut report, text) = Self::read(path, state)?;
        if let Err(why) = buffer.start_journal(text.as_bytes(), &mut report) {
            buffer.journal_error = Some(why.clone());
            report.journal_error = Some(why);
        }
        Ok((buffer, report))
    }

    /// Opens `path` for a dry run: the buffer holds what [`Buffer::open`]
    /// would show — an intact journal prefix written against exactly this
    /// content is replayed, in memory — but nothing is repaired, locked,
    /// journaled or logged, and a save is refused
    /// ([`BufferError::DryRun`]). [`OpenReport::would_recover`] says what a
    /// real open would find.
    ///
    /// # Errors
    ///
    /// As [`Buffer::open`].
    pub fn preview(path: &Path, state: &StateDir) -> Result<(Self, OpenReport), BufferError> {
        let (mut buffer, mut report, text) = Self::read(path, state)?;
        buffer.dry_run = true;
        match journal::peek(&buffer.journal_path) {
            Ok(None) => {}
            Ok(Some(peeked)) => {
                let fits = peeked
                    .header
                    .as_ref()
                    .is_none_or(|h| h.written_against(text.as_bytes()));
                // Recovery's order: a corrupt journal is quarantined first,
                // and a quarantined one is not set aside again for its base.
                report.would_recover = Some(match peeked.state {
                    "corrupt" => "quarantined",
                    _ if !fits => "base-mismatch",
                    other => other,
                });
                if fits {
                    report.replayed = buffer.replay(&peeked.steps);
                    report.unreplayable = peeked.steps.len() - report.replayed;
                }
            }
            Err(e) => {
                let fault = Fault {
                    code: "journal.io",
                    message: format!(
                        "the journal {} could not be read: {e}",
                        buffer.journal_path.display()
                    ),
                };
                buffer.journal_error = Some(fault.clone());
                report.journal_error = Some(fault);
            }
        }
        Ok((buffer, report))
    }

    /// Reads `path` into an unjournaled buffer: the part of opening that
    /// touches nothing but the file.
    fn read(path: &Path, state: &StateDir) -> Result<(Self, OpenReport, String), BufferError> {
        let path = canonical(path);
        let (bytes, created) = match read_regular(&path) {
            Ok(bytes) => (bytes, false),
            Err(BufferError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
                (Vec::new(), true)
            }
            Err(e) => return Err(e),
        };
        let disk_hash = (!created).then(|| hash_of(&bytes));
        let text = String::from_utf8(bytes)
            .map_err(|_not_utf8| BufferError::NotUtf8 { path: path.clone() })?;
        let id = path.display().to_string();
        let buffer = Self {
            doc: Document::new(id, Rope::from(text.as_str())),
            journal_path: state.journal_for(&path),
            path,
            journal: None,
            journal_error: None,
            ledger: Ledger::in_state_dir(state.root()),
            saved_generation: 0,
            disk_hash,
            sync_failed: Arc::new(AtomicBool::new(false)),
            sync_issued: Arc::new(AtomicU64::new(0)),
            dry_run: false,
            journal_lock: None,
        };
        let report = OpenReport {
            created,
            recovery: None,
            replayed: 0,
            unreplayable: 0,
            journal_error: None,
            ledger_errors: Vec::new(),
            would_recover: None,
        };
        Ok((buffer, report, text))
    }

    /// Recovers, logs each repair as it happens, replays, and starts the
    /// journal. Returns why the buffer runs unjournaled, on failure.
    fn start_journal(&mut self, base: &[u8], report: &mut OpenReport) -> Result<(), Fault> {
        // Hold the journal before touching it: another editor of this file
        // keeps its journal, untouched, and this buffer runs unjournaled.
        self.journal_lock =
            Some(journal::lock(&self.journal_path).map_err(|e| Fault::journal(&e))?);
        let id = self.path.display().to_string();
        let mut recovered = Journal::recover(&self.journal_path).map_err(|e| Fault::journal(&e))?;
        self.log_repair(&recovered.recovery, report);
        let before = recovered.recovery.clone();
        Journal::set_aside_if_stale(&self.journal_path, &mut recovered, base)
            .map_err(|e| Fault::journal(&e))?;
        if recovered.recovery != before {
            self.log_repair(&recovered.recovery, report);
        }
        report.recovery = Some(recovered.recovery.clone());

        report.replayed = self.replay(&recovered.steps);
        report.unreplayable = recovered.steps.len() - report.replayed;
        let journal = if report.unreplayable > 0 {
            // A step that does not fit means the journal and the content
            // disagree. Appending behind it would bury every later record
            // (replay stops there forever), so the journal is set aside and
            // a fresh one holds exactly what replayed.
            // Recovery may already have moved a corrupt journal aside; the
            // evidence is wherever it went, never the fresh journal now at
            // the canonical path.
            let moved_to = match &recovered.recovery {
                Recovery::Quarantined { moved_to, .. } => moved_to.clone(),
                _ => journal::set_aside(&self.journal_path).map_err(|e| Fault::journal(&e))?,
            };
            self.log(
                IncidentKind::Quarantine,
                &json!({
                    "reason": "replay-stopped",
                    "replayed": report.replayed,
                    "unreplayable": report.unreplayable,
                    "moved_to": moved_to.display().to_string(),
                }),
                report,
            );
            Journal::restart(
                &self.journal_path,
                base,
                &id,
                &recovered.steps[..report.replayed],
            )
            .map_err(|e| Fault::journal(&e))?
        } else {
            Journal::start(&self.journal_path, base, &id, &recovered)
                .map_err(|e| Fault::journal(&e))?
        };
        if report.replayed > 0 && report.unreplayable == 0 {
            self.log(
                IncidentKind::Recovery,
                &json!({"replayed": report.replayed}),
                report,
            );
        }
        self.journal = Some(journal);
        Ok(())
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

    fn log_repair(&self, recovery: &Recovery, report: &mut OpenReport) {
        let (kind, detail) = match recovery {
            Recovery::Absent | Recovery::Clean => return,
            Recovery::TornTail { discarded } => (
                IncidentKind::Recovery,
                json!({"torn_tail_bytes": discarded}),
            ),
            Recovery::Quarantined {
                moved_to,
                stopped_at,
            } => (
                IncidentKind::Quarantine,
                json!({"reason": "corrupt-prefix", "moved_to": moved_to.display().to_string(), "stopped_at": stopped_at}),
            ),
            Recovery::BaseMismatch { moved_to } => (
                IncidentKind::Quarantine,
                json!({"reason": "base-mismatch", "moved_to": moved_to.display().to_string()}),
            ),
        };
        self.log(kind, &detail, report);
    }

    /// Writes an incident; a write failure is kept in the report so the
    /// caller reports it — an owed event is never dropped silently.
    fn log(&self, kind: IncidentKind, detail: &Value, report: &mut OpenReport) {
        if let Err(e) = self.ledger.record(kind, Some(&self.path), detail) {
            report.ledger_errors.push(Fault::ledger(format!(
                "a {} incident could not be recorded in {}: {e}",
                kind.as_str(),
                self.ledger.path().display()
            )));
        }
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

    /// Why the buffer runs unjournaled, or why its durability window is
    /// currently unbounded, when either holds.
    #[must_use]
    pub fn journal_error(&self) -> Option<Fault> {
        if let Some(e) = &self.journal_error {
            return Some(e.clone());
        }
        self.sync_failed.load(Ordering::Acquire).then(|| Fault {
            code: "journal.sync_failed",
            message: "a background fsync of the journal failed; it is retried on the next edit, and until it succeeds a power loss could lose acknowledged edits".to_owned(),
        })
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
        if let Err(e) = journal.append(&step) {
            self.journal_error = Some(Fault::journal(&e));
            self.journal = None;
            return false;
        }
        // A due sync — or a retry after a failed one — runs on a
        // background thread, never on the caller's (§5.11). A failure is
        // recorded, not swallowed: it keeps the retry armed and is
        // reported through journal_error().
        if journal.sync_due() || self.sync_failed.load(Ordering::Acquire) {
            match journal.syncer() {
                Ok(syncer) => {
                    let failed = Arc::clone(&self.sync_failed);
                    let issued = Arc::clone(&self.sync_issued);
                    let ticket = issued.fetch_add(1, Ordering::AcqRel) + 1;
                    let spawned = std::thread::Builder::new()
                        .name("mj-journal-sync".into())
                        .spawn(move || {
                            if syncer.sync().is_err() {
                                failed.store(true, Ordering::Release);
                            } else if ticket == issued.load(Ordering::Acquire) {
                                // Only the newest sync covers every record
                                // so far; an older one cannot clear a
                                // failure it never saw.
                                failed.store(false, Ordering::Release);
                            }
                        });
                    if spawned.is_err() {
                        self.sync_failed.store(true, Ordering::Release);
                    }
                }
                Err(_no_handle) => self.sync_failed.store(true, Ordering::Release),
            }
        }
        true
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

    /// Applies a hashline set as one undoable, journaled step. The journal
    /// records exactly the byte edits the set produced; an empty set
    /// changes nothing and journals nothing.
    ///
    /// # Errors
    ///
    /// The refusal — a stale or rejected set — which changes nothing and
    /// journals nothing.
    pub fn apply_hashline(&mut self, ops: &[Op]) -> Result<Ack, HashlineResult> {
        match self.doc.apply_hashline(ops) {
            HashlineResult::Applied(snapshot, edits) if edits.is_empty() => Ok(Ack {
                snapshot,
                journaled: false,
            }),
            HashlineResult::Applied(snapshot, edits) => {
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

    /// Saves, refusing to overwrite a change made on disk since the buffer
    /// read the file.
    ///
    /// # Errors
    ///
    /// [`BufferError::ChangedOnDisk`] when the file on disk is no longer
    /// what the buffer read; [`BufferError::Io`] when the write, sync or
    /// rename fails, in which case the file on disk is the old one;
    /// [`BufferError::DryRun`] for a buffer [`Buffer::preview`] opened.
    pub fn save(&mut self) -> Result<SaveReport, BufferError> {
        if self.dry_run {
            return Err(BufferError::DryRun {
                path: self.path.clone(),
            });
        }
        let on_disk = match read_regular(&self.path) {
            Ok(bytes) => Some(hash_of(&bytes)),
            Err(BufferError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        if on_disk != self.disk_hash {
            return Err(BufferError::ChangedOnDisk {
                path: self.path.clone(),
            });
        }
        self.save_over()
    }

    /// Saves whatever is on disk now — the explicit overwrite a caller
    /// chooses after [`BufferError::ChangedOnDisk`].
    ///
    /// # Errors
    ///
    /// [`BufferError::Io`] when the write, sync or rename fails; the file
    /// on disk is then the old one. [`BufferError::DryRun`] for a buffer
    /// [`Buffer::preview`] opened.
    pub fn save_over(&mut self) -> Result<SaveReport, BufferError> {
        if self.dry_run {
            return Err(BufferError::DryRun {
                path: self.path.clone(),
            });
        }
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
        let original = fs::metadata(&self.path).ok();

        // An exclusively created temporary with an unpredictable name: a
        // planted file or symlink at a guessed name is never written
        // through (Security Posture T10).
        let mut attempt = 0;
        let (tmp, mut file) = loop {
            let candidate = dir.join(temp_name(&name, attempt));
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            // Owner-only until the original's mode is applied, so the
            // content is never briefly readable to others.
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            match options.open(&candidate) {
                Ok(file) => break (candidate, file),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && attempt < 16 => {
                    attempt += 1;
                }
                Err(e) => return Err(io_error(&self.path)(e)),
            }
        };
        let mut ownership_kept = true;
        let written = (|| -> io::Result<()> {
            file.write_all(text.as_bytes())?;
            if let Some(meta) = &original {
                // Owner first: chown(2) clears setuid/setgid, so the mode is
                // applied after it.
                ownership_kept = restore_owner(&tmp, meta);
                fs::set_permissions(&tmp, meta.permissions())?;
            }
            file.sync_all()?;
            fs::rename(&tmp, &self.path)
        })();
        if let Err(e) = written {
            let _ = fs::remove_file(&tmp);
            return Err(io_error(&self.path)(e));
        }
        // The content is in place from here on; a directory-sync failure
        // is reported, not presented as a failed save.
        let directory_synced = File::open(&dir).and_then(|d| d.sync_all()).is_ok();
        self.saved_generation = self.doc.generation();
        self.disk_hash = Some(hash_of(text.as_bytes()));
        let mut report = SaveReport {
            directory_synced,
            ownership_kept,
            ledger_errors: Vec::new(),
        };
        self.restart_journal(&text, &mut report);
        Ok(report)
    }

    /// After a save, starts a fresh journal against the saved text.
    ///
    /// Only the holder of the journal's lock may write it: a buffer that
    /// opened locked out (another editor of this file holds it) takes the
    /// lock now if it has come free, and otherwise stays unjournaled rather
    /// than truncating a journal someone else is appending to.
    fn restart_journal(&mut self, text: &str, report: &mut SaveReport) {
        if self.journal_lock.is_none() {
            match journal::lock(&self.journal_path) {
                Ok(lock) => self.journal_lock = Some(lock),
                Err(e) => {
                    self.journal = None;
                    self.journal_error = Some(Fault::journal(&e));
                    return;
                }
            }
            // The journal now at the path was the last holder's, and that
            // editor may have died with acknowledged steps this buffer never
            // saw: it is evidence, moved aside and logged, never truncated.
            if fs::symlink_metadata(&self.journal_path).is_ok() {
                match journal::set_aside(&self.journal_path) {
                    Ok(moved_to) => {
                        if let Err(e) = self.ledger.record(
                            IncidentKind::Quarantine,
                            Some(&self.path),
                            &json!({
                                "reason": "inherited-journal",
                                "moved_to": moved_to.display().to_string(),
                            }),
                        ) {
                            report.ledger_errors.push(Fault::ledger(format!(
                                "a quarantine incident could not be recorded in {}: {e}",
                                self.ledger.path().display()
                            )));
                        }
                    }
                    Err(e) => {
                        // Give the lock back: holding it would let the next
                        // save skip this block and truncate the evidence.
                        // Unlocked, the next save finds the journal again and
                        // retries the move before anything is created.
                        self.journal_lock = None;
                        self.journal = None;
                        self.journal_error = Some(Fault::journal(&e));
                        return;
                    }
                }
            }
        }
        let id = self.path.display().to_string();
        match Journal::create(&self.journal_path, text.as_bytes(), &id) {
            Ok(journal) => {
                // The fresh journal is synced and the old one's records are
                // in the saved file: an earlier fsync failure is moot.
                self.journal = Some(journal);
                self.journal_error = None;
                self.sync_issued.fetch_add(1, Ordering::AcqRel);
                self.sync_failed.store(false, Ordering::Release);
            }
            Err(e) => {
                self.journal = None;
                self.journal_error = Some(Fault::journal(&e));
            }
        }
    }
}

/// Restores the original owner and group on the replacement file where the
/// process is allowed to; true when they already match or were restored.
#[cfg(unix)]
fn restore_owner(tmp: &Path, original: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(now) = fs::metadata(tmp) else {
        return false;
    };
    if now.uid() == original.uid() && now.gid() == original.gid() {
        return true;
    }
    std::os::unix::fs::chown(tmp, Some(original.uid()), Some(original.gid())).is_ok()
}

#[cfg(not(unix))]
fn restore_owner(_tmp: &Path, _original: &fs::Metadata) -> bool {
    true
}
