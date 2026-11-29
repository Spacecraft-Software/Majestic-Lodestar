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
//! This build answers the handshake group (`hello`, `version`,
//! `capabilities`, `shutdown`) and the buffer group the agent editing path
//! needs at M0 (see [`crate::session`]). Every other verb in the contract
//! answers a structured `adapter.command.unsupported` until its milestone
//! lands.

use std::io::{self, BufRead, Write};
use std::sync::OnceLock;

use majestic_cli::envelope::{self, CliError};
use majestic_cli::exit::{ExitCode, FailureClass};
use serde_json::{Map, Value, json};

use crate::session::Session;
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

/// The contract's closed verb set, read from the vendored
/// `adapter_command.v1` the build ships against, so the binary and the
/// contract cannot disagree about which verbs exist.
fn contract_verbs() -> &'static [String] {
    static VERBS: OnceLock<Vec<String>> = OnceLock::new();
    VERBS.get_or_init(|| {
        let schema: Value = serde_json::from_str(include_str!(
            "../../contract/schemas/adapter_command.v1.json"
        ))
        .unwrap_or(Value::Null);
        schema["$defs"]["command_verb"]["enum"]
            .as_array()
            .map_or_else(
                || surface::ADAPTER_VERBS.map(str::to_owned).to_vec(),
                |verbs| {
                    verbs
                        .iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                },
            )
    })
}

/// Checks a parsed request against the frozen request shape: only `id`,
/// `command` and `params`; `id` an integer or a string; `params` an
/// object; `command` one of the contract's verbs.
fn shape_error(request: &Map<String, Value>) -> Option<String> {
    if let Some(key) = request
        .keys()
        .find(|k| !matches!(k.as_str(), "id" | "command" | "params"))
    {
        return Some(format!("unknown member `{}`", envelope::echo(key)));
    }
    if let Some(id) = request.get("id")
        && !(id.is_string() || id.is_i64() || id.is_u64())
    {
        return Some("`id` is an integer or a string".to_owned());
    }
    if request.get("params").is_some_and(|p| !p.is_object()) {
        return Some("`params` is an object".to_owned());
    }
    match request.get("command").and_then(Value::as_str) {
        None => Some("no `command` string".to_owned()),
        Some(c) if !contract_verbs().iter().any(|v| v == c) => Some(format!(
            "`{}` is not an adapter_command.v1 verb",
            envelope::echo(c)
        )),
        Some(_) => None,
    }
}

/// One request line in, one response line out; `true` after `shutdown`.
fn answer(session: &mut Session, line: &str) -> (Value, bool) {
    let request = match serde_json::from_str(line) {
        Ok(Value::Object(map)) => map,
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
    if let Some(why) = shape_error(&request) {
        return (error_line(id, &malformed(&why), line), false);
    }
    let command = request
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let empty = Map::new();
    let params = request
        .get("params")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    if let Some(result) = session.handle(command, params) {
        let mut obj = Map::new();
        if let Some(id) = id {
            obj.insert("id".into(), id.clone());
        }
        match result {
            Ok(data) => obj.insert("data".into(), data),
            Err(e) => {
                let body = e.to_json(command, &envelope::now(), ident::DOCS_BASE);
                obj.insert("error".into(), body["error"].clone())
            }
        };
        return (Value::Object(obj), false);
    }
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

/// Serves requests until `shutdown` or end of input; under `dry_run`
/// (`--dry-run`) every verb previews and nothing on disk changes.
///
/// # Errors
///
/// An I/O error on stdin or stdout (a closed pipe ends the session).
pub fn serve(mut input: impl BufRead, mut output: impl Write, dry_run: bool) -> io::Result<()> {
    let mut session = Session::from_env().dry_run(dry_run);
    let mut raw = Vec::new();
    loop {
        raw.clear();
        if input.read_until(b'\n', &mut raw)? == 0 {
            break;
        }
        // A line that is not UTF-8 is a malformed request like any other:
        // it is answered, and the session goes on.
        let (response, done) = match std::str::from_utf8(&raw) {
            Ok(line) if line.trim().is_empty() => continue,
            Ok(line) => answer(&mut session, line.trim_end_matches(['\n', '\r'])),
            Err(_) => (
                error_line(None, &malformed("the line is not UTF-8"), "<not UTF-8>"),
                false,
            ),
        };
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
