// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// SPDX-License-Identifier: GPL-3.0-or-later
// Rust guideline compliant 2026-05-18

//! Agent-environment detection (PRD #1 §6.10 "the two-tier env-var
//! partition"; CLI Standard §5; agentic-cli §4) — **presence-based, never
//! value-based**. The switching tier (`AI_AGENT`, `AGENT`, `CI`) makes a
//! session non-interactive and machine-readable; the informational tier
//! (`CLAUDECODE`, `CURSOR_AGENT`, `GEMINI_CLI`) surfaces as
//! `metadata.invoking_agent` and changes nothing. The set is closed at the
//! PRD's six variables.
//!
//! "Set" means set to a non-empty value after trimming — a live Claude Code
//! session exports `AI_AGENT=claude-code_2-1-218_agent`, so a detector that
//! matched `== "1"` would fail to recognise the agent it runs under; and
//! `AI_AGENT=0` is an agent too (PRD #1: presence, never a value). `CI` is
//! the lone value-carrying variable: truthy means set and not `0`/`false`.
//!
//! One predicate serves both the output-mode cascade and the decision
//! core's principal, so the two can never disagree.
//!
//! Verifies: MJ-CON-0022, MJ-CON-0023, MJ-CON-0024, MJ-CON-0025

use std::ffi::OsStr;
use std::ffi::OsString;

/// The switching tier: any of these present makes the session
/// non-interactive and machine-readable.
pub const SWITCHING: [&str; 3] = ["AI_AGENT", "AGENT", "CI"];

/// The informational tier, in the fixed order the first match wins, with
/// the canonical `metadata.invoking_agent` value each maps to.
pub const INFORMATIONAL: [(&str, &str); 3] = [
    ("CLAUDECODE", "claude-code"),
    ("CURSOR_AGENT", "cursor"),
    ("GEMINI_CLI", "gemini-cli"),
];

/// Set to a non-empty value (after trimming ASCII whitespace). A value that
/// is not UTF-8 is still present.
#[must_use]
pub fn is_present(value: Option<&OsStr>) -> bool {
    value.is_some_and(|v| !v.to_string_lossy().trim().is_empty())
}

/// `CI` truthiness: set and not `0` / `false` (exact lowercase spelling;
/// other spellings are unspecified and treated as truthy).
#[must_use]
pub fn is_ci_truthy(value: Option<&OsStr>) -> bool {
    match value
        .map(|v| v.to_string_lossy().trim().to_owned())
        .as_deref()
    {
        None | Some("" | "0" | "false") => false,
        Some(_) => true,
    }
}

/// The switching-tier profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Profile {
    /// A human, as far as the environment says.
    #[default]
    None,
    /// `AI_AGENT` or `AGENT` is present: an agent harness.
    Agent,
    /// `CI` is truthy: automation, not necessarily an agent.
    Ci,
}

impl Profile {
    /// The `metadata.profile` / `describe` spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Agent => "agent",
            Self::Ci => "ci",
        }
    }

    /// Whether the switching tier is set at all.
    #[must_use]
    pub const fn is_switching(self) -> bool {
        !matches!(self, Self::None)
    }
}

/// Decides the profile from the environment.
pub fn profile(env: impl Fn(&str) -> Option<OsString>) -> Profile {
    if is_present(env("AI_AGENT").as_deref()) || is_present(env("AGENT").as_deref()) {
        Profile::Agent
    } else if is_ci_truthy(env("CI").as_deref()) {
        Profile::Ci
    } else {
        Profile::None
    }
}

/// The informational label: the first present informational variable's
/// canonical name; else `agent` / `ci` from the profile; else nothing.
pub fn invoking_agent(
    env: impl Fn(&str) -> Option<OsString>,
    profile: Profile,
) -> Option<&'static str> {
    for (var, label) in INFORMATIONAL {
        if is_present(env(var).as_deref()) {
            return Some(label);
        }
    }
    match profile {
        Profile::Agent => Some("agent"),
        Profile::Ci => Some("ci"),
        Profile::None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| OsString::from(v))
        }
    }

    #[test]
    fn presence_is_never_a_value_match() {
        for v in [
            "claude-code_2-1-218_agent",
            "1",
            "true",
            "0",
            "false",
            " x ",
        ] {
            assert!(is_present(Some(OsStr::new(v))), "{v:?} is present");
        }
        assert!(!is_present(Some(OsStr::new(""))));
        assert!(!is_present(Some(OsStr::new("   "))));
        assert!(!is_present(None));
    }

    #[test]
    fn ci_is_the_lone_value_carrier() {
        for v in ["true", "1", "yes"] {
            assert!(is_ci_truthy(Some(OsStr::new(v))), "{v:?}");
        }
        for v in ["", "0", "false", " false "] {
            assert!(!is_ci_truthy(Some(OsStr::new(v))), "{v:?}");
        }
        assert!(!is_ci_truthy(None));
    }

    #[test]
    fn the_profile_and_the_label_follow_the_fixed_order() {
        assert_eq!(profile(env_of(&[("AI_AGENT", "0")])), Profile::Agent);
        assert_eq!(profile(env_of(&[("AGENT", "x")])), Profile::Agent);
        assert_eq!(profile(env_of(&[("CI", "true")])), Profile::Ci);
        assert_eq!(profile(env_of(&[("CI", "false")])), Profile::None);
        assert_eq!(
            profile(env_of(&[("CLAUDECODE", "1")])),
            Profile::None,
            "informational never switches"
        );
        let e = env_of(&[
            ("AI_AGENT", "x"),
            ("CLAUDECODE", "1"),
            ("CURSOR_AGENT", "1"),
        ]);
        assert_eq!(invoking_agent(&e, profile(&e)), Some("claude-code"));
        let e = env_of(&[("AI_AGENT", "x")]);
        assert_eq!(invoking_agent(&e, profile(&e)), Some("agent"));
        let e = env_of(&[("CI", "1")]);
        assert_eq!(invoking_agent(&e, profile(&e)), Some("ci"));
        let e = env_of(&[("TRAE_AI_SHELL_ID", "1")]);
        assert_eq!(
            invoking_agent(&e, profile(&e)),
            None,
            "the set is closed at six"
        );
    }
}
