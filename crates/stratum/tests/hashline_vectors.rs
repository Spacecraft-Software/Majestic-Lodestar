// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>

//! The hashline golden vectors (Hashline Spec §8), replayed byte-exactly
//! through the text core: the tagged listing each vector pins, then its
//! edit set's outcome. This is the M0.0 in-repo equivalent of Touchstone
//! family C for hashline, and the gate that keeps the v1.13.0 line rule
//! ("a terminator ends a line and never starts one") from regressing.

#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly; clippy's test carve-out covers only #[test] bodies"
)]
#![expect(
    clippy::format_collect,
    clippy::too_many_lines,
    reason = "the reference model is written for obviousness, not speed or size"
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
            (Some("applied"), Outcome::Applied(applied)) => {
                let want = expect["text"].as_str().expect("text");
                // The recorded edits replay the change exactly, and their
                // inverses take it back: what the undo tree and the
                // journal will store is faithful.
                let replayed =
                    stratum::edit::apply_all(&rope, &applied.edits).expect("edits replay");
                let undone =
                    stratum::edit::apply_all(&replayed, &stratum::edit::invert_all(&applied.edits))
                        .expect("inverses replay");
                applied.rope.to_string() == want
                    && replayed.to_string() == want
                    && undone.to_string() == buffer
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
                Outcome::Applied(applied) => format!("applied {:?}", applied.rope.to_string()),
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

fn tagged(rope: &Rope, line: usize) -> LineRef {
    let l = stratum::lines::line(rope, line).expect("line exists");
    LineRef {
        line,
        tag: hashline::Tag::of_line(rope, &l),
    }
}

fn applied_text(buffer: &str, ops: &[Op]) -> String {
    match hashline::apply(&Rope::from(buffer), ops) {
        Outcome::Applied(applied) => applied.rope.to_string(),
        other => panic!("{buffer:?}: expected applied, got {other:?}"),
    }
}

/// Review of #2, finding 1: the final terminator the edit set restores is
/// cut by its known length, never sniffed from the bytes — a last line
/// whose content ends in a lone CR keeps it.
#[test]
fn a_lone_cr_ending_the_last_line_is_content_not_a_terminator() {
    let rope = Rope::from("a\nx\r");
    let at = tagged(&rope, 1);
    let ops = [Op::Replace {
        at,
        text: "A".into(),
        col_range: None,
    }];
    assert_eq!(
        applied_text("a\nx\r", &ops),
        "A\nx\r",
        "an untouched line kept its CR"
    );

    let rope = Rope::from("a\nb");
    let ops = [Op::Replace {
        at: tagged(&rope, 2),
        text: "y\r".into(),
        col_range: None,
    }];
    assert_eq!(
        applied_text("a\nb", &ops),
        "a\ny\r",
        "a written CR survives"
    );

    let rope = Rope::from("x\r");
    let ops = [Op::Replace {
        at: tagged(&rope, 1),
        text: "Q".into(),
        col_range: Some((0, 1)),
    }];
    assert_eq!(
        applied_text("x\r", &ops),
        "Q\r",
        "a col_range write keeps the CR"
    );
}

/// Review of #2, finding 2: a line written at the unterminated last line
/// takes the terminator the rules assign it (the previous line's LF), even
/// when that line's content ends in a lone CR.
#[test]
fn writes_at_a_cr_ending_last_line_take_the_assigned_terminator() {
    let rope = Rope::from("a\nx\r");
    let ops = [Op::Replace {
        at: tagged(&rope, 2),
        text: "p\nq".into(),
        col_range: None,
    }];
    assert_eq!(applied_text("a\nx\r", &ops), "a\np\nq");
}

/// Review of #2, finding 3: the line-0 ref is `0:af1349b9f5f9` exactly.
#[test]
fn line_zero_with_another_tag_is_stale_even_on_an_empty_buffer() {
    let ops = [Op::InsertAfter {
        at: "0:000000000000".parse().expect("ref"),
        text: "x".into(),
    }];
    match hashline::apply(&Rope::new(), &ops) {
        Outcome::Stale(stale) => {
            let refs: Vec<String> = stale
                .iter()
                .filter_map(|s| s.current_ref().map(|r| r.to_string()))
                .collect();
            assert_eq!(refs, ["0:af1349b9f5f9"]);
        }
        other => panic!("expected stale, got {other:?}"),
    }
}

/// Re-review of #2: when every original line goes and lines are inserted
/// before line 1, those lines are what is left, and the last of them takes
/// the buffer's original final-terminator state.
#[test]
fn insertions_before_line_one_survive_deleting_every_line() {
    let rope = Rope::from("a");
    let ops = [
        Op::InsertBefore {
            at: tagged(&rope, 1),
            text: "x".into(),
        },
        Op::Delete {
            at: tagged(&rope, 1),
        },
    ];
    assert_eq!(applied_text("a", &ops), "x");

    let rope = Rope::from("a\nb");
    let span = Span {
        first: tagged(&rope, 1),
        last: tagged(&rope, 2),
    };
    let ops = [
        Op::InsertBefore {
            at: tagged(&rope, 1),
            text: "x".into(),
        },
        Op::DeleteSpan { span },
    ];
    assert_eq!(applied_text("a\nb", &ops), "x");

    let rope = Rope::from("a\nb\nc");
    let span = Span {
        first: tagged(&rope, 1),
        last: tagged(&rope, 3),
    };
    let ops = [
        Op::InsertBefore {
            at: tagged(&rope, 1),
            text: "p\nq".into(),
        },
        Op::ReplaceSpan {
            span,
            text: String::new(),
        },
    ];
    assert_eq!(applied_text("a\nb\nc", &ops), "p\nq");

    // A terminated buffer keeps its terminator the same way.
    let rope = Rope::from("a\n");
    let ops = [
        Op::InsertBefore {
            at: tagged(&rope, 1),
            text: "x".into(),
        },
        Op::Delete {
            at: tagged(&rope, 1),
        },
    ];
    assert_eq!(applied_text("a\n", &ops), "x\n");
}

/// An empty edit set is a no-op on every buffer shape (Hashline §8).
#[test]
fn an_empty_set_changes_no_buffer() {
    let shapes = [
        "", "\n", "\r", "\r\n", "x", "x\r", "x\n", "x\r\n", "x\r\r", "a\nb", "a\nb\r", "a\r\nb",
        "a\r\nb\r", "\n\n", "\r\n\r", "é\r",
    ];
    for shape in shapes {
        assert_eq!(applied_text(shape, &[]), shape, "{shape:?}");
    }
}

/// Deleting or rewriting the last line of a buffer whose earlier lines end
/// in CR-before-terminator keeps every other byte.
#[test]
fn edits_at_the_end_never_touch_earlier_lines() {
    let rope = Rope::from("a\r\nb\nc");
    let ops = [Op::Delete {
        at: tagged(&rope, 3),
    }];
    assert_eq!(applied_text("a\r\nb\nc", &ops), "a\r\nb");
    let rope = Rope::from("a\r\nb\r\nc");
    let ops = [
        Op::Delete {
            at: tagged(&rope, 3),
        },
        Op::Replace {
            at: tagged(&rope, 2),
            text: "B".into(),
            col_range: None,
        },
    ];
    assert_eq!(applied_text("a\r\nb\r\nc", &ops), "a\r\nB");
}

/// The §4 rules written the obvious way, over a list of lines, for one op.
mod model {
    use stratum::lines::Ending;

    pub type Lines = Vec<(String, Ending)>;

    pub fn parse(text: &str) -> Lines {
        let mut out = Vec::new();
        let mut rest = text;
        while !rest.is_empty() {
            if let Some(i) = rest.find('\n') {
                let line = &rest[..i];
                match line.strip_suffix('\r') {
                    Some(c) => out.push((c.to_owned(), Ending::CrLf)),
                    None => out.push((line.to_owned(), Ending::Lf)),
                }
                rest = &rest[i + 1..];
            } else {
                out.push((rest.to_owned(), Ending::None));
                rest = "";
            }
        }
        out
    }

    pub fn render(lines: &Lines) -> String {
        lines
            .iter()
            .map(|(c, e)| format!("{c}{}", e.as_str()))
            .collect()
    }

    /// The terminator a line written at target `i` (1-based) takes.
    pub fn term_for(lines: &Lines, i: usize) -> Ending {
        match lines[i - 1].1 {
            Ending::None if i > 1 => lines[i - 2].1,
            Ending::None => Ending::Lf,
            e => e,
        }
    }

    pub fn payload(text: &str, ending: Ending) -> Lines {
        text.split('\n').map(|p| (p.to_owned(), ending)).collect()
    }

    /// Restores the original final-terminator state on the result.
    pub fn finish(original: &Lines, mut out: Lines) -> String {
        if out.is_empty() {
            return String::new();
        }
        if original.last().is_some_and(|l| l.1 == Ending::None)
            && let Some(last) = out.last_mut()
        {
            last.1 = Ending::None;
        }
        // A line whose content now ends in CR before an LF terminator would
        // re-read as CRLF; render and re-parse so the model compares bytes.
        render(&out)
    }
}

#[test]
fn single_ops_match_the_line_list_model() {
    struct Rng(u64);
    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            usize::try_from((self.0 >> 33) % (n.max(1) as u64)).expect("fits")
        }
    }
    const PIECES: &[&str] = &["a", "b", "\r", "\n", "\r\n", "é"];
    let mut rng = Rng(0x5EED);
    let mut checked = 0;
    for _ in 0..4000 {
        let buffer: String = (0..rng.below(9))
            .map(|_| PIECES[rng.below(PIECES.len())])
            .collect();
        let rope = Rope::from(buffer.as_str());
        let lines = model::parse(&buffer);
        let n = lines.len();
        let text: String = (0..rng.below(4))
            .map(|_| ["x", "\n", "\r", "y"][rng.below(4)])
            .collect();
        let (op, want) = if n == 0 {
            (
                Op::InsertAfter {
                    at: LineRef::empty_buffer(),
                    text: text.clone(),
                },
                model::finish(&lines, model::payload(&text, stratum::lines::Ending::Lf)),
            )
        } else {
            let i = 1 + rng.below(n);
            let j = i + rng.below(n - i + 1);
            // §4: the unterminated last line carries the terminator the
            // rules assign it while it is not last; `finish` takes the
            // final one away again.
            let mut out = lines.clone();
            if let Some(last) = out.last_mut()
                && last.1 == stratum::lines::Ending::None
            {
                last.1 = model::term_for(&lines, n);
            }
            match rng.below(6) {
                0 => {
                    let new = model::payload(&text, model::term_for(&lines, i));
                    out.splice(i - 1..i, new);
                    (
                        Op::Replace {
                            at: tagged(&rope, i),
                            text: text.clone(),
                            col_range: None,
                        },
                        model::finish(&lines, out),
                    )
                }
                1 => {
                    let new = if text.is_empty() {
                        Vec::new()
                    } else {
                        model::payload(&text, model::term_for(&lines, j))
                    };
                    out.splice(i - 1..j, new);
                    let span = Span {
                        first: tagged(&rope, i),
                        last: tagged(&rope, j),
                    };
                    (
                        Op::ReplaceSpan {
                            span,
                            text: text.clone(),
                        },
                        model::finish(&lines, out),
                    )
                }
                2 => {
                    let new = model::payload(&text, model::term_for(&lines, i));
                    out.splice(i..i, new);
                    (
                        Op::InsertAfter {
                            at: tagged(&rope, i),
                            text: text.clone(),
                        },
                        model::finish(&lines, out),
                    )
                }
                3 => {
                    let new = model::payload(&text, model::term_for(&lines, i));
                    out.splice(i - 1..i - 1, new);
                    (
                        Op::InsertBefore {
                            at: tagged(&rope, i),
                            text: text.clone(),
                        },
                        model::finish(&lines, out),
                    )
                }
                4 => {
                    out.remove(i - 1);
                    (
                        Op::Delete {
                            at: tagged(&rope, i),
                        },
                        model::finish(&lines, out),
                    )
                }
                _ => {
                    out.drain(i - 1..j);
                    let span = Span {
                        first: tagged(&rope, i),
                        last: tagged(&rope, j),
                    };
                    (Op::DeleteSpan { span }, model::finish(&lines, out))
                }
            }
        };
        let got = applied_text(&buffer, std::slice::from_ref(&op));
        assert_eq!(got, want, "buffer {buffer:?}, op {op:?}");
        checked += 1;
    }
    assert_eq!(checked, 4000);
}

