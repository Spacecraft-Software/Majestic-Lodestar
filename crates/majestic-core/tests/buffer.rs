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
    let _ = buffer.save().expect("save");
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
    let _ = buffer.save().expect("save");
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
    let _ = buffer.save().expect("saving still works");
    assert_eq!(fs::read_to_string(&path).expect("read"), "yx\n");
}

/// Review of #6, finding 1: the save's temporary file is exclusively
/// created under an unpredictable name; a symlink planted at the old,
/// guessable name is never written through.
#[cfg(unix)]
#[test]
fn a_planted_symlink_at_a_guessable_temp_name_is_not_followed() {
    let dir = Scratch::new("planted");
    let path = dir.file("f.txt", "x\n");
    let victim = dir.file("victim.txt", "precious\n");
    let guess = path.with_file_name(format!(".f.txt.mj-save-{}", std::process::id()));
    std::os::unix::fs::symlink(&victim, &guess).expect("plant");
    let mut buffer = open(&path, &dir.state());
    let _ = buffer.edit(insert(0, "y")).expect("edit");
    let _ = buffer.save().expect("save");
    assert_eq!(fs::read_to_string(&victim).expect("read"), "precious\n");
    assert_eq!(fs::read_to_string(&path).expect("read"), "yx\n");
}

/// Review of #6, finding 2: an empty hashline set journals nothing, so
/// recovery cannot replay a phantom copy of the previous step.
#[test]
fn an_empty_hashline_set_leaves_nothing_to_replay() {
    let dir = Scratch::new("empty-set");
    let path = dir.file("g.txt", "hello\n");
    let mut buffer = open(&path, &dir.state());
    let _ = buffer.edit(insert(5, " world")).expect("edit");
    let ack = buffer.apply_hashline(&[]).expect("an empty set applies");
    assert!(!ack.journaled);
    drop(buffer);
    let buffer = open(&path, &dir.state());
    assert_eq!(buffer.text().to_string(), "hello world\n");
}

/// Review of #6, finding 4: a save never silently overwrites a change made
/// on disk since the buffer read the file; `save_over` is the explicit
/// choice to.
#[test]
fn a_save_refuses_to_overwrite_an_outside_change() {
    let dir = Scratch::new("outside");
    let path = dir.file("h.txt", "v1\n");
    let mut buffer = open(&path, &dir.state());
    let _ = buffer.edit(insert(0, "mine ")).expect("edit");
    fs::write(&path, "v2 from elsewhere\n").expect("write");
    assert!(matches!(
        buffer.save(),
        Err(BufferError::ChangedOnDisk { .. })
    ));
    assert_eq!(
        fs::read_to_string(&path).expect("read"),
        "v2 from elsewhere\n"
    );
    let _ = buffer.save_over().expect("the explicit overwrite");
    assert_eq!(fs::read_to_string(&path).expect("read"), "mine v1\n");
}

/// Review of #6, finding 5: saving through a dangling symlink creates the
/// target and keeps the link.
#[cfg(unix)]
#[test]
fn a_dangling_symlink_is_written_through_not_replaced() {
    let dir = Scratch::new("dangling");
    let target = dir.0.join("work").join("target.txt");
    let link = dir.0.join("work").join("link.txt");
    std::os::unix::fs::symlink(&target, &link).expect("link");
    let (mut buffer, report) = Buffer::open(&link, &dir.state()).expect("opens");
    assert!(report.created);
    let _ = buffer.edit(insert(0, "through\n")).expect("edit");
    let _ = buffer.save().expect("save");
    assert!(
        fs::symlink_metadata(&link)
            .expect("meta")
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read_to_string(&target).expect("read"), "through\n");
}

