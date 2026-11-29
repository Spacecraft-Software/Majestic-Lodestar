// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>

//! The M0 agent editing path as real processes: the headless buffer verbs,
//! the kill-after-ack test (SIGKILL right after an acknowledged edit; a
//! fresh process recovers it), `mj ed`, and `mj doctor`.

#![expect(
    clippy::expect_used,
    reason = "test helpers fail loudly; clippy's test carve-out covers only #[test] bodies"
)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};

use serde_json::{Value, json};

const MJ: &str = env!("CARGO_BIN_EXE_mj");

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "mj-agent-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("scratch");
        Self(dir)
    }

    fn file(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, text).expect("write");
        path
    }

    fn state(&self) -> String {
        self.0.join("state").display().to_string()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A live `mj --headless` with a hermetic state directory.
struct Headless {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Headless {
    fn start(state: &str) -> Self {
        Self::start_with(state, &[])
    }

    fn start_with(state: &str, flags: &[&str]) -> Self {
        let mut child = Command::new(MJ)
            .arg("--headless")
            .args(flags)
            .env_clear()
            .env("MAJESTIC_STATE_DIR", state)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("mj runs");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        Self {
            child,
            stdin,
            stdout,
        }
    }

    fn call(&mut self, command: &str, params: &Value) -> Value {
        let line = json!({"command": command, "params": params}).to_string();
        writeln!(self.stdin, "{line}").expect("request writes");
        self.stdin.flush().expect("flushes");
        let mut reply = String::new();
        self.stdout.read_line(&mut reply).expect("reply reads");
        serde_json::from_str(&reply).expect("one JSON reply")
    }

    fn kill(mut self) {
        // SIGKILL on Unix: no destructor, no flush, no chance to clean up.
        self.child.kill().expect("killed");
        let _ = self.child.wait();
    }
}

fn tag_of(text: &str) -> String {
    blake3::hash(text.as_bytes()).to_hex()[..12].to_string()
}

/// MJ-STR-0006 / MJ-STR-0007, as processes: every edit acknowledged before
/// a SIGKILL is recovered by the next process; nothing acknowledged is lost.
#[test]
fn an_acknowledged_edit_survives_sigkill() {
    let dir = Scratch::new("kill");
    let path = dir.file("notes.txt", "one\ntwo\n");
    let mut mj = Headless::start(&dir.state());
    let opened = mj.call("buffer.open", &json!({"path": path}));
    let id = opened["data"]["buffer_id"]
        .as_str()
        .expect("buffer id")
        .to_owned();
    let mut line_two = "two".to_owned();
    for k in 0..5 {
        let next = format!("two-{k}");
        let ack = mj.call(
            "edit.apply",
            &json!({"buffer_id": id, "ops": [{"op": "replace", "ref": format!("2:{}", tag_of(&line_two)), "text": next}]}),
        );
        assert_eq!(ack["data"]["ok"], true, "{ack}");
        assert_eq!(ack["data"]["journaled"], true, "{ack}");
        line_two = next;
    }
    mj.kill();
    assert_eq!(
        fs::read_to_string(&path).expect("read"),
        "one\ntwo\n",
        "never saved"
    );

    let mut fresh = Headless::start(&dir.state());
    let reopened = fresh.call("buffer.open", &json!({"path": path}));
    assert_eq!(reopened["data"]["replayed"], 5, "{reopened}");
    let id = reopened["data"]["buffer_id"]
        .as_str()
        .expect("id")
        .to_owned();
    let text = fresh.call("buffer.text", &json!({"buffer_id": id}));
    assert_eq!(text["data"]["text"], "one\ntwo-4\n");
    let status = fresh.call("recover.status", &json!({}));
    assert_eq!(status["data"]["state"], "recovered");
    assert_eq!(status["data"]["lost_keystrokes"], 0);
    fresh.kill();
}

#[test]
fn the_headless_buffer_verbs_round_trip() {
    let dir = Scratch::new("verbs");
    let path = dir.file("a.txt", "a\nb");
    let mut mj = Headless::start(&dir.state());
    let id = mj.call("buffer.open", &json!({"path": path}))["data"]["buffer_id"]
        .as_str()
        .expect("id")
        .to_owned();
    let tag = mj.call("hashline.tag", &json!({"buffer_id": id, "line": 2}));
    assert_eq!(tag["data"]["ref"], format!("2:{}", tag_of("b")));
    let dry = mj.call(
        "edit.apply",
        &json!({"buffer_id": id, "dry_run": true, "ops": [{"op": "insert_after", "ref": tag["data"]["ref"], "text": "c"}]}),
    );
    assert_eq!(dry["data"]["would_apply"], true);
    assert_eq!(
        mj.call("buffer.text", &json!({"buffer_id": id}))["data"]["text"],
        "a\nb",
        "a dry run changes nothing"
    );
    let applied = mj.call(
        "hashline.apply",
        &json!({"buffer_id": id, "ops": [{"op": "insert_after", "ref": tag["data"]["ref"], "text": "c"}]}),
    );
    assert_eq!(applied["data"]["ok"], true);
    let stale = mj.call(
        "edit.apply",
        &json!({"buffer_id": id, "ops": [{"op": "delete", "ref": format!("2:{}", tag_of("x"))}]}),
    );
    assert_eq!(stale["data"]["rejected"], true);
    assert_eq!(stale["data"]["reason"], "stale");
    let undo = mj.call("undo", &json!({"buffer_id": id}));
    assert_eq!(undo["data"]["ok"], true);
    let redo = mj.call("redo", &json!({"buffer_id": id}));
    assert_eq!(redo["data"]["snapshot"]["generation"], 3);
    let saved = mj.call("buffer.save", &json!({"buffer_id": id}));
    assert_eq!(saved["data"]["ok"], true);
    assert_eq!(fs::read_to_string(&path).expect("read"), "a\nb\nc");
    let unknown = mj.call("buffer.text", &json!({"buffer_id": "nope"}));
    assert_eq!(unknown["error"]["code"], "buffer.unknown");
    let scratch = mj.call("buffer.open", &json!({"content": "x\n"}));
    assert_eq!(scratch["data"]["journaled"], false);
    let _ = mj.call("shutdown", &json!({}));
}

fn ed(path: &Path, state: &str, script: &str, json_mode: bool) -> Output {
    let mut args = vec!["ed"];
    if json_mode {
        args.push("--json");
    }
    let p = path.display().to_string();
    args.push(&p);
    let mut child = Command::new(MJ)
        .args(&args)
        .env_clear()
        .env("MAJESTIC_STATE_DIR", state)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("mj ed runs");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(script.as_bytes())
        .expect("script writes");
    child.wait_with_output().expect("finishes")
}

/// MJ-SCR-0001 / MJ-CON-0002: the minimal Scribe — open, tagged read,
/// hashline apply, save, and a JSON transcript — over the headless verbs.
#[test]
fn mj_ed_round_trips_a_tagged_edit() {
    let dir = Scratch::new("ed");
    let path = dir.file("e.txt", "alpha\nbeta\n");
    let script = format!(
        "@tags\n@apply [{{\"op\":\"replace\",\"ref\":\"2:{}\",\"text\":\"BETA\"}}]\nw\nq\n",
        tag_of("beta")
    );
    let out = ed(&path, &dir.state(), &script, true);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let lines: Vec<Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).expect("transcript line"))
        .collect();
    assert_eq!(lines[0]["command"], "open");
    assert_eq!(
        lines[1]["data"]["listing"][1],
        format!("2:{}  beta", tag_of("beta"))
    );
    assert_eq!(lines[2]["data"]["ok"], true);
    assert_eq!(lines[3]["data"]["ok"], true);
    assert_eq!(fs::read_to_string(&path).expect("read"), "alpha\nBETA\n");
}

