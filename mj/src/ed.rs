// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! `mj ed FILE` — the minimal Scribe (PRD #1 §8 M0, §6.10; MJ-SCR-0001):
//! open, tagged-line read, hashline apply, save, and a `--json`
//! transcript. It is a client of the same session verbs the headless
//! surface serves, so the agent path and the line editor cannot disagree.
//!
//! Commands, one per line on stdin:
//!
//! | Command | Effect |
//! |---|---|
//! | `@tags` | the tagged listing, `LINE:TAG  text` |
//! | `,p` | the buffer's text |
//! | `@apply OPS` | apply a hashline edit set (a JSON array of `hashline.v1` ops) |
//! | `u` / `redo` | undo / redo (Vim's `:undo` and `:redo`) |
//! | `h` | explain the last error |
//! | `w` / `w!` | write; `w!` writes over a change made on disk |
//! | `q` / `Q` | quit; `q` refuses once while there are unsaved changes |
//!
//! **Command naming (PRD #1 §6.10; MJ-SCR-0026..0028).** A spelling the
//! `ed`/`ex` lineage gives a command means that command here, `ex`'s (Vim's)
//! where the two differ: `,p`, `u`, `redo`, `h`, `w`, `w!`, `q`, `Q`. A
//! command the lineage lacks is Majestic's own, spelled `@` and a lowercase
//! name of two or more letters. `ex`'s execute-buffer command is documented
//! with one buffer character (`@a`); Vim reads `:@tags` as `:@t` and ignores
//! the rest, a leniency Scribe does not mirror (PRD #1 v1.75.1), so `@`
//! and a word is always Majestic's. The `@` set is closed — `@tags` and
//! `@apply` at M0. Everything else is refused with `ed.command.unknown`,
//! never redefined, so the full M1 vocabulary (MJ-SCR-0002/0003) can land
//! without re-meaning anything here. Addresses arrive with it; until then
//! `p` alone and an empty line (`ed`'s `.p` and `.+1p`) are refused too.
//! Only `@apply` takes text after it: anything after another command is
//! refused, never ignored, since `ed`'s `w FILE` writes to `FILE` and
//! running it as a bare `w` would re-mean it.
//!
//! In human mode an error prints `?` and its reason on stderr; in machine
//! mode every command answers one JSON line. Exit status (MJ-SCR-0021): 0
//! clean, 1 when any command failed, 2 when the file could not be opened.
//! A refused hashline set (stale, or rejected) is an answer, not a
//! failure: its data carries `rejected` and the current refs to retry with.

use std::io::{BufRead, Write};
use std::path::Path;

use majestic_cli::envelope::{self, CliError};
use majestic_cli::exit::{ExitCode, FailureClass};
use serde_json::{Map, Value, json};
use stratum::{hashline, lines};

use crate::ident;
use crate::session::Session;

fn params(pairs: &[(&str, Value)]) -> Map<String, Value> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

/// A refused command: `code` is one of the closed editor-level set
/// (PRD #1 §6.10) or a surface code the command passes through.
fn refusal(code: &str, message: &str) -> CliError {
    CliError {
        class: FailureClass::F2,
        code: code.to_owned(),
        message: message.to_owned(),
        hint: Some("mj ed --help".to_owned()),
        recoverable: true,
        // MJ-SCR-0021: a command error exits 1; 2 is for startup only.
        exit: ExitCode::Failure,
        capability: None,
        resource: None,
    }
}

/// A spelling this build runs no command for (PRD #1 §6.10).
fn unknown(message: &str) -> CliError {
    refusal("ed.command.unknown", message)
}

/// One command's outcome: text for a person, data for an agent.
enum Reply {
    Text(String, Value),
    Error(CliError),
    Quit,
}

struct Ed {
    session: Session,
    buffer: String,
    modified: bool,
    warned_quit: bool,
    /// The last error's explanation, for `h`.
    last_error: Option<String>,
}

