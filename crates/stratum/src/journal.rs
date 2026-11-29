// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! The append-only edit journal (PRD #1 §5.3, §6.3, §5.9).
//!
//! # Durability
//!
//! Every [`Journal::append`] hands its record to the OS with one `write(2)`
//! before it returns — no userspace buffer — so a caller that acknowledges
//! a mutation after `append` returns has put the record across the process
//! boundary first (MJ-STR-0007), and a `SIGKILL` loses nothing that was
//! acknowledged. What survives a power loss is bounded by the `fsync`
//! window instead: [`Journal::sync_due`] reports when the configured policy
//! (default ≤ 64 records or ≤ 1 s) wants one, and [`Journal::syncer`] hands a
//! background thread the handle to do it, so no `fsync` ever runs on the
//! interactive path (§5.11).
//!
//! # Format (version 1)
//!
//! All integers little-endian.
//!
//! ```text
//! header  = "MJJOURNL" u16:version=1 u16:flags=0 [32]base_hash u64:base_len
//!           u32:path_len path [8]check
//! record  = u32:payload_len payload [8]check
//! payload = u8:kind u64:generation u32:count { u64:start u32:len removed u32:len inserted }*
//! check   = the first 8 bytes of BLAKE3 over the bytes it follows
//! ```
//!
//! `base_hash` is the BLAKE3 of the file content the records apply to (the
//! file as last opened or saved), so replay never lays edits onto a file
//! that changed underneath it. The magic and version make the file
//! version-detectable without guessing (§5.16, MJ-CON-0017).
//!
//! # Recovery
//!
//! [`Journal::recover`] reads the intact prefix. A **torn tail** — a final
//! record cut short by a crash mid-append — is normal: the intact prefix is
//! kept and the file is truncated to it. A **corrupt prefix** — bytes replay
//! cannot pass with more bytes after them — is different in kind: appending
//! behind it would bury every later record forever. The file is moved aside
//! to a timestamped quarantine name beside it, a fresh journal starts at the
//! canonical path, and the recovered records are re-recorded in it. Neither
//! case blocks the buffer from opening.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::edit::Edit;

/// The file magic.
pub const MAGIC: &[u8; 8] = b"MJJOURNL";

/// The format version this build writes and reads.
pub const VERSION: u16 = 1;

/// Bytes of BLAKE3 kept as a frame check.
const CHECK: usize = 8;

/// The largest record this build writes or reads. A longer declared length
/// is corruption, not a torn append, and is never allocated: one step of a
/// text edit is far below this, and the cap bounds the memory a hostile
/// journal can make recovery spend.
const MAX_RECORD: usize = 64 << 20;

/// How far past a bad frame recovery looks for an intact one before it
/// calls the bad frame a torn tail. A torn append is the last thing in the
/// file, so any intact frame after it proves corruption instead; a tail
/// longer than this is quarantined rather than searched, because quarantine
/// keeps the bytes and truncation does not.
const TORN_SEARCH: usize = 1 << 20;

/// How a recorded step changed the document, so replay can rebuild the
/// undo tree as well as the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StepKind {
    /// A new edit group (an edit or a hashline set).
    Edit,
    /// An undo.
    Undo,
    /// A redo.
    Redo,
}

impl StepKind {
    fn code(self) -> u8 {
        match self {
            StepKind::Edit => 1,
            StepKind::Undo => 2,
            StepKind::Redo => 3,
        }
    }

    fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(StepKind::Edit),
            2 => Some(StepKind::Undo),
            3 => Some(StepKind::Redo),
            _ => None,
        }
    }
}

/// One recorded step: what kind, the generation it produced, and the edits
/// that took the text there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// The kind of step.
    pub kind: StepKind,
    /// The document generation after the step.
    pub generation: u64,
    /// The edits, in application order.
    pub edits: Vec<Edit>,
}

/// When the background syncer should `fsync`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncPolicy {
    /// Sync once this many records are unsynced.
    pub max_records: u32,
    /// Sync once the oldest unsynced record is this old.
    pub max_age: Duration,
}

