// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! `seraph.decision.v1` — one record per gate decision (Frozen; PRD #1 §9,
//! Contract-Schemas §5.3) — and the canonical bytes its hash is taken over.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The three-valued policy outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyResult {
    /// The effect may fire.
    Allow,
    /// The effect is refused.
    Deny,
    /// A human decides (the diff-approval third state).
    RequireApproval,
}

/// A human's choice at an approval gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserDecision {
    /// Approved as proposed.
    Approved,
    /// Rejected.
    Rejected,
    /// Approved after the human edited it.
    Edited,
}

/// One `seraph.decision.v1` record, field for field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionRecord {
    /// ISO 8601 UTC timestamp with a `Z` suffix.
    pub ts: String,
    /// [`record_hash`] of the previous record, or the session's genesis
    /// value for the first ([`crate::chain::genesis`]).
    pub prev_hash: String,
    /// The session whose chain this record extends.
    pub session_id: String,
    /// The acting principal (an agent, tool, or extension id).
    pub actor: String,
    /// The request being decided.
    pub request_id: String,
    /// The requested capability, as its `cap:*` identifier.
    pub capability: String,
    /// BLAKE3 content address of the requested args ([`args_digest`]).
    pub args_digest: String,
    /// The outcome.
    pub policy_result: PolicyResult,
    /// The compiled-policy artifact the decision was made under.
    pub policy_version: String,
    /// The path, URL or target the capability acts on, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource: Option<String>,
    /// Present when a human approval gated the decision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_hash: Option<String>,
    /// The human's choice, when one was made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_decision: Option<UserDecision>,
    /// The effect's outcome once it fired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect_result: Option<String>,
    /// The deny or approval rationale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl DecisionRecord {
    /// The record as canonical JSON bytes ([`canonical_json`]).
    #[must_use]
    pub fn canonical_bytes(&self) -> Vec<u8> {
        // A struct of strings and string enums always serializes.
        let value = serde_json::to_value(self).unwrap_or(Value::Null);
        canonical_json(&value).into_bytes()
    }
}

/// The hash that chains a record to the next one: lowercase hex BLAKE3 of
/// its canonical JSON.
///
/// The contract fixes that the chain is BLAKE3 and strictly linked, but not
/// which bytes are hashed; this build hashes the canonical form below so
/// the value is independent of field order and whitespace.
#[must_use]
pub fn record_hash(record: &DecisionRecord) -> String {
    blake3::hash(&record.canonical_bytes()).to_hex().to_string()
}

/// The BLAKE3 content address of a request's args, over their canonical
/// JSON, as lowercase hex.
#[must_use]
pub fn args_digest(args: &Value) -> String {
    blake3::hash(canonical_json(args).as_bytes())
        .to_hex()
        .to_string()
}

/// Canonical JSON: object keys sorted by their UTF-8 bytes at every depth,
/// no insignificant whitespace, strings escaped as `serde_json` escapes
/// them, integers in decimal, other numbers in Rust's shortest round-trip
/// form.
///
/// Key order and number form are both decided here rather than inherited
/// from `serde_json`, whose map order and number printing depend on cargo
/// features (`preserve_order`, `arbitrary_precision`) another crate in the
/// build can switch on; a digest must not change with the dependency
/// graph.
#[must_use]
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&canonical_number(n)),
        Value::String(s) => out.push_str(&quote(s)),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
            out.push('{');
            for (i, (key, item)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&quote(key));
                out.push(':');
                write_canonical(item, out);
            }
            out.push('}');
        }
    }
}

fn canonical_number(n: &serde_json::Number) -> String {
    if let Some(u) = n.as_u64() {
        u.to_string()
    } else if let Some(i) = n.as_i64() {
        i.to_string()
    } else if let Some(f) = n.as_f64() {
        format!("{f:?}")
    } else {
        n.to_string()
    }
}

fn quote(s: &str) -> String {
    // Serializing a &str cannot fail.
    serde_json::to_string(s).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::canonical_json;
    use serde_json::json;

    #[test]
    fn canonical_json_sorts_keys_at_every_depth() {
        let a = json!({"b": 1, "a": {"y": [2, {"d": 0, "c": 1}], "x": "é\n"}});
        assert_eq!(
            canonical_json(&a),
            r#"{"a":{"x":"é\n","y":[2,{"c":1,"d":0}]},"b":1}"#
        );
    }
}