#[test]
fn mj_ed_refuses_to_quit_with_unsaved_changes_once() {
    let dir = Scratch::new("ed-quit");
    let path = dir.file("f.txt", "x\n");
    let script = format!(
        "@apply [{{\"op\":\"replace\",\"ref\":\"1:{}\",\"text\":\"y\"}}]\nq\nq\n",
        tag_of("x")
    );
    let out = ed(&path, &dir.state(), &script, false);
    assert_eq!(
        out.status.code(),
        Some(1),
        "the refused q is a failed command"
    );
    // A piped stdout is machine mode by the cascade: the refusal is a
    // transcript line, and the second q quits.
    let lines: Vec<Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).expect("transcript line"))
        .collect();
    assert_eq!(lines[2]["ok"], false);
    assert_eq!(lines[2]["error"]["code"], "ed.buffer.unsaved");
    assert_eq!(lines[3]["data"]["quit"], true);
    assert_eq!(
        fs::read_to_string(&path).expect("read"),
        "x\n",
        "nothing written"
    );
}

/// `@` and more text is never a one-character buffer name (PRD #1
/// v1.75.1: Vim runs `:@Tags` and `:@ tags` as register `t`), and text
/// after a command that takes none is refused, never ignored: `ed`'s
/// `w FILE` writes to FILE, so running it as a bare `w` would re-mean it.
#[test]
fn mj_ed_refuses_text_it_would_otherwise_ignore() {
    let dir = Scratch::new("ed-trailing");
    let path = dir.file("f.txt", "x\n");
    let other = path.with_file_name("other.txt");
    let script = format!(
        "@Tags\n@ tags\n@tags x\nw {}\nq x\n,p\n\
         @apply [{{\"op\":\"replace\",\"ref\":\"1:{}\",\"text\":\"y\"}}]\nq\nq x\nq\nQ\n",
        other.display(),
        tag_of("x")
    );
    let out = ed(&path, &dir.state(), &script, true);
    let lines: Vec<Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).expect("transcript line"))
        .collect();
    let refused = |i: usize, code: &str, why: &str| {
        assert_eq!(lines[i]["ok"], false, "{why}");
        assert_eq!(lines[i]["error"]["code"], code, "{why}");
    };
    refused(1, "ed.command.unknown", "@Tags is not register t");
    refused(2, "ed.command.unknown", "@ tags is not register t");
    refused(3, "ed.command.unknown", "@tags takes no argument");
    refused(4, "ed.command.unknown", "ed's w FILE writes to FILE");
    assert!(!other.exists(), "w FILE wrote nothing");
    refused(5, "ed.command.unknown", "q takes no argument");
    assert_eq!(lines[6]["data"]["text"], "x\n", "the session ran on");
    refused(8, "ed.buffer.unsaved", "q warns once");
    refused(9, "ed.command.unknown", "q x is not q");
    refused(10, "ed.buffer.unsaved", "so the next q warns again");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        fs::read_to_string(&path).expect("read"),
        "x\n",
        "nothing written"
    );
}

