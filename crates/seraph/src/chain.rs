// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! The per-session decision chain: genesis, append, and verification.
//!
//! Each record's `prev_hash` is the [`record_hash`] of the record before it;
//! the first record's is the session's [`genesis`] value, a BLAKE3 key
//! derivation over the session id, so a chain cannot be spliced onto
//! another session's. Verification walks the records and fails at the
//! first one that does not link.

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
}

/// Verifies a session's records in order, returning the chain head — the
/// hash the next record must cite.
///
/// # Errors
///
/// Returns the first record that belongs to another session, does not link
/// to its predecessor, or is timestamped before it.
pub fn verify(session_id: &str, records: &[DecisionRecord]) -> Result<String, ChainError> {
    let mut head = genesis(session_id);
    let mut last_ts: Option<&str> = None;
    for (index, record) in records.iter().enumerate() {
        if record.session_id != session_id {
            return Err(ChainError::WrongSession {
                index,
                expected: session_id.to_owned(),
                found: record.session_id.clone(),
            });
        }
        if record.prev_hash != head {
            return Err(ChainError::Broken { index });
        }
        if let Some(prev) = last_ts
            && !timestamp_not_before(&record.ts, prev)
        {
            return Err(ChainError::TimeTravel { index });
        }
        last_ts = Some(&record.ts);
        head = record_hash(record);
    }
    Ok(head)
}

/// True when `ts` is at or after `prev`. Both are the UTC `Z` form the
/// schema pins; a timestamp that does not parse is treated as out of order.
fn timestamp_not_before(ts: &str, prev: &str) -> bool {
    match (
        ts.parse::<jiff::Timestamp>(),
        prev.parse::<jiff::Timestamp>(),
    ) {
        (Ok(a), Ok(b)) => a >= b,
        _ => false,
    }
}

/// The running head of one session's chain.
#[derive(Debug, Clone)]
pub struct Chain {
    session_id: String,
    head: String,
    len: usize,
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
        let head = verify(&session_id, records)?;
        Ok(Self {
            session_id,
            head,
            len: records.len(),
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

    /// True before the first record.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Advances the head past `record`, which must cite the current head.
    /// Returns the record's hash.
    ///
    /// # Panics
    ///
    /// Panics if `record` does not cite the current head or names another
    /// session — records are minted by [`crate::gate::Gate`] from this
    /// chain, so a mismatch is a bug.
    pub fn advance(&mut self, record: &DecisionRecord) -> String {
        assert_eq!(
            record.prev_hash, self.head,
            "record does not cite the chain head"
        );
        assert_eq!(
            record.session_id, self.session_id,
            "record from another session"
        );
        let hash = record_hash(record);
        self.head.clone_from(&hash);
        self.len += 1;
        hash
    }
}