impl Default for SyncPolicy {
    /// PRD #1 §6.3: ≤ 1 s or 64 ops, whichever first.
    fn default() -> Self {
        Self {
            max_records: 64,
            max_age: Duration::from_secs(1),
        }
    }
}

/// The journal's header fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    /// BLAKE3 of the content the records apply to.
    pub base_hash: [u8; 32],
    /// Length of that content.
    pub base_len: u64,
    /// The file the journal belongs to, for reports.
    pub path: String,
}

impl Header {
    /// True when the journal's records were written against exactly `base`
    /// — the only content they may be replayed onto.
    #[must_use]
    pub fn written_against(&self, base: &[u8]) -> bool {
        self.base_len == base.len() as u64 && self.base_hash == *blake3::hash(base).as_bytes()
    }
}

/// What [`Journal::recover`] found and did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recovery {
    /// No journal existed.
    Absent,
    /// The journal read to its end.
    Clean,
    /// A torn final record was cut off; the intact prefix was kept.
    TornTail {
        /// Bytes discarded.
        discarded: u64,
    },
    /// The journal could not be read past some point with bytes after it;
    /// it was moved aside and a fresh one started.
    Quarantined {
        /// Where the corrupt file now lives.
        moved_to: PathBuf,
        /// Byte offset replay stopped at.
        stopped_at: u64,
    },
    /// The journal was written against different file content than the
    /// file now holds (it was saved or changed elsewhere), so its steps
    /// cannot apply; it was moved aside and a fresh one started.
    BaseMismatch {
        /// Where the set-aside journal now lives.
        moved_to: PathBuf,
    },
}

/// The recovered state of a journal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recovered {
    /// The header, when one could be read.
    pub header: Option<Header>,
    /// The steps of the intact prefix, in order.
    pub steps: Vec<Step>,
    /// What recovery did to the file.
    pub recovery: Recovery,
}

/// Errors from journal I/O. Callers degrade (the editor keeps running and
/// says the journal is off); they never unwrap.
#[derive(Debug, thiserror::Error)]
pub enum JournalError {
    /// File I/O failed.
    #[error("journal I/O on {path}: {source}")]
    Io {
        /// The journal file.
        path: PathBuf,
        /// The underlying error.
        source: io::Error,
    },
    /// A record would exceed the frame size limit.
    #[error("a journal record of {0} bytes exceeds the frame limit")]
    TooLarge(usize),
    /// Another holder — another `mj` process, or another buffer on the same
    /// file — has the journal locked.
    #[error("the journal {0} is in use by another editor of the same file")]
    Locked(PathBuf),
}

/// An exclusive hold on a journal, taken before recovery and kept for as
/// long as the journal is written: two editors of one file never interleave
/// their histories in one journal. It is a lock on a sidecar file, so
/// recovery may move or replace the journal itself while it is held.
#[derive(Debug)]
pub struct Lock {
    _file: File,
}

/// Takes the exclusive lock for the journal at `path`.
///
/// # Errors
///
/// [`JournalError::Locked`] when another holder has it;
/// [`JournalError::Io`] when the lock file cannot be opened.
pub fn lock(path: &Path) -> Result<Lock, JournalError> {
    let io = |source| JournalError::Io {
        path: path.to_owned(),
        source,
    };
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(io)?;
    }
    let mut name = path.as_os_str().to_owned();
    name.push(".lock");
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(PathBuf::from(name))
        .map_err(io)?;
    match file.try_lock() {
        Ok(()) => Ok(Lock { _file: file }),
        Err(std::fs::TryLockError::WouldBlock) => Err(JournalError::Locked(path.to_owned())),
        Err(std::fs::TryLockError::Error(e)) => Err(io(e)),
    }
}

/// An open journal, positioned for appending.
#[derive(Debug)]
pub struct Journal {
    path: PathBuf,
    file: File,
    policy: SyncPolicy,
    unsynced: u32,
    oldest_unsynced: Option<Instant>,
}

