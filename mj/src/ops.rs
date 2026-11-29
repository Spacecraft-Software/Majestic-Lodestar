// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! `hashline.v1` ops on the wire, parsed into `stratum` ops. Anything that
//! does not parse is the structured rejection `hashline.ref.malformed`,
//! never a guess.

use serde_json::Value;
use stratum::hashline::{LineRef, Op, Span};

/// Parses one op object.
///
/// # Errors
///
/// A description of what is wrong with it.
pub fn parse_op(value: &Value) -> Result<Op, String> {
    let obj = value.as_object().ok_or("an op is a JSON object")?;
    // The members each op's branch of the Frozen schema allows
    // (additionalProperties: false per branch, not across them).
    let allowed: &[&str] = match obj.get("op").and_then(Value::as_str) {
        Some("replace") => &["op", "ref", "text", "col_range"],
        Some("insert_after" | "insert_before") => &["op", "ref", "text"],
        Some("replace_span") => &["op", "span", "text"],
        Some("delete") => &["op", "ref"],
        Some("delete_span") => &["op", "span"],
        Some(other) => return Err(format!("unknown op `{other}`")),
        None => return Err("missing `op`".to_owned()),
    };
    if let Some(key) = obj.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(format!("`{key}` is not a member of this op"));
    }
    let field = |name: &str| obj.get(name).and_then(Value::as_str);
    let text = || {
        field("text")
            .map(str::to_owned)
            .ok_or_else(|| "missing `text`".to_owned())
    };
    let at = || -> Result<LineRef, String> {
        field("ref")
            .ok_or("missing `ref`")?
            .parse()
            .map_err(|e: stratum::hashline::ParseError| e.to_string())
    };
    let span = || -> Result<Span, String> {
        field("span")
            .ok_or("missing `span`")?
            .parse()
            .map_err(|e: stratum::hashline::ParseError| e.to_string())
    };
    Ok(match field("op").ok_or("missing `op`")? {
        "replace" => Op::Replace {
            at: at()?,
            text: text()?,
            col_range: match obj.get("col_range") {
                None => None,
                Some(range) => {
                    let pair = range
                        .as_array()
                        .filter(|a| a.len() == 2)
                        .ok_or("`col_range` is [start, end]")?;
                    let n = |v: &Value| {
                        v.as_u64()
                            .and_then(|n| usize::try_from(n).ok())
                            .ok_or("`col_range` holds two non-negative integers")
                    };
                    Some((n(&pair[0])?, n(&pair[1])?))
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
        other => return Err(format!("unknown op `{other}`")),
    })
}

/// Parses an edit set: an array of op objects.
///
/// # Errors
///
/// The first op that does not parse, with its index.
pub fn parse_ops(value: &Value) -> Result<Vec<Op>, String> {
    value
        .as_array()
        .ok_or_else(|| "`ops` is an array of hashline.v1 ops".to_owned())?
        .iter()
        .enumerate()
        .map(|(i, v)| parse_op(v).map_err(|e| format!("op {i}: {e}")))
        .collect()
}
