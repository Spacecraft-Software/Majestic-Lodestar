// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! The machine-mode envelopes (CLI Standard §6; PRD #1 §6.10): the success
//! `{metadata, data}` document, and the failure `{"error": {…}}` object —
//! `error_envelope.v1` field for field (`class`, `code`, `message`,
//! `recoverable`, and the optional `capability`, `resource`, `hint`)
//! carrying the CLI Standard's `exit_code`, `timestamp`, `command` and
//! `docs_url` as additive members the schema's open `additionalProperties`
//! admits.
//!
//! Token economy: absent fields are omitted, never `null`; compact unless a
//! terminal asked for json by flag; timestamps ISO 8601 UTC with `Z`.
//! Every member built from input goes through [`echo`], so an echoed
//! argument can never carry a terminal escape.
//!
//! Adapted from the Operator shell's envelope, whose surface `mj` shares.

use std::fmt::Write as _;

use serde::Serialize;
use serde_json::Value;

use crate::exit::{ExitCode, FailureClass};
use crate::mode::OutputMode;

/// The binary's identity as the envelope reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tool {
    /// The binary name (`mj`).
    pub name: &'static str,
    /// The version, from the single identity source.
    pub version: &'static str,
    /// The Standard §15.2 maintainer line.
    pub maintainer: &'static str,
    /// The project URL (Standard §15.1 subdomain).
    pub website: &'static str,
}

/// The current instant, ISO 8601 UTC with the mandatory `Z`.
#[must_use]
pub fn now() -> String {
    jiff::Timestamp::now().to_string()
}

/// The `metadata` member.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Metadata {
    /// The binary.
    pub tool: &'static str,
    /// Its version.
    pub version: &'static str,
    /// The invocation, argv joined by single spaces, control bytes escaped.
    pub command: String,
    /// When.
    pub timestamp: String,
    /// The informational-tier label, when known (MJ-CON-0025).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invoking_agent: Option<&'static str>,
    /// The switching-tier profile, when set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<&'static str>,
    /// `--version --json` only (Standard §15.2, MJ-CON-0030).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maintainer: Option<&'static str>,
    /// `--version --json` only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub website: Option<&'static str>,
    /// Present (true) only when `--dry-run` was given.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub dry_run: bool,
    /// Present (true) only in safe mode (`mj --safe`, or after an F2/F7
    /// fallback).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub safe_mode: bool,
}

impl Metadata {
    /// The metadata for one invocation.
    #[must_use]
    pub fn new(tool: &Tool, command: &str, mode: &OutputMode) -> Self {
        Self {
            tool: tool.name,
            version: tool.version,
            command: echo(command),
            timestamp: now(),
            invoking_agent: mode.invoking_agent,
            profile: mode.profile.is_switching().then(|| mode.profile.as_str()),
            maintainer: None,
            website: None,
            dry_run: false,
            safe_mode: false,
        }
    }

    /// Adds the §15.2 attribution keys.
    #[must_use]
    pub const fn with_attribution(mut self, tool: &Tool) -> Self {
        self.maintainer = Some(tool.maintainer);
        self.website = Some(tool.website);
        self
    }

    /// Records `--dry-run`.
    #[must_use]
    pub const fn with_dry_run(mut self, dry_run: bool) -> Self {
        self.dry_run = dry_run;
        self
    }

    /// Records safe mode.
    #[must_use]
    pub const fn with_safe_mode(mut self, safe_mode: bool) -> Self {
        self.safe_mode = safe_mode;
        self
    }
}

/// The success document.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Response<T: Serialize> {
    /// The envelope.
    pub metadata: Metadata,
    /// The payload: an object or a homogeneous array.
    pub data: T,
}

impl<T: Serialize> Response<T> {
    /// One complete JSON document, newline-terminated; pretty only when asked.
    #[must_use]
    pub fn render(&self, pretty: bool) -> String {
        let mut s = if pretty {
            serde_json::to_string_pretty(self).unwrap_or_default()
        } else {
            serde_json::to_string(self).unwrap_or_default()
        };
        s.push('\n');
        s
    }
}

