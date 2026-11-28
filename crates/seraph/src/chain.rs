// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! The per-session decision chain: genesis, append, and verification.
//!
//! Each record's `prev_hash` is the [`record_hash`] of the record before it;
//! the first record's is the session's [`genesis`] value, a BLAKE3 key
//! derivation over the session id, so a chain cannot be spliced onto
//! another session's. Verification walks the records and fails at the
//! first one that does not link, is malformed, or is timestamped before its
//! predecessor.
//!
//! # What the chain does not yet prove
//!
//! The chain is unkeyed: it detects an edit, insertion, deletion or
//! reordering *inside* a trail, but a writer of the audit file can compute
//! the genesis and forge a whole self-consistent history, and truncating
//! the tail leaves a valid shorter chain. The contract's answer is the
//! signed `seraph.anchor.v1` checkpoint (Ed25519 now, ML-DSA-65 per §4)
//! that verification walks from (PRD #1 §6.3); it lands with the M3
//! enforcement pass. Until then, no security claim rests on [`verify`]
//! alone.

use crate::record::{DecisionRecord, record_hash};

/// The BLAKE3 key-derivation context for a chain's genesis value. Fixed
/// forever: changing it orphans every chain ever written.
const GENESIS_CONTEXT: &str = "Majestic Lodestar 2026-11-28 seraph.decision.v1 chain genesis";

/// The `prev_hash` of a session's first record.
#[must_use]
pub fn genesis(session_id: &str) -> String {
    let key = blake3::derive_key(GENESIS_CONTEXT, session_id.as_bytes());
    blake3::Hash::from_bytes(key).to_hex().to_string()
}

/// Where a chain stopped verifying.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChainError {
    /// A record names a different session from the chain's.
    #[error("record {index} belongs to session {found:?}, not {expected:?}")]
    WrongSession {
        /// The record's position.
        index: usize,
        /// The chain's session.
        expected: String,
        /// The record's session.
        found: String,
    },
    /// A record's `prev_hash` does not match its predecessor.
    #[error("record {index} does not link to its predecessor")]
    Broken {
        /// The record's position.
        index: usize,
    },
    /// A record is timestamped before its predecessor.
    #[error("record {index} is timestamped before its predecessor")]
    TimeTravel {
        /// The record's position.
        index: usize,
    },
    /// A record's timestamp or a digest field is not in the pinned form.
    #[error("record {index} is malformed: {what}")]
    Malformed {
        /// The record's position.
        index: usize,
        /// Which field.
        what: &'static str,
    },
}

/// Verifies a session's records in order, returning the chain head — the
/// hash the next record must cite.
///
/// # Errors
///
/// Returns the first record that belongs to another session, does not link
/// to its predecessor, or is timestamped before it.
pub fn verify(session_id: &str, records: &[DecisionRecord]) -> Result<String, ChainError> {
    walk(session_id, records).map(|(head, _)| head)
}

/// Verifies and returns the head and the last record's timestamp.
fn walk(
    session_id: &str,
    records: &[DecisionRecord],
) -> Result<(String, Option<jiff::Timestamp>), ChainError> {
    let mut head = genesis(session_id);
    let mut last_ts: Option<jiff::Timestamp> = None;
    for (index, record) in records.iter().enumerate() {
        if record.session_id != session_id {
            return Err(ChainError::WrongSession {
                index,
                expected: session_id.to_owned(),
                found: record.session_id.clone(),
            });
        }
        if !is_hex64(&record.prev_hash) || !is_hex64(&record.args_digest) {
            return Err(ChainError::Malformed {
                index,
                what: "prev_hash and args_digest are 64 lowercase hex characters",
            });
        }
        if record.prev_hash != head {
            return Err(ChainError::Broken { index });
        }
        let ts = parse_ts(&record.ts).ok_or(ChainError::Malformed {
            index,
            what: "ts is ISO 8601 UTC with a Z suffix",
        })?;
        if last_ts.is_some_and(|prev| ts < prev) {
            return Err(ChainError::TimeTravel { index });
        }
        last_ts = Some(ts);
        head = record_hash(record);
    }
    Ok((head, last_ts))
}

/// Parses the schema's `ts` form: ISO 8601, UTC, a literal `Z`.
fn parse_ts(ts: &str) -> Option<jiff::Timestamp> {
    if !ts.ends_with('Z') {
        return None;
    }
    ts.parse().ok()
}

fn is_hex64(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The running head of one session's chain.
#[derive(Debug, Clone)]
pub struct Chain {
    session_id: String,
    head: String,
    len: usize,
    last_ts: Option<jiff::Timestamp>,
}

impl Chain {
    /// A new, empty chain for `session_id`.
    #[must_use]
    pub fn new(session_id: impl Into<String>) -> Self {
        let session_id = session_id.into();
        let head = genesis(&session_id);
        Self {
            session_id,
            head,
            len: 0,
            last_ts: None,
        }
    }

    /// Resumes a chain from records already written, after verifying them.
    ///
    /// # Errors
    ///
    /// Fails exactly as [`verify`] does.
    pub fn resume(
        session_id: impl Into<String>,
        records: &[DecisionRecord],
    ) -> Result<Self, ChainError> {
        let session_id = session_id.into();
        let (head, last_ts) = walk(&session_id, records)?;
        Ok(Self {
            session_id,
            head,
            len: records.len(),
            last_ts,
        })
    }

    /// The session this chain belongs to.
    #[must_use]
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// The hash the next record must cite as `prev_hash`.
    #[must_use]
    pub fn head(&self) -> &str {
        &self.head
    }

    /// How many records the chain holds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.len
    }

    /// The last record's timestamp, which the next one may not precede.
    #[must_use]
    pub fn last_ts(&self) -> Option<jiff::Timestamp> {
        self.last_ts
    }

    /// True before the first record.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Advances the head past `record`, which must extend this chain.
    /// Returns the record's hash.
    ///
    /// # Errors
    ///
    /// The same checks [`verify`] applies to one more record; the chain is
    /// unchanged on error.
    pub fn advance(&mut self, record: &DecisionRecord) -> Result<String, ChainError> {
        let index = self.len;
        if record.session_id != self.session_id {
            return Err(ChainError::WrongSession {
                index,
                expected: self.session_id.clone(),
                found: record.session_id.clone(),
            });
        }
        if record.prev_hash != self.head {
            return Err(ChainError::Broken { index });
        }
        let ts = parse_ts(&record.ts).ok_or(ChainError::Malformed {
            index,
            what: "ts is ISO 8601 UTC with a Z suffix",
        })?;
        if self.last_ts.is_some_and(|prev| ts < prev) {
            return Err(ChainError::TimeTravel { index });
        }
        let hash = record_hash(record);
        self.head.clone_from(&hash);
        self.len += 1;
        self.last_ts = Some(ts);
        Ok(hash)
    }
}