impl Journal {
    /// Creates (or replaces) the journal at `path` with a fresh header for
    /// `base`, and syncs it.
    ///
    /// # Errors
    ///
    /// [`JournalError::Io`] if the file cannot be written.
    pub fn create(path: &Path, base: &[u8], file_path: &str) -> Result<Self, JournalError> {
        let io = |source| JournalError::Io {
            path: path.to_owned(),
            source,
        };
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(io)?;
        }
        let header = Header {
            base_hash: *blake3::hash(base).as_bytes(),
            base_len: base.len() as u64,
            path: file_path.to_owned(),
        };
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)
            .map_err(io)?;
        file.write_all(&encode_header(&header)).map_err(io)?;
        file.sync_data().map_err(io)?;
        drop(file);
        // Appending goes through an O_APPEND handle, so a record always lands
        // at the end of the file. Exclusion is the caller's: only the holder
        // of the journal's [`lock`] may create or append to it.
        Self::reopen(path)
    }

    /// Reads whatever journal exists at `path`, repairing the file as the
    /// module docs describe: a torn tail is truncated off, a corrupt prefix
    /// is quarantined. Returns the intact steps for the caller to replay.
    ///
    /// # Errors
    ///
    /// [`JournalError::Io`] when the file exists but cannot be read, or the
    /// repair cannot be written.
    pub fn recover(path: &Path) -> Result<Recovered, JournalError> {
        let io = |source| JournalError::Io {
            path: path.to_owned(),
            source,
        };
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(Recovered {
                    header: None,
                    steps: Vec::new(),
                    recovery: Recovery::Absent,
                });
            }
            Err(e) => return Err(io(e)),
        };
        let scan = scan(&bytes);
        let recovery = match scan.stop {
            Stop::End => Recovery::Clean,
            Stop::Torn => {
                let file = OpenOptions::new().write(true).open(path).map_err(io)?;
                file.set_len(scan.intact as u64).map_err(io)?;
                file.sync_data().map_err(io)?;
                Recovery::TornTail {
                    discarded: (bytes.len() - scan.intact) as u64,
                }
            }
            Stop::Corrupt => {
                let moved_to = set_aside(path)?;
                Recovery::Quarantined {
                    moved_to,
                    stopped_at: scan.intact as u64,
                }
            }
        };
        Ok(Recovered {
            header: scan.header,
            steps: scan.steps,
            recovery,
        })
    }

    /// Opens the journal for a file whose current content is `base`:
    /// recovers whatever journal exists, and returns it ready to append,
    /// with the steps to replay onto `base` — none unless the journal was
    /// written against exactly this content.
    ///
    /// A recovered prefix whose file had to be quarantined is re-recorded in
    /// the fresh journal, so it is not lost a second time. A journal whose
    /// base differs from `base` is set aside, never replayed.
    ///
    /// This is [`Journal::recover`], [`Journal::set_aside_if_stale`] and
    /// [`Journal::start`] in order; a caller that must log each repair
    /// before the next step can fail calls them itself.
    ///
    /// # Errors
    ///
    /// [`JournalError::Io`] when the journal cannot be read or written; the
    /// caller then runs without a journal and says so.
    pub fn open(
        path: &Path,
        base: &[u8],
        file_path: &str,
    ) -> Result<(Self, Recovered), JournalError> {
        let mut recovered = Self::recover(path)?;
        Self::set_aside_if_stale(path, &mut recovered, base)?;
        let journal = Self::start(path, base, file_path, &recovered)?;
        Ok((journal, recovered))
    }

    /// When the recovered journal was written against content other than
    /// `base`, moves it aside (recording [`Recovery::BaseMismatch`]) and
    /// clears its steps: they cannot apply.
    ///
    /// # Errors
    ///
    /// [`JournalError::Io`] if the move fails; `recovered` is unchanged.
    pub fn set_aside_if_stale(
        path: &Path,
        recovered: &mut Recovered,
        base: &[u8],
    ) -> Result<(), JournalError> {
        let base_matches = recovered
            .header
            .as_ref()
            .is_some_and(|h| h.written_against(base));
        if recovered.header.is_none() || base_matches {
            return Ok(());
        }
        if !matches!(recovered.recovery, Recovery::Quarantined { .. }) {
            let moved_to = set_aside(path)?;
            recovered.recovery = Recovery::BaseMismatch { moved_to };
        }
        recovered.steps.clear();
        Ok(())
    }

    /// Starts appending after recovery: reopens an intact journal, or
    /// creates a fresh one and re-records the recovered steps in it.
    ///
    /// # Errors
    ///
    /// [`JournalError::Io`] if the journal cannot be opened or written.
    pub fn start(
        path: &Path,
        base: &[u8],
        file_path: &str,
        recovered: &Recovered,
    ) -> Result<Self, JournalError> {
        let intact = recovered.header.is_some()
            && path.exists()
            && matches!(
                recovered.recovery,
                Recovery::Clean | Recovery::TornTail { .. }
            );
        if intact {
            return Self::reopen(path);
        }
        Self::restart(path, base, file_path, &recovered.steps)
    }

    /// Creates a fresh journal for `base` holding exactly `steps`, synced.
    ///
    /// # Errors
    ///
    /// [`JournalError::Io`] if the journal cannot be written.
    pub fn restart(
        path: &Path,
        base: &[u8],
        file_path: &str,
        steps: &[Step],
    ) -> Result<Self, JournalError> {
        let mut fresh = Self::create(path, base, file_path)?;
        for step in steps {
            fresh.append(step)?;
        }
        fresh.sync_now()?;
        Ok(fresh)
    }

    /// Reopens an intact journal for appending (after [`Journal::recover`]
    /// reported it clean or torn-and-truncated).
    ///
    /// # Errors
    ///
    /// [`JournalError::Io`] if the file cannot be opened.
    pub fn reopen(path: &Path) -> Result<Self, JournalError> {
        let mut file = OpenOptions::new()
            .append(true)
            .open(path)
            .map_err(|source| JournalError::Io {
                path: path.to_owned(),
                source,
            })?;
        file.seek(SeekFrom::End(0))
            .map_err(|source| JournalError::Io {
                path: path.to_owned(),
                source,
            })?;
        Ok(Self {
            path: path.to_owned(),
            file,
            policy: SyncPolicy::default(),
            unsynced: 0,
            oldest_unsynced: None,
        })
    }

    /// The journal file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Sets the sync policy.
    pub fn set_policy(&mut self, policy: SyncPolicy) {
        self.policy = policy;
    }

    /// Appends one step with a single `write(2)`; when this returns, the
    /// record has crossed the process boundary.
    ///
    /// # Errors
    ///
    /// [`JournalError::Io`] on a failed write; [`JournalError::TooLarge`]
    /// for a step past the frame limit.
    pub fn append(&mut self, step: &Step) -> Result<(), JournalError> {
        let frame = encode_record(step)?;
        self.file
            .write_all(&frame)
            .map_err(|source| JournalError::Io {
                path: self.path.clone(),
                source,
            })?;
        self.unsynced += 1;
        self.oldest_unsynced.get_or_insert_with(Instant::now);
        Ok(())
    }

    /// True when the sync policy wants an `fsync` now.
    #[must_use]
    pub fn sync_due(&self) -> bool {
        self.unsynced >= self.policy.max_records
            || self
                .oldest_unsynced
                .is_some_and(|t| t.elapsed() >= self.policy.max_age)
    }

    /// A handle a background thread can `fsync` through, and the count of
    /// records it covers. The journal counts them as synced from here; the
    /// syncer owns making that true.
    ///
    /// # Errors
    ///
    /// [`JournalError::Io`] if the file handle cannot be duplicated.
    pub fn syncer(&mut self) -> Result<Syncer, JournalError> {
        let file = self.file.try_clone().map_err(|source| JournalError::Io {
            path: self.path.clone(),
            source,
        })?;
        self.unsynced = 0;
        self.oldest_unsynced = None;
        Ok(Syncer {
            file,
            path: self.path.clone(),
        })
    }

    /// `fsync`s on the calling thread. For shutdown and tests; the
    /// interactive path uses [`Journal::syncer`].
    ///
    /// # Errors
    ///
    /// [`JournalError::Io`] if the sync fails.
    pub fn sync_now(&mut self) -> Result<(), JournalError> {
        self.syncer()?.sync()
    }
}

