// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>

//! The `mj` CLI surface, run as a real process with a controlled
//! environment: version identity, attribution, agent detection, the global
//! flags, `schema`/`describe`, and the headless adapter's handshake — the
//! M0.0 hello-only adapter, checked against the vendored `adapter_command.v1`
//! as the in-repo Touchstone equivalent.

#![expect(
    clippy::expect_used,
    reason = "test helpers fail loudly; clippy's test carve-out covers only #[test] bodies"
)]

use std::io::Write;
use std::process::{Command, Output, Stdio};

use serde_json::Value;

const MJ: &str = env!("CARGO_BIN_EXE_mj");

/// Runs `mj` with exactly the given environment (no inherited agent
/// variables from whatever harness runs the tests).
fn mj(args: &[&str], env: &[(&str, &str)], stdin: &str) -> Output {
    let mut child = Command::new(MJ)
        .args(args)
        .env_clear()
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("mj runs");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(stdin.as_bytes())
        .expect("stdin writes");
    child.wait_with_output().expect("mj finishes")
}

/// A scratch directory removed when dropped, on a failed assertion too.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "mj-cli-{name}-{}-{}",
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

fn json(out: &Output) -> Value {
    serde_json::from_slice(&out.stdout).expect("stdout is one JSON document")
}

fn lines(out: &Output) -> Vec<Value> {
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).expect("a JSON line"))
        .collect()
}

/// MJ-GER-0017 / MJ-GER-0019: the human banner, `--version --json`, and the
/// adapter `hello` agree on concept, codename, milestone and version.
#[test]
fn the_three_version_surfaces_agree() {
    let version = json(&mj(&["--version", "--json"], &[], ""));
    let data = &version["data"];
    let hello = &lines(&mj(&["--headless"], &[], "{\"command\":\"hello\"}\n"))[0]["data"];
    for key in ["concept", "codename", "milestone", "version"] {
        assert_eq!(data[key], hello[key], "{key}");
        assert!(data[key].as_str().is_some_and(|s| !s.is_empty()), "{key}");
    }
    let banner = data["banner"].as_str().expect("banner");
    for key in ["concept", "codename", "milestone", "version"] {
        assert!(
            banner.contains(data[key].as_str().expect("str")),
            "{banner} lacks {key}"
        );
    }
}

/// MJ-CON-0030: `--help` carries the URL and maintainer; `--version`
/// carries the maintainer line; `--json` carries metadata.maintainer and
/// metadata.website.
#[test]
fn help_and_version_carry_the_attribution() {
    let help = String::from_utf8(mj(&["--help"], &[], "").stdout).expect("utf-8");
    assert!(help.contains("Maintained by Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>"));
    assert!(help.contains("https://Majestic.SpacecraftSoftware.org/"));
    let version = json(&mj(&["--version", "--json"], &[], ""));
    assert_eq!(
        version["metadata"]["maintainer"],
        "Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>"
    );
    assert_eq!(
        version["metadata"]["website"],
        "https://Majestic.SpacecraftSoftware.org/"
    );
}

fn profile_of(env: &[(&str, &str)]) -> (Value, Value) {
    let out = json(&mj(&["describe", "--json"], env, ""));
    (
        out["data"]["profile"].clone(),
        out["metadata"]["invoking_agent"].clone(),
    )
}

/// MJ-CON-0022 / MJ-CON-0023: `AI_AGENT` and `AGENT` switch on presence
/// (any non-empty value), never on a specific value.
#[test]
fn ai_agent_and_agent_switch_on_presence() {
    assert_eq!(
        profile_of(&[("AI_AGENT", "claude-code_2-1-219_agent")]).0,
        "agent"
    );
    assert_eq!(profile_of(&[("AI_AGENT", "0")]).0, "agent");
    assert_eq!(profile_of(&[("AGENT", "x")]).0, "agent");
    assert_eq!(profile_of(&[("AI_AGENT", "")]).0, "none");
    assert_eq!(profile_of(&[]).0, "none");
}

/// MJ-CON-0024: `CI` counts only when neither `false` nor `0`.
#[test]
fn ci_counts_only_when_truthy() {
    assert_eq!(profile_of(&[("CI", "true")]).0, "ci");
    assert_eq!(profile_of(&[("CI", "1")]).0, "ci");
    assert_eq!(profile_of(&[("CI", "false")]).0, "none");
    assert_eq!(profile_of(&[("CI", "0")]).0, "none");
}