/// Review of #6, finding 7: an incident the ledger cannot record is
/// reported, never dropped.
#[test]
fn a_ledger_that_cannot_be_written_is_reported() {
    let dir = Scratch::new("ledger");
    let path = dir.file("i.txt", "a\n");
    {
        let mut buffer = open(&path, &dir.state());
        let _ = buffer.edit(insert(0, "b")).expect("edit");
    }
    // The ledger's path is taken by a directory: no event can be appended.
    fs::create_dir_all(dir.state().root().join("incidents.jsonl")).expect("block");
    let (buffer, report) = Buffer::open(&path, &dir.state()).expect("still opens");
    assert_eq!(buffer.text().to_string(), "ba\n");
    assert!(!report.ledger_errors.is_empty(), "{report:?}");
}

/// Review of #6, finding 8: when replay stops at a step that does not fit,
/// the journal is set aside and a fresh one holds exactly what replayed, so
/// edits made afterwards are recoverable too.
#[test]
fn a_replay_that_stops_early_never_buries_later_edits() {
    use stratum::journal::{Journal, Step, StepKind};
    let dir = Scratch::new("replay-stop");
    let path = dir.file("j.txt", "hello\n");
    let state = dir.state();
    let journal_path = state.journal_for(&fs::canonicalize(&path).expect("canonical"));
    let mut journal = Journal::create(
        &journal_path,
        b"hello\n",
        &fs::canonicalize(&path)
            .expect("canonical")
            .display()
            .to_string(),
    )
    .expect("journal");
    journal
        .append(&Step {
            kind: StepKind::Edit,
            generation: 1,
            edits: insert(5, "!"),
        })
        .expect("append");
    journal
        .append(&Step {
            kind: StepKind::Edit,
            generation: 2,
            edits: vec![Edit {
                start: 0,
                removed: "not what is there".into(),
                inserted: String::new(),
            }],
        })
        .expect("append");
    drop(journal);

    let (mut buffer, report) = Buffer::open(&path, &state).expect("opens");
    assert_eq!((report.replayed, report.unreplayable), (1, 1));
    assert_eq!(buffer.text().to_string(), "hello!\n");
    let _ = buffer.edit(insert(0, "> ")).expect("edit");
    drop(buffer);
    let (buffer, report) = Buffer::open(&path, &state).expect("reopens");
    assert_eq!(report.unreplayable, 0);
    assert_eq!(buffer.text().to_string(), "> hello!\n");
}

/// Re-review of #6: an empty set is a no-op on a buffer whose last line is
/// unterminated too.
#[test]
fn an_empty_hashline_set_is_a_no_op_without_a_final_newline() {
    let dir = Scratch::new("empty-unterminated");
    let path = dir.file("k.txt", "hello");
    let mut buffer = open(&path, &dir.state());
    let ack = buffer.apply_hashline(&[]).expect("applies");
    assert!(!ack.journaled);
    assert_eq!(ack.snapshot.generation, 0);
    assert!(!buffer.is_modified());
}

/// Re-review of #6: the save's temporary file is owner-only, and the
/// original's mode — including set-id bits the owner may set — survives.
#[cfg(unix)]
#[test]
fn a_save_keeps_the_original_mode() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Scratch::new("mode");
    let path = dir.file("l.sh", "echo hi\n");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o2754)).expect("chmod");
    let mut buffer = open(&path, &dir.state());
    let _ = buffer.edit(insert(0, "#!/bin/sh\n")).expect("edit");
    let report = buffer.save().expect("save");
    assert!(report.ownership_kept);
    let mode = fs::metadata(&path).expect("meta").permissions().mode() & 0o7777;
    assert_eq!(mode, 0o2754);
}

