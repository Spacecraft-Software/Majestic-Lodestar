// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// SPDX-License-Identifier: GPL-3.0-or-later
// Rust guideline compliant 2026-05-18

//! The output-mode cascade (CLI Standard §5; PRD #1 §6.10), resolved
//! **once** at startup and frozen for the life of the process.
//!
//! Ported from the Operator shell (`mjsh`), whose surface `mj` shares
//! identically (PRD #1 §6.10: the CLI Standard surface is inherited
//! verbatim by `mj`, `mjsh`, `mj ed` and `mj ai`).

use std::ffi::OsString;

use crate::agent_env;
use crate::agent_env::Profile;
use crate::diag::Severity;

/// The formats a caller may request (`--format`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Requested {
    /// The envelope, one document.
    Json,
    /// One record per line, no envelope.
    Jsonl,
    /// Not available in this build (refused at exit 2).
    Yaml,
    /// Not available in this build (refused at exit 2).
    Csv,
    /// The interactive explorer — none in this build; falls back to json
    /// with a warning.
    Explore,
}

impl Requested {
    /// The accepted spellings, for help and for the parser.
    pub const SPELLINGS: [&str; 5] = ["json", "jsonl", "yaml", "csv", "explore"];

    /// Parses the closed set.
    ///
    /// # Errors
    ///
    /// Any other spelling.
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "json" => Ok(Self::Json),
            "jsonl" => Ok(Self::Jsonl),
            "yaml" => Ok(Self::Yaml),
            "csv" => Ok(Self::Csv),
            "explore" => Ok(Self::Explore),
            other => Err(format!(
                "`--format` accepts {}, got `{other}`",
                Self::SPELLINGS.join(", ")
            )),
        }
    }

    /// The spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Jsonl => "jsonl",
            Self::Yaml => "yaml",
            Self::Csv => "csv",
            Self::Explore => "explore",
        }
    }
}

/// The format the binary's own output takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// Human mode: text, tables, tags.
    Human,
    /// One envelope document.
    Json,
    /// One record per line.
    Jsonl,
}

impl Format {
    /// The spelling `describe` reports.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Human => "human",
            Self::Json => "json",
            Self::Jsonl => "jsonl",
        }
    }

    /// Whether this is a machine format (no ANSI, compact, envelopes).
    #[must_use]
    pub const fn is_machine(self) -> bool {
        matches!(self, Self::Json | Self::Jsonl)
    }
}

/// `--color`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorWhen {
    /// Never.
    Never,
    /// Always (machine mode still suppresses).
    Always,
    /// Decide from the terminal and the environment.
    #[default]
    Auto,
}

impl ColorWhen {
    /// Parses the closed set.
    ///
    /// # Errors
    ///
    /// Any other spelling.
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "never" => Ok(Self::Never),
            "always" => Ok(Self::Always),
            "auto" => Ok(Self::Auto),
            other => Err(format!(
                "`--color` accepts never, always, auto; got `{other}`"
            )),
        }
    }
}

/// What the flags said.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FlagInputs {
    /// `--format`.
    pub format: Option<Requested>,
    /// `--json` (sugar for `--format json`).
    pub json: bool,
    /// `--color` / `--no-color`.
    pub color: ColorWhen,
    /// `--verbose`.
    pub verbose: bool,
    /// `--quiet`.
    pub quiet: bool,
}

/// Which standard streams are terminals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Ttys {
    /// stdin.
    pub stdin: bool,
    /// stdout.
    pub stdout: bool,
    /// stderr.
    pub stderr: bool,
}

/// The resolved mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each switch is a distinct, independently reported resolution"
)]
pub struct OutputMode {
    /// The format of the binary's own output.
    pub format: Format,
    /// Whether a flag chose the format (else the environment did).
    pub explicit: bool,
    /// Pretty-print the envelope (a terminal, and json asked for by flag).
    pub pretty: bool,
    /// The switching-tier profile.
    pub profile: Profile,
    /// The informational label.
    pub invoking_agent: Option<&'static str>,
    /// Whether ANSI colour may be rendered (item 7 renders it).
    pub color: bool,
    /// Whether an interactive surface (the TUI) may start: stdin and stderr
    /// are terminals and no switching-tier variable is set — the TUI
    /// refusal gate consults the switching tier only (PRD #1 §6.10).
    pub interactive: bool,
    /// The severity floor for diagnostics.
    pub floor: Severity,
    /// A requested format this build does not provide (refused by the caller).
    pub unavailable: Option<Requested>,
    /// Why `explore` fell back to json, when it did.
    pub explore_fallback: Option<&'static str>,
}