/// A duplicated journal handle for a background `fsync`.
#[derive(Debug)]
pub struct Syncer {
    file: File,
    path: PathBuf,
}

impl Syncer {
    /// `fsync`s the journal's data.
    ///
    /// # Errors
    ///
    /// [`JournalError::Io`] if the sync fails.
    pub fn sync(self) -> Result<(), JournalError> {
        self.file.sync_data().map_err(|source| JournalError::Io {
            path: self.path,
            source,
        })
    }
}

/// Moves a journal aside to its quarantine name and returns where it went.
///
/// # Errors
///
/// [`JournalError::Io`] if the rename fails.
pub fn set_aside(path: &Path) -> Result<PathBuf, JournalError> {
    let moved_to = quarantine_name(path);
    fs::rename(path, &moved_to).map_err(|source| JournalError::Io {
        path: path.to_owned(),
        source,
    })?;
    Ok(moved_to)
}

/// The quarantine name for a corrupt journal: beside it, stamped with the
/// UTC time, never overwriting an earlier quarantine.
fn quarantine_name(path: &Path) -> PathBuf {
    let stamp = jiff::Timestamp::now()
        .strftime("%Y%m%dT%H%M%SZ")
        .to_string();
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut candidate = path.with_file_name(format!("{name}.quarantined-{stamp}"));
    let mut n = 1;
    while candidate.exists() {
        candidate = path.with_file_name(format!("{name}.quarantined-{stamp}-{n}"));
        n += 1;
    }
    candidate
}

