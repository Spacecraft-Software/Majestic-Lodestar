// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! The executable contract — M0.0 *Datum* (PRD #1 §8).
//!
//! The Majestic specification workspace publishes the machine-readable half
//! of the Product Contract as JSON Schemas (`schemas/`) and golden vectors
//! (`vectors/`). This build vendors both, byte-identical, under the
//! repository's `contract/` directory; this crate is how every test in the
//! workspace reads them.
//!
//! Until the shared Touchstone rig exists as runnable code, PRD #1 §8 lets a
//! concept meet the M0.0 criterion with an **in-repo equivalent**: a suite in
//! its own tree that exercises the same frozen schemas and golden vectors as
//! fixtures. This crate is the fixture half of that suite. It never ships in
//! `mj`; it is a dev-dependency only.
//!
//! Every `$ref` in the corpus resolves against the vendored copy. A
//! reference that names anything outside the corpus fails rather than
//! reaching the network.
//!
//! # Examples
//!
//! ```
//! let corpus = datum::Corpus::vendored()?;
//! let validator = corpus.validator("snapshot_id.v1")?;
//! let snapshot = serde_json::json!({
//!     "buffer_id": "b1",
//!     "generation": 0,
//!     "ts": "2026-11-28T00:00:00Z",
//! });
//! assert!(validator.check(&snapshot).is_ok());
//! # Ok::<(), datum::DatumError>(())
//! ```

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// The `$id` prefix every contract schema is published under.
///
/// The corpus's schemas name each other by relative `$ref`s, which resolve
/// against this base. Only URIs under it are served, from the vendored copy.
pub const SCHEMA_BASE: &str = "https://Majestic.SpacecraftSoftware.org/schemas/";

/// The vector families and the schema each vector in them must satisfy.
///
/// `anchor/` and `snapshot/` carry no vector schema in the corpus; their
/// shape is pinned by the tests that replay them.
pub const FAMILY_SCHEMAS: &[(&str, &str)] = &[
    ("hashline", "hashline_vector.v1"),
    ("reticle", "reticle_vector.v1"),
    ("operator-profile", "operator_profile_vector.v1"),
    ("operator-proto", "operator_proto_vector.v1"),
    ("beehive", "beehive_vector.v1"),
];

/// Errors raised while reading the corpus or building a validator.
#[derive(Debug, thiserror::Error)]
pub enum DatumError {
    /// A corpus file could not be read.
    #[error("cannot read {path}: {source}")]
    Read {
        /// The file that failed.
        path: PathBuf,
        /// The underlying I/O error.
        source: std::io::Error,
    },
    /// A corpus file is not valid JSON.
    #[error("{path} is not valid JSON: {source}")]
    Parse {
        /// The file that failed.
        path: PathBuf,
        /// The underlying parse error.
        source: serde_json::Error,
    },
    /// No schema of that name exists in the corpus.
    #[error("no schema named {0:?} in the contract corpus")]
    UnknownSchema(String),
    /// A schema failed to compile (an invalid schema or an unresolvable `$ref`).
    #[error("schema {name} does not compile: {message}")]
    Compile {
        /// The schema's name (its file stem).
        name: String,
        /// The compiler's diagnostic.
        message: String,
    },
}

/// The vendored contract corpus: its schemas, read once, and its vectors,
/// read on demand.
#[derive(Debug, Clone)]
pub struct Corpus {
    root: PathBuf,
    schemas: BTreeMap<String, Value>,
}

impl Corpus {
    /// Opens the corpus vendored in this repository's `contract/` directory.
    ///
    /// # Errors
    ///
    /// Fails if a schema file cannot be read or is not valid JSON.
    pub fn vendored() -> Result<Self, DatumError> {
        Self::open(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contract"))
    }

    /// Opens a corpus rooted at `root` (a directory holding `schemas/` and
    /// `vectors/`).
    ///
    /// # Errors
    ///
    /// Fails if a schema file cannot be read or is not valid JSON.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, DatumError> {
        let root = root.into();
        let mut schemas = BTreeMap::new();
        for path in json_files(&root.join("schemas"))? {
            let name = stem(&path);
            schemas.insert(name, read_json(&path)?);
        }
        Ok(Self { root, schemas })
    }

    /// The corpus root directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The name (file stem, e.g. `hashline.v1`) of every schema in the corpus.
    pub fn schema_names(&self) -> impl Iterator<Item = &str> {
        self.schemas.keys().map(String::as_str)
    }

    /// The raw JSON of the named schema.
    #[must_use]
    pub fn schema(&self, name: &str) -> Option<&Value> {
        self.schemas.get(name)
    }

