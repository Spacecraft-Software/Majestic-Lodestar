// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! The introspection surfaces (CLI Standard §2 rule 4; PRD #1 §6.10):
//! `mj schema` — JSON Schema Draft 2020-12 for the tool surface, in the
//! Anthropic/MCP shape by default and the provider wrappers on `--format` —
//! and `mj describe`, the tool's own manifest.

use majestic_cli::diag;
use majestic_cli::envelope::CliError;
use majestic_cli::exit::{ExitCode, FailureClass};
use majestic_cli::mode::OutputMode;
use serde_json::{Value, json};

use crate::ident;

/// The provider shapes `mj schema --format` accepts (`json` is the default
/// Anthropic/MCP shape).
pub const PROVIDERS: [&str; 5] = ["json", "anthropic", "openai", "gemini", "mcp"];

/// Every error code `mj` emits — the closed set `schema` publishes. A test
/// fails if the binary's source names a code this list does not.
pub const ERROR_CODES: [(&str, &str); 23] = [
    (
        "mj.io",
        "an I/O error ended a session or a transcript (stdin or stdout failed)",
    ),
    (
        "mj.usage",
        "a flag, argument or format the command does not accept",
    ),
    (
        "mj.format.unavailable",
        "a --format this build does not provide (yaml, csv)",
    ),
    (
        "mj.tui.unavailable",
        "the interactive editor is not in this build yet; use the headless surface",
    ),
    (
        "mj.state.unresolved",
        "no state directory: MAJESTIC_STATE_DIR, XDG_STATE_HOME and HOME are all unset",
    ),
    (
        "adapter.request.malformed",
        "a headless request line that is not an adapter_command.v1 request",
    ),
    (
        "adapter.command.unsupported",
        "a headless command this build does not implement yet",
    ),
    ("buffer.unknown", "no open buffer has that id"),
    ("buffer.io", "the file could not be read or written"),
    ("buffer.not_utf8", "the file is not UTF-8 text"),
    (
        "buffer.not_regular",
        "the path is a directory, FIFO, device or other non-regular file",
    ),
    (
        "buffer.changed_on_disk",
        "the file changed on disk since it was opened; a save would overwrite that",
    ),
    (
        "buffer.permission_denied",
        "the file's permissions refuse the read or write",
    ),
    (
        "buffer.no_file",
        "a buffer opened from content has no file to save to",
    ),
    (
        "buffer.line_out_of_range",
        "the line number is past the buffer's last line",
    ),
    (
        "hashline.ref.malformed",
        "an op that is not a hashline.v1 op (unknown op, member, ref or span syntax)",
    ),
    (
        "ed.command.unknown",
        "an mj ed spelling this build runs no command for (PRD #1 §6.10); never a redefined ed letter",
    ),
    (
        "ed.buffer.unsaved",
        "mj ed's q refused once while the buffer has unsaved changes",
    ),
    (
        "journal.locked",
        "another editor holds this file's journal; the buffer runs unjournaled (a degraded-mode notice)",
    ),
    (
        "journal.io",
        "the journal could not be read or written; the buffer runs unjournaled (a degraded-mode notice)",
    ),
    (
        "journal.sync_failed",
        "a background journal fsync failed and is retried; acknowledged edits are at risk until it succeeds",
    ),
    (
        "ledger.unwritable",
        "an incident could not be recorded in the ledger; the event still happened (a degraded-mode notice)",
    ),
    (
        "ledger.unreadable",
        "mj doctor could not read the incident ledger",
    ),
];

/// The adapter verbs this build implements.
pub const ADAPTER_VERBS: [&str; 15] = [
    "hello",
    "version",
    "capabilities",
    "shutdown",
    "buffer.open",
    "buffer.text",
    "buffer.list",
    "buffer.save",
    "buffer.snapshot",
    "edit.apply",
    "hashline.apply",
    "hashline.tag",
    "undo",
    "redo",
    "recover.status",
];

struct ToolDef {
    name: &'static str,
    command: &'static str,
    description: &'static str,
    input: Value,
    examples: &'static [&'static str],
}

