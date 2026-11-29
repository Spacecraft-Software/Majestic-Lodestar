// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! One editing session's buffers and the `adapter_command.v1` buffer verbs
//! over them (Headless-Surface §4; Conformance-Harness §4 shapes):
//! `buffer.open`, `buffer.text`, `buffer.list`, `buffer.save`,
//! `buffer.snapshot`, `edit.apply` (with `dry_run`), `hashline.apply`,
//! `hashline.tag`, `undo`, `redo` and `recover.status`.
//!
//! Every mutation is answered only after its journal record crossed the
//! process boundary (MJ-STR-0007); the response's `journaled` says so.

use std::collections::BTreeMap;
use std::path::PathBuf;

use majestic_cli::envelope::CliError;
use majestic_cli::exit::{ExitCode, FailureClass};
use majestic_core::{Buffer, BufferError, Fault, StateDir};
use serde_json::{Map, Value, json};
use stratum::document::HashlineResult;
use stratum::hashline::{self, Outcome, Tag};
use stratum::journal::Recovery;
use stratum::{Document, Rope, SnapshotId, lines};

use crate::ops;

/// The journal window this build declares (PRD #1 §6.3 default).
pub const JOURNAL_WINDOW_MS: u64 = 1000;

/// A buffer the session holds: bound to a file, or a scratch document
/// opened from content (unjournaled: it has no file to recover onto).
#[derive(Debug)]
enum Slot {
    File(Box<Buffer>),
    Scratch(Document),
}

impl Slot {
    fn text(&self) -> &Rope {
        match self {
            Slot::File(b) => b.text(),
            Slot::Scratch(d) => d.text(),
        }
    }

    fn document(&self) -> &Document {
        match self {
            Slot::File(b) => b.document(),
            Slot::Scratch(d) => d,
        }
    }

    fn snapshot(&self) -> SnapshotId {
        match self {
            Slot::File(b) => b.document().snapshot_id(),
            Slot::Scratch(d) => d.snapshot_id(),
        }
    }
}

/// The session.
#[derive(Debug)]
pub struct Session {
    state: Option<StateDir>,
    buffers: BTreeMap<String, Slot>,
    next: u64,
    recovered: usize,
    /// `--dry-run`: every verb previews; see [`Session::dry_run`].
    dry_run: bool,
}

fn error(code: &str, message: impl Into<String>, exit: ExitCode, hint: &str) -> CliError {
    CliError {
        class: FailureClass::F2,
        code: code.to_owned(),
        message: message.into(),
        hint: Some(hint.to_owned()),
        recoverable: true,
        exit,
        capability: None,
        resource: None,
    }
}

fn bad_params(why: impl Into<String>) -> CliError {
    error(
        "adapter.request.malformed",
        why,
        ExitCode::Usage,
        "mj schema --json",
    )
}

/// The `snapshot_id.v1` object.
#[must_use]
pub fn snapshot_json(id: &SnapshotId) -> Value {
    json!({"buffer_id": id.buffer_id, "generation": id.generation, "ts": id.ts})
}

fn recovery_name(recovery: &Recovery) -> &'static str {
    match recovery {
        Recovery::Absent => "absent",
        Recovery::Clean => "clean",
        Recovery::TornTail { .. } => "torn-tail",
        Recovery::Quarantined { .. } => "quarantined",
        Recovery::BaseMismatch { .. } => "base-mismatch",
    }
}

impl Session {
    /// A session journaling under `state`; with `None`, opening a file is
    /// refused (scratch buffers still work), so nothing is journaled to a
    /// guessed, shared location.
    #[must_use]
    pub fn new(state: Option<StateDir>) -> Self {
        Self {
            state,
            buffers: BTreeMap::new(),
            next: 1,
            recovered: 0,
            dry_run: false,
        }
    }

    /// Makes every verb a preview (`--dry-run`): a file opens through
    /// [`Buffer::preview`] — its journal replayed in memory, never repaired,
    /// locked or logged — edits and undo/redo answer what they would do,
    /// and a save answers `would_write`. Nothing on disk changes.
    #[must_use]
    pub fn dry_run(mut self, on: bool) -> Self {
        self.dry_run = on;
        self
    }

    /// A session on the state directory the environment names
    /// (`MAJESTIC_STATE_DIR`, `XDG_STATE_HOME`, `HOME`).
    #[must_use]
    pub fn from_env() -> Self {
        Self::new(StateDir::from_env(|k| std::env::var(k).ok()))
    }