fn doctor(state: &str) -> (Option<i32>, Value) {
    let out = Command::new(MJ)
        .args(["doctor", "--json"])
        .env_clear()
        .env("MAJESTIC_STATE_DIR", state)
        .output()
        .expect("doctor runs");
    (
        out.status.code(),
        serde_json::from_slice(&out.stdout).expect("one envelope"),
    )
}

/// `mj doctor`: ok on a clean state directory; attention once a journal is
/// set aside, and it never repairs what it inspects.
#[test]
fn mj_doctor_reports_and_never_repairs() {
    let dir = Scratch::new("doctor");
    let path = dir.file("g.txt", "one\n");
    let (code, report) = doctor(&dir.state());
    assert_eq!(
        (code, report["data"]["verdict"].as_str()),
        (Some(0), Some("ok"))
    );

    let mut mj = Headless::start(&dir.state());
    let id = mj.call("buffer.open", &json!({"path": path}))["data"]["buffer_id"]
        .as_str()
        .expect("id")
        .to_owned();
    let _ = mj.call(
        "edit.apply",
        &json!({"buffer_id": id, "ops": [{"op": "replace", "ref": format!("1:{}", tag_of("one")), "text": "uno"}]}),
    );
    mj.kill();
    let (code, report) = doctor(&dir.state());
    assert_eq!(code, Some(0), "{report}");
    assert_eq!(report["data"]["journals"][0]["steps"], 1);

    // The file changes on disk under the unsaved journal: the next open
    // sets the journal aside, and the doctor says so.
    fs::write(&path, "changed elsewhere\n").expect("write");
    let mut mj = Headless::start(&dir.state());
    let _ = mj.call("buffer.open", &json!({"path": path}));
    mj.kill();
    let (code, report) = doctor(&dir.state());
    assert_eq!(code, Some(1), "{report}");
    assert_eq!(report["data"]["verdict"], "attention");
    assert_eq!(report["data"]["quarantined_journals"], 1);
    assert_eq!(report["data"]["ledger"]["counts"]["quarantine"], 1);
}

/// Review of #7, finding 1: one file, one buffer — a second open of the
/// same path answers the open buffer, so two copies never share a journal.
#[test]
fn opening_a_file_twice_answers_the_open_buffer() {
    let dir = Scratch::new("twice");
    let path = dir.file("t.txt", "one\ntwo");
    let mut mj = Headless::start(&dir.state());
    let first = mj.call("buffer.open", &json!({"path": path}));
    let id = first["data"]["buffer_id"].as_str().expect("id").to_owned();
    let _ = mj.call(
        "edit.apply",
        &json!({"buffer_id": id, "ops": [{"op": "replace", "ref": format!("2:{}", tag_of("two")), "text": "TWO"}]}),
    );
    let second = mj.call("buffer.open", &json!({"path": path}));
    assert_eq!(second["data"]["buffer_id"], id.as_str());
    assert_eq!(second["data"]["already_open"], true);
    assert_eq!(second["data"]["snapshot"]["generation"], 1);
    let _ = mj.call(
        "edit.apply",
        &json!({"buffer_id": id, "ops": [{"op": "replace", "ref": format!("1:{}", tag_of("one")), "text": "ONE"}]}),
    );
    mj.kill();
    let mut fresh = Headless::start(&dir.state());
    let reopened = fresh.call("buffer.open", &json!({"path": path}));
    assert_eq!(reopened["data"]["replayed"], 2, "{reopened}");
    assert_eq!(reopened["data"]["recovery"], "clean");
    let id = reopened["data"]["buffer_id"]
        .as_str()
        .expect("id")
        .to_owned();
    assert_eq!(
        fresh.call("buffer.text", &json!({"buffer_id": id}))["data"]["text"],
        "ONE\nTWO"
    );
    fresh.kill();
}