fn tools() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "mj_version",
            command: "--version",
            description: "The version identity: concept, codename, milestone and version, with the maintainer and website",
            input: json!({"type": "object", "properties": {}, "additionalProperties": false}),
            examples: &["mj --version --json", "mj --version"],
        },
        ToolDef {
            name: "mj_describe",
            command: "describe",
            description: "The tool's own manifest: the resolved profile and output mode, and the capabilities this build ships",
            input: json!({"type": "object", "properties": {}, "additionalProperties": false}),
            examples: &["mj describe --json", "mj describe"],
        },
        ToolDef {
            name: "mj_schema",
            command: "schema",
            description: "This document: JSON Schema Draft 2020-12 for the tool surface, in a provider's function-calling shape",
            input: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "One tool only, by name or command spelling"},
                    "format": {"enum": PROVIDERS, "description": "The provider shape"}
                },
                "additionalProperties": false
            }),
            examples: &["mj schema --json", "mj schema --format openai"],
        },
        ToolDef {
            name: "mj_ed",
            command: "ed",
            description: "The line editor: tagged reads and hashline edit sets from stdin, one JSON line per command under --json",
            input: json!({
                "type": "object",
                "properties": {"file": {"type": "string", "description": "The file to edit"}},
                "required": ["file"],
                "additionalProperties": false
            }),
            examples: &[
                "printf '@tags\\n' | mj ed notes.txt",
                "printf '@tags\\nw\\nq\\n' | mj ed --json notes.txt",
            ],
        },
        ToolDef {
            name: "mj_doctor",
            command: "doctor",
            description: "Read-only health check: every journal inspected without repair, quarantines counted, the incident ledger summarized; exit 1 when it needs attention",
            input: json!({"type": "object", "properties": {}, "additionalProperties": false}),
            examples: &["mj doctor --json", "mj doctor"],
        },
        ToolDef {
            name: "mj_headless",
            command: "--headless",
            description: "Serve the adapter_command.v1 surface: one JSON request per stdin line, one response per stdout line",
            input: json!({"type": "object", "properties": {}, "additionalProperties": false}),
            examples: &[
                "printf '{\"command\":\"hello\"}\\n' | mj --headless",
                "printf '{\"id\":1,\"command\":\"version\"}\\n{\"command\":\"shutdown\"}\\n' | mj --headless",
            ],
        },
    ]
}

/// The schema document for one provider shape, optionally narrowed to one
/// tool.
///
/// # Errors
///
/// An unknown provider (exit 2) or an unknown tool name (exit 3).
pub fn schema(format: Option<&str>, name: Option<&str>) -> Result<Value, Box<CliError>> {
    let provider = format.unwrap_or("json");
    if !PROVIDERS.contains(&provider) {
        return Err(Box::new(CliError::usage(
            format!(
                "`mj schema --format` accepts {}, got `{provider}`",
                PROVIDERS.join(", ")
            ),
            "mj schema --format openai",
        )));
    }
    let mut chosen = tools();
    if let Some(name) = name {
        chosen.retain(|t| t.name == name || t.command.trim_start_matches('-') == name);
        if chosen.is_empty() {
            return Err(Box::new(CliError {
                class: FailureClass::F2,
                code: "mj.usage".to_owned(),
                message: format!("no tool named `{name}`"),
                hint: Some("mj schema --json".to_owned()),
                recoverable: true,
                exit: ExitCode::NotFound,
                capability: None,
                resource: None,
            }));
        }
    }
    let wrapped: Vec<Value> = chosen
        .iter()
        .map(|t| match provider {
            "openai" => json!({
                "type": "function",
                "function": {"name": t.name, "description": t.description, "parameters": t.input}
            }),
            "gemini" => {
                json!({"name": t.name, "description": t.description, "parameters": t.input})
            }
            "mcp" => json!({"name": t.name, "description": t.description, "inputSchema": t.input}),
            _ => json!({
                "name": t.name,
                "description": t.description,
                "input_schema": t.input,
                "examples": t.examples,
            }),
        })
        .collect();
    let tools_key = if provider == "gemini" {
        "function_declarations"
    } else {
        "tools"
    };
    let examples: Vec<&str> = chosen
        .iter()
        .flat_map(|t| t.examples.iter().copied())
        .collect();
    Ok(json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": ident::TOOL,
        "description": "The mj tool surface",
        "provider": provider,
        tools_key: wrapped,
        "exit_codes": ExitCode::ALL.iter().map(|c| json!({"code": c.code(), "name": c.name()})).collect::<Vec<_>>(),
        "error_codes": ERROR_CODES.iter().map(|(code, meaning)| json!({"code": code, "meaning": meaning})).collect::<Vec<_>>(),
        "diagnostic_codes": diag::CODES.iter().map(|(code, sev, meaning)| json!({"code": code, "severity": sev.as_str(), "meaning": meaning})).collect::<Vec<_>>(),
        "examples": examples,
    }))
}

/// The `describe` manifest.
#[must_use]
pub fn describe(mode: &OutputMode, safe_mode: bool) -> Value {
    json!({
        "tool": ident::TOOL,
        "version": ident::VERSION,
        "concept": ident::CONCEPT,
        "codename": ident::CODENAME,
        "milestone": ident::MILESTONE,
        "profile": mode.profile.as_str(),
        "invoking_agent": mode.invoking_agent,
        "output": {
            "format": mode.format.as_str(),
            "explicit": mode.explicit,
            "color": mode.color,
            "interactive": mode.interactive,
        },
        "safe_mode": safe_mode,
        "capabilities": {
            "headless": ADAPTER_VERBS,
            "tui": false,
            "ed": true,
            "doctor": true,
        },
        "maintainer": ident::MAINTAINER,
        "website": ident::WEBSITE,
    })
}
