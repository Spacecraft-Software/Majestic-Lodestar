// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! The gate: one decision, one chained record, and for an allow a
//! [`Permit`] that cannot exist without that record.
//!
//! This is the M0.0 host-side floor — the record format, the chain and the
//! policy-version pin. The verified decision brain (Seraph.Kernel, SPARK)
//! replaces [`Policy::decide`] at M3 behind the same gate; the record and
//! the chain do not change when it does.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

use serde_json::Value;

use crate::capability::Capability;
use crate::chain::Chain;
use crate::record::{DecisionRecord, PolicyResult, args_digest, canonical_json};

/// A compiled policy: a result per capability, deny for the rest, and the
/// version that pins it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    rules: BTreeMap<Capability, PolicyResult>,
    version: String,
}

impl Policy {
    /// Compiles a policy from explicit rules; every capability without a
    /// rule is denied.
    ///
    /// The version is the BLAKE3 of the policy's canonical form, so two
    /// policies share a version exactly when they decide alike, and an
    /// audit can always name the artifact a decision was made under.
    ///
    /// # Errors
    ///
    /// [`DuplicateRule`] when one capability is given two rules: a silent
    /// last-wins would hide an override.
    pub fn new(
        rules: impl IntoIterator<Item = (Capability, PolicyResult)>,
    ) -> Result<Self, DuplicateRule> {
        let mut table = BTreeMap::new();
        for (cap, result) in rules {
            if table.insert(cap, result).is_some() {
                return Err(DuplicateRule(cap));
            }
        }
        Ok(Self::compile(table))
    }

    fn compile(rules: BTreeMap<Capability, PolicyResult>) -> Self {
        let table: serde_json::Map<String, Value> = rules
            .iter()
            .map(|(cap, result)| {
                (
                    cap.as_str().to_owned(),
                    serde_json::to_value(result).unwrap_or(Value::Null),
                )
            })
            .collect();
        let canonical = canonical_json(&serde_json::json!({
            "default": "deny",
            "rules": table,
        }));
        let version = format!("blake3:{}", blake3::hash(canonical.as_bytes()).to_hex());
        Self { rules, version }
    }

    /// A policy that denies everything — the fail-closed floor.
    #[must_use]
    pub fn deny_all() -> Self {
        Self::compile(BTreeMap::new())
    }

    /// The version every record made under this policy pins.
    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    /// The decision for a capability.
    #[must_use]
    pub fn decide(&self, capability: Capability) -> PolicyResult {
        self.rules
            .get(&capability)
            .copied()
            .unwrap_or(PolicyResult::Deny)
    }
}

/// A capability given two rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{0} has more than one rule")]
pub struct DuplicateRule(pub Capability);

/// A request for a gated effect. Its `Debug` prints the args' digest, never
/// the args, which may carry prompt text or secrets.
#[derive(PartialEq)]
pub struct Request {
    /// The acting principal.
    pub actor: String,
    /// The request's identifier.
    pub request_id: String,
    /// The capability it needs.
    pub capability: Capability,
    /// What it acts on, when anything.
    pub resource: Option<String>,
    /// Its arguments; the record carries their digest, never the args.
    pub args: Value,
}

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Request")
            .field("actor", &self.actor)
            .field("request_id", &self.request_id)
            .field("capability", &self.capability)
            .field("resource", &self.resource)
            .field("args_digest", &args_digest(&self.args))
            .finish()
    }
}

/// Where records go before a decision takes effect.
pub trait RecordSink {
    /// Makes one record durable. A decision is released only after this
    /// returns `Ok`.
    ///
    /// # Errors
    ///
    /// Any failure to persist; the gate then fails closed.
    fn persist(&mut self, record: &DecisionRecord) -> io::Result<()>;
}

/// An in-memory sink for tests. It is **not durable**, so it exists only
/// with the `test-util` feature: a production gate cannot be built over it.
#[cfg(any(test, feature = "test-util"))]
impl RecordSink for Vec<DecisionRecord> {
    fn persist(&mut self, record: &DecisionRecord) -> io::Result<()> {
        self.push(record.clone());
        Ok(())
    }
}

/// Appends records to a JSON-lines file, syncing each one to disk before it
/// returns: audit durability precedes effect visibility (PRD #1 §5.9).
///
/// The sink opens the file itself, in append mode, so no caller can hand it
/// a handle that writes over the start of the trail; when it creates the
/// file it also syncs the directory, so the file cannot vanish whole in a
/// crash. A record whose write or sync fails is cut back off the file
/// before the error is returned, so a failed decision leaves no record
/// behind to fork the chain.
#[derive(Debug)]
pub struct JsonLinesSink {
    file: File,
}

impl JsonLinesSink {
    /// Opens (creating if absent) the audit file at `path` for appending.
    ///
    /// # Errors
    ///
    /// Any failure to open or create the file, or to sync its directory.
    pub fn open(path: &Path) -> io::Result<Self> {
        let existed = path.exists();
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        if !existed {
            file.sync_all()?;
            if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
                File::open(dir)?.sync_all()?;
            }
        }
        Ok(Self { file })
    }
}

impl RecordSink for JsonLinesSink {
    fn persist(&mut self, record: &DecisionRecord) -> io::Result<()> {
        let mut line = record.canonical_bytes();
        line.push(b'\n');
        let before = self.file.metadata()?.len();
        let written = self
            .file
            .write_all(&line)
            .and_then(|()| self.file.sync_data());
        if let Err(error) = written {
            // Best effort: take back whatever part of the record reached
            // the file. If even that fails, the gate is already failed and
            // refuses all further decisions, and resume will reject the
            // trail rather than extend it.
            let _ = self
                .file
                .set_len(before)
                .and_then(|()| self.file.sync_data());
            return Err(error);
        }
        Ok(())
    }
}