/// Review of #7, finding 2: `mj ed --dry-run` previews; it writes and
/// journals nothing.
#[test]
fn mj_ed_dry_run_writes_nothing() {
    let dir = Scratch::new("ed-dry");
    let path = dir.file("d.txt", "one\n");
    let script = format!(
        "@apply [{{\"op\":\"replace\",\"ref\":\"1:{}\",\"text\":\"CHANGED\"}}]\nw\nq\n",
        tag_of("one")
    );
    let mut child = Command::new(MJ)
        .args(["ed", "--dry-run", "--json"])
        .arg(&path)
        .env_clear()
        .env("MAJESTIC_STATE_DIR", dir.state())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("runs");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(script.as_bytes())
        .expect("writes");
    let out = child.wait_with_output().expect("finishes");
    let lines: Vec<Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).expect("transcript line"))
        .collect();
    assert_eq!(lines[1]["data"]["would_apply"], true);
    assert_eq!(lines[2]["data"]["written"], false);
    assert_eq!(fs::read_to_string(&path).expect("read"), "one\n");
    let mut mj = Headless::start(&dir.state());
    let reopened = mj.call("buffer.open", &json!({"path": path}));
    assert_eq!(reopened["data"]["replayed"], 0, "nothing was journaled");
    mj.kill();
}

/// Review of #7, finding 3: a device or a FIFO is refused at once, never
/// read or blocked on.
#[cfg(target_os = "linux")]
#[test]
fn non_regular_files_are_refused_without_blocking() {
    let dir = Scratch::new("special");
    let mut mj = Headless::start(&dir.state());
    let zero = mj.call("buffer.open", &json!({"path": "/dev/zero"}));
    assert_eq!(zero["error"]["code"], "buffer.not_regular", "{zero}");
    assert!(
        zero["error"]["hint"]
            .as_str()
            .is_some_and(|h| h.contains("/dev/zero"))
    );
    let fifo = dir.0.join("fifo");
    if Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .is_ok_and(|s| s.success())
    {
        let answer = mj.call("buffer.open", &json!({"path": fifo}));
        assert_eq!(answer["error"]["code"], "buffer.not_regular", "{answer}");
    }
    let dir_open = mj.call("buffer.open", &json!({"path": dir.0}));
    assert_eq!(dir_open["error"]["code"], "buffer.not_regular");
    mj.kill();
}

/// Review of #7, findings 4, 7 and 9: the dry run carries the pinned
/// `diff`; an op member outside its schema branch is malformed; a scratch
/// buffer's list entry omits `path` rather than nulling it.
#[test]
fn dry_run_diffs_strict_ops_and_no_nulls() {
    let dir = Scratch::new("shapes");
    let path = dir.file("s.txt", "a\n");
    let mut mj = Headless::start(&dir.state());
    let id = mj.call("buffer.open", &json!({"path": path}))["data"]["buffer_id"]
        .as_str()
        .expect("id")
        .to_owned();
    let dry = mj.call(
        "edit.apply",
        &json!({"buffer_id": id, "dry_run": true, "ops": [{"op": "replace", "ref": format!("1:{}", tag_of("a")), "text": "b"}]}),
    );
    let diff = dry["data"]["diff"].as_array().expect("a diff");
    assert_eq!(diff[0]["removed"], "a\n");
    assert_eq!(diff[0]["inserted"], "b\n");
    let stray = mj.call(
        "edit.apply",
        &json!({"buffer_id": id, "ops": [{"op": "delete", "ref": format!("1:{}", tag_of("a")), "col_range": [0, 1]}]}),
    );
    assert_eq!(stray["error"]["code"], "hashline.ref.malformed", "{stray}");
    let _ = mj.call("buffer.open", &json!({"content": "x"}));
    let list = mj.call("buffer.list", &json!({}));
    for entry in list["data"]["buffers"].as_array().expect("buffers") {
        assert!(
            !entry
                .as_object()
                .expect("object")
                .values()
                .any(Value::is_null),
            "{entry}"
        );
    }
    mj.kill();
}