    /// Handles a buffer verb, or `None` when the verb is not one of them.
    pub fn handle(
        &mut self,
        command: &str,
        params: &Map<String, Value>,
    ) -> Option<Result<Value, CliError>> {
        let result = match command {
            "buffer.open" => self.open(params),
            "buffer.text" => self
                .slot(params)
                .map(|(_, s)| json!({"text": s.text().to_string()})),
            "buffer.list" => Ok(json!({"buffers": self.buffers.iter().map(|(id, s)| {
                let mut entry = json!({"buffer_id": id, "snapshot": snapshot_json(&s.snapshot())});
                // A scratch buffer has no path: the field is omitted, never null.
                if let Slot::File(b) = s {
                    entry["path"] = Value::String(b.path().display().to_string());
                }
                entry
            }).collect::<Vec<_>>()})),
            "buffer.snapshot" => self
                .slot(params)
                .map(|(_, s)| json!({"snapshot": snapshot_json(&s.snapshot())})),
            "buffer.save" => self.save(params),
            "edit.apply" | "hashline.apply" => self.apply(params),
            "hashline.tag" => self.tag(params),
            "undo" | "redo" => self.step(params, command == "undo"),
            "recover.status" => Ok(json!({
                "state": if self.recovered > 0 { "recovered" } else { "clean" },
                "lost_keystrokes": 0,
                "journal_window_ms": JOURNAL_WINDOW_MS,
            })),
            _ => return None,
        };
        Some(result)
    }

    fn id_of(params: &Map<String, Value>) -> Result<String, CliError> {
        params
            .get("buffer_id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| bad_params("missing `buffer_id`"))
    }

    fn slot(&self, params: &Map<String, Value>) -> Result<(String, &Slot), CliError> {
        let id = Self::id_of(params)?;
        match self.buffers.get(&id) {
            Some(slot) => Ok((id, slot)),
            None => Err(unknown_buffer(&id)),
        }
    }

    fn slot_mut(&mut self, params: &Map<String, Value>) -> Result<(String, &mut Slot), CliError> {
        let id = Self::id_of(params)?;
        match self.buffers.get_mut(&id) {
            Some(slot) => Ok((id, slot)),
            None => Err(unknown_buffer(&id)),
        }
    }

    fn mint_id(&mut self) -> String {
        let id = format!("b{}", self.next);
        self.next += 1;
        id
    }

    fn open(&mut self, params: &Map<String, Value>) -> Result<Value, CliError> {
        let path = params.get("path").and_then(Value::as_str);
        let content = params.get("content").and_then(Value::as_str);
        match (path, content) {
            (Some(path), None) => {
                let state = self.state.as_ref().ok_or_else(state_unresolved)?;
                let open = if self.dry_run {
                    Buffer::preview
                } else {
                    Buffer::open
                };
                let (buffer, report) =
                    open(&PathBuf::from(path), state).map_err(|e| buffer_error(&e, None))?;
                // One file, one buffer: a second open of a path this session
                // already holds answers the open buffer, never a second copy
                // writing the same journal.
                if let Some((id, slot)) = self
                    .buffers
                    .iter()
                    .find(|(_, s)| matches!(s, Slot::File(b) if b.path() == buffer.path()))
                {
                    return Ok(json!({
                        "buffer_id": id,
                        "snapshot": snapshot_json(&slot.snapshot()),
                        "already_open": true,
                    }));
                }
                if report.replayed > 0 {
                    self.recovered += 1;
                }
                let id = self.mint_id();
                let mut out = json!({
                    "buffer_id": id,
                    "snapshot": snapshot_json(&buffer.document().snapshot_id()),
                    "created": report.created,
                    "replayed": report.replayed,
                    "journaled": !self.dry_run && report.journal_error.is_none(),
                });
                if let Some(recovery) = &report.recovery {
                    out["recovery"] = Value::String(recovery_name(recovery).to_owned());
                }
                if self.dry_run {
                    out["dry_run"] = Value::Bool(true);
                    if let Some(would) = report.would_recover {
                        out["would_recover"] = Value::String(would.to_owned());
                    }
                }
                if report.unreplayable > 0 {
                    out["unreplayable"] = Value::from(report.unreplayable);
                }
                if let Some(fault) = &report.journal_error {
                    out["journal_error"] = fault_envelope(fault);
                }
                if !report.ledger_errors.is_empty() {
                    out["ledger_errors"] =
                        report.ledger_errors.iter().map(fault_envelope).collect();
                }
                self.buffers.insert(id, Slot::File(Box::new(buffer)));
                Ok(out)
            }
            (None, Some(content)) => {
                let id = self.mint_id();
                let doc = Document::new(id.clone(), Rope::from(content));
                let out = json!({
                    "buffer_id": id,
                    "snapshot": snapshot_json(&doc.snapshot_id()),
                    "journaled": false,
                });
                self.buffers.insert(id, Slot::Scratch(doc));
                Ok(out)
            }
            _ => Err(bad_params(
                "`buffer.open` takes exactly one of `path` and `content`",
            )),
        }
    }

    fn apply(&mut self, params: &Map<String, Value>) -> Result<Value, CliError> {
        let ops = ops::parse_ops(params.get("ops").unwrap_or(&Value::Null)).map_err(|why| {
            error(
                "hashline.ref.malformed",
                why,
                ExitCode::Usage,
                "mj schema --json",
            )
        })?;
        let dry_run = self.dry_run
            || params
                .get("dry_run")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let (_, slot) = self.slot_mut(params)?;
        if dry_run {
            return Ok(match hashline::apply(slot.text(), &ops) {
                Outcome::Applied(applied) => json!({
                    "would_apply": true,
                    "diff": applied.edits.iter().map(|e| json!({
                        "start": e.start,
                        "removed": e.removed,
                        "inserted": e.inserted,
                    })).collect::<Vec<_>>(),
                    "result_text_digest": blake3::hash(applied.rope.to_string().as_bytes()).to_hex().to_string(),
                }),
                refused => refusal(&refused),
            });
        }
        let result = match slot {
            Slot::File(buffer) => buffer
                .apply_hashline(&ops)
                .map(|ack| (ack.snapshot, ack.journaled)),
            Slot::Scratch(doc) => match doc.apply_hashline(&ops) {
                HashlineResult::Applied(snapshot, _) => Ok((snapshot, false)),
                refused @ HashlineResult::Refused(_) => Err(refused),
            },
        };
        Ok(match result {
            Ok((snapshot, journaled)) => with_journal_note(
                json!({"ok": true, "snapshot": snapshot_json(&snapshot), "journaled": journaled}),
                slot,
            ),
            Err(HashlineResult::Refused(outcome)) => refusal(&outcome),
            Err(HashlineResult::Applied(..)) => json!({"rejected": true, "reason": "internal"}),
        })
    }

    fn tag(&self, params: &Map<String, Value>) -> Result<Value, CliError> {
        let (_, slot) = self.slot(params)?;
        let line_number = params
            .get("line")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| bad_params("missing `line` (a positive integer)"))?;
        let rope = slot.text();
        let line = lines::line(rope, line_number).ok_or_else(|| {
            error(
                "buffer.line_out_of_range",
                format!(
                    "line {line_number} is past the buffer's {} lines",
                    lines::count(rope)
                ),
                ExitCode::NotFound,
                &json!({"command": "buffer.text", "params": {"buffer_id": self.slot(params).map(|(id, _)| id).unwrap_or_default()}}).to_string(),
            )
        })?;
        Ok(json!({"ref": format!("{line_number}:{}", Tag::of_line(rope, &line))}))
    }