    /// Compiles the named schema, with format assertions on (`date-time`
    /// and the rest are checked, not merely annotated).
    ///
    /// # Errors
    ///
    /// Fails if no schema has that name, or it does not compile.
    pub fn validator(&self, name: &str) -> Result<Validator, DatumError> {
        let schema = self
            .schemas
            .get(name)
            .ok_or_else(|| DatumError::UnknownSchema(name.to_owned()))?;
        let retriever = CorpusRetriever {
            schemas: self.schemas.clone(),
        };
        let inner = jsonschema::options()
            .should_validate_formats(true)
            .with_retriever(retriever)
            .build(schema)
            .map_err(|e| DatumError::Compile {
                name: name.to_owned(),
                message: e.to_string(),
            })?;
        Ok(Validator {
            name: name.to_owned(),
            inner,
        })
    }

    /// Compiles a validator for a reference into the corpus, such as
    /// `adapter_command.v1.json#/$defs/response`.
    ///
    /// # Errors
    ///
    /// Fails if the reference does not resolve or does not compile.
    pub fn validator_for(&self, reference: &str) -> Result<Validator, DatumError> {
        let schema = serde_json::json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "$ref": format!("{SCHEMA_BASE}{reference}"),
        });
        let retriever = CorpusRetriever {
            schemas: self.schemas.clone(),
        };
        let inner = jsonschema::options()
            .should_validate_formats(true)
            .with_retriever(retriever)
            .build(&schema)
            .map_err(|e| DatumError::Compile {
                name: reference.to_owned(),
                message: e.to_string(),
            })?;
        Ok(Validator {
            name: reference.to_owned(),
            inner,
        })
    }

    /// Every vector in a family directory (`vectors/<family>/*.json`), in
    /// file-name order.
    ///
    /// # Errors
    ///
    /// Fails if the directory or a vector cannot be read, or a vector is not
    /// valid JSON.
    pub fn vectors(&self, family: &str) -> Result<Vec<Vector>, DatumError> {
        json_files(&self.root.join("vectors").join(family))?
            .into_iter()
            .map(|path| {
                let doc = read_json(&path)?;
                Ok(Vector {
                    name: stem(&path),
                    path,
                    doc,
                })
            })
            .collect()
    }
}

/// One golden vector: its file and its parsed JSON.
#[derive(Debug, Clone)]
pub struct Vector {
    /// The file stem, which the corpus also records as the vector's `name`.
    pub name: String,
    /// The vector file.
    pub path: PathBuf,
    /// The parsed document.
    pub doc: Value,
}

/// A compiled contract schema.
pub struct Validator {
    name: String,
    inner: jsonschema::Validator,
}

impl fmt::Debug for Validator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Validator")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl Validator {
    /// The schema this validator enforces.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Checks a document, returning every violation rather than the first.
    ///
    /// # Errors
    ///
    /// Returns the list of violations, each as `instance-path: message`.
    pub fn check(&self, doc: &Value) -> Result<(), Vec<String>> {
        let violations: Vec<String> = self
            .inner
            .iter_errors(doc)
            .map(|e| format!("{}: {e}", e.instance_path()))
            .collect();
        if violations.is_empty() {
            Ok(())
        } else {
            Err(violations)
        }
    }
}

/// Serves `$ref`s under [`SCHEMA_BASE`] from the vendored corpus, and
/// nothing else.
struct CorpusRetriever {
    schemas: BTreeMap<String, Value>,
}

impl jsonschema::Retrieve for CorpusRetriever {
    fn retrieve(
        &self,
        uri: &jsonschema::Uri<String>,
    ) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        let uri = uri.as_str();
        // The URI parser lowercases the host (hosts are case-insensitive,
        // RFC 3986 §3.2.2), so the scheme-and-host prefix is compared
        // without case; the path after it must match exactly.
        let file = uri
            .get(..SCHEMA_BASE.len())
            .filter(|prefix| prefix.eq_ignore_ascii_case(SCHEMA_BASE))
            .and_then(|_| uri.get(SCHEMA_BASE.len()..))
            .ok_or_else(|| format!("{uri} is outside the contract corpus"))?;
        let name = file.strip_suffix(".json").unwrap_or(file);
        self.schemas
            .get(name)
            .cloned()
            .ok_or_else(|| format!("{uri} names no schema in the contract corpus").into())
    }
}

fn json_files(dir: &Path) -> Result<Vec<PathBuf>, DatumError> {
    let entries = fs::read_dir(dir).map_err(|source| DatumError::Read {
        path: dir.to_owned(),
        source,
    })?;
    let mut files = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|source| DatumError::Read {
                path: dir.to_owned(),
                source,
            })?
            .path();
        if path.extension().is_some_and(|e| e == "json") {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn read_json(path: &Path) -> Result<Value, DatumError> {
    let text = fs::read_to_string(path).map_err(|source| DatumError::Read {
        path: path.to_owned(),
        source,
    })?;
    serde_json::from_str(&text).map_err(|source| DatumError::Parse {
        path: path.to_owned(),
        source,
    })
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}