/// Two editors of one file: the second opens locked out of the journal,
/// runs unjournaled, and its save never truncates the journal the first is
/// appending to.
#[test]
fn a_second_editor_never_writes_the_first_editors_journal() {
    let dir = Scratch::new("two-editors");
    let path = dir.file("m.txt", "a\n");
    let mut first = open(&path, &dir.state());
    let (mut second, report) = Buffer::open(&path, &dir.state()).expect("opens");
    assert!(report.journal_error.is_some(), "the second is locked out");
    let ack = second.edit(insert(0, "2")).expect("edit");
    assert!(!ack.journaled);
    let _ = second.save().expect("save");
    assert!(
        second.journal_error().is_some(),
        "still locked out after saving"
    );
    // The first editor's journal is intact and still its own.
    let ack = first.edit(insert(0, "1")).expect("edit");
    assert!(ack.journaled);
    drop(second);
    drop(first);
    let (_, reopened) = Buffer::open(&path, &dir.state()).expect("reopens");
    // The first editor's step was written against "a\n", but the file is now
    // "2a\n": its journal is set aside, never replayed onto other content.
    assert!(
        matches!(reopened.recovery, Some(Recovery::BaseMismatch { .. })),
        "{reopened:?}"
    );
}

/// A dry-run open shows what a real open would — the journal's unsaved
/// step replayed in memory — but locks, repairs and logs nothing, and its
/// save is refused.
#[test]
fn a_preview_replays_in_memory_and_never_writes() {
    let dir = Scratch::new("preview");
    let path = dir.file("p.txt", "a\n");
    let journal = {
        let mut first = open(&path, &dir.state());
        assert!(first.edit(insert(0, "1")).expect("edit").journaled);
        first.journal_path().to_owned()
    };
    let before = fs::read(&journal).expect("journal");
    let (mut preview, report) = Buffer::preview(&path, &dir.state()).expect("previews");
    assert_eq!(report.replayed, 1);
    assert_eq!(report.recovery, None, "nothing was repaired");
    assert_eq!(report.would_recover, Some("clean"));
    assert_eq!(preview.text().to_string(), "1a\n");
    // A real editor can still take the journal: a preview holds no lock.
    let (real, real_report) = Buffer::open(&path, &dir.state()).expect("opens");
    assert!(real_report.journal_error.is_none(), "{real_report:?}");
    drop(real);
    assert!(matches!(preview.save(), Err(BufferError::DryRun { .. })));
    assert!(matches!(
        preview.save_over(),
        Err(BufferError::DryRun { .. })
    ));
    assert_eq!(fs::read_to_string(&path).expect("read"), "a\n");
    assert_eq!(fs::read(&journal).expect("journal"), before);
}

/// An editor that opened locked out and saves after the lock holder died
/// takes the lock — and moves the dead editor's journal aside, logged,
/// rather than truncating acknowledged steps it never saw.
#[test]
fn a_late_lock_sets_the_previous_holders_journal_aside() {
    let dir = Scratch::new("late-lock");
    let path = dir.file("l.txt", "a\n");
    let state = dir.state();
    let mut first = open(&path, &state);
    let (mut second, report) = Buffer::open(&path, &state).expect("opens");
    assert!(report.journal_error.is_some(), "locked out");
    assert!(first.edit(insert(0, "1")).expect("edit").journaled);
    let evidence = fs::read(first.journal_path()).expect("journal");
    drop(first); // dies with an acknowledged, unsaved step
    let _ = second.edit(insert(0, "2")).expect("edit");
    let saved = second.save().expect("saves");
    assert!(saved.ledger_errors.is_empty(), "{saved:?}");
    assert!(
        second.journal_error().is_none(),
        "the save took the free lock"
    );
    let moved: Vec<_> = fs::read_dir(state.journal_dir())
        .expect("journal dir")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.to_string_lossy().contains(".quarantined-"))
        .collect();
    assert_eq!(moved.len(), 1, "{moved:?}");
    assert_eq!(fs::read(&moved[0]).expect("evidence"), evidence);
    let events = majestic_core::Ledger::in_state_dir(state.root())
        .read()
        .expect("ledger");
    assert!(
        events
            .iter()
            .any(|e| e["kind"] == "quarantine" && e["detail"]["reason"] == "inherited-journal"),
        "{events:?}"
    );
}

