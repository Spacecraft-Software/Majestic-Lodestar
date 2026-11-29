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
use majestic_core::{Buffer, BufferError, StateDir};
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
    state: StateDir,
    buffers: BTreeMap<String, Slot>,
    next: u64,
    recovered: usize,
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
    /// A session journaling under `state`.
    #[must_use]
    pub fn new(state: StateDir) -> Self {
        Self {
            state,
            buffers: BTreeMap::new(),
            next: 1,
            recovered: 0,
        }
    }

    /// A session on the state directory the environment names, or a
    /// per-user directory under the system temporary directory when none
    /// does.
    #[must_use]
    pub fn from_env() -> Self {
        let state = StateDir::from_env(|k| std::env::var(k).ok())
            .unwrap_or_else(|| StateDir::at(std::env::temp_dir().join("majestic-state")));
        Self::new(state)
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
            "buffer.list" => Ok(json!({"buffers": self.buffers.iter().map(|(id, s)| json!({
                "buffer_id": id,
                "path": match s { Slot::File(b) => Value::String(b.path().display().to_string()), Slot::Scratch(_) => Value::Null },
                "snapshot": snapshot_json(&s.snapshot()),
            })).collect::<Vec<_>>()})),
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
                let (buffer, report) = Buffer::open(&PathBuf::from(path), &self.state)
                    .map_err(|e| buffer_error(&e))?;
                if report.replayed > 0 {
                    self.recovered += 1;
                }
                let id = self.mint_id();
                let mut out = json!({
                    "buffer_id": id,
                    "snapshot": snapshot_json(&buffer.document().snapshot_id()),
                    "created": report.created,
                    "replayed": report.replayed,
                    "journaled": report.journal_error.is_none(),
                });
                if let Some(recovery) = &report.recovery {
                    out["recovery"] = Value::String(recovery_name(recovery).to_owned());
                }
                if report.unreplayable > 0 {
                    out["unreplayable"] = Value::from(report.unreplayable);
                }
                if let Some(why) = &report.journal_error {
                    out["journal_error"] = Value::String(why.clone());
                }
                if !report.ledger_errors.is_empty() {
                    out["ledger_errors"] = json!(report.ledger_errors);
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
        let dry_run = params
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let (_, slot) = self.slot_mut(params)?;
        if dry_run {
            return Ok(match hashline::apply(slot.text(), &ops) {
                Outcome::Applied(applied) => json!({
                    "would_apply": true,
                    "result_text_digest": blake3::hash(applied.rope.to_string().as_bytes()).to_hex().to_string(),
                    "edits": applied.edits.len(),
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
            Ok((snapshot, journaled)) => {
                json!({"ok": true, "snapshot": snapshot_json(&snapshot), "journaled": journaled})
            }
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
                "mj ed FILE",
            )
        })?;
        Ok(json!({"ref": format!("{line_number}:{}", Tag::of_line(rope, &line))}))
    }

    fn step(&mut self, params: &Map<String, Value>, undo: bool) -> Result<Value, CliError> {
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
            Some((snapshot, journaled)) => {
                json!({"ok": true, "snapshot": snapshot_json(&snapshot), "journaled": journaled})
            }
            None => json!({"ok": false, "snapshot": snapshot_json(&slot.snapshot())}),
        })
    }

    fn save(&mut self, params: &Map<String, Value>) -> Result<Value, CliError> {
        let force = params
            .get("force")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let (id, slot) = self.slot_mut(params)?;
        let Slot::File(buffer) = slot else {
            return Err(error(
                "buffer.no_file",
                format!("{id} was opened from content and has no file"),
                ExitCode::Usage,
                "mj --headless",
            ));
        };
        let report = if force {
            buffer.save_over()
        } else {
            buffer.save()
        }
        .map_err(|e| buffer_error(&e))?;
        Ok(json!({
            "ok": true,
            "directory_synced": report.directory_synced,
            "ownership_kept": report.ownership_kept,
        }))
    }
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
        "printf '{\"command\":\"buffer.list\"}\\n' | mj --headless",
    )
}

fn buffer_error(e: &BufferError) -> CliError {
    let (code, exit, hint) = match e {
        BufferError::NotUtf8 { .. } => ("buffer.not_utf8", ExitCode::Failure, "file FILE"),
        BufferError::ChangedOnDisk { .. } => (
            "buffer.changed_on_disk",
            ExitCode::Conflict,
            "printf '{\"command\":\"buffer.save\",\"params\":{\"buffer_id\":\"b1\",\"force\":true}}\\n' | mj --headless",
        ),
        BufferError::Io { source, .. } if source.kind() == std::io::ErrorKind::PermissionDenied => {
            (
                "buffer.permission_denied",
                ExitCode::PermissionDenied,
                "ls -l FILE",
            )
        }
        _ => ("buffer.io", ExitCode::Failure, "mj doctor"),
    };
    let mut err = error(code, e.to_string(), exit, hint);
    err.class = FailureClass::F3;
    err
}
