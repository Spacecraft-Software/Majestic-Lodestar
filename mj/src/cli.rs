// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! The `mj` command line: the CLI Standard §3 global flag set, identical in
//! name, type and behaviour across `mj`, `mjsh`, `mj ed` and `mj ai`
//! (PRD #1 §6.10, MJ-CON-0026), and the sub-commands this build ships.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

use crate::ident;

/// The `--help` footer: examples, then the §15.2 attribution block.
fn help_footer() -> String {
    format!(
        "EXAMPLES:
  mj --version                    the identity banner
  mj --version --json             the same identity as a {{metadata, data}} envelope
  mj --json describe              the manifest: profile, output mode, capabilities
  mj schema --format openai       the tool surface as OpenAI function-calling wrappers
  mj --headless                   the adapter_command.v1 surface on stdin/stdout

{}",
        ident::attribution()
    )
}

/// The `mj schema --help` footer.
fn schema_footer() -> String {
    format!(
        "EXAMPLES:
  mj schema --json                the tool surface, Anthropic/MCP shape
  mj schema --format openai       OpenAI function-calling wrappers
  mj schema describe --json       one tool only

{}",
        ident::attribution()
    )
}

/// The `mj describe --help` footer.
fn describe_footer() -> String {
    format!(
        "EXAMPLES:
  mj describe --json              the manifest as a {{metadata, data}} envelope
  mj describe                     the manifest for a person

{}",
        ident::attribution()
    )
}

/// The `mj ed --help` footer.
fn ed_footer() -> String {
    format!(
        "COMMANDS (one per line on stdin; ed's letters keep ed's meaning,
Majestic's additions start with @):
  @tags        the tagged listing, LINE:TAG  text
  ,p           the buffer's text
  @apply OPS   apply a hashline edit set (a JSON array of hashline.v1 ops)
  u / @redo    undo / redo
  h            explain the last error
  w / w!       write; w! writes over a change made on disk
  q / Q        quit; q refuses once while there are unsaved changes

EXAMPLES:
  printf '@tags\\n' | mj ed notes.txt               the tagged listing
  printf '@tags\\nw\\nq\\n' | mj ed --json notes.txt   a JSON transcript, one line per command

{}",
        ident::attribution()
    )
}

/// The `mj doctor --help` footer.
fn doctor_footer() -> String {
    format!(
        "EXAMPLES:
  mj doctor                       journals and incidents, for a person
  mj doctor --json                the same report as a {{metadata, data}} envelope

{}",
        ident::attribution()
    )
}

/// The `--format` spellings the parser accepts: the CLI Standard's output
/// formats plus the provider shapes `mj schema` takes.
pub const FORMATS: [&str; 9] = [
    "json",
    "jsonl",
    "yaml",
    "csv",
    "explore",
    "anthropic",
    "openai",
    "gemini",
    "mcp",
];

/// Majestic — the agent-native editor, terminal and governed coding agent.
#[derive(Debug, Parser)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is a distinct Standard-named switch"
)]
#[command(
    name = "mj",
    about = "Majestic: an agent-native, security-hardened editor, terminal and governed coding agent",
    after_help = help_footer(),
    after_long_help = help_footer(),
    disable_help_subcommand = true,
    disable_version_flag = true,
    subcommand_precedence_over_arg = true
)]
pub struct Cli {
    /// Machine mode: an alias for `--format json`.
    #[arg(long, global = true)]
    pub json: bool,
    /// Output format: json, jsonl, yaml, csv, explore; on `schema` also anthropic, openai, gemini, mcp.
    #[arg(long, global = true, value_name = "FMT", value_parser = FORMATS)]
    pub format: Option<String>,
    /// Restrict the envelope's data to these top-level keys (comma-separated).
    #[arg(long, global = true, value_name = "F1,F2,...", value_delimiter = ',')]
    pub fields: Vec<String>,
    /// Plan only: report what a write would do, and write nothing.
    #[arg(long, global = true)]
    pub dry_run: bool,
    /// Lower the diagnostic floor to info.
    #[arg(short = 'v', long, global = true)]
    pub verbose: bool,
    /// Raise the diagnostic floor to error (errors are never suppressed).
    #[arg(short = 'q', long, global = true, conflicts_with = "verbose")]
    pub quiet: bool,
    /// Disable ANSI colour; the same as `--color never`.
    #[arg(long, global = true)]
    pub no_color: bool,
    /// When to colour: never, always, auto.
    #[arg(long, global = true, value_name = "WHEN", value_parser = ["never", "always", "auto"])]
    pub color: Option<String>,
    /// Print the version identity and the attribution, and exit.
    #[arg(short = 'V', long)]
    pub version: bool,
    /// Render every timestamp absolute (every timestamp is already ISO 8601 UTC).
    #[arg(long, global = true)]
    pub absolute_time: bool,
    /// NUL-delimited output for list-shaped results.
    #[arg(short = '0', long, global = true)]
    pub print0: bool,
    /// Skip confirmation in non-TTY mode. Never approval for a dangerous operation (PRD #1 §5.2.4).
    #[arg(long, global = true)]
    pub yes: bool,
    /// Skip confirmation in non-TTY mode. Never approval for a dangerous operation (PRD #1 §5.2.4).
    #[arg(long, global = true)]
    pub force: bool,
    /// Start in safe mode: user config and extensions skipped, default theme and CUA forced.
    #[arg(long, global = true)]
    pub safe: bool,
    /// Serve the `adapter_command.v1` headless surface: line-delimited JSON on stdin/stdout.
    #[arg(long, conflicts_with = "files")]
    pub headless: bool,
    /// The sub-command.
    #[command(subcommand)]
    pub sub: Option<Sub>,
    /// Files to open in the editor.
    #[arg(value_name = "FILE")]
    pub files: Vec<PathBuf>,
}

/// The sub-commands.
#[derive(Debug, Subcommand)]
pub enum Sub {
    /// JSON Schema Draft 2020-12 for the tool surface (Anthropic/MCP shape by default).
    #[command(after_help = schema_footer(), after_long_help = schema_footer())]
    Schema {
        /// Emit one tool only, by its name (`mj_describe`) or command spelling (`describe`).
        #[arg(value_name = "NAME")]
        name: Option<String>,
    },
    /// The tool's own manifest: profile, output mode, capabilities.
    #[command(after_help = describe_footer(), after_long_help = describe_footer())]
    Describe,
    /// The line editor: tagged reads and hashline edits from stdin, `--json` for a transcript.
    #[command(after_help = ed_footer(), after_long_help = ed_footer())]
    Ed {
        /// The file to edit.
        #[arg(value_name = "FILE")]
        file: PathBuf,
    },
    /// Read-only health check: journals in check mode, and the incident ledger.
    #[command(after_help = doctor_footer(), after_long_help = doctor_footer())]
    Doctor,
}
