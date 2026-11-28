// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// SPDX-License-Identifier: GPL-3.0-or-later
// Rust guideline compliant 2026-05-18

//! Non-error diagnostics (CLI Standard `references/diagnostics.md`;
//! Steelbore Standard §18.2.1): the four-step severity ladder with its
//! text tags, the `diagnostic` machine envelope, and the severity floor.
//! A diagnostic is never a result: it goes to stderr in every mode, one
//! atomic write per line, so a child's interleaved stderr cannot splice
//! into an envelope. Severity `error` is never carried here — a failure is
//! a [`crate::envelope::CliError`] and goes through the error envelope.

use serde::Serialize;
use serde_json::Value;

/// The ladder, lowest first, so `>=` is "at or above the floor".
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// Narration: shown only under `--verbose`.
    Info,
    /// A completed state change worth confirming.
    Ok,
    /// A degradation or a fallback the user should know about.
    Warn,
    /// A failure (never carried by a [`Diagnostic`]).
    Error,
}

impl Severity {
    /// The text tag colour never carries alone (§18.2.1).
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Info => "[INFO]",
            Self::Ok => "[OK]",
            Self::Warn => "[WARN]",
            Self::Error => "[ERROR]",
        }
    }

    /// The machine spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

/// One diagnostic. Codes are `UPPER_SNAKE` (the PRD's dotted house style
/// governs the closed error set only) and every code is listed by
/// `mj schema` under `diagnostic_codes`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Diagnostic {
    /// Where on the ladder.
    pub severity: Severity,
    /// The stable code.
    pub code: &'static str,
    /// What happened — identical text in both modes; never fix-advice.
    pub message: String,
    /// The runnable command to try next, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// Structured detail specific to the code (flattened into the object).
    #[serde(flatten)]
    pub extensions: serde_json::Map<String, Value>,
    /// Emitted on every firing regardless of the floor (the PRD's
    /// every-firing rule for the passthrough announcement).
    #[serde(skip)]
    pub exempt_from_floor: bool,
}

/// Every diagnostic code `mj` emits, with its severity — the source
/// `mj schema` reads.
pub const CODES: [(&str, Severity, &str); 6] = [
    (
        "TUI_FALLBACK",
        Severity::Warn,
        "--format explore is unavailable; falling back to json",
    ),
    (
        "MODE_RESOLVED",
        Severity::Info,
        "the resolved output mode, once at startup",
    ),
    (
        "SAFE_MODE",
        Severity::Warn,
        "the editor started in safe mode: user config and extensions skipped, default theme and CUA profile forced",
    ),
    (
        "JOURNAL_RECOVERED",
        Severity::Ok,
        "unsaved edits were recovered from the journal after an abnormal exit",
    ),
    (
        "JOURNAL_QUARANTINED",
        Severity::Warn,
        "a journal could not be read past some point and was moved aside; the intact prefix was recovered",
    ),
    (
        "JOURNAL_UNAVAILABLE",
        Severity::Warn,
        "the edit journal could not be opened; edits are not crash-protected until it is",
    ),
];

impl Diagnostic {
    /// A diagnostic with no hint and no extensions.
    #[must_use]
    pub fn new(severity: Severity, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            severity,
            code,
            message: message.into(),
            hint: None,
            extensions: serde_json::Map::new(),
            exempt_from_floor: false,
        }
    }

    /// Adds the runnable hint.
    #[must_use]
    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// Adds one structured detail.
    #[must_use]
    pub fn extension(mut self, key: &str, value: Value) -> Self {
        self.extensions.insert(key.to_owned(), value);
        self
    }

    /// Marks the diagnostic exempt from the floor.
    #[must_use]
    pub const fn exempt(mut self) -> Self {
        self.exempt_from_floor = true;
        self
    }

    /// Whether the floor lets this diagnostic through.
    #[must_use]
    pub fn passes(&self, floor: Severity) -> bool {
        self.exempt_from_floor || self.severity >= floor
    }

    /// The complete stderr text, ending in a newline: in machine mode one
    /// compact `{"diagnostic":{…}}` line carrying the timestamp and the
    /// argv; in human mode the tag-first line and its `hint:` continuation.
    /// The text tag carries the meaning; colour, when the TUI's theme adds
    /// it, only reinforces it (§18.2.1).
    #[must_use]
    pub fn render(&self, machine: bool, command: &str, timestamp: &str) -> String {
        if machine {
            let mut obj = match serde_json::to_value(self) {
                Ok(Value::Object(m)) => m,
                _ => serde_json::Map::new(),
            };
            obj.insert(
                "message".to_owned(),
                Value::String(crate::envelope::echo(&self.message)),
            );
            if let Some(h) = &self.hint {
                obj.insert("hint".to_owned(), Value::String(crate::envelope::echo(h)));
            }
            obj.insert("timestamp".to_owned(), Value::String(timestamp.to_owned()));
            obj.insert(
                "command".to_owned(),
                Value::String(crate::envelope::echo(command)),
            );
            let mut wrapper = serde_json::Map::new();
            wrapper.insert("diagnostic".to_owned(), Value::Object(obj));
            let mut line = serde_json::to_string(&Value::Object(wrapper)).unwrap_or_default();
            line.push('\n');
            return line;
        }
        let mut out = format!(
            "{} {}\n",
            self.severity.tag(),
            crate::envelope::echo(&self.message)
        );
        if let Some(h) = &self.hint {
            out.push_str("  hint: ");
            out.push_str(&crate::envelope::echo(h));
            out.push('\n');
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::{CODES, Diagnostic, Severity};

    #[test]
    fn the_floor_is_at_or_above_and_an_exempt_diagnostic_always_passes() {
        let warn = Diagnostic::new(Severity::Warn, "TUI_FALLBACK", "x");
        assert!(warn.passes(Severity::Warn));
        assert!(warn.passes(Severity::Ok));
        assert!(!warn.passes(Severity::Error));
        let exempt = Diagnostic::new(Severity::Info, "MODE_RESOLVED", "x").exempt();
        assert!(exempt.passes(Severity::Error));
    }

    #[test]
    fn both_renderings_carry_the_same_message_and_hint() {
        let d = Diagnostic::new(
            Severity::Warn,
            "TUI_FALLBACK",
            "interactive explore mode unavailable",
        )
        .hint("mj describe --json");
        let human = d.render(false, "mj", "2026-11-28T00:00:00Z");
        assert_eq!(
            human,
            "[WARN] interactive explore mode unavailable\n  hint: mj describe --json\n"
        );
        let machine = d.render(true, "mj", "2026-11-28T00:00:00Z");
        let v: serde_json::Value = serde_json::from_str(machine.trim()).unwrap();
        assert_eq!(v["diagnostic"]["severity"], "warn");
        assert_eq!(v["diagnostic"]["hint"], "mj describe --json");
        assert_eq!(v["diagnostic"]["timestamp"], "2026-11-28T00:00:00Z");
    }

    #[test]
    fn a_control_byte_in_a_message_is_escaped() {
        let d = Diagnostic::new(Severity::Warn, "TUI_FALLBACK", "bad \u{1b}[2J");
        assert_eq!(d.render(false, "mj", "t"), "[WARN] bad \\x1B[2J\n");
    }

    #[test]
    fn every_code_is_upper_snake_and_none_is_an_error() {
        for (code, severity, _) in CODES {
            assert!(
                code.bytes().all(|b| b.is_ascii_uppercase() || b == b'_'),
                "{code}"
            );
            assert_ne!(severity, Severity::Error, "{code}");
        }
    }
}