/// MJ-CON-0025: the informational tier is reported and changes nothing.
#[test]
fn the_informational_tier_is_reported_and_switches_nothing() {
    for (var, label) in [
        ("CLAUDECODE", "claude-code"),
        ("CURSOR_AGENT", "cursor"),
        ("GEMINI_CLI", "gemini-cli"),
    ] {
        let (profile, invoking) = profile_of(&[(var, "1")]);
        assert_eq!(profile, "none", "{var} switched the profile");
        assert_eq!(invoking, label, "{var}");
    }
}

/// MJ-CON-0027: `--format explore` never activates under an agent; it
/// falls back to json with a `[WARN]` on stderr.
#[test]
fn explore_falls_back_to_json_under_an_agent() {
    let out = mj(
        &["describe", "--format", "explore"],
        &[("AI_AGENT", "a")],
        "",
    );
    assert!(out.status.success());
    let _ = json(&out);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("TUI_FALLBACK") || stderr.contains("[WARN]"),
        "{stderr}"
    );
}

/// MJ-CON-0026 (partial): `--quiet` with `--verbose` is a usage error, and
/// a usage error is exit 2 with the structured object in machine mode.
#[test]
fn quiet_and_verbose_together_are_a_usage_error() {
    let out = mj(&["describe", "--json", "-q", "-v"], &[], "");
    assert_eq!(out.status.code(), Some(2));
    let err: Value = serde_json::from_slice(&out.stderr).expect("a JSON error object");
    assert_eq!(err["error"]["exit_code"], 2);
    assert_eq!(err["error"]["code"], "mj.usage");
}