impl OutputMode {
    /// Resolves the cascade. First match wins for the format: the flag;
    /// `AI_AGENT`/`AGENT` present; `CI` truthy; stdout not a terminal;
    /// human. The profile is computed regardless of the flag.
    pub fn detect(flags: &FlagInputs, env: impl Fn(&str) -> Option<OsString>, ttys: Ttys) -> Self {
        let profile = agent_env::profile(&env);
        let invoking_agent = agent_env::invoking_agent(&env, profile);
        let requested = if flags.json {
            Some(Requested::Json)
        } else {
            flags.format
        };
        let env_format = if profile.is_switching() || !ttys.stdout {
            Format::Json
        } else {
            Format::Human
        };
        let mut unavailable = None;
        let mut explore_fallback = None;
        let (format, explicit) = match requested {
            Some(Requested::Json) => (Format::Json, true),
            Some(Requested::Jsonl) => (Format::Jsonl, true),
            Some(r @ (Requested::Yaml | Requested::Csv)) => {
                unavailable = Some(r);
                (env_format, false)
            }
            Some(Requested::Explore) => {
                explore_fallback = Some(if !ttys.stdout {
                    "stdout is not a TTY"
                } else if profile.is_switching() {
                    "agent environment"
                } else if env("TERM").is_some_and(|t| t == "dumb") {
                    "TERM=dumb"
                } else {
                    "no tui in this build"
                });
                (Format::Json, true)
            }
            None => (env_format, false),
        };
        let color = resolve_color(flags.color, &env, ttys.stdout, profile) && !format.is_machine();
        let floor = if flags.quiet {
            Severity::Error
        } else if flags.verbose {
            Severity::Info
        } else if profile == Profile::Agent {
            Severity::Warn
        } else {
            Severity::Ok
        };
        Self {
            format,
            explicit,
            pretty: ttys.stdout && format == Format::Json && explicit,
            profile,
            invoking_agent,
            color,
            interactive: ttys.stdin && ttys.stderr && !profile.is_switching(),
            floor,
            unavailable,
            explore_fallback,
        }
    }

    /// Machine mode: envelopes, compact, no ANSI.
    #[must_use]
    pub const fn is_machine(&self) -> bool {
        self.format.is_machine()
    }
}