/// Multi-op sets against a boundary model: at each boundary between
/// original lines, the insertions there in submission order, then the
/// rewrite starting there (at most one — overlapping sets are rejected),
/// else the original line. Sets the implementation rejects as overlapping
/// are skipped; every other set must match byte for byte.
#[test]
fn multi_op_sets_match_the_boundary_model() {
    use stratum::lines::Ending;
    struct Rng(u64);
    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            usize::try_from((self.0 >> 33) % (n.max(1) as u64)).expect("fits")
        }
    }
    enum Shape {
        Insert(usize, model::Lines),
        Rewrite(usize, usize, model::Lines),
    }
    const PIECES: &[&str] = &["a", "b", "\r", "\n", "\r\n"];
    let mut rng = Rng(0xD1FF);
    let (mut compared, mut skipped) = (0, 0);
    for _ in 0..6000 {
        let buffer: String = (0..=rng.below(8))
            .map(|_| PIECES[rng.below(PIECES.len())])
            .collect();
        let rope = Rope::from(buffer.as_str());
        let mut lines = model::parse(&buffer);
        let n = lines.len();
        if n == 0 {
            continue;
        }
        let original = lines.clone();
        if lines[n - 1].1 == Ending::None {
            lines[n - 1].1 = model::term_for(&original, n);
        }
        let mut ops = Vec::new();
        let mut shapes = Vec::new();
        for _ in 0..2 + rng.below(2) {
            let i = 1 + rng.below(n);
            let j = i + rng.below(n - i + 1);
            let text: String = (0..rng.below(3))
                .map(|_| ["x", "\n", "y"][rng.below(3)])
                .collect();
            let span = Span {
                first: tagged(&rope, i),
                last: tagged(&rope, j),
            };
            match rng.below(6) {
                0 => {
                    shapes.push(Shape::Rewrite(
                        i,
                        i,
                        model::payload(&text, model::term_for(&original, i)),
                    ));
                    ops.push(Op::Replace {
                        at: tagged(&rope, i),
                        text,
                        col_range: None,
                    });
                }
                1 => {
                    let new = if text.is_empty() {
                        Vec::new()
                    } else {
                        model::payload(&text, model::term_for(&original, j))
                    };
                    shapes.push(Shape::Rewrite(i, j, new));
                    ops.push(Op::ReplaceSpan { span, text });
                }
                2 => {
                    shapes.push(Shape::Insert(
                        i,
                        model::payload(&text, model::term_for(&original, i)),
                    ));
                    ops.push(Op::InsertAfter {
                        at: tagged(&rope, i),
                        text,
                    });
                }
                3 => {
                    shapes.push(Shape::Insert(
                        i - 1,
                        model::payload(&text, model::term_for(&original, i)),
                    ));
                    ops.push(Op::InsertBefore {
                        at: tagged(&rope, i),
                        text,
                    });
                }
                4 => {
                    shapes.push(Shape::Rewrite(i, i, Vec::new()));
                    ops.push(Op::Delete {
                        at: tagged(&rope, i),
                    });
                }
                _ => {
                    shapes.push(Shape::Rewrite(i, j, Vec::new()));
                    ops.push(Op::DeleteSpan { span });
                }
            }
        }
        let outcome = hashline::apply(&rope, &ops);
        if matches!(&outcome, Outcome::Rejected(r) if r.code == hashline::RejectionCode::EditOverlap)
        {
            skipped += 1;
            continue;
        }
        let mut out = Vec::new();
        let mut k = 0;
        while k <= n {
            for shape in &shapes {
                if let Shape::Insert(b, new) = shape
                    && *b == k
                {
                    out.extend(new.iter().cloned());
                }
            }
            if k == n {
                break;
            }
            if let Some(Shape::Rewrite(_, b, new)) = shapes
                .iter()
                .find(|s| matches!(s, Shape::Rewrite(a, _, _) if *a == k + 1))
            {
                out.extend(new.iter().cloned());
                k = *b;
            } else {
                out.push(lines[k].clone());
                k += 1;
            }
        }
        let want = model::finish(&original, out);
        let got = match outcome {
            Outcome::Applied(applied) => applied.rope.to_string(),
            other => panic!("buffer {buffer:?}, ops {ops:?}: {other:?}"),
        };
        assert_eq!(got, want, "buffer {buffer:?}, ops {ops:?}");
        compared += 1;
    }
    assert!(compared > 2000, "compared {compared}, skipped {skipped}");
}