fn check(bytes: &[u8]) -> [u8; CHECK] {
    let mut out = [0; CHECK];
    out.copy_from_slice(&blake3::hash(bytes).as_bytes()[..CHECK]);
    out
}

fn encode_header(header: &Header) -> Vec<u8> {
    let mut out = Vec::with_capacity(64 + header.path.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&header.base_hash);
    out.extend_from_slice(&header.base_len.to_le_bytes());
    let path = header.path.as_bytes();
    let path_len = u32::try_from(path.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&path_len.to_le_bytes());
    out.extend_from_slice(&path[..path_len as usize]);
    let sum = check(&out);
    out.extend_from_slice(&sum);
    out
}

fn encode_record(step: &Step) -> Result<Vec<u8>, JournalError> {
    let mut payload = Vec::new();
    payload.push(step.kind.code());
    payload.extend_from_slice(&step.generation.to_le_bytes());
    let count =
        u32::try_from(step.edits.len()).map_err(|_overflow| JournalError::TooLarge(usize::MAX))?;
    payload.extend_from_slice(&count.to_le_bytes());
    for edit in &step.edits {
        payload.extend_from_slice(&(edit.start as u64).to_le_bytes());
        for text in [&edit.removed, &edit.inserted] {
            let len = u32::try_from(text.len())
                .map_err(|_overflow| JournalError::TooLarge(text.len()))?;
            payload.extend_from_slice(&len.to_le_bytes());
            payload.extend_from_slice(text.as_bytes());
        }
    }
    if payload.len() > MAX_RECORD {
        return Err(JournalError::TooLarge(payload.len()));
    }
    let len =
        u32::try_from(payload.len()).map_err(|_overflow| JournalError::TooLarge(payload.len()))?;
    let mut frame = Vec::with_capacity(4 + payload.len() + CHECK);
    frame.extend_from_slice(&len.to_le_bytes());
    frame.extend_from_slice(&payload);
    frame.extend_from_slice(&check(&payload));
    Ok(frame)
}

/// Where a scan stopped.
enum Stop {
    /// At the end of the file.
    End,
    /// At a final frame cut short.
    Torn,
    /// At bytes it cannot pass, with more bytes after them.
    Corrupt,
}

struct Scan {
    header: Option<Header>,
    steps: Vec<Step>,
    intact: usize,
    stop: Stop,
}

