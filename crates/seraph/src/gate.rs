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
use std::fs::File;
use std::io::{self, Write};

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
    #[must_use]
    pub fn new(rules: impl IntoIterator<Item = (Capability, PolicyResult)>) -> Self {
        let rules: BTreeMap<Capability, PolicyResult> = rules.into_iter().collect();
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
        Self::new([])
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

/// A request for a gated effect.
#[derive(Debug, Clone, PartialEq)]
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

impl RecordSink for Vec<DecisionRecord> {
    fn persist(&mut self, record: &DecisionRecord) -> io::Result<()> {
        self.push(record.clone());
        Ok(())
    }
}

/// Appends records to a JSON-lines file, syncing each one to disk before it
/// returns: audit durability precedes effect visibility (PRD #1 §5.9).
#[derive(Debug)]
pub struct JsonLinesSink {
    file: File,
}

impl JsonLinesSink {
    /// Appends to an already-open file.
    #[must_use]
    pub fn new(file: File) -> Self {
        Self { file }
    }
}

impl RecordSink for JsonLinesSink {
    fn persist(&mut self, record: &DecisionRecord) -> io::Result<()> {
        let mut line = record.canonical_bytes();
        line.push(b'\n');
        self.file.write_all(&line)?;
        self.file.sync_data()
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
}

/// One session's gate.
#[derive(Debug)]
pub struct Gate<S, C = SystemClock> {
    policy: Policy,
    chain: Chain,
    sink: S,
    clock: C,
    last_ts: Option<jiff::Timestamp>,
}

impl<S: RecordSink> Gate<S> {
    /// A gate for `session_id` under `policy`, on the system clock.
    pub fn new(session_id: impl Into<String>, policy: Policy, sink: S) -> Self {
        Self::with_clock(Chain::new(session_id), policy, sink, SystemClock)
    }
}

impl<S: RecordSink, C: Clock> Gate<S, C> {
    /// A gate continuing `chain`, with an explicit clock.
    pub fn with_clock(chain: Chain, policy: Policy, sink: S, clock: C) -> Self {
        Self {
            policy,
            chain,
            sink,
            clock,
            last_ts: None,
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
    /// the chain does not advance and nothing is allowed.
    pub fn decide(&mut self, request: &Request) -> Result<Verdict, GateError> {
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
        self.sink
            .persist(&record)
            .map_err(GateError::AuditUnavailable)?;
        let hash = self.chain.advance(&record);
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