    fn step(&mut self, params: &Map<String, Value>, undo: bool) -> Result<Value, CliError> {
        if self.dry_run {
            // A preview of the step: the edits it would apply, nothing moved.
            let (_, slot) = self.slot(params)?;
            let tree = slot.document().undo_tree();
            let edits = if undo {
                tree.peek_undo()
            } else {
                tree.peek_redo()
            };
            let mut out = json!({
                "would_apply": edits.is_some(),
                "snapshot": snapshot_json(&slot.snapshot()),
            });
            if let Some(edits) = edits {
                out["diff"] = edits
                    .iter()
                    .map(
                        |e| json!({"start": e.start, "removed": e.removed, "inserted": e.inserted}),
                    )
                    .collect();
            }
            return Ok(out);
        }
        let (_, slot) = self.slot_mut(params)?;
        let moved = match slot {
            Slot::File(buffer) => {
                let ack = if undo { buffer.undo() } else { buffer.redo() };
                ack.map(|a| (a.snapshot, a.journaled))
            }
            Slot::Scratch(doc) => {
                let snap = if undo { doc.undo() } else { doc.redo() };
                snap.map(|s| (s, false))
            }
        };
        Ok(match moved {
            Some((snapshot, journaled)) => with_journal_note(
                json!({"ok": true, "snapshot": snapshot_json(&snapshot), "journaled": journaled}),
                slot,
            ),
            None => json!({"ok": false, "snapshot": snapshot_json(&slot.snapshot())}),
        })
    }