/// Review of #7, finding 5: with no state directory, a file is refused
/// rather than journaled to a shared guess.
#[test]
fn no_state_directory_refuses_files() {
    let dir = Scratch::new("nostate");
    let path = dir.file("n.txt", "x\n");
    let mut child = Command::new(MJ)
        .arg("--headless")
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("runs");
    let request = format!(
        "{}\n{}\n",
        json!({"command": "buffer.open", "params": {"path": path}}),
        json!({"command": "buffer.open", "params": {"content": "fine"}})
    );
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(request.as_bytes())
        .expect("writes");
    let out = child.wait_with_output().expect("finishes");
    let replies: Vec<Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).expect("reply"))
        .collect();
    assert_eq!(replies[0]["error"]["code"], "mj.state.unresolved");
    assert_eq!(
        replies[1]["data"]["journaled"], false,
        "scratch still works"
    );
    let doctor = Command::new(MJ)
        .args(["doctor", "--json"])
        .env_clear()
        .output()
        .expect("runs");
    assert_eq!(doctor.status.code(), Some(2));
}

/// Review of #7, finding 8: a transcript that cannot be written is a failed
/// run, not a silent success.
#[cfg(target_os = "linux")]
#[test]
fn mj_ed_reports_a_failed_transcript() {
    let dir = Scratch::new("full");
    let path = dir.file("f.txt", "x\n");
    let full = fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .expect("/dev/full");
    let mut child = Command::new(MJ)
        .args(["ed", "--json"])
        .arg(&path)
        .env_clear()
        .env("MAJESTIC_STATE_DIR", dir.state())
        .stdin(Stdio::piped())
        .stdout(full)
        .stderr(Stdio::piped())
        .spawn()
        .expect("runs");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(b"@tags\nq\n")
        .expect("writes");
    let out = child.wait_with_output().expect("finishes");
    assert_eq!(out.status.code(), Some(1));
    let err: Value = serde_json::from_slice(&out.stderr).expect("an error object");
    assert_eq!(err["error"]["code"], "mj.io");
}

/// ed's letters keep ed's meaning (`h` explains the last error; `p` alone
/// is the current line in ed, so it is refused until addresses arrive at
/// M1; `t` is ed's copy and is not a Majestic command); Majestic's own
/// commands carry `@`; a file that cannot be opened exits 2 (MJ-SCR-0021).
#[test]
fn ed_letters_keep_their_ed_meaning() {
    // PRD #1 §6.10 command naming (MJ-SCR-0026..0028): an ed letter is never
    // redefined, a lineage command not shipped yet is refused, and the only
    // Majestic commands are the closed `@` set.
    let dir = Scratch::new("ed-letters");
    // Two lines, so `,p` (the whole buffer) differs from ed's `.p`.
    let path = dir.file("l.txt", "x\nz\n");
    let script = "t\nh\np\n\n,p\n@tags\n@redo\n@a\n@nosuch\nQ\n";
    let out = ed(&path, &dir.state(), script, true);
    let lines: Vec<Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).expect("transcript line"))
        .collect();
    let refused = |i: usize, why: &str| {
        assert_eq!(lines[i]["ok"], false, "{why}");
        assert_eq!(lines[i]["error"]["code"], "ed.command.unknown", "{why}");
    };
    refused(1, "t is ed's copy, not a Majestic command");
    assert_eq!(
        lines[2]["data"]["last_error"], "unknown command `t`",
        "h explains it"
    );
    refused(3, "p alone (ed's .p) waits for addresses");
    refused(4, "an empty line (ed's .+1p) waits for addresses");
    assert_eq!(lines[3]["error"]["exit_code"], 1, "a command error exits 1");
    assert_eq!(lines[5]["data"]["text"], "x\nz\n", ",p is the whole buffer");
    assert_eq!(
        lines[6]["data"]["listing"][0],
        format!("1:{}  x", tag_of("x"))
    );
    refused(7, "redo is Vim's spelling; @redo is outside the closed set");
    refused(8, "@a is ex's execute-buffer, not shipped at M0");
    refused(9, "an @ name outside the closed set");
    assert_eq!(out.status.code(), Some(1));

    // `redo` is Vim's `:redo`: it puts back what `u` took.
    let script = format!(
        "@apply [{{\"op\":\"replace\",\"ref\":\"1:{}\",\"text\":\"y\"}}]\nu\n,p\nredo\n,p\nQ\n",
        tag_of("x")
    );
    let out = ed(&path, &dir.state(), &script, true);
    let lines: Vec<Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).expect("transcript line"))
        .collect();
    assert_eq!(lines[3]["data"]["text"], "x\nz\n", "u undid the replace");
    assert_eq!(lines[4]["ok"], true, "redo is a command");
    assert_eq!(lines[5]["data"]["text"], "y\nz\n", "redo put it back");
    assert_eq!(out.status.code(), Some(0));

    // `w` refuses to write over a change made on disk; `w!` is ex's
    // forced write and does. A file of its own: the runs above left
    // unsaved steps in l.txt's journal for the next open to recover.
    let path = dir.file("w.txt", "x\nz\n");
    let mut child = Command::new(MJ)
        .args(["ed", "--json"])
        .arg(&path)
        .env_clear()
        .env("MAJESTIC_STATE_DIR", dir.state())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("mj ed runs");
    let mut stdin = child.stdin.take().expect("stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout"));
    let mut reply = |stdin: &mut ChildStdin, command: &str| -> Value {
        if !command.is_empty() {
            writeln!(stdin, "{command}").expect("command writes");
            stdin.flush().expect("flush");
        }
        let mut line = String::new();
        stdout.read_line(&mut line).expect("transcript line");
        serde_json::from_str(&line).expect("JSON line")
    };
    assert_eq!(reply(&mut stdin, "")["command"], "open");
    let edit = format!(
        "@apply [{{\"op\":\"replace\",\"ref\":\"1:{}\",\"text\":\"w\"}}]",
        tag_of("x")
    );
    assert_eq!(
        reply(&mut stdin, &edit)["data"]["ok"],
        true,
        "the edit applied"
    );
    fs::write(&path, "disk\n").expect("someone else writes the file");
    let w = reply(&mut stdin, "w");
    assert_eq!(w["error"]["code"], "buffer.changed_on_disk", "w: {w}");
    assert_eq!(fs::read_to_string(&path).expect("read"), "disk\n");
    assert_eq!(reply(&mut stdin, "w!")["ok"], true);
    assert_eq!(fs::read_to_string(&path).expect("read"), "w\nz\n");
    writeln!(stdin, "Q").expect("Q");
    drop(stdin);
    assert_eq!(
        child.wait().expect("exits").code(),
        Some(1),
        "the refused w"
    );

    let missing_dir = dir.0.join("no-such-dir").join("f.txt");
    let fifo_like = ed(&dir.0, &dir.state(), "Q\n", true);
    assert_eq!(
        fifo_like.status.code(),
        Some(2),
        "a directory cannot be opened: exit 2"
    );
    let _ = missing_dir;
}

