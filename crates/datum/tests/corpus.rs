// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>

//! The M0.0 in-repo equivalent, schema half: the vendored corpus is
//! internally consistent, every vector satisfies its family's schema, and
//! the schema set the PRD names as load-bearing is present at the tier the
//! PRD gives it. A PRD↔schema disagreement fails here, as PRD #1 §8 requires.

#![expect(
    clippy::expect_used,
    reason = "test helpers fail loudly; clippy's test carve-out covers only #[test] bodies"
)]

use std::collections::BTreeSet;
use std::fs;

use datum::{Corpus, FAMILY_SCHEMAS, SCHEMA_BASE};
use serde_json::Value;

/// Vector families the corpus ships without a vector schema; their shape is
/// pinned by the tests that replay them. A new family must be added either
/// here or to `FAMILY_SCHEMAS`, so none can arrive unchecked.
const SCHEMALESS_FAMILIES: &[&str] = &["anchor", "snapshot", "capability_projection"];

/// PRD #1 §8 M0.0: the Contract-Schemas §4 registry's load-bearing set and
/// the tier each one carries.
const LOAD_BEARING: &[(&str, &str)] = &[
    ("hashline.v1", "Frozen"),
    ("seraph.decision.v1", "Frozen"),
    ("seraph.anchor.v1", "Frozen"),
    ("data_plane.v1", "Frozen"),
    ("snapshot_id.v1", "Stable"),
    ("capability.v1", "Stable"),
    ("scene.command.v1", "Stable"),
    ("error_envelope.v1", "Stable"),
    ("adapter_command.v1", "Stable"),
];

fn corpus() -> Corpus {
    Corpus::vendored().expect("the vendored corpus reads")
}

/// The tier a schema declares in its `description` (`Stability: <tier>`).
fn declared_tier(schema: &Value) -> Option<&'static str> {
    let text = schema.get("description")?.as_str()?;
    let rest = &text[text.find("Stability:")? + "Stability:".len()..];
    let rest = rest.trim_start().trim_start_matches('*');
    ["Internal", "Experimental", "Stable", "Frozen"]
        .into_iter()
        .find(|tier| rest.starts_with(tier))
}

#[test]
fn every_schema_compiles_offline() {
    let corpus = corpus();
    let names: Vec<&str> = corpus.schema_names().collect();
    assert!(names.len() >= 30, "corpus looks truncated: {names:?}");
    for name in names {
        corpus
            .validator(name)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
    }
}

#[test]
fn every_schema_id_matches_its_file() {
    let corpus = corpus();
    for name in corpus.schema_names() {
        let schema = corpus.schema(name).expect("listed schema exists");
        let id = schema["$id"].as_str().unwrap_or_default();
        assert_eq!(id, format!("{SCHEMA_BASE}{name}.json"), "{name}");
        assert_eq!(
            schema["$schema"].as_str(),
            Some("https://json-schema.org/draft/2020-12/schema"),
            "{name} must be Draft 2020-12"
        );
    }
}

/// MJ-CON-0016: every published surface carries one of the four tiers.
#[test]
fn every_schema_declares_a_stability_tier() {
    let corpus = corpus();
    for name in corpus.schema_names() {
        let schema = corpus.schema(name).expect("listed schema exists");
        assert!(
            declared_tier(schema).is_some(),
            "{name} declares no Stability tier"
        );
    }
}

#[test]
fn the_load_bearing_set_is_present_at_its_tier() {
    let corpus = corpus();
    for (name, tier) in LOAD_BEARING {
        let schema = corpus
            .schema(name)
            .unwrap_or_else(|| panic!("load-bearing schema {name} is missing"));
        assert_eq!(declared_tier(schema), Some(*tier), "{name}");
    }
}

#[test]
fn every_vector_family_is_accounted_for() {
    let corpus = corpus();
    let on_disk: BTreeSet<String> = fs::read_dir(corpus.root().join("vectors"))
        .expect("vectors/ reads")
        .map(|e| {
            e.expect("entry reads")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    let known: BTreeSet<String> = FAMILY_SCHEMAS
        .iter()
        .map(|(family, _)| *family)
        .chain(SCHEMALESS_FAMILIES.iter().copied())
        .map(str::to_owned)
        .collect();
    assert_eq!(on_disk, known);
}

#[test]
fn every_vector_satisfies_its_family_schema() {
    let corpus = corpus();
    let mut checked = 0;
    for (family, schema) in FAMILY_SCHEMAS {
        let validator = corpus.validator(schema).expect("family schema compiles");
        let vectors = corpus.vectors(family).expect("family reads");
        assert!(!vectors.is_empty(), "{family} has no vectors");
        for vector in vectors {
            if let Err(violations) = validator.check(&vector.doc) {
                panic!("{}: {violations:#?}", vector.path.display());
            }
            checked += 1;
        }
    }
    assert!(checked >= 280, "only {checked} vectors checked");
}

#[test]
fn every_named_vector_is_named_after_its_file() {
    let corpus = corpus();
    let families = FAMILY_SCHEMAS
        .iter()
        .map(|(f, _)| *f)
        .chain(SCHEMALESS_FAMILIES.iter().copied());
    for family in families {
        for vector in corpus.vectors(family).expect("family reads") {
            if let Some(name) = vector.doc.get("name").and_then(Value::as_str) {
                assert_eq!(name, vector.name, "{}", vector.path.display());
            }
        }
    }
}

#[test]
fn the_capability_projection_table_satisfies_its_schema() {
    let corpus = corpus();
    let validator = corpus
        .validator("capability_projection.v1")
        .expect("schema compiles");
    let vectors = corpus.vectors("capability_projection").expect("reads");
    assert_eq!(vectors.len(), 1);
    let table = &vectors[0].doc["table"];
    if let Err(violations) = validator.check(table) {
        panic!("projection table: {violations:#?}");
    }
}

#[test]
fn snapshot_vectors_carry_valid_snapshot_ids() {
    let corpus = corpus();
    let validator = corpus.validator("snapshot_id.v1").expect("schema compiles");
    for vector in corpus.vectors("snapshot").expect("reads") {
        if let Err(violations) = validator.check(&vector.doc["initial"]) {
            panic!("{}: {violations:#?}", vector.path.display());
        }
    }
}

#[test]
fn a_ref_outside_the_corpus_is_refused() {
    let dir = std::env::temp_dir().join(format!("datum-offline-{}", std::process::id()));
    fs::create_dir_all(dir.join("schemas")).expect("temp dir");
    fs::write(
        dir.join("schemas/escape.v1.json"),
        r#"{"$schema":"https://json-schema.org/draft/2020-12/schema",
            "$ref":"https://example.com/elsewhere.json"}"#,
    )
    .expect("write");
    let corpus = Corpus::open(&dir).expect("opens");
    let result = corpus.validator("escape.v1");
    // Best-effort cleanup of the scratch directory; the assertion below is
    // the test.
    let _ = fs::remove_dir_all(&dir);
    assert!(result.is_err(), "a remote $ref must not resolve");
}