/// The colour chain, in strict order: `--color never`/`--no-color`;
/// `--color always`; `FORCE_COLOR` non-empty; `NO_COLOR` non-empty;
/// `CLICOLOR=0`; `TERM=dumb`; else a terminal under no switching profile.
/// The caller then forces `false` in machine mode.
pub fn resolve_color(
    flag: ColorWhen,
    env: impl Fn(&str) -> Option<OsString>,
    stdout_tty: bool,
    profile: Profile,
) -> bool {
    match flag {
        ColorWhen::Never => return false,
        ColorWhen::Always => return true,
        ColorWhen::Auto => {}
    }
    if agent_env::is_present(env("FORCE_COLOR").as_deref()) {
        return true;
    }
    if agent_env::is_present(env("NO_COLOR").as_deref()) {
        return false;
    }
    if env("CLICOLOR").is_some_and(|v| v == "0") {
        return false;
    }
    if env("TERM").is_some_and(|v| v == "dumb") {
        return false;
    }
    stdout_tty && !profile.is_switching()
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

    const ALL_TTY: Ttys = Ttys {
        stdin: true,
        stdout: true,
        stderr: true,
    };

    #[test]
    fn the_cascade_takes_the_first_match() {
        let flags = FlagInputs::default();
        let m = OutputMode::detect(&flags, env_of(&[]), ALL_TTY);
        assert_eq!(
            (m.format, m.explicit, m.interactive, m.color),
            (Format::Human, false, true, true)
        );
        let m = OutputMode::detect(
            &flags,
            env_of(&[("AI_AGENT", "claude-code_2-1-218_agent")]),
            ALL_TTY,
        );
        assert_eq!(
            (m.format, m.profile, m.interactive, m.color, m.floor),
            (Format::Json, Profile::Agent, false, false, Severity::Warn)
        );
        let m = OutputMode::detect(&flags, env_of(&[("CI", "true")]), ALL_TTY);
        assert_eq!(
            (m.format, m.profile, m.floor),
            (Format::Json, Profile::Ci, Severity::Ok)
        );
        let m = OutputMode::detect(
            &flags,
            env_of(&[("CI", "false")]),
            Ttys {
                stdout: false,
                ..ALL_TTY
            },
        );
        assert_eq!((m.format, m.profile), (Format::Json, Profile::None));
        let m = OutputMode::detect(&flags, env_of(&[("CLAUDECODE", "1")]), ALL_TTY);
        assert_eq!(
            (m.format, m.interactive, m.invoking_agent),
            (Format::Human, true, Some("claude-code"))
        );
    }

    #[test]
    fn flags_beat_the_environment_and_pretty_needs_a_terminal_and_a_flag() {
        let json = FlagInputs {
            json: true,
            ..FlagInputs::default()
        };
        let m = OutputMode::detect(&json, env_of(&[]), ALL_TTY);
        assert!(m.pretty && m.explicit && !m.color);
        let m = OutputMode::detect(
            &json,
            env_of(&[]),
            Ttys {
                stdout: false,
                ..ALL_TTY
            },
        );
        assert!(!m.pretty);
        let m = OutputMode::detect(
            &FlagInputs::default(),
            env_of(&[("AI_AGENT", "x")]),
            ALL_TTY,
        );
        assert!(
            !m.pretty,
            "an environment-chosen json is compact even on a terminal"
        );
        let v = FlagInputs {
            verbose: true,
            ..FlagInputs::default()
        };
        assert_eq!(
            OutputMode::detect(&v, env_of(&[("AI_AGENT", "x")]), ALL_TTY).floor,
            Severity::Info
        );
        let q = FlagInputs {
            quiet: true,
            ..FlagInputs::default()
        };
        assert_eq!(
            OutputMode::detect(&q, env_of(&[("AI_AGENT", "x")]), ALL_TTY).floor,
            Severity::Error
        );
    }

    #[test]
    fn unavailable_and_explore_are_reported_not_rendered() {
        let y = FlagInputs {
            format: Some(Requested::Yaml),
            ..FlagInputs::default()
        };
        let m = OutputMode::detect(&y, env_of(&[]), ALL_TTY);
        assert_eq!(
            (m.unavailable, m.format),
            (Some(Requested::Yaml), Format::Human)
        );
        let e = FlagInputs {
            format: Some(Requested::Explore),
            ..FlagInputs::default()
        };
        let m = OutputMode::detect(&e, env_of(&[]), ALL_TTY);
        assert_eq!(
            (m.format, m.explore_fallback),
            (Format::Json, Some("no tui in this build"))
        );
        let m = OutputMode::detect(&e, env_of(&[("AI_AGENT", "x")]), ALL_TTY);
        assert_eq!(m.explore_fallback, Some("agent environment"));
        let m = OutputMode::detect(
            &e,
            env_of(&[]),
            Ttys {
                stdout: false,
                ..ALL_TTY
            },
        );
        assert_eq!(m.explore_fallback, Some("stdout is not a TTY"));
    }

    #[test]
    fn the_colour_chain_in_order() {
        let p = Profile::None;
        assert!(!resolve_color(
            ColorWhen::Never,
            env_of(&[("FORCE_COLOR", "1")]),
            true,
            p
        ));
        assert!(resolve_color(
            ColorWhen::Always,
            env_of(&[("NO_COLOR", "1")]),
            false,
            p
        ));
        assert!(resolve_color(
            ColorWhen::Auto,
            env_of(&[("FORCE_COLOR", "1"), ("NO_COLOR", "1")]),
            false,
            p
        ));
        assert!(!resolve_color(
            ColorWhen::Auto,
            env_of(&[("NO_COLOR", "1")]),
            true,
            p
        ));
        assert!(!resolve_color(
            ColorWhen::Auto,
            env_of(&[("CLICOLOR", "0")]),
            true,
            p
        ));
        assert!(!resolve_color(
            ColorWhen::Auto,
            env_of(&[("TERM", "dumb")]),
            true,
            p
        ));
        assert!(resolve_color(ColorWhen::Auto, env_of(&[]), true, p));
        assert!(!resolve_color(ColorWhen::Auto, env_of(&[]), false, p));
        assert!(!resolve_color(
            ColorWhen::Auto,
            env_of(&[]),
            true,
            Profile::Agent
        ));
        // Forced colour is still suppressed by machine mode.
        let flags = FlagInputs {
            json: true,
            color: ColorWhen::Always,
            ..FlagInputs::default()
        };
        assert!(!OutputMode::detect(&flags, env_of(&[]), ALL_TTY).color);
    }
}