/// The source of decision timestamps.
pub trait Clock {
    /// The current instant.
    fn now(&self) -> jiff::Timestamp;
}

/// The system clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> jiff::Timestamp {
        jiff::Timestamp::now()
    }
}

/// Proof that an allow was decided and its record made durable. It cannot
/// be built, cloned or forged outside this crate, so every effect that
/// demands one has exactly one chained record behind it (MJ-SER-0012).
#[derive(Debug, PartialEq, Eq)]
#[must_use = "a permit is the only license to perform the effect"]
pub struct Permit {
    request_id: String,
    record_hash: String,
}

impl Permit {
    /// The request this permit allows.
    #[must_use]
    pub fn request_id(&self) -> &str {
        &self.request_id
    }

    /// The hash of the record that allowed it.
    #[must_use]
    pub fn record_hash(&self) -> &str {
        &self.record_hash
    }
}

/// What the gate decided.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Allowed; the permit licenses the effect.
    Allow(Permit),
    /// Denied; the record explains why.
    Deny(DecisionRecord),
    /// A human must decide; the record is chained, no effect may fire yet.
    RequireApproval(DecisionRecord),
}

/// The gate could not decide.
#[derive(Debug, thiserror::Error)]
pub enum GateError {
    /// The record could not be made durable, so nothing was allowed — the
    /// F6 fail-closed rule (PRD #1 §5.9).
    #[error("the audit record could not be persisted; failing closed: {0}")]
    AuditUnavailable(#[source] io::Error),
    /// An earlier record could not be persisted. The gate stays failed and
    /// refuses all new decisions until it is rebuilt from a re-verified
    /// trail: F6 is a state, not a retry.
    #[error("the audit trail failed earlier; the gate refuses new decisions until it is rebuilt")]
    Failed,
}

/// One session's gate.
#[derive(Debug)]
pub struct Gate<S, C = SystemClock> {
    policy: Policy,
    chain: Chain,
    sink: S,
    clock: C,
    last_ts: Option<jiff::Timestamp>,
    failed: bool,
}

impl<S: RecordSink> Gate<S> {
    /// A gate for `session_id` under `policy`, on the system clock.
    pub fn new(session_id: impl Into<String>, policy: Policy, sink: S) -> Self {
        Self::with_clock(Chain::new(session_id), policy, sink, SystemClock)
    }
}

impl<S: RecordSink, C: Clock> Gate<S, C> {
    /// A gate continuing `chain`, with an explicit clock.
    ///
    /// Timestamps continue from the chain's last record, so a clock that
    /// stepped back across a restart never yields a record the chain's own
    /// verifier would reject.
    pub fn with_clock(chain: Chain, policy: Policy, sink: S, clock: C) -> Self {
        let last_ts = chain.last_ts();
        Self {
            policy,
            chain,
            sink,
            clock,
            last_ts,
            failed: false,
        }
    }

    /// The policy in force.
    #[must_use]
    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    /// The chain so far.
    #[must_use]
    pub fn chain(&self) -> &Chain {
        &self.chain
    }

    /// The sink, for inspection.
    #[must_use]
    pub fn sink(&self) -> &S {
        &self.sink
    }

    /// Decides one request, emitting exactly one chained record for it.
    ///
    /// # Errors
    ///
    /// [`GateError::AuditUnavailable`] when the record cannot be persisted;
    /// the chain does not advance, nothing is allowed, and the gate stays
    /// failed. [`GateError::Failed`] for every decision after that.
    pub fn decide(&mut self, request: &Request) -> Result<Verdict, GateError> {
        if self.failed {
            return Err(GateError::Failed);
        }
        let result = self.policy.decide(request.capability);
        // Timestamps never run backwards along a chain, even if the clock
        // does.
        let now = self.clock.now();
        let ts = match self.last_ts {
            Some(last) if now < last => last,
            _ => now,
        };
        let record = DecisionRecord {
            ts: ts.to_string(),
            prev_hash: self.chain.head().to_owned(),
            session_id: self.chain.session_id().to_owned(),
            actor: request.actor.clone(),
            request_id: request.request_id.clone(),
            capability: request.capability.as_str().to_owned(),
            args_digest: args_digest(&request.args),
            policy_result: result,
            policy_version: self.policy.version().to_owned(),
            resource: request.resource.clone(),
            approval_hash: None,
            user_decision: None,
            effect_result: None,
            reason: (result == PolicyResult::Deny).then(|| {
                format!(
                    "policy {} denies {}",
                    self.policy.version(),
                    request.capability
                )
            }),
        };
        if let Err(error) = self.sink.persist(&record) {
            self.failed = true;
            return Err(GateError::AuditUnavailable(error));
        }
        // The record was built from this chain's head, so advance cannot
        // refuse it; if it ever did, fail closed rather than release.
        let Ok(hash) = self.chain.advance(&record) else {
            self.failed = true;
            return Err(GateError::Failed);
        };
        self.last_ts = Some(ts);
        Ok(match result {
            PolicyResult::Allow => Verdict::Allow(Permit {
                request_id: request.request_id.clone(),
                record_hash: hash,
            }),
            PolicyResult::Deny => Verdict::Deny(record),
            PolicyResult::RequireApproval => Verdict::RequireApproval(record),
        })
    }
}
