// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>

//! Buffers: open, journaled edits, recovery after an unsaved exit, atomic
//! save, the incident ledger, and degradation when the journal is
//! unavailable.

#![expect(
    clippy::expect_used,
    reason = "test helpers fail loudly; clippy's test carve-out covers only #[test] bodies"
)]

use std::fs;
use std::path::{Path, PathBuf};

use majestic_core::{Buffer, BufferError, IncidentKind, StateDir};
use stratum::Edit;
use stratum::hashline::{LineRef, Op, Tag};
use stratum::journal::Recovery;

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "majestic-core-{name}-{}-{}",
            std::process::id(),
            jiff::Timestamp::now().as_nanosecond()
        ));
        fs::create_dir_all(dir.join("work")).expect("scratch");
        Self(dir)
    }

    fn file(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join("work").join(name);
        fs::write(&path, text).expect("write");
        path
    }

    fn state(&self) -> StateDir {
        StateDir::at(self.0.join("state"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn insert(at: usize, text: &str) -> Vec<Edit> {
    vec![Edit {
        start: at,
        removed: String::new(),
        inserted: text.to_owned(),
    }]
}

fn open(path: &Path, state: &StateDir) -> Buffer {
    Buffer::open(path, state).expect("opens").0
}

#[test]
fn edits_are_journaled_and_saved_atomically() {
    let dir = Scratch::new("save");
    let path = dir.file("a.txt", "hello\n");
    let mut buffer = open(&path, &dir.state());
    let ack = buffer.edit(insert(5, " world")).expect("edit");
    assert!(
        ack.journaled,
        "the acknowledgement follows the journal record"
    );
    assert!(buffer.is_modified());
    buffer.save().expect("save");
    assert!(!buffer.is_modified());
    assert_eq!(fs::read_to_string(&path).expect("read"), "hello world\n");
    // No temporary file is left beside the original.
    let leftovers: Vec<_> = fs::read_dir(path.parent().expect("dir"))
        .expect("list")
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().contains(".mj-save-"))
        .collect();
    assert!(leftovers.is_empty());
    // A reopen after a save replays nothing: the journal was rebased.
    let (_, report) = Buffer::open(&path, &dir.state()).expect("reopens");
    assert_eq!(report.replayed, 0);
}

/// MJ-STR-0005 / MJ-RES-0009: unsaved edits survive the process going away
/// and are replayed on the next open, undo tree included.
#[test]
fn unsaved_edits_are_recovered_on_the_next_open() {
    let dir = Scratch::new("recover");
    let path = dir.file("b.txt", "one\n");
    {
        let mut buffer = open(&path, &dir.state());
        let _ = buffer.edit(insert(3, " two")).expect("edit");
        let _ = buffer.edit(insert(7, " three")).expect("edit");
        let _ = buffer.undo().expect("undo");
        // Dropped unsaved: the stand-in for an abnormal exit.
    }
    let (buffer, report) = Buffer::open(&path, &dir.state()).expect("reopens");
    assert_eq!(report.replayed, 3);
    assert_eq!(buffer.text().to_string(), "one two\n");
    assert_eq!(
        fs::read_to_string(&path).expect("read"),
        "one\n",
        "the file is untouched"
    );
    let mut buffer = buffer;
    let _ = buffer.redo().expect("the undo tree was rebuilt");
    assert_eq!(buffer.text().to_string(), "one two three\n");

    let events = majestic_core::Ledger::in_state_dir(dir.state().root())
        .read()
        .expect("ledger reads");
    assert!(
        events
            .iter()
            .any(|e| e["kind"] == IncidentKind::Recovery.as_str())
    );
}

#[test]
fn a_hashline_set_is_journaled_and_recovered() {
    let dir = Scratch::new("hashline");
    let path = dir.file("c.txt", "a\nb\n");
    let mut buffer = open(&path, &dir.state());
    let ops = [Op::Replace {
        at: LineRef {
            line: 2,
            tag: Tag::of(b"b"),
        },
        text: "B".into(),
        col_range: None,
    }];
    let ack = buffer.apply_hashline(&ops).expect("applies");
    assert!(ack.journaled);
    // Dropped unsaved: the stand-in for an abnormal exit.
    drop(buffer);
    let buffer = open(&path, &dir.state());
    assert_eq!(buffer.text().to_string(), "a\nB\n");
}

#[test]
fn a_file_changed_on_disk_sets_the_journal_aside() {
    let dir = Scratch::new("changed");
    let path = dir.file("d.txt", "x\n");
    {
        let mut buffer = open(&path, &dir.state());
        let _ = buffer.edit(insert(0, "> ")).expect("edit");
    }
    fs::write(&path, "changed elsewhere\n").expect("write");
    let (buffer, report) = Buffer::open(&path, &dir.state()).expect("reopens");
    assert!(matches!(
        report.recovery,
        Some(Recovery::BaseMismatch { .. })
    ));
    assert_eq!(buffer.text().to_string(), "changed elsewhere\n");
    let events = majestic_core::Ledger::in_state_dir(dir.state().root())
        .read()
        .expect("ledger reads");
    assert!(events.iter().any(|e| e["kind"] == "quarantine"));
}

#[test]
fn a_missing_file_opens_empty_and_is_created_on_save() {
    let dir = Scratch::new("new");
    let path = dir.0.join("work").join("new.txt");
    let (mut buffer, report) = Buffer::open(&path, &dir.state()).expect("opens");
    assert!(report.created);
    let _ = buffer.edit(insert(0, "fresh\n")).expect("edit");
    buffer.save().expect("save");
    assert_eq!(fs::read_to_string(&path).expect("read"), "fresh\n");
}

#[test]
fn a_non_utf8_file_is_refused_not_mangled() {
    let dir = Scratch::new("binary");
    let path = dir.0.join("work").join("bin");
    fs::write(&path, [0xFF, 0xFE, 0x00]).expect("write");
    let result = Buffer::open(&path, &dir.state());
    assert!(matches!(result, Err(BufferError::NotUtf8 { .. })));
}

/// PRD #1 §5.9: a journal that cannot be opened never blocks the buffer —
/// it opens unjournaled, and every acknowledgement says so.
#[test]
fn an_unusable_state_directory_degrades_to_unjournaled() {
    let dir = Scratch::new("degrade");
    let path = dir.file("e.txt", "x\n");
    // A state "directory" that is a file cannot hold a journal.
    let blocked = dir.0.join("blocked");
    fs::write(&blocked, "not a directory").expect("write");
    let (mut buffer, report) = Buffer::open(&path, &StateDir::at(&blocked)).expect("still opens");
    assert!(report.journal_error.is_some());
    let ack = buffer.edit(insert(0, "y")).expect("edits");
    assert!(!ack.journaled);
    buffer.save().expect("saving still works");
    assert_eq!(fs::read_to_string(&path).expect("read"), "yx\n");
}
