// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>

//! The edit journal: round trip, the acknowledgement rule, torn tails,
//! corrupt prefixes, base binding, and the versioned header.

#![expect(
    clippy::expect_used,
    reason = "test helpers fail loudly; clippy's test carve-out covers only #[test] bodies"
)]

use std::fs;
use std::path::PathBuf;

use stratum::Edit;
use stratum::journal::{self, Journal, MAGIC, Recovery, Step, StepKind};

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "stratum-journal-{name}-{}-{}",
            std::process::id(),
            jiff::Timestamp::now().as_nanosecond()
        ));
        fs::create_dir_all(&dir).expect("scratch dir");
        Self(dir)
    }

    fn path(&self) -> PathBuf {
        self.0.join("buffer.mjjournal")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn step(generation: u64, at: usize, text: &str) -> Step {
    Step {
        kind: StepKind::Edit,
        generation,
        edits: vec![Edit {
            start: at,
            removed: String::new(),
            inserted: text.to_owned(),
        }],
    }
}

const BASE: &[u8] = b"hello\n";

fn three_steps(path: &std::path::Path) -> Vec<Step> {
    let steps = vec![step(1, 5, " world"), step(2, 0, "> "), step(3, 13, "é€𝄞")];
    let mut journal = Journal::create(path, BASE, "/tmp/hello.txt").expect("create");
    for s in &steps {
        journal.append(s).expect("append");
    }
    steps
}

#[test]
fn steps_round_trip() {
    let dir = Scratch::new("round-trip");
    let steps = three_steps(&dir.path());
    let (_, recovered) = Journal::open(&dir.path(), BASE, "/tmp/hello.txt").expect("open");
    assert_eq!(recovered.recovery, Recovery::Clean);
    assert_eq!(recovered.steps, steps);
    assert_eq!(recovered.header.expect("header").path, "/tmp/hello.txt");
}

/// MJ-STR-0007: when `append` returns, the record is in the file — it has
/// crossed the process boundary, with no fsync and no userspace buffer.
#[test]
fn an_appended_record_is_in_the_file_before_any_sync() {
    let dir = Scratch::new("ack");
    let mut journal = Journal::create(&dir.path(), BASE, "f").expect("create");
    let before = fs::metadata(dir.path()).expect("meta").len();
    journal.append(&step(1, 0, "x")).expect("append");
    let inspection = journal::inspect(&dir.path())
        .expect("reads")
        .expect("exists");
    assert!(inspection.total_bytes > before);
    assert_eq!(inspection.steps, 1);
    assert_eq!(inspection.state, "clean");
}

/// MJ-CON-0017: the journal carries a magic and a format version.
#[test]
fn the_header_carries_magic_and_version() {
    let dir = Scratch::new("magic");
    let _ = Journal::create(&dir.path(), BASE, "f").expect("create");
    let bytes = fs::read(dir.path()).expect("read");
    assert_eq!(&bytes[..8], MAGIC);
    assert_eq!(u16::from_le_bytes([bytes[8], bytes[9]]), journal::VERSION);
}

#[test]
fn a_torn_tail_is_cut_and_the_prefix_kept() {
    let dir = Scratch::new("torn");
    let steps = three_steps(&dir.path());
    let full = fs::metadata(dir.path()).expect("meta").len();
    // A crash mid-append: the last record is cut short.
    let file = fs::OpenOptions::new()
        .write(true)
        .open(dir.path())
        .expect("open");
    file.set_len(full - 5).expect("truncate");
    drop(file);

    let (mut journal, recovered) = Journal::open(&dir.path(), BASE, "f").expect("open");
    assert!(matches!(recovered.recovery, Recovery::TornTail { .. }));
    assert_eq!(recovered.steps, steps[..2]);
    // Appending continues behind the intact prefix, never behind garbage.
    journal.append(&step(3, 0, "again")).expect("append");
    let (_, again) = Journal::open(&dir.path(), BASE, "f").expect("reopen");
    assert_eq!(again.recovery, Recovery::Clean);
    assert_eq!(again.steps.len(), 3);
}

#[test]
fn a_corrupt_prefix_is_quarantined_and_the_intact_steps_re_recorded() {
    let dir = Scratch::new("corrupt");
    let steps = three_steps(&dir.path());
    let mut bytes = fs::read(dir.path()).expect("read");
    // Flip a byte inside the second record's payload: bytes follow it.
    let header_len = 8 + 2 + 2 + 32 + 8 + 4 + "/tmp/hello.txt".len() + 8;
    let first_frame = 4 + (1 + 8 + 4 + 8 + 4 + 4 + " world".len()) + 8;
    bytes[header_len + first_frame + 6] ^= 0xFF;
    fs::write(dir.path(), &bytes).expect("write");

    let (_, recovered) = Journal::open(&dir.path(), BASE, "/tmp/hello.txt").expect("open");
    let Recovery::Quarantined { moved_to, .. } = &recovered.recovery else {
        panic!("expected quarantine, got {:?}", recovered.recovery);
    };
    assert!(
        moved_to.exists(),
        "the corrupt file is kept beside the original"
    );
    assert!(
        moved_to
            .file_name()
            .expect("name")
            .to_string_lossy()
            .contains(".quarantined-"),
    );
    assert_eq!(recovered.steps, steps[..1]);
    // The fresh journal holds the recovered step, so it is not lost again.
    let (_, again) = Journal::open(&dir.path(), BASE, "/tmp/hello.txt").expect("reopen");
    assert_eq!(again.recovery, Recovery::Clean);
    assert_eq!(again.steps, steps[..1]);
}

/// Review of #4, finding 1: a corrupted length that points past the end is
/// not a torn tail when intact records follow; they are kept by quarantine,
/// never truncated away.
#[test]
fn a_corrupt_length_quarantines_instead_of_truncating_intact_records() {
    for bad_len in [0x7FFF_FFFF_u32, 200] {
        let dir = Scratch::new("corrupt-length");
        let steps = three_steps(&dir.path());
        let mut bytes = fs::read(dir.path()).expect("read");
        let header_len = 8 + 2 + 2 + 32 + 8 + 4 + "/tmp/hello.txt".len() + 8;
        let first_frame = 4 + (1 + 8 + 4 + 8 + 4 + 4 + " world".len()) + 8;
        let at = header_len + first_frame;
        bytes[at..at + 4].copy_from_slice(&bad_len.to_le_bytes());
        fs::write(dir.path(), &bytes).expect("write");
        let (_, recovered) = Journal::open(&dir.path(), BASE, "/tmp/hello.txt").expect("open");
        assert!(
            matches!(recovered.recovery, Recovery::Quarantined { .. }),
            "length {bad_len:#x}: {:?}",
            recovered.recovery
        );
        assert_eq!(recovered.steps, steps[..1]);
    }
}

/// Review of #4, finding 4: a record whose edit range would overflow is
/// corruption, never a step.
#[test]
fn an_overflowing_edit_range_is_not_a_step() {
    let dir = Scratch::new("overflow");
    let mut journal = Journal::create(&dir.path(), BASE, "f").expect("create");
    journal
        .append(&Step {
            kind: StepKind::Edit,
            generation: 1,
            edits: vec![Edit {
                start: usize::MAX,
                removed: "x".into(),
                inserted: String::new(),
            }],
        })
        .expect("append");
    let report = journal::inspect(&dir.path())
        .expect("reads")
        .expect("exists");
    assert_eq!(report.steps, 0);
    assert_ne!(report.state, "clean");
}

#[test]
fn a_journal_for_other_content_is_set_aside_not_replayed() {
    let dir = Scratch::new("base");
    let _ = three_steps(&dir.path());
    let (_, recovered) = Journal::open(&dir.path(), b"changed on disk\n", "f").expect("open");
    assert!(matches!(recovered.recovery, Recovery::BaseMismatch { .. }));
    assert!(recovered.steps.is_empty());
    let (_, again) = Journal::open(&dir.path(), b"changed on disk\n", "f").expect("reopen");
    assert_eq!(again.recovery, Recovery::Clean);
}

#[test]
fn a_torn_header_starts_fresh_and_a_foreign_file_is_quarantined() {
    let dir = Scratch::new("header");
    fs::write(dir.path(), &MAGIC[..5]).expect("write");
    let (_, torn) = Journal::open(&dir.path(), BASE, "f").expect("open");
    assert!(matches!(torn.recovery, Recovery::TornTail { .. }));
    assert_eq!(
        journal::inspect(&dir.path())
            .expect("reads")
            .expect("exists")
            .state,
        "clean"
    );

    fs::write(dir.path(), b"not a journal at all").expect("write");
    let (_, foreign) = Journal::open(&dir.path(), BASE, "f").expect("open");
    assert!(matches!(foreign.recovery, Recovery::Quarantined { .. }));
}

#[test]
fn inspection_never_repairs() {
    let dir = Scratch::new("inspect");
    let _ = three_steps(&dir.path());
    let full = fs::metadata(dir.path()).expect("meta").len();
    let file = fs::OpenOptions::new()
        .write(true)
        .open(dir.path())
        .expect("open");
    file.set_len(full - 3).expect("truncate");
    drop(file);
    let report = journal::inspect(&dir.path())
        .expect("reads")
        .expect("exists");
    assert_eq!(report.state, "torn-tail");
    assert_eq!(report.steps, 2);
    assert_eq!(
        fs::metadata(dir.path()).expect("meta").len(),
        full - 3,
        "unchanged"
    );
}