#[test]
fn an_argument_with_a_control_character_is_refused() {
    let out = mj(&["describe", "--fields", "a\u{1b}b"], &[], "");
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn an_unavailable_format_is_a_usage_error() {
    assert_eq!(
        mj(&["describe", "--format", "yaml"], &[], "").status.code(),
        Some(2)
    );
}

/// MJ-CON-0028 (partial): `mj schema` is Draft 2020-12, in the Anthropic
/// shape by default and the provider wrappers on `--format`, listing every
/// exit code and runnable examples.
#[test]
fn schema_lists_tools_exit_codes_and_examples_in_every_shape() {
    for (format, key) in [
        ("json", "tools"),
        ("anthropic", "tools"),
        ("openai", "tools"),
        ("mcp", "tools"),
        ("gemini", "function_declarations"),
    ] {
        let doc = json(&mj(&["schema", "--format", format], &[], ""));
        let data = &doc["data"];
        assert_eq!(
            data["$schema"], "https://json-schema.org/draft/2020-12/schema",
            "{format}"
        );
        assert!(
            data[key].as_array().is_some_and(|t| t.len() >= 4),
            "{format}"
        );
        let codes: Vec<u64> = data["exit_codes"]
            .as_array()
            .expect("exit codes")
            .iter()
            .map(|c| c["code"].as_u64().expect("u64"))
            .collect();
        assert_eq!(codes, [0, 1, 2, 3, 4, 5], "{format}");
        for example in data["examples"].as_array().expect("examples") {
            assert!(
                example.as_str().is_some_and(|e| e.contains("mj ")),
                "{example}"
            );
        }
    }
    let one = json(&mj(&["schema", "describe", "--json"], &[], ""));
    assert_eq!(one["data"]["tools"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        mj(&["schema", "nope", "--json"], &[], "").status.code(),
        Some(3)
    );
}

/// Bare `mj describe` is the tool manifest.
#[test]
fn describe_is_the_manifest() {
    let doc = json(&mj(&["describe", "--json"], &[], ""));
    assert_eq!(doc["data"]["tool"], "mj");
    assert!(doc["data"]["capabilities"]["headless"].is_array());
}

/// The M0.0 hello-only adapter, against the vendored `adapter_command.v1`:
/// every response is a schema-valid wrapper, ids are echoed, unknown verbs
/// and malformed lines answer an `error_envelope.v1`, and `shutdown` ends
/// the session.
#[test]
fn the_headless_handshake_satisfies_the_contract() {
    let corpus = datum::Corpus::vendored().expect("corpus");
    let response = corpus
        .validator_for("adapter_command.v1.json#/$defs/response")
        .expect("response schema");
    let error_response = corpus
        .validator_for("adapter_command.v1.json#/$defs/error_response")
        .expect("error schema");
    let envelope = corpus
        .validator("error_envelope.v1")
        .expect("envelope schema");
    let request = corpus
        .validator("adapter_command.v1")
        .expect("request schema");

    let requests = [
        r#"{"id":1,"command":"hello"}"#,
        r#"{"id":"two","command":"version","params":{}}"#,
        r#"{"command":"capabilities"}"#,
        r#"{"id":4,"command":"search.find","params":{"pattern":"x"}}"#,
        r#"{"command":"shutdown"}"#,
    ];
    for line in requests {
        let doc: Value = serde_json::from_str(line).expect("json");
        request
            .check(&doc)
            .expect("our requests are valid requests");
    }
    let input = format!("{}\nnot json\n{}\n", requests[..4].join("\n"), requests[4]);
    let out = mj(&["--headless"], &[], &input);
    assert!(out.status.success());
    let replies = lines(&out);
    assert_eq!(replies.len(), 6, "one reply per request, then shutdown");

    for reply in &replies[..3] {
        response.check(reply).expect("a schema-valid success");
    }
    assert_eq!(replies[0]["id"], 1);
    assert_eq!(replies[1]["id"], "two");
    assert_eq!(replies[0]["data"]["declared"]["isolation_level"], "L1");
    for reply in &replies[3..5] {
        error_response
            .check(reply)
            .expect("a schema-valid error response");
        envelope
            .check(&reply["error"])
            .expect("an error_envelope.v1");
    }
    assert_eq!(replies[3]["id"], 4);
    assert_eq!(replies[3]["error"]["code"], "adapter.command.unsupported");
    assert_eq!(replies[4]["error"]["code"], "adapter.request.malformed");
    assert_eq!(replies[5]["data"]["ok"], true);
}

/// The identity is single-sourced: the codename and the milestone label
/// appear as literals only in `ident.rs`.
#[test]
fn the_identity_literals_live_only_in_ident() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for entry in std::fs::read_dir(&src).expect("src") {
        let path = entry.expect("entry").path();
        if path.file_name().is_some_and(|n| n == "ident.rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("reads");
        assert!(
            !text.contains("\"Lodestar\""),
            "{} names the codename",
            path.display()
        );
        assert!(
            !text.contains("\"C1\""),
            "{} names the concept",
            path.display()
        );
    }
}

/// Review of #5, finding 1: a parse-time usage error follows the same
/// cascade as every other failure — an agent, CI, or a machine `--format`
/// gets the structured error object, not just a literal `--json`.
#[test]
fn a_usage_error_follows_the_cascade() {
    for (args, env) in [
        (&["describe", "-q", "-v"][..], &[("AI_AGENT", "a")][..]),
        (&["describe", "-q", "-v"][..], &[("CI", "true")][..]),
        (&["--format", "jsonl", "describe", "-q", "-v"][..], &[][..]),
        (
            &["describe", "--fields", "a\u{1b}b"][..],
            &[("AI_AGENT", "a")][..],
        ),
    ] {
        let out = mj(args, env, "");
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let err: Value = serde_json::from_slice(&out.stderr).expect("a JSON error object");
        assert_eq!(err["error"]["code"], "mj.usage", "{args:?}");
    }
}

/// Review of #5, finding 2: a failed write to stdout is reported, not
/// swallowed.
#[cfg(target_os = "linux")]
#[test]
fn a_stdout_write_failure_reports_the_error_object() {
    let full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .expect("/dev/full");
    let out = Command::new(MJ)
        .args(["--version", "--json"])
        .env_clear()
        .stdout(full)
        .stderr(Stdio::piped())
        .output()
        .expect("runs");
    assert_eq!(out.status.code(), Some(1));
    let err: Value = serde_json::from_slice(&out.stderr).expect("a JSON error object");
    assert_eq!(err["error"]["code"], "mj.io");
}

/// Review of #5, finding 3: every sub-command's `--help` carries the
/// examples and the attribution.
#[test]
fn sub_command_help_carries_examples_and_attribution() {
    for sub in ["schema", "describe"] {
        let help = String::from_utf8(mj(&[sub, "--help"], &[], "").stdout).expect("utf-8");
        assert!(help.contains("EXAMPLES:"), "{sub}");
        assert!(help.contains("--json"), "{sub}");
        assert!(help.contains("Maintained by Mohamed Hammad"), "{sub}");
        assert!(
            help.contains("https://Majestic.SpacecraftSoftware.org/"),
            "{sub}"
        );
    }
}

/// Review of #5, findings 4 and 6: a line that is not UTF-8 is answered
/// and the session goes on; a request outside the frozen shape is
/// malformed, while a contract verb this build lacks is unsupported.
#[test]
fn the_headless_surface_holds_requests_to_the_frozen_shape() {
    let mut input = b"{\"command\":\"hello\"}\xff\n".to_vec();
    input.extend_from_slice(
        br#"{"id":1,"command":"version"}
{"command":"hello","params":"not an object"}
{"command":"hello","bogus":1}
{"id":1.5,"command":"hello"}
{"command":"not.a.verb"}
{"command":"search.find","params":{}}
"#,
    );
    let mut child = Command::new(MJ)
        .arg("--headless")
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("runs");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(&input)
        .expect("writes");
    let out = child.wait_with_output().expect("finishes");
    assert!(out.status.success());
    let replies = lines(&out);
    let codes: Vec<String> = replies
        .iter()
        .map(|r| r["error"]["code"].as_str().unwrap_or("ok").to_owned())
        .collect();
    assert_eq!(
        codes,
        [
            "adapter.request.malformed",
            "ok",
            "adapter.request.malformed",
            "adapter.request.malformed",
            "adapter.request.malformed",
            "adapter.request.malformed",
            "adapter.command.unsupported",
        ]
    );
    assert_eq!(replies[1]["id"], 1);
}

/// Review of #7, finding 6 (and its re-review): `mj schema` publishes
/// exactly the error codes the binary's source can emit — every emitted code
/// is listed, and every listed code is emitted somewhere.
#[test]
fn schema_lists_exactly_the_emitted_error_codes() {
    let doc = json(&mj(&["schema", "--json"], &[], ""));
    let listed: std::collections::BTreeSet<String> = doc["data"]["error_codes"]
        .as_array()
        .expect("error codes")
        .iter()
        .map(|c| c["code"].as_str().expect("code").to_owned())
        .collect();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let dirs = [
        root.join("src"),
        root.join("../crates/majestic-cli/src"),
        root.join("../crates/majestic-core/src"),
    ];
    let mut emitted = std::collections::BTreeSet::new();
    for dir in &dirs {
        for entry in std::fs::read_dir(dir).expect("source dir") {
            let path = entry.expect("entry").path();
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let mut text = std::fs::read_to_string(&path).expect("reads");
            // The list itself is not an emission site: cut its declaration.
            if let Some(start) = text.find("pub const ERROR_CODES") {
                let end = start + text[start..].find("];").expect("list ends");
                text.replace_range(start..end, "");
            }
            emitted.extend(codes_in(&text));
        }
    }
    let unlisted: Vec<&String> = emitted.difference(&listed).collect();
    let unemitted: Vec<&String> = listed.difference(&emitted).collect();
    assert!(
        unlisted.is_empty(),
        "emitted but not in mj schema: {unlisted:?}"
    );
    assert!(
        unemitted.is_empty(),
        "in mj schema but never emitted: {unemitted:?}"
    );
}

/// The error codes a source file introduces: a quoted dotted lowercase word
/// after `code:`, as the first argument of an `error(` or `refusal(` helper, or as the
/// first item of a `(code, ExitCode…)` tuple. Each part of a code starts
/// with a letter (`buffer.not_utf8`).
fn codes_in(text: &str) -> Vec<String> {
    let mut codes = Vec::new();
    for (i, _) in text.match_indices('"') {
        let rest = &text[i + 1..];
        let Some(end) = rest.find('"') else { continue };
        let word = &rest[..end];
        let dotted = word.contains('.')
            && word.split('.').all(|p| {
                p.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
                    && p.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            });
        let before = text[..i].trim_end();
        let introduced = before.ends_with("code:")
            || before.ends_with("error(")
            || before.ends_with("refusal(")
            || (before.ends_with('(')
                && rest[end + 1..]
                    .trim_start()
                    .strip_prefix(',')
                    .is_some_and(|after| after.trim_start().starts_with("ExitCode")));
        if dotted && introduced {
            codes.push(word.to_owned());
        }
    }
    codes
}

/// The vocabulary half of MJ-RES-0001: the binary's failure taxonomy is
/// exactly `failure_class.v1` — F0 through F7, no more, no fewer. The
/// classification half is the envelope tests: every error and every
/// degraded-mode notice carries exactly one class from that enum
/// (`agent_path.rs::degraded_mode_notices_answer_the_frozen_envelope`).
#[test]
fn the_failure_classes_are_exactly_the_frozen_taxonomy() {
    let corpus = datum::Corpus::vendored().expect("corpus");
    let frozen: Vec<&str> = corpus.schema("failure_class.v1").expect("failure_class.v1")["enum"]
        .as_array()
        .expect("an enum")
        .iter()
        .map(|v| v.as_str().expect("a class"))
        .collect();
    let ours: Vec<&str> = majestic_cli::exit::FailureClass::ALL
        .iter()
        .map(|c| c.as_str())
        .collect();
    assert_eq!(ours, frozen);
}

/// The error half of MJ-RES-0010: command-line refusals, headless errors and
/// `mj ed` transcript errors carry the one `error_envelope.v1` shape, which
/// also pins each one's class to the frozen F0–F7 enum. The degraded-mode
/// notices are `agent_path.rs::degraded_mode_notices_answer_the_frozen_envelope`.
/// A stale or rejected hashline set is not an error but an answer in the
/// Frozen `hashline.v1` refusal shape (`rejected`, with the current refs).
#[test]
fn every_error_surface_answers_the_frozen_envelope() {
    let corpus = datum::Corpus::vendored().expect("corpus");
    let envelope = corpus
        .validator("error_envelope.v1")
        .expect("envelope schema");
    let scratch = Scratch::new("envelope");
    let scratch = &scratch.0;
    let state = scratch.join("state").display().to_string();
    let dir = scratch.display().to_string();
    let mut errors = Vec::new();
    // The command line: a usage error, an unavailable format, an unknown
    // schema name, a refused doctor, a file mj ed cannot open.
    for (args, env) in [
        (&["describe", "-q", "-v", "--json"][..], &[][..]),
        (&["describe", "--format", "yaml"][..], &[][..]),
        (&["schema", "nope", "--json"][..], &[][..]),
        (&["doctor", "--json"][..], &[][..]),
        (
            &["ed", "--json", dir.as_str()][..],
            &[("MAJESTIC_STATE_DIR", state.as_str())][..],
        ),
    ] {
        let out = mj(args, env, "");
        assert_ne!(out.status.code(), Some(0), "{args:?}");
        let body: Value = serde_json::from_slice(&out.stderr).expect("an error object");
        errors.push((format!("{args:?}"), body["error"].clone()));
    }
    // The headless surface and an mj ed transcript.
    let headless = mj(
        &["--headless"],
        &[("MAJESTIC_STATE_DIR", state.as_str())],
        "{\"command\":\"buffer.text\",\"params\":{\"buffer_id\":\"b9\"}}\nnot json\n",
    );
    for line in String::from_utf8_lossy(&headless.stdout).lines() {
        let reply: Value = serde_json::from_str(line).expect("a reply");
        errors.push((line.to_owned(), reply["error"].clone()));
    }
    let file = scratch.join("e.txt");
    std::fs::write(&file, "x\n").expect("file");
    let transcript = mj(
        &["ed", "--json", file.to_str().expect("utf-8 path")],
        &[("MAJESTIC_STATE_DIR", state.as_str())],
        "zz\n@apply nope\nQ\n",
    );
    for line in String::from_utf8_lossy(&transcript.stdout).lines() {
        let reply: Value = serde_json::from_str(line).expect("a transcript line");
        if reply["ok"] == false {
            errors.push((line.to_owned(), reply["error"].clone()));
        }
    }
    assert!(errors.len() >= 9, "{errors:?}");
    for (source, error) in &errors {
        assert!(error.is_object(), "{source}: no error object");
        if let Err(why) = envelope.check(error) {
            panic!("{source}: {error} breaks error_envelope.v1: {why:?}");
        }
    }
}