/// Every file under `dir` with its bytes, for "nothing changed" checks.
fn tree(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = fs::read_dir(&d) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                out.push((path.clone(), fs::read(&path).unwrap_or_default()));
            }
        }
    }
    out.sort();
    out
}

/// Re-review of #7, finding 1, across processes: a second editor of a file
/// runs unjournaled, and its save leaves the first editor's journal — and
/// the acknowledged edit in it — intact.
#[test]
fn a_second_process_never_truncates_the_first_ones_journal() {
    let dir = Scratch::new("two-procs");
    let path = dir.file("f.txt", "one\ntwo\n");
    let mut a = Headless::start(&dir.state());
    let ida = a.call("buffer.open", &json!({"path": path}))["data"]["buffer_id"]
        .as_str()
        .expect("id")
        .to_owned();
    let ack = a.call(
        "edit.apply",
        &json!({"buffer_id": ida, "ops": [{"op": "replace", "ref": format!("2:{}", tag_of("two")), "text": "TWO"}]}),
    );
    assert_eq!(ack["data"]["journaled"], true, "{ack}");
    let journals = || tree(&PathBuf::from(dir.state()).join("journal"));
    let before = journals();
    let mut b = Headless::start(&dir.state());
    let opened = b.call("buffer.open", &json!({"path": path}));
    assert_eq!(opened["data"]["journaled"], false, "{opened}");
    let idb = opened["data"]["buffer_id"].as_str().expect("id").to_owned();
    let saved = b.call("buffer.save", &json!({"buffer_id": idb}));
    assert_eq!(saved["data"]["ok"], true, "{saved}");
    assert_eq!(
        journals(),
        before,
        "the second editor's save left the journal alone"
    );
    a.kill();
    b.kill();
    let mut fresh = Headless::start(&dir.state());
    let reopened = fresh.call("buffer.open", &json!({"path": path}));
    assert_eq!(reopened["data"]["replayed"], 1, "{reopened}");
    fresh.kill();
}