/// A cursor over a byte slice.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n)?;
        let slice = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(slice)
    }

    fn u16(&mut self) -> Option<u16> {
        self.take(2)?.try_into().ok().map(u16::from_le_bytes)
    }

    fn u32(&mut self) -> Option<u32> {
        self.take(4)?.try_into().ok().map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> Option<u64> {
        self.take(8)?.try_into().ok().map(u64::from_le_bytes)
    }
}

fn scan(bytes: &[u8]) -> Scan {
    let mut r = Reader { bytes, at: 0 };
    let header = match read_header(&mut r) {
        Ok(header) => header,
        Err(fault) => {
            // A file that ends partway through a well-formed header is a
            // crash while creating it; anything else is corrupt.
            return Scan {
                header: None,
                steps: Vec::new(),
                intact: 0,
                stop: match fault {
                    HeaderFault::Short => Stop::Torn,
                    HeaderFault::Bad => Stop::Corrupt,
                },
            };
        }
    };
    let mut steps = Vec::new();
    let mut intact = r.at;
    loop {
        if r.at == bytes.len() {
            return Scan {
                header: Some(header),
                steps,
                intact,
                stop: Stop::End,
            };
        }
        let frame_start = r.at;
        if let Some(step) = read_record(&mut r) {
            steps.push(step);
            intact = r.at;
        } else {
            let torn = is_torn_tail(bytes, frame_start);
            return Scan {
                header: Some(header),
                steps,
                intact,
                stop: if torn { Stop::Torn } else { Stop::Corrupt },
            };
        }
    }
}

/// True when the bad frame at `frame_start` is a torn final append: its
/// declared length is plausible, its frame runs to or past the end, and no
/// intact frame starts anywhere after it. Anything else is corruption,
/// which is quarantined — never truncated, so no intact record is lost.
fn is_torn_tail(bytes: &[u8], frame_start: usize) -> bool {
    let tail = bytes.len() - frame_start;
    if tail > TORN_SEARCH {
        return false;
    }
    let declared = bytes
        .get(frame_start..frame_start + 4)
        .and_then(|b| b.try_into().ok())
        .map(u32::from_le_bytes);
    if let Some(len) = declared {
        let len = len as usize;
        if len > MAX_RECORD || frame_start + 4 + len + CHECK < bytes.len() {
            return false;
        }
    }
    // An intact frame anywhere after the bad one proves the bad one is not
    // the last append. Only offsets whose length field describes a frame
    // that fits are checksummed, and the total checksummed is capped: when
    // ruling corruption out would cost more, the frame is called corrupt,
    // which quarantines (keeping every byte) instead of truncating.
    let mut budget = TORN_SEARCH;
    for at in frame_start + 1..bytes.len() {
        let Some(len) = bytes
            .get(at..at + 4)
            .and_then(|b| b.try_into().ok())
            .map(u32::from_le_bytes)
        else {
            continue;
        };
        let len = len as usize;
        if len > MAX_RECORD || at + 4 + len + CHECK > bytes.len() {
            continue;
        }
        if len > budget {
            return false;
        }
        budget -= len;
        if read_record(&mut Reader { bytes, at }).is_some() {
            return false;
        }
    }
    true
}

/// Why a header did not read.
enum HeaderFault {
    /// The file ends inside a header that is well-formed so far.
    Short,
    /// The bytes are not a version-1 header.
    Bad,
}

