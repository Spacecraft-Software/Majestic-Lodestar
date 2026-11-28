// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>

//! The anchor and snapshot golden vectors (PRD #1 §5.12), replayed through
//! the document layer: anchor rebase and `LINE:TAG` resolution
//! (`vectors/anchor/`), and generation monotonicity across edits, undo and
//! redo (`vectors/snapshot/`).

#![expect(
    clippy::expect_used,
    reason = "test helpers fail loudly; clippy's test carve-out covers only #[test] bodies"
)]

use serde_json::Value;
use stratum::anchor::{self, Anchor, Bias, Resolution};
use stratum::document::HashlineResult;
use stratum::hashline::{LineRef, Op, Tag};
use stratum::{Document, Edit, Rope};

fn edit(value: &Value) -> Edit {
    Edit {
        start: usize::try_from(value["start"].as_u64().expect("start")).expect("fits"),
        removed: value["removed"].as_str().expect("removed").to_owned(),
        inserted: value["inserted"].as_str().expect("inserted").to_owned(),
    }
}

fn fixed_clock() -> jiff::Timestamp {
    "2026-11-28T00:00:00Z".parse().expect("timestamp")
}

/// MJ-STR-0003 / MJ-STR-0014: anchors survive edits identically in every
/// concept — bias at an insertion point, deletion containing the anchor,
/// multi-cursor ordering, sequential rebase, and `LINE:TAG` resolution.
#[test]
fn every_anchor_vector_replays() {
    let corpus = datum::Corpus::vendored().expect("corpus");
    let vectors = corpus.vectors("anchor").expect("vectors");
    assert_eq!(vectors.len(), 5, "the corpus changed size");
    for vector in vectors {
        let doc = &vector.doc;
        let buffer = Rope::from(doc["buffer"].as_str().expect("buffer"));
        if let Some(cases) = doc.get("resolve") {
            for case in cases.as_array().expect("resolve") {
                let reference = case["ref"].as_str().expect("ref");
                let got = anchor::resolve(&buffer, reference);
                let want = &case["expect"];
                let ok = match &got {
                    Resolution::Position(pos) => want["pos"].as_u64() == Some(*pos as u64),
                    Resolution::Stale(current) => {
                        want["stale"].as_str() == Some(current.to_string().as_str())
                    }
                    Resolution::LineOutOfRange => want["error"] == "line_out_of_range",
                    Resolution::MalformedRef => want["error"] == "malformed_ref",
                };
                assert!(ok, "{}: {reference}: got {got:?}, want {want}", vector.name);
            }
            continue;
        }
        let edits: Vec<Edit> = doc["edits"]
            .as_array()
            .expect("edits")
            .iter()
            .map(edit)
            .collect();
        let text = stratum::edit::apply_all(&buffer, &edits).expect("edits apply");
        assert_eq!(
            text.to_string(),
            doc["expect"]["text"].as_str().expect("text"),
            "{}",
            vector.name
        );
        let want = doc["expect"]["anchors"].as_array().expect("anchors");
        for (given, expected) in doc["anchors"].as_array().expect("anchors").iter().zip(want) {
            let bias = match given["bias"].as_str() {
                Some("before") => Bias::Before,
                Some("after") => Bias::After,
                other => panic!("bias {other:?}"),
            };
            let start = Anchor {
                offset: usize::try_from(given["offset"].as_u64().expect("offset")).expect("fits"),
                bias,
            };
            let moved = start.rebase_all(&edits);
            assert_eq!(
                Some(moved.offset as u64),
                expected["offset"].as_u64(),
                "{}: anchor {}",
                vector.name,
                given["id"]
            );
        }
    }
}

/// The snapshot vectors: every applied change — edit, undo, redo — takes
/// the generation up by exactly one.
#[test]
fn every_snapshot_vector_replays() {
    let corpus = datum::Corpus::vendored().expect("corpus");
    let validator = corpus.validator("snapshot_id.v1").expect("schema");
    let vectors = corpus.vectors("snapshot").expect("vectors");
    assert_eq!(vectors.len(), 2, "the corpus changed size");
    for vector in vectors {
        let doc = &vector.doc;
        let mut document = Document::with_clock(
            doc["initial"]["buffer_id"].as_str().expect("buffer_id"),
            Rope::from(doc["buffer"].as_str().expect("buffer")),
            fixed_clock,
        );
        assert_eq!(document.generation(), 0);
        let mut generations = Vec::new();
        for event in doc["events"].as_array().expect("events") {
            let id = match event["op"].as_str() {
                Some("edit") => document.edit(vec![edit(event)]).expect("edit applies"),
                Some("undo") => document.undo().expect("undo available"),
                Some("redo") => document.redo().expect("redo available"),
                other => panic!("event {other:?}"),
            };
            let json = serde_json::json!({
                "buffer_id": id.buffer_id,
                "generation": id.generation,
                "ts": id.ts,
            });
            if let Err(v) = validator.check(&json) {
                panic!("{}: {json}: {v:#?}", vector.name);
            }
            generations.push(id.generation);
        }
        let want: Vec<u64> = doc["expect"]["generations"]
            .as_array()
            .expect("generations")
            .iter()
            .map(|g| g.as_u64().expect("u64"))
            .collect();
        assert_eq!(generations, want, "{}", vector.name);
        assert_eq!(
            document.text().to_string(),
            doc["expect"]["text"].as_str().expect("text"),
            "{}",
            vector.name
        );
    }
}