/// Re-review of #7, finding 2: under `--dry-run`, `u` previews; it never
/// journals an undo of a previous session's acknowledged edit.
#[test]
fn mj_ed_dry_run_undo_journals_nothing() {
    let dir = Scratch::new("dry-undo");
    let path = dir.file("u.txt", "one\n");
    let mut mj = Headless::start(&dir.state());
    let id = mj.call("buffer.open", &json!({"path": path}))["data"]["buffer_id"]
        .as_str()
        .expect("id")
        .to_owned();
    let _ = mj.call(
        "edit.apply",
        &json!({"buffer_id": id, "ops": [{"op": "replace", "ref": format!("1:{}", tag_of("one")), "text": "ONE"}]}),
    );
    mj.kill();
    let state = PathBuf::from(dir.state());
    let before = tree(&state);
    let mut child = Command::new(MJ)
        .args(["ed", "--dry-run", "--json"])
        .arg(&path)
        .env_clear()
        .env("MAJESTIC_STATE_DIR", dir.state())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("runs");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(b"u\nQ\n")
        .expect("writes");
    let out = child.wait_with_output().expect("finishes");
    let lines: Vec<Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).expect("transcript line"))
        .collect();
    assert_eq!(lines[0]["data"]["dry_run"], true);
    assert_eq!(
        lines[0]["data"]["replayed"], 1,
        "the preview shows the recovered edit"
    );
    assert_eq!(lines[1]["data"]["would_apply"], true, "{}", lines[1]);
    assert_eq!(lines[1]["data"]["diff"][0]["inserted"], "one\n");
    assert_eq!(
        tree(&state),
        before,
        "a dry run changes nothing in the state directory"
    );
    let mut real = Headless::start(&dir.state());
    let reopened = real.call("buffer.open", &json!({"path": path}));
    assert_eq!(
        reopened["data"]["replayed"], 1,
        "the edit alone, no undo: {reopened}"
    );
    real.kill();
}

/// The `--dry-run` flag binds the headless surface too: every verb
/// previews, and neither the file nor the state directory changes.
#[test]
fn headless_dry_run_changes_nothing() {
    let dir = Scratch::new("dry-headless");
    let path = dir.file("h.txt", "a\n");
    let mut mj = Headless::start_with(&dir.state(), &["--dry-run"]);
    let opened = mj.call("buffer.open", &json!({"path": path}));
    assert_eq!(opened["data"]["dry_run"], true, "{opened}");
    let id = opened["data"]["buffer_id"].as_str().expect("id").to_owned();
    let edit = mj.call(
        "edit.apply",
        &json!({"buffer_id": id, "ops": [{"op": "replace", "ref": format!("1:{}", tag_of("a")), "text": "b"}]}),
    );
    assert_eq!(edit["data"]["would_apply"], true, "{edit}");
    let undo = mj.call("undo", &json!({"buffer_id": id}));
    assert_eq!(
        undo["data"]["would_apply"], false,
        "nothing to undo: {undo}"
    );
    let save = mj.call("buffer.save", &json!({"buffer_id": id, "force": true}));
    assert_eq!(save["data"]["would_write"], true, "{save}");
    mj.kill();
    assert_eq!(fs::read_to_string(&path).expect("read"), "a\n");
    assert!(
        tree(&PathBuf::from(dir.state())).is_empty(),
        "no journal, lock or ledger"
    );
}

/// A dry-run open of a file whose journal has a torn tail repairs nothing:
/// the journal keeps its bytes, and the answer says what a real open would
/// find.
#[test]
fn a_dry_run_open_repairs_nothing() {
    let dir = Scratch::new("dry-torn");
    let path = dir.file("t.txt", "x\n");
    let mut mj = Headless::start(&dir.state());
    let id = mj.call("buffer.open", &json!({"path": path}))["data"]["buffer_id"]
        .as_str()
        .expect("id")
        .to_owned();
    let _ = mj.call(
        "edit.apply",
        &json!({"buffer_id": id, "ops": [{"op": "replace", "ref": format!("1:{}", tag_of("x")), "text": "y"}]}),
    );
    mj.kill();
    let state = PathBuf::from(dir.state());
    let journal = tree(&state.join("journal"))
        .into_iter()
        .map(|(p, _)| p)
        .find(|p| p.extension().is_some_and(|e| e == "mjjournal"))
        .expect("a journal");
    // A torn tail: the first bytes of a record that never finished.
    let mut f = fs::OpenOptions::new()
        .append(true)
        .open(&journal)
        .expect("journal");
    f.write_all(&[0x52, 0x00, 0x00]).expect("tear");
    drop(f);
    let before = tree(&state);
    let mut dry = Headless::start_with(&dir.state(), &["--dry-run"]);
    let opened = dry.call("buffer.open", &json!({"path": path}));
    dry.kill();
    assert_eq!(
        tree(&state),
        before,
        "nothing repaired, logged or locked: {opened}"
    );
    assert!(opened["data"].get("recovery").is_none(), "{opened}");
    let would = opened["data"]["would_recover"]
        .as_str()
        .expect("would_recover");
    assert!(matches!(would, "torn-tail" | "quarantined"), "{opened}");
}