fn read_header(r: &mut Reader<'_>) -> Result<Header, HeaderFault> {
    let available = r.bytes.len().min(MAGIC.len());
    if r.bytes[..available] != MAGIC[..available] {
        return Err(HeaderFault::Bad);
    }
    if r.take(8).ok_or(HeaderFault::Short)? != MAGIC {
        return Err(HeaderFault::Bad);
    }
    if r.u16().ok_or(HeaderFault::Short)? != VERSION || r.u16().ok_or(HeaderFault::Short)? != 0 {
        return Err(HeaderFault::Bad);
    }
    let base_hash: [u8; 32] = r
        .take(32)
        .and_then(|b| b.try_into().ok())
        .ok_or(HeaderFault::Short)?;
    let base_len = r.u64().ok_or(HeaderFault::Short)?;
    let path_len = r.u32().ok_or(HeaderFault::Short)? as usize;
    let path_bytes = r.take(path_len).ok_or(HeaderFault::Short)?.to_vec();
    let covered = r.at;
    let sum = r.take(CHECK).ok_or(HeaderFault::Short)?;
    if sum != check(&r.bytes[..covered]) {
        return Err(HeaderFault::Bad);
    }
    let path = String::from_utf8(path_bytes).map_err(|_not_utf8| HeaderFault::Bad)?;
    Ok(Header {
        base_hash,
        base_len,
        path,
    })
}

fn read_record(r: &mut Reader<'_>) -> Option<Step> {
    let len = r.u32()? as usize;
    if len > MAX_RECORD {
        return None;
    }
    let payload = r.take(len)?;
    let sum = r.take(CHECK)?;
    if sum != check(payload) {
        return None;
    }
    let mut p = Reader {
        bytes: payload,
        at: 0,
    };
    let kind = StepKind::from_code(p.take(1)?[0])?;
    let generation = p.u64()?;
    let count = p.u32()?;
    let mut edits = Vec::new();
    for _ in 0..count {
        let start = usize::try_from(p.u64()?).ok()?;
        let removed_len = p.u32()? as usize;
        // A start whose removed range would overflow is corruption.
        start.checked_add(removed_len)?;
        let removed = String::from_utf8(p.take(removed_len)?.to_vec()).ok()?;
        let inserted_len = p.u32()? as usize;
        let inserted = String::from_utf8(p.take(inserted_len)?.to_vec()).ok()?;
        edits.push(Edit {
            start,
            removed,
            inserted,
        });
    }
    if p.at != payload.len() {
        return None;
    }
    Some(Step {
        kind,
        generation,
        edits,
    })
}

/// Reads a journal file's bytes without repairing it — for `mj doctor`'s
/// check mode, which must never change what it inspects.
///
/// # Errors
///
/// Any I/O error other than the file being absent.
pub fn inspect(path: &Path) -> io::Result<Option<Inspection>> {
    let mut bytes = Vec::new();
    match File::open(path) {
        Ok(mut f) => f.read_to_end(&mut bytes)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let scan = scan(&bytes);
    Ok(Some(Inspection {
        header: scan.header,
        steps: scan.steps.len(),
        intact_bytes: scan.intact as u64,
        total_bytes: bytes.len() as u64,
        state: match scan.stop {
            Stop::End => "clean",
            Stop::Torn => "torn-tail",
            Stop::Corrupt => "corrupt",
        },
    }))
}

/// Reads a journal's intact prefix without repairing, locking or moving
/// anything — what a dry run replays in memory.
///
/// # Errors
///
/// Any I/O error other than the file being absent.
pub fn peek(path: &Path) -> io::Result<Option<Peeked>> {
    let mut bytes = Vec::new();
    match File::open(path) {
        Ok(mut f) => f.read_to_end(&mut bytes)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let scan = scan(&bytes);
    Ok(Some(Peeked {
        header: scan.header,
        steps: scan.steps,
        state: match scan.stop {
            Stop::End => "clean",
            Stop::Torn => "torn-tail",
            Stop::Corrupt => "corrupt",
        },
    }))
}

/// A journal's intact prefix, read without repair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peeked {
    /// The header, when it reads.
    pub header: Option<Header>,
    /// The steps of the intact prefix, in order.
    pub steps: Vec<Step>,
    /// `clean`, `torn-tail`, or `corrupt`: what recovery would find.
    pub state: &'static str,
}

/// A read-only report on one journal file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inspection {
    /// The header, when it reads.
    pub header: Option<Header>,
    /// How many steps read intact.
    pub steps: usize,
    /// Bytes in the intact prefix.
    pub intact_bytes: u64,
    /// Bytes in the file.
    pub total_bytes: u64,
    /// `clean`, `torn-tail`, or `corrupt`.
    pub state: &'static str,
}
