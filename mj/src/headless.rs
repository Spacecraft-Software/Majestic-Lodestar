// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! `mj --headless`: the `adapter_command.v1` surface (Headless-Surface §4,
//! the Touchstone adapter contract) over line-delimited JSON on stdio.
//!
//! A request is `{id?, command, params?}`; a success response is
//! `{id?, data}` and a failure `{id?, error}` with an `error_envelope.v1`.
//! The id is echoed so a caller can correlate. Every response is one line,
//! flushed before the next request is read, so a caller never waits on a
//! buffer.
//!
//! This build answers the handshake group — `hello`, `version`,
//! `capabilities`, `shutdown` — which is the M0.0 "hello-only adapter"
//! (PRD #1 §8). Every other verb in the contract answers a structured
//! `adapter.command.unsupported` until its milestone lands.

use std::io::{self, BufRead, Write};

use majestic_cli::envelope::{self, CliError};
use majestic_cli::exit::{ExitCode, FailureClass};
use serde_json::{Map, Value, json};

use crate::{ident, surface};

/// The `hello` declaration: identity, transport, and the §2.x Tier-0
/// values the harness scales its assertions to.
#[must_use]
pub fn hello() -> Value {
    json!({
        "adapter": "majestic-lodestar",
        "concept": ident::CONCEPT,
        "codename": ident::CODENAME,
        "version": ident::VERSION,
        "milestone": ident::MILESTONE,
        "transport": "stdio",
        "families": [],
        "commands": surface::ADAPTER_VERBS,
        "declared": {
            // PRD #1 §9 / §15: C1 grades as a proven gate and capability
            // token at L1 (in-process, no OS wall).
            "isolation_level": "L1",
            // The journal's fsync window (PRD #1 §6.3 default): what a
            // power loss can cost; an acknowledged edit survives SIGKILL.
            "data_loss_floor_ms": 1000,
            // No fault can be injected through this build yet.
            "exhibitable_fclasses": [],
            "api_tiers": {"adapter_command.v1": "Stable"},
            // No first-party shell is wired in yet (it reaches Operator
            // over the daemon socket at M1); declared, never implied.
            "shell": {
                "engine": "none",
                "link": "n/a",
                "external_shells": [],
                "registers": [],
                "supervisor": false,
                "profile_versions": [],
                "posix_passthrough": false,
                "login_bootstrap": false,
            },
        },
    })
}

fn error_line(id: Option<&Value>, error: &CliError, command: &str) -> Value {
    let mut obj = Map::new();
    if let Some(id) = id {
        obj.insert("id".into(), id.clone());
    }
    let body = error.to_json(command, &envelope::now(), ident::DOCS_BASE);
    obj.insert("error".into(), body["error"].clone());
    Value::Object(obj)
}

fn unsupported(command: &str) -> CliError {
    CliError {
        class: FailureClass::F2,
        code: "adapter.command.unsupported".to_owned(),
        message: format!("`{command}` is not implemented in this build"),
        hint: Some("printf '{\"command\":\"hello\"}\\n' | mj --headless".to_owned()),
        recoverable: false,
        exit: ExitCode::Failure,
        capability: None,
        resource: None,
    }
}

fn malformed(why: &str) -> CliError {
    CliError {
        class: FailureClass::F2,
        code: "adapter.request.malformed".to_owned(),
        message: format!("not an adapter_command.v1 request: {why}"),
        hint: Some("printf '{\"command\":\"hello\"}\\n' | mj --headless".to_owned()),
        recoverable: true,
        exit: ExitCode::Usage,
        capability: None,
        resource: None,
    }
}

/// One request line in, one response line out; `None` after `shutdown`.
fn answer(line: &str) -> (Value, bool) {
    let request: Value = match serde_json::from_str(line) {
        Ok(v @ Value::Object(_)) => v,
        Ok(_) => {
            return (
                error_line(None, &malformed("not a JSON object"), line),
                false,
            );
        }
        Err(e) => return (error_line(None, &malformed(&e.to_string()), line), false),
    };
    let id = request
        .get("id")
        .filter(|v| v.is_string() || v.is_i64() || v.is_u64());
    let Some(command) = request.get("command").and_then(Value::as_str) else {
        return (
            error_line(id, &malformed("no `command` string"), line),
            false,
        );
    };
    let data = match command {
        "hello" => hello(),
        "version" => ident::version_data(),
        "capabilities" => match surface::schema(None, None) {
            Ok(doc) => doc,
            Err(e) => return (error_line(id, &e, command), false),
        },
        "shutdown" => json!({"ok": true}),
        other => return (error_line(id, &unsupported(other), other), false),
    };
    let mut obj = Map::new();
    if let Some(id) = id {
        obj.insert("id".into(), id.clone());
    }
    obj.insert("data".into(), data);
    (Value::Object(obj), command == "shutdown")
}

/// Serves requests until `shutdown` or end of input.
///
/// # Errors
///
/// An I/O error on stdin or stdout (a closed pipe ends the session).
pub fn serve(input: impl BufRead, mut output: impl Write) -> io::Result<()> {
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let (response, done) = answer(&line);
        let mut text = serde_json::to_string(&response).unwrap_or_default();
        text.push('\n');
        output.write_all(text.as_bytes())?;
        output.flush()?;
        if done {
            break;
        }
    }
    Ok(())
}