/// `--fields`: keeps only the named top-level keys of an object, applied
/// to each element of an array; unknown names are dropped silently.
#[must_use]
pub fn project_fields(data: Value, fields: &[String]) -> Value {
    if fields.is_empty() {
        return data;
    }
    match data {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .filter(|(k, _)| fields.iter().any(|f| f == k))
                .collect(),
        ),
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|v| project_fields(v, fields))
                .collect(),
        ),
        other => other,
    }
}

/// `--format jsonl`: one record per line, no envelope; an object is one line.
#[must_use]
pub fn render_jsonl(data: &Value) -> String {
    let mut out = String::new();
    let items: Vec<&Value> = match data {
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    for item in items {
        out.push_str(&serde_json::to_string(item).unwrap_or_default());
        out.push('\n');
    }
    out
}

/// Escapes the control bytes the CLI Standard forbids in a diagnostic
/// (0x00–0x08, 0x0B–0x0C, 0x0E–0x1F, 0x7F) as `\xNN`, so an echoed input
/// can never carry a terminal escape.
#[must_use]
pub fn echo(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\u{00}'..='\u{08}' | '\u{0B}' | '\u{0C}' | '\u{0E}'..='\u{1F}' | '\u{7F}' => {
                // Writing to a String cannot fail.
                let _ = write!(out, "\\x{:02X}", c as u32);
            }
            other => out.push(other),
        }
    }
    out
}

/// True when an argument carries a control character a binary's own
/// string arguments refuse at parse time (agentic §7; PRD #1 §6.10 input
/// hardening). Tab, LF and CR are excluded from the refusal set.
#[must_use]
pub fn has_forbidden_control(arg: &str) -> bool {
    arg.chars()
        .any(|c| matches!(c, '\u{00}'..='\u{08}' | '\u{0B}' | '\u{0C}' | '\u{0E}'..='\u{1F}'))
}

/// A failure the binary reports: `error_envelope.v1` plus the CLI
/// Standard's members.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError {
    /// The failure taxonomy class.
    pub class: FailureClass,
    /// A stable, namespaced code (`mj.usage`, `hashline.col_range.invalid`).
    pub code: String,
    /// What happened.
    pub message: String,
    /// A runnable command to try next (never prose, never one needing a
    /// TTY or root).
    pub hint: Option<String>,
    /// The retryability predicate.
    pub recoverable: bool,
    /// The process exit status.
    pub exit: ExitCode,
    /// The capability involved, for policy errors.
    pub capability: Option<String>,
    /// The path or target involved.
    pub resource: Option<String>,
}

impl CliError {
    /// A usage error (exit 2).
    #[must_use]
    pub fn usage(message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            class: FailureClass::F2,
            code: "mj.usage".to_owned(),
            message: message.into(),
            hint: Some(hint.into()),
            recoverable: true,
            exit: ExitCode::Usage,
            capability: None,
            resource: None,
        }
    }

    /// The failure object, ready for stderr.
    #[must_use]
    pub fn to_json(&self, command: &str, timestamp: &str, docs_base: &str) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("class".into(), Value::String(self.class.as_str().into()));
        obj.insert("code".into(), Value::String(self.code.clone()));
        obj.insert("exit_code".into(), Value::from(self.exit.code()));
        obj.insert("message".into(), Value::String(echo(&self.message)));
        if let Some(hint) = &self.hint {
            obj.insert("hint".into(), Value::String(echo(hint)));
        }
        obj.insert("recoverable".into(), Value::Bool(self.recoverable));
        if let Some(capability) = &self.capability {
            obj.insert("capability".into(), Value::String(capability.clone()));
        }
        if let Some(resource) = &self.resource {
            obj.insert("resource".into(), Value::String(echo(resource)));
        }
        obj.insert("timestamp".into(), Value::String(timestamp.to_owned()));
        obj.insert("command".into(), Value::String(echo(command)));
        obj.insert(
            "docs_url".into(),
            Value::String(format!("{docs_base}errors/{}", self.code)),
        );
        let mut wrapper = serde_json::Map::new();
        wrapper.insert("error".into(), Value::Object(obj));
        Value::Object(wrapper)
    }

    /// The human rendering: `[ERROR] message` and a `hint:` line.
    #[must_use]
    pub fn to_human(&self) -> String {
        let mut out = format!("[ERROR] {}\n", echo(&self.message));
        if let Some(hint) = &self.hint {
            out.push_str("  hint: ");
            out.push_str(&echo(hint));
            out.push('\n');
        }
        out
    }
}
