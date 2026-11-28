// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>

//! Property tests: the rope and the line model against naive models, over
//! seeded random edit sequences. A failure prints its seed; re-running with
//! that seed reproduces it exactly (PRD #1 §6.4: failing seeds are
//! reproducible).

#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly; clippy's test carve-out covers only #[test] bodies"
)]

use stratum::Rope;
use stratum::lines::{self, Ending};

/// `SplitMix64`: tiny, seedable, and good enough to drive edit sequences.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        usize::try_from(self.next() % (n as u64)).expect("fits usize")
    }
}

/// Text drawn from an alphabet that stresses every metric: ASCII, LF,
/// CRLF halves, two-, three- and four-byte scalars.
fn random_text(rng: &mut Rng, max: usize) -> String {
    const PIECES: &[&str] = &["a", "b", " ", "\n", "\r", "\r\n", "é", "€", "𝄞", "xyz"];
    let len = rng.below(max + 1);
    (0..len).map(|_| PIECES[rng.below(PIECES.len())]).collect()
}

fn boundary(text: &str, rng: &mut Rng) -> usize {
    let mut at = rng.below(text.len() + 1);
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// The line rule, written the obvious way: split after every LF; a final
/// LF adds no empty line; a CR immediately before an LF is part of it.
fn naive_lines(text: &str) -> Vec<(String, Ending)> {
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(i) = rest.find('\n') {
            let line = &rest[..i];
            match line.strip_suffix('\r') {
                Some(content) => out.push((content.to_owned(), Ending::CrLf)),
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

fn check_against_model(rope: &Rope, model: &str, seed: u64, step: usize) {
    let ctx = || format!("seed {seed}, step {step}");
    rope.check_invariants()
        .unwrap_or_else(|e| panic!("{}: {e}", ctx()));
    assert_eq!(rope.len(), model.len(), "{}", ctx());
    assert_eq!(rope.to_string(), model, "{}", ctx());
    assert_eq!(rope.newlines(), model.matches('\n').count(), "{}", ctx());
    assert_eq!(rope.summary().chars, model.chars().count(), "{}", ctx());
    assert_eq!(
        rope.summary().utf16,
        model.encode_utf16().count(),
        "{}",
        ctx()
    );

    let got: Vec<(String, Ending)> = lines::iter(rope)
        .map(|l| (rope.slice(l.content()), l.ending))
        .collect();
    assert_eq!(got, naive_lines(model), "{}: line model", ctx());
    assert_eq!(lines::count(rope), got.len(), "{}", ctx());
}

#[test]
fn random_edits_match_a_string_model() {
    for seed in 0..24_u64 {
        let mut rng = Rng(seed);
        let mut model = random_text(&mut rng, 6000);
        let mut rope = Rope::from(model.as_str());
        check_against_model(&rope, &model, seed, 0);
        for step in 1..=120 {
            let start = boundary(&model, &mut rng);
            let mut end = start + rng.below(model.len() - start + 1).min(64);
            while !model.is_char_boundary(end) {
                end += 1;
            }
            // Mostly small edits (the typing path), sometimes large ones
            // that force splits across many leaves.
            let max = if rng.below(12) == 0 { 4000 } else { 8 };
            let text = random_text(&mut rng, max);
            let before = rope.clone();
            let before_text = model.clone();
            rope = rope.replace(start..end, &text);
            model.replace_range(start..end, &text);
            // The full model comparison is O(n); every few steps keeps the
            // suite fast in debug builds while every edit path still runs.
            assert_eq!(rope.len(), model.len(), "seed {seed}, step {step}");
            if step % 6 == 0 || step == 120 {
                check_against_model(&rope, &model, seed, step);
            }
            // The snapshot taken before the edit is untouched by it.
            assert_eq!(
                before.to_string(),
                before_text,
                "seed {seed}: snapshot moved"
            );
        }
    }
}

#[test]
fn coordinate_conversions_match_the_model() {
    for seed in 100..116_u64 {
        let mut rng = Rng(seed);
        let model = random_text(&mut rng, 20_000);
        let rope = Rope::from(model.as_str());
        for _ in 0..200 {
            let at = boundary(&model, &mut rng);
            let prefix = &model[..at];
            assert_eq!(
                rope.newlines_before(at),
                prefix.matches('\n').count(),
                "seed {seed}"
            );
            assert_eq!(rope.byte_to_char(at), prefix.chars().count(), "seed {seed}");
            assert_eq!(
                rope.byte_to_utf16(at),
                prefix.encode_utf16().count(),
                "seed {seed}"
            );
            assert_eq!(rope.char_to_byte(prefix.chars().count()), at, "seed {seed}");
            assert_eq!(
                rope.utf16_to_byte(prefix.encode_utf16().count()),
                at,
                "seed {seed}"
            );
            assert!(rope.is_char_boundary(at));
        }
        let newline_offsets: Vec<usize> = model.match_indices('\n').map(|(i, _)| i).collect();
        for (index, offset) in newline_offsets.iter().enumerate() {
            assert_eq!(rope.newline_offset(index), Some(*offset), "seed {seed}");
        }
        assert_eq!(rope.newline_offset(newline_offsets.len()), None);
    }
}

#[test]
fn chunks_in_yields_exactly_the_range() {
    let mut rng = Rng(7);
    let model = random_text(&mut rng, 30_000);
    let rope = Rope::from(model.as_str());
    for _ in 0..300 {
        let a = boundary(&model, &mut rng);
        let b = boundary(&model, &mut rng);
        let (start, end) = (a.min(b), a.max(b));
        assert_eq!(rope.slice(start..end), &model[start..end]);
    }
}

#[test]
fn height_stays_logarithmic_under_typing() {
    // One character at a time, always in the middle: the worst case for
    // fragmentation if seams were never merged.
    let mut rope = Rope::from("x".repeat(64 * 1024).as_str());
    for i in 0..5_000 {
        let at = rope.len() / 2;
        rope = rope.replace(at..at, if i % 7 == 0 { "\n" } else { "y" });
    }
    rope.check_invariants().expect("invariants hold");
    // ~69 KiB in 2 KiB leaves is ~35 leaves: two levels of 16-way nodes.
    assert!(rope.height() <= 3, "height {}", rope.height());
}

#[test]
fn a_snapshot_is_a_cheap_independent_clone() {
    fn assert_send_sync<T: Send + Sync>(_: &T) {}
    let rope = Rope::from("one\ntwo\n");
    let snapshot = rope.clone();
    let edited = rope.replace(0..3, "ONE");
    assert_eq!(snapshot.to_string(), "one\ntwo\n");
    assert_eq!(edited.to_string(), "ONE\ntwo\n");
    assert_send_sync(&snapshot);
}