/// A hashline set is one undoable step, and a refused set changes neither
/// the text nor the generation.
#[test]
fn a_hashline_set_is_one_undo_step() {
    let mut document = Document::with_clock("b", Rope::from("a\nb\nc"), fixed_clock);
    let at = |line: usize, text: &str| LineRef {
        line,
        tag: Tag::of(text.as_bytes()),
    };
    let ops = [
        Op::Replace {
            at: at(1, "a"),
            text: "A".into(),
            col_range: None,
        },
        Op::Delete { at: at(3, "c") },
    ];
    let applied = document.apply_hashline(&ops);
    assert!(matches!(applied, HashlineResult::Applied(ref id, _) if id.generation == 1));
    assert_eq!(document.text().to_string(), "A\nb");

    let stale = document.apply_hashline(&ops);
    assert!(matches!(stale, HashlineResult::Refused(_)));
    assert_eq!(document.generation(), 1, "a refused set does not advance");

    let undone = document.undo().expect("undo");
    assert_eq!(undone.generation, 2);
    assert_eq!(document.text().to_string(), "a\nb\nc");
    let redone = document.redo().expect("redo");
    assert_eq!(redone.generation, 3);
    assert_eq!(document.text().to_string(), "A\nb");
}

/// An empty hashline set is a no-op: no undo step, no new generation
/// (review of #6, finding 2).
#[test]
fn an_empty_hashline_set_changes_nothing() {
    let mut document = Document::with_clock("b", Rope::from("x\n"), fixed_clock);
    let result = document.apply_hashline(&[]);
    assert!(
        matches!(result, HashlineResult::Applied(ref id, ref edits) if id.generation == 0 && edits.is_empty())
    );
    assert!(document.undo_tree().at_root());
}

/// An edit group is all or nothing: a group whose second edit does not fit
/// leaves the document untouched.
#[test]
fn an_edit_group_that_does_not_fit_changes_nothing() {
    let mut document = Document::with_clock("b", Rope::from("abc"), fixed_clock);
    let group = vec![
        Edit {
            start: 0,
            removed: "a".into(),
            inserted: "A".into(),
        },
        Edit {
            start: 1,
            removed: "zz".into(),
            inserted: String::new(),
        },
    ];
    let _ = document
        .edit(group)
        .expect_err("the second edit does not fit");
    assert_eq!(document.text().to_string(), "abc");
    assert_eq!(document.generation(), 0);
    assert!(document.undo_tree().at_root());
}

/// Review of #4, finding 2: undo and redo now move the tree only after the
/// step has applied (peek, apply, then commit). A non-fitting step cannot be
/// built through the public API, so this checks the committed path keeps
/// the tree and the text in step across branches.
#[test]
fn branching_undo_and_redo_keep_tree_and_text_in_step() {
    let mut document = Document::with_clock("b", Rope::from("abc"), fixed_clock);
    let _ = document
        .edit(vec![Edit {
            start: 3,
            removed: String::new(),
            inserted: "d".into(),
        }])
        .expect("edit");
    let _ = document.undo().expect("undo");
    // Change the text behind the tree's back by a second branch, then
    // walk back to the first: every step still fits, so the tree and the
    // text agree after each move.
    let _ = document
        .edit(vec![Edit {
            start: 0,
            removed: "a".into(),
            inserted: "A".into(),
        }])
        .expect("edit");
    let generation = document.generation();
    let _ = document.undo().expect("undo");
    assert_eq!(document.text().to_string(), "abc");
    let _ = document.redo().expect("redo the newest branch");
    assert_eq!(document.text().to_string(), "Abc");
    assert_eq!(document.generation(), generation + 2);
}