/// MJ-RES-0010 and MJ-RES-0001, the degraded-mode half: every fault the
/// editor degrades around — another editor holding the journal, an incident
/// the ledger cannot record, a journal or a ledger `mj doctor` cannot read —
/// answers the `error_envelope.v1` shape, which pins exactly one F0–F7
/// class on each.
#[test]
fn degraded_mode_notices_answer_the_frozen_envelope() {
    let corpus = datum::Corpus::vendored().expect("corpus");
    let envelope = corpus
        .validator("error_envelope.v1")
        .expect("envelope schema");
    let dir = Scratch::new("notices");
    let path = dir.file("n.txt", "one\n");
    let state = PathBuf::from(dir.state());
    let mut notices = Vec::new();

    // journal.locked: a second editor of the same file.
    let mut a = Headless::start(&dir.state());
    let id = a.call("buffer.open", &json!({"path": path}))["data"]["buffer_id"]
        .as_str()
        .expect("id")
        .to_owned();
    let _ = a.call(
        "edit.apply",
        &json!({"buffer_id": id, "ops": [{"op": "replace", "ref": format!("1:{}", tag_of("one")), "text": "ONE"}]}),
    );
    let mut b = Headless::start(&dir.state());
    let opened = b.call("buffer.open", &json!({"path": path}));
    assert_eq!(opened["data"]["journaled"], false, "{opened}");
    notices.push(("journal.locked", opened["data"]["journal_error"].clone()));
    b.kill();
    a.kill();

    // ledger.unwritable: the recovery on reopen cannot be recorded.
    fs::create_dir_all(state.join("incidents.jsonl")).expect("block the ledger");
    let mut c = Headless::start(&dir.state());
    let reopened = c.call("buffer.open", &json!({"path": path}));
    assert_eq!(reopened["data"]["replayed"], 1, "{reopened}");
    let unrecorded = reopened["data"]["ledger_errors"]
        .as_array()
        .expect("ledger_errors");
    assert!(!unrecorded.is_empty(), "{reopened}");
    notices.extend(unrecorded.iter().map(|n| ("ledger.unwritable", n.clone())));
    c.kill();

    // journal.io mid-session: the journal cannot be re-created after a save,
    // and the save — and every acknowledgement after it — says so.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mid = dir.file("m.txt", "m\n");
        let mut d = Headless::start(&dir.state());
        let opened = d.call("buffer.open", &json!({"path": mid}));
        assert_eq!(opened["data"]["journaled"], true, "{opened}");
        let id = opened["data"]["buffer_id"].as_str().expect("id").to_owned();
        let journal = tree(&state.join("journal"))
            .into_iter()
            .map(|(p, _)| p)
            .find(|p| {
                p.to_string_lossy().contains("m.txt") || {
                    fs::read(p).is_ok_and(|b| String::from_utf8_lossy(&b).contains("m.txt"))
                }
            })
            .expect("m.txt's journal");
        fs::set_permissions(&journal, fs::Permissions::from_mode(0o400)).expect("read-only");
        // A privileged runner ignores the mode: nothing to show there.
        if fs::OpenOptions::new().write(true).open(&journal).is_err() {
            let saved = d.call("buffer.save", &json!({"buffer_id": id}));
            assert_eq!(saved["data"]["ok"], true, "{saved}");
            notices.push(("journal.io", saved["data"]["journal_error"].clone()));
            let ack = d.call(
                "edit.apply",
                &json!({"buffer_id": id, "ops": [{"op": "replace", "ref": format!("1:{}", tag_of("m")), "text": "M"}]}),
            );
            assert_eq!(ack["data"]["journaled"], false, "{ack}");
            notices.push(("journal.io", ack["data"]["journal_error"].clone()));
        }
        d.kill();
        let _ = fs::set_permissions(&journal, fs::Permissions::from_mode(0o600));
    }

    // journal.io and ledger.unreadable, from mj doctor.
    fs::create_dir_all(state.join("journal").join("broken.mjjournal"))
        .expect("a journal that is a directory");
    let (_, report) = doctor(&dir.state());
    let broken = report["data"]["journals"]
        .as_array()
        .expect("journals")
        .iter()
        .find(|j| j["journal"] == "broken.mjjournal")
        .expect("the broken journal is listed")
        .clone();
    notices.push(("journal.io", broken["error"].clone()));
    notices.push((
        "ledger.unreadable",
        report["data"]["ledger"]["error"].clone(),
    ));

    for (code, notice) in &notices {
        assert_eq!(notice["code"], *code, "{notice}");
        if let Err(why) = envelope.check(notice) {
            panic!("{notice} breaks error_envelope.v1: {why:?}");
        }
    }
}