    fn save(&mut self, params: &Map<String, Value>) -> Result<Value, CliError> {
        let force = params
            .get("force")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let dry_run = self.dry_run;
        let (id, slot) = self.slot_mut(params)?;
        let Slot::File(buffer) = slot else {
            return Err(error(
                "buffer.no_file",
                format!("{id} was opened from content and has no file"),
                ExitCode::Usage,
                r#"{"command":"buffer.list"}"#,
            ));
        };
        if dry_run {
            return Ok(json!({"would_write": true, "written": false}));
        }
        let report = if force {
            buffer.save_over()
        } else {
            buffer.save()
        }
        .map_err(|e| buffer_error(&e, Some(&id)))?;
        let mut out = json!({
            "ok": true,
            "directory_synced": report.directory_synced,
            "ownership_kept": report.ownership_kept,
        });
        if !report.ledger_errors.is_empty() {
            out["ledger_errors"] = report.ledger_errors.iter().map(fault_envelope).collect();
        }
        // A save restarts the journal; if that failed, say so here.
        Ok(with_journal_note(out, slot))
    }
}

/// Adds the journal fault a file buffer runs under right now — an append or
/// a background fsync that failed, a journal another editor holds, a
/// restart after a save that failed — to an acknowledgement, so no edit or
/// save is acknowledged without its durability caveat (MJ-RES-0010).
fn with_journal_note(mut out: Value, slot: &Slot) -> Value {
    if let Slot::File(buffer) = slot
        && let Some(fault) = buffer.journal_error()
    {
        out["journal_error"] = fault_envelope(&fault);
    }
    out
}

/// A fault the editor degraded around, in the `error_envelope.v1` shape
/// (MJ-RES-0010): class F3 — a component (the journal, the ledger) failed
/// and editing goes on without it — and always recoverable.
#[must_use]
pub fn fault_envelope(fault: &Fault) -> Value {
    json!({
        "class": FailureClass::F3.as_str(),
        "code": fault.code,
        "message": majestic_cli::envelope::echo(&fault.message),
        "recoverable": true,
    })
}

fn refusal(outcome: &Outcome) -> Value {
    match outcome {
        Outcome::Stale(stale) => json!({
            "rejected": true,
            "reason": "stale",
            "stale_refs": stale.iter().filter_map(|s| s.current_ref().map(|r| r.to_string())).collect::<Vec<_>>(),
        }),
        Outcome::Rejected(rejection) => json!({
            "rejected": true,
            "reason": rejection.code.as_str(),
            "message": rejection.message,
        }),
        Outcome::Applied(_) => json!({"rejected": false}),
    }
}

fn unknown_buffer(id: &str) -> CliError {
    error(
        "buffer.unknown",
        format!("no open buffer `{}`", majestic_cli::envelope::echo(id)),
        ExitCode::NotFound,
        r#"{"command":"buffer.list"}"#,
    )
}

/// A path as one shell word.
fn shell_word(path: &std::path::Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', r"'\''"))
}

/// The request that retries a save over an outside change, for the
/// session that holds `id` — the runnable next step on this surface.
fn force_save_request(id: &str) -> String {
    json!({"command": "buffer.save", "params": {"buffer_id": id, "force": true}}).to_string()
}

fn buffer_error(e: &BufferError, id: Option<&str>) -> CliError {
    let (code, exit, hint) = match e {
        BufferError::NotUtf8 { path } => (
            "buffer.not_utf8",
            ExitCode::Failure,
            format!("file -- {}", shell_word(path)),
        ),
        BufferError::NotRegular { path } => (
            "buffer.not_regular",
            ExitCode::Usage,
            format!("ls -l -- {}", shell_word(path)),
        ),
        BufferError::ChangedOnDisk { .. } => (
            "buffer.changed_on_disk",
            ExitCode::Conflict,
            force_save_request(id.unwrap_or("b1")),
        ),
        BufferError::Io { path, source }
            if source.kind() == std::io::ErrorKind::PermissionDenied =>
        {
            (
                "buffer.permission_denied",
                ExitCode::PermissionDenied,
                format!("ls -l -- {}", shell_word(path)),
            )
        }
        _ => ("buffer.io", ExitCode::Failure, "mj doctor".to_owned()),
    };
    let mut err = error(code, e.to_string(), exit, &hint);
    err.class = FailureClass::F3;
    err
}

fn state_unresolved() -> CliError {
    error(
        "mj.state.unresolved",
        "no state directory: set MAJESTIC_STATE_DIR, XDG_STATE_HOME or HOME so journals have a private home",
        ExitCode::Usage,
        "env MAJESTIC_STATE_DIR=\"$HOME/.local/state/majestic\" mj doctor",
    )
}