impl Ed {
    fn call(&mut self, verb: &str, extra: &[(&str, Value)]) -> Result<Value, CliError> {
        let mut p = params(extra);
        p.insert("buffer_id".into(), Value::String(self.buffer.clone()));
        self.session.handle(verb, &p).unwrap_or_else(|| {
            Err(refusal(
                "adapter.command.unsupported",
                &format!("internal: no session verb `{verb}`"),
            ))
        })
    }

    fn text(&mut self) -> Result<String, CliError> {
        Ok(self.call("buffer.text", &[])?["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned())
    }

    /// `@apply OPS`: one hashline set; a refusal is an answer, not an error.
    fn apply(&mut self, rest: &str) -> Result<Reply, CliError> {
        let ops = serde_json::from_str::<Value>(rest).map_err(|e| {
            refusal(
                "hashline.ref.malformed",
                &format!("`@apply` takes a JSON array of hashline.v1 ops: {e}"),
            )
        })?;
        // Under --dry-run the session previews: `would_apply`, not `ok`.
        let data = self.call("edit.apply", &[("ops", ops)])?;
        if data["ok"] == true {
            self.modified = true;
        }
        let summary = if data["ok"] == true || data["would_apply"] == true {
            String::new()
        } else {
            let now = data["stale_refs"]
                .as_array()
                .map(|r| {
                    let refs: Vec<&str> = r.iter().filter_map(Value::as_str).collect();
                    format!(": now {}", refs.join(" "))
                })
                .unwrap_or_default();
            format!("? {}{now}\n", data["reason"].as_str().unwrap_or("rejected"))
        };
        Ok(Reply::Text(summary, data))
    }

    fn run(&mut self, line: &str) -> Reply {
        let (cmd, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let rest = rest.trim();
        // Text after a command that takes none is refused, never ignored:
        // `ed`'s `w FILE` writes to FILE, and running it as a bare `w`
        // would re-mean it (PRD #1 §6.10; MJ-SCR-0026/0027).
        let bare = rest.is_empty() || cmd == "@apply";
        let result = if bare {
            self.dispatch(cmd, rest)
        } else {
            Err(unknown(&format!(
                "unknown command `{}`: only `@apply` takes text after it in this build",
                envelope::echo(line)
            )))
        };
        if let Err(e) = &result {
            self.last_error = Some(e.message.clone());
        }
        // Any command but a bare `q` clears `q`'s one-time warning.
        if cmd != "q" || !bare {
            self.warned_quit = false;
        }
        result.unwrap_or_else(Reply::Error)
    }

    fn dispatch(&mut self, cmd: &str, rest: &str) -> Result<Reply, CliError> {
        match cmd {
            "@tags" => self.text().map(|text| {
                let rope = stratum::Rope::from(text.as_str());
                let listing = hashline::listing(&rope);
                let mut out = listing.join("\n");
                if !listing.is_empty() {
                    out.push('\n');
                }
                Reply::Text(
                    out,
                    json!({"listing": listing, "lines": lines::count(&rope)}),
                )
            }),
            ",p" => self
                .text()
                .map(|text| Reply::Text(text.clone(), json!({"text": text}))),
            // `ed`'s `.p` and `.+1p`: no current line until addresses land.
            "p" | "" => Err(unknown(
                "addressed commands arrive with Scribe at M1; `,p` prints the whole buffer",
            )),
            "@apply" => self.apply(rest),
            "u" | "redo" => self
                .call(if cmd == "u" { "undo" } else { "redo" }, &[])
                .map(|data| {
                    if data["ok"] == true {
                        self.modified = true;
                    }
                    Reply::Text(String::new(), data)
                }),
            "h" => {
                let explanation = self
                    .last_error
                    .clone()
                    .unwrap_or_else(|| "no error".to_owned());
                Ok(Reply::Text(
                    format!("{explanation}\n"),
                    json!({"last_error": explanation}),
                ))
            }
            "w" | "w!" => self
                .call("buffer.save", &[("force", Value::Bool(cmd == "w!"))])
                .map(|data| {
                    // A dry run's `w` answers would_write: nothing was saved.
                    if data["would_write"] != true {
                        self.modified = false;
                    }
                    Reply::Text(String::new(), data)
                }),
            "q" if self.modified && !self.warned_quit => {
                self.warned_quit = true;
                Err(refusal(
                    "ed.buffer.unsaved",
                    "the buffer has unsaved changes; `w` to write, `Q` or `q` again to quit without",
                ))
            }
            "q" | "Q" => Ok(Reply::Quit),
            other => Err(unknown(&format!(
                "unknown command `{}`",
                envelope::echo(other)
            ))),
        }
    }
}

/// Human mode: says on stderr each fault the editor degraded around — the
/// user must hear of it (machine mode carries the same `error_envelope.v1`
/// objects in the data). Every incident the ledger could not record is said
/// once, as it happens. Why the buffer runs unjournaled is sticky — every
/// acknowledgement carries it — so it is said when it starts or changes,
/// not after every command, and forgotten once an acknowledgement shows the
/// journal back.
#[derive(Default)]
struct Warnings {
    /// The journal fault last said, as `code message`.
    journal: Option<String>,
}

impl Warnings {
    fn say(&mut self, data: &Value, err: &mut impl Write) {
        for fault in data["ledger_errors"].as_array().into_iter().flatten() {
            if let Some(message) = fault["message"].as_str() {
                let _ = writeln!(err, "[WARN] {message}");
            }
        }
        match data.get("journal_error") {
            Some(fault) => {
                let key = format!("{} {}", fault["code"], fault["message"]);
                if self.journal.as_ref() != Some(&key) {
                    if let Some(message) = fault["message"].as_str() {
                        let _ = writeln!(err, "[WARN] {message}");
                    }
                    self.journal = Some(key);
                }
            }
            // A journaled acknowledgement, or a save that restarted the
            // journal cleanly: the fault is over, and a new one is news.
            None if data["journaled"] == true || data.get("directory_synced").is_some() => {
                self.journal = None;
            }
            None => {}
        }
    }
}

/// A stream failed: `what` says which, as "the transcript could not be written".
fn io_failure(what: &str, e: &std::io::Error) -> CliError {
    CliError {
        class: FailureClass::F3,
        code: "mj.io".to_owned(),
        message: format!("{what}: {e}"),
        hint: Some("mj doctor".to_owned()),
        recoverable: true,
        exit: ExitCode::Failure,
        capability: None,
        resource: None,
    }
}

/// Runs `mj ed` on `path` in `session` (whose state directory and dry-run
/// setting the caller chose), reading commands from `input`. Returns
/// whether every command succeeded.
///
/// # Errors
///
/// The file cannot be opened (the error object to report), or the streams
/// fail.
pub fn run(
    mut session: Session,
    path: &Path,
    machine: bool,
    command_line: &str,
    input: impl BufRead,
    mut out: impl Write,
    mut err: impl Write,
) -> Result<bool, CliError> {
    let opened = session
        .handle(
            "buffer.open",
            &params(&[("path", Value::String(path.display().to_string()))]),
        )
        .unwrap_or_else(|| {
            Err(refusal(
                "adapter.command.unsupported",
                "internal: no session verb `buffer.open`",
            ))
        })
        .map_err(|mut e| {
            // MJ-SCR-0021: a startup failure exits 2, whatever the cause.
            e.exit = ExitCode::Usage;
            e
        })?;
    let buffer = opened["buffer_id"].as_str().unwrap_or("b1").to_owned();
    let mut warnings = Warnings::default();
    if machine {
        let line = json!({"command": "open", "ok": true, "data": opened});
        writeln!(out, "{line}")
            .map_err(|e| io_failure("the transcript could not be written", &e))?;
    } else {
        if opened["replayed"].as_u64().is_some_and(|n| n > 0) {
            let _ = writeln!(
                err,
                "[OK] recovered {} unsaved step(s) from the journal",
                opened["replayed"]
            );
        }
        warnings.say(&opened, &mut err);
    }
    let mut ed = Ed {
        session,
        buffer,
        modified: opened["replayed"].as_u64().is_some_and(|n| n > 0),
        warned_quit: false,
        last_error: None,
    };
    let mut all_ok = true;
    for line in input.lines() {
        let line = line.map_err(|e| io_failure("the commands could not be read", &e))?;
        let line = line.trim_end_matches('\r');
        let reply = ed.run(line.trim());
        let done = matches!(reply, Reply::Quit);
        // The transcript is the result: a write that fails is a failed run,
        // never a truncated transcript presented as success.
        let written = match reply {
            Reply::Text(text, data) => {
                if machine {
                    writeln!(
                        out,
                        "{}",
                        json!({"command": line, "ok": true, "data": data})
                    )
                } else {
                    warnings.say(&data, &mut err);
                    write!(out, "{text}")
                }
            }
            Reply::Error(e) => {
                all_ok = false;
                if machine {
                    let body = e.to_json(command_line, &envelope::now(), ident::DOCS_BASE);
                    writeln!(
                        out,
                        "{}",
                        json!({"command": line, "ok": false, "error": body["error"]})
                    )
                } else {
                    let _ = writeln!(err, "? {}", envelope::echo(&e.message));
                    Ok(())
                }
            }
            Reply::Quit => {
                if machine {
                    writeln!(
                        out,
                        "{}",
                        json!({"command": line, "ok": true, "data": {"quit": true}})
                    )
                } else {
                    Ok(())
                }
            }
        };
        written
            .and_then(|()| out.flush())
            .map_err(|e| io_failure("the transcript could not be written", &e))?;
        if done {
            break;
        }
    }
    Ok(all_ok)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use majestic_core::StateDir;
    use stratum::Rope;

    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "mj-ed-unit-{name}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos())
            ));
            std::fs::create_dir_all(&dir).expect("scratch dir");
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn unrecorded_incidents_are_said_on_stderr() {
        let locked = serde_json::json!({"class": "F3", "code": "journal.locked", "message": "the journal is in use", "recoverable": true});
        let mut warnings = Warnings::default();
        let mut err = Vec::new();
        warnings.say(
            &serde_json::json!({
                "ledger_errors": [{"class": "F3", "code": "ledger.unwritable", "message": "a quarantine incident could not be recorded", "recoverable": true}],
                "journal_error": locked,
            }),
            &mut err,
        );
        // Re-review of #9: the sticky journal fault on every later ack is
        // not said again...
        warnings.say(
            &serde_json::json!({"ok": true, "journaled": false, "journal_error": locked}),
            &mut err,
        );
        warnings.say(&serde_json::json!({"text": "x"}), &mut err);
        warnings.say(
            &serde_json::json!({"ok": true, "journaled": false, "journal_error": locked}),
            &mut err,
        );
        // ...until a journaled ack ends it, after which it is news again.
        warnings.say(
            &serde_json::json!({"ok": true, "journaled": true}),
            &mut err,
        );
        warnings.say(
            &serde_json::json!({"ok": true, "journaled": false, "journal_error": locked}),
            &mut err,
        );
        assert_eq!(
            String::from_utf8_lossy(&err),
            "[WARN] a quarantine incident could not be recorded\n[WARN] the journal is in use\n[WARN] the journal is in use\n"
        );
    }

    /// Re-review of #7, finding 3: a dry-run preview that would apply
    /// prints nothing in human mode — never `? rejected`.
    #[test]
    fn a_human_dry_run_preview_that_would_apply_is_silent() {
        let dir = Scratch::new("preview");
        let path = dir.0.join("p.txt");
        std::fs::write(&path, "one\n").expect("file");
        let tag = hashline::listing(&Rope::from("one\n"))[0]
            .split_once("  ")
            .map(|(r, _)| r.to_owned())
            .expect("a ref");
        let script =
            format!("@apply [{{\"op\":\"replace\",\"ref\":\"{tag}\",\"text\":\"ONE\"}}]\nQ\n");
        let session = Session::new(Some(StateDir::at(dir.0.join("state")))).dry_run(true);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let ok = run(
            session,
            &path,
            false,
            "mj ed --dry-run p.txt",
            script.as_bytes(),
            &mut out,
            &mut err,
        )
        .expect("runs");
        assert!(ok, "stderr: {}", String::from_utf8_lossy(&err));
        assert_eq!(String::from_utf8_lossy(&out), "");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "one\n");
    }
}
