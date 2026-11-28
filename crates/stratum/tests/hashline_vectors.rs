// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>

//! The hashline golden vectors (Hashline Spec §8), replayed byte-exactly
//! through the text core: the tagged listing each vector pins, then its
//! edit set's outcome. This is the M0.0 in-repo equivalent of Touchstone
//! family C for hashline, and the gate that keeps the v1.13.0 line rule
//! ("a terminator ends a line and never starts one") from regressing.

#![expect(
    clippy::expect_used,
    reason = "test helpers fail loudly; clippy's test carve-out covers only #[test] bodies"
)]

use serde_json::Value;
use stratum::Rope;
use stratum::hashline::{self, LineRef, Op, Outcome, Span};

/// Every vector the corpus ships; a new upstream vector that this build has
/// not run makes the count assertion fail rather than pass unseen.
const EXPECTED_VECTORS: usize = 24;

fn op_from_json(value: &Value) -> Result<Op, String> {
    let field = |name: &str| value.get(name).and_then(Value::as_str);
    let text = || field("text").map(str::to_owned).ok_or("missing text");
    let at = || -> Result<LineRef, String> {
        field("ref")
            .ok_or("missing ref")?
            .parse()
            .map_err(|e| format!("{e}"))
    };
    let span = || -> Result<Span, String> {
        field("span")
            .ok_or("missing span")?
            .parse()
            .map_err(|e| format!("{e}"))
    };
    let op = match field("op").ok_or("missing op")? {
        "replace" => Op::Replace {
            at: at()?,
            text: text()?,
            col_range: match value.get("col_range") {
                None => None,
                Some(range) => {
                    let start = range[0].as_u64().ok_or("col_range start")?;
                    let end = range[1].as_u64().ok_or("col_range end")?;
                    Some((
                        usize::try_from(start).map_err(|e| e.to_string())?,
                        usize::try_from(end).map_err(|e| e.to_string())?,
                    ))
                }
            },
        },
        "replace_span" => Op::ReplaceSpan {
            span: span()?,
            text: text()?,
        },
        "insert_after" => Op::InsertAfter {
            at: at()?,
            text: text()?,
        },
        "insert_before" => Op::InsertBefore {
            at: at()?,
            text: text()?,
        },
        "delete" => Op::Delete { at: at()? },
        "delete_span" => Op::DeleteSpan { span: span()? },
        other => return Err(format!("unknown op {other:?}")),
    };
    Ok(op)
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .expect("an array")
        .iter()
        .map(|v| v.as_str().expect("a string").to_owned())
        .collect()
}

#[test]
fn every_hashline_vector_replays_byte_exactly() {
    let corpus = datum::Corpus::vendored().expect("corpus reads");
    let vectors = corpus.vectors("hashline").expect("vectors read");
    assert_eq!(vectors.len(), EXPECTED_VECTORS, "the corpus changed size");

    let mut failures = Vec::new();
    for vector in &vectors {
        let doc = &vector.doc;
        let buffer = doc["buffer"].as_str().expect("buffer");
        let rope = Rope::from(buffer);

        let listing = hashline::listing(&rope);
        let want_listing = strings(&doc["listing"]);
        if listing != want_listing {
            failures.push(format!(
                "{}: listing\n  got  {listing:?}\n  want {want_listing:?}",
                vector.name
            ));
            continue;
        }

        let ops: Vec<Op> = doc["edit_set"]
            .as_array()
            .expect("edit_set")
            .iter()
            .map(|v| op_from_json(v).expect("op parses"))
            .collect();
        let outcome = hashline::apply(&rope, &ops);
        let expect = &doc["expect"];
        let ok = match (expect["result"].as_str(), &outcome) {
            (Some("applied"), Outcome::Applied(after)) => {
                after.to_string() == expect["text"].as_str().expect("text")
            }
            (Some("stale"), Outcome::Stale(stale)) => {
                let got: Vec<String> = stale
                    .iter()
                    .filter_map(|s| s.current_ref().map(|r| r.to_string()))
                    .collect();
                got == strings(&expect["stale_refs"])
            }
            (Some("error"), Outcome::Rejected(rejection)) => {
                rejection.code.as_str() == expect["code"].as_str().expect("code")
            }
            _ => false,
        };
        if !ok {
            let got = match &outcome {
                Outcome::Applied(after) => format!("applied {:?}", after.to_string()),
                other => format!("{other:?}"),
            };
            failures.push(format!(
                "{}: outcome\n  got  {got}\n  want {expect}",
                vector.name
            ));
        }
        // An outcome other than applied never changes the buffer: the
        // input rope is immutable, so this asserts the API cannot leak a
        // partial edit through it either.
        assert_eq!(rope.to_string(), buffer, "{}: input mutated", vector.name);
    }
    assert!(
        failures.is_empty(),
        "{} vector(s) failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// MJ-CON-0004: a tagged read is `LINE:TAG`, two spaces, the line text.
#[test]
fn the_listing_separator_is_exactly_two_spaces() {
    let rope = Rope::from("a\tb\n c\n");
    let listing = hashline::listing(&rope);
    assert_eq!(listing.len(), 2);
    for entry in &listing {
        let (head, rest) = entry.split_once("  ").expect("two-space separator");
        assert!(!head.contains(' ') && !head.contains('\t'), "{entry:?}");
        assert!(head.contains(':'), "{entry:?}");
        assert!(!rest.starts_with(' ') || entry.ends_with(" c"), "{entry:?}");
    }
    assert_eq!(listing[1], format!("2:{}   c", hashline::Tag::of(b" c")));
}

/// MJ-CON-0005: the tag is the first six bytes of BLAKE3 over the exact
/// line bytes, terminator excluded, as twelve lowercase hex characters.
#[test]
fn the_tag_is_six_bytes_of_blake3_in_lowercase_hex() {
    let digest = blake3_hex(b"hello");
    assert_eq!(hashline::Tag::of(b"hello").to_string(), digest[..12]);
    let rope = Rope::from("hello\r\nhello\nhello");
    let listing = hashline::listing(&rope);
    for entry in listing {
        let tag = &entry[2..14];
        assert_eq!(tag, &digest[..12], "{entry:?}");
        assert!(
            tag.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
    }
}

/// MJ-CON-0006: tags are never normalized — trailing whitespace counts.
#[test]
fn trailing_whitespace_changes_the_tag() {
    assert_ne!(hashline::Tag::of(b"x"), hashline::Tag::of(b"x "));
    assert_ne!(hashline::Tag::of(b"x"), hashline::Tag::of(b"x\t"));
    assert_ne!(hashline::Tag::of(b"x"), hashline::Tag::of(b"x\r"));
}

/// MJ-RES-0015: a set with one stale op changes nothing at all.
#[test]
fn a_stale_set_applies_none_of_its_fresh_ops() {
    let rope = Rope::from("a\nb\nc\n");
    let fresh: LineRef = format!("1:{}", hashline::Tag::of(b"a"))
        .parse()
        .expect("ref");
    let stale: LineRef = "3:000000000000".parse().expect("ref");
    let ops = [
        Op::Replace {
            at: fresh,
            text: "A".into(),
            col_range: None,
        },
        Op::Delete { at: stale },
    ];
    match hashline::apply(&rope, &ops) {
        Outcome::Stale(refs) => assert_eq!(refs.len(), 1),
        other => panic!("expected stale, got {other:?}"),
    }
}

fn blake3_hex(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}