/// A preview predicts what a real open does: a corrupt journal for content
/// that has since changed is quarantined (recovery's first move), not set
/// aside for its base.
#[test]
fn a_preview_predicts_a_corrupt_stale_journal_as_quarantined() {
    let dir = Scratch::new("preview-corrupt");
    let path = dir.file("c.txt", "a\n");
    let state = dir.state();
    let journal = {
        let mut first = open(&path, &state);
        let header = fs::metadata(first.journal_path()).expect("journal").len();
        for _ in 0..3 {
            assert!(first.edit(insert(0, "1")).expect("edit").journaled);
        }
        let journal = first.journal_path().to_owned();
        drop(first);
        // Damage the first of three equal records: intact records follow
        // it, so the journal is corrupt, not torn.
        let mut bytes = fs::read(&journal).expect("journal");
        let record = (bytes.len() as u64 - header) / 3;
        let at = usize::try_from(header + record / 2).expect("offset");
        bytes[at] ^= 0xff;
        fs::write(&journal, &bytes).expect("damage");
        journal
    };
    fs::write(&path, "changed\n").expect("change the file");
    let (_, preview) = Buffer::preview(&path, &state).expect("previews");
    assert!(journal.exists(), "the preview moved nothing");
    let (_, real) = Buffer::open(&path, &state).expect("opens");
    assert!(
        matches!(real.recovery, Some(Recovery::Quarantined { .. })),
        "{real:?}"
    );
    assert_eq!(preview.would_recover, Some("quarantined"), "{preview:?}");
    assert_eq!(preview.replayed, real.replayed);
}

/// Restores a directory's mode when dropped — on a failed assertion too,
/// so the scratch directory stays removable.
#[cfg(unix)]
struct ReadOnly<'a>(&'a Path);

#[cfg(unix)]
impl Drop for ReadOnly<'_> {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(self.0, fs::Permissions::from_mode(0o700));
    }
}

/// Re-review of #7: when the inherited journal cannot be moved aside, the
/// buffer gives the lock back, so a later save retries the move rather
/// than truncating the evidence.
#[cfg(unix)]
#[test]
fn a_failed_set_aside_never_arms_a_truncating_save() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = Scratch::new("aside-fails");
    let path = dir.file("s.txt", "a\n");
    let state = dir.state();
    let mut first = open(&path, &state);
    let (mut second, _) = Buffer::open(&path, &state).expect("opens");
    assert!(first.edit(insert(0, "1")).expect("edit").journaled);
    let journal = first.journal_path().to_owned();
    let evidence = fs::read(&journal).expect("journal");
    drop(first);
    let journal_dir = state.journal_dir();
    fs::set_permissions(&journal_dir, fs::Permissions::from_mode(0o500))
        .expect("read-only journal dir");
    let read_only = ReadOnly(&journal_dir);
    // A privileged runner (root) ignores the mode; the scenario cannot be
    // built there, so the test has nothing to show.
    let probe = journal_dir.join("probe");
    if fs::write(&probe, b"").is_ok() {
        let _ = fs::remove_file(&probe);
        return;
    }
    let _ = second.save().expect("the file still saves");
    assert!(
        second.journal_error().is_some(),
        "unjournaled while the move fails"
    );
    assert_eq!(fs::read(&journal).expect("journal"), evidence, "untouched");
    drop(read_only);
    let _ = second.edit(insert(0, "2")).expect("edit");
    let _ = second.save().expect("saves");
    let moved: Vec<_> = fs::read_dir(&journal_dir)
        .expect("journal dir")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.to_string_lossy().contains(".quarantined-"))
        .collect();
    assert_eq!(moved.len(), 1, "the retry moved it aside: {moved:?}");
    assert_eq!(fs::read(&moved[0]).expect("evidence"), evidence);
    assert!(second.journal_error().is_none(), "journaled again");
}
