// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! Repository posture: the files the Standard requires at the project root
//! and the gates that keep them true. These read the checkout, not the
//! binary.

#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly; clippy's test carve-out covers only #[test] bodies"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the workspace root")
        .to_path_buf()
}

fn read(name: &str) -> String {
    fs::read_to_string(root().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// True when this tree is itself the top of a git work tree. A source copy
/// without `.git` is not, even when it sits inside some other checkout:
/// `--is-inside-work-tree` would answer for that outer repository, whose
/// index lists nothing here, and the checks would pass unchecked.
fn in_git() -> bool {
    let Ok(out) = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(root())
        .output()
    else {
        return false;
    };
    let top = String::from_utf8_lossy(&out.stdout);
    out.status.success()
        && fs::canonicalize(top.trim_end_matches(['\n', '\r']))
            .ok()
            .zip(fs::canonicalize(root()).ok())
            .is_some_and(|(top, here)| top == here)
}

/// MJ-PLT-0016: the Standard §5.2 posture files are present — the root
/// `LICENSE` a regular file and `LICENSES/<id>.txt` a symlink back to it
/// (§4.3) — and `reuse lint` gates, both in CI (the requirement's declared
/// verification) and in the local gate. Where `reuse` is installed and the
/// tree is a git checkout (so `.gitignore` keeps build output out of the
/// scan), this test also runs it, so a file without both SPDX tags fails
/// here too.
#[test]
fn the_posture_files_are_present_and_reuse_lint_gates() {
    assert!(
        read("README.md").contains("## Project Posture"),
        "README.md has no Project Posture section"
    );
    for name in ["NOTICE.md", "CONTRIBUTING.md", "REUSE.toml"] {
        assert!(root().join(name).is_file(), "{name} is missing");
    }
    let license = root().join("LICENSE");
    let meta = fs::symlink_metadata(&license).expect("LICENSE");
    assert!(meta.file_type().is_file(), "LICENSE must be a regular file");
    let link = root().join("LICENSES/GPL-3.0-or-later.txt");
    let meta = fs::symlink_metadata(&link).expect("LICENSES/GPL-3.0-or-later.txt");
    assert!(
        meta.file_type().is_symlink(),
        "the LICENSES entry links to LICENSE"
    );
    assert_eq!(fs::read_link(&link).expect("link"), Path::new("../LICENSE"));
    assert!(
        read("tools/gate.sh").contains("reuse lint"),
        "the gate runs reuse lint"
    );
    assert!(
        read(".github/workflows/ci.yml").contains("fsfe/reuse-action"),
        "CI runs reuse lint"
    );
    if !in_git() {
        return;
    }
    let Ok(out) = Command::new("reuse")
        .args(["--root", "."])
        .arg("lint")
        .current_dir(root())
        .output()
    else {
        return; // not installed here; CI's reuse job is the gate
    };
    assert!(
        out.status.success(),
        "reuse lint fails:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

/// MJ-PLT-0045: `.gitattributes` normalizes text to LF, `.editorconfig` is
/// present, CI fails on a CRLF file, and no tracked text file holds one.
#[test]
fn line_endings_are_lf_and_ci_fails_on_crlf() {
    assert!(
        read(".gitattributes")
            .lines()
            .any(|l| l.split_whitespace().collect::<Vec<_>>() == ["*", "text=auto", "eol=lf"]),
        ".gitattributes lacks `* text=auto eol=lf`"
    );
    assert!(
        root().join(".editorconfig").is_file(),
        ".editorconfig is missing"
    );
    assert!(
        read(".github/workflows/ci.yml").contains("git ls-files --eol"),
        "CI checks line endings"
    );
    // In a checkout the index itself is asked; a source copy without git
    // (a Nix build, a tarball) has its working tree scanned instead, so the
    // check never passes for want of git.
    let crlf: Vec<String> = if in_git() {
        let out = Command::new("git")
            .args(["ls-files", "--eol"])
            .current_dir(root())
            .output()
            .expect("git lists the index");
        assert!(out.status.success(), "git ls-files --eol failed");
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|l| l.contains("i/crlf") || l.contains("i/mixed"))
            .map(str::to_owned)
            .collect()
    } else {
        crlf_in_tree(&root())
    };
    assert!(crlf.is_empty(), "CRLF text: {crlf:?}");
}

/// Every UTF-8 text file under `dir` holding a CRLF, build output and VCS
/// metadata aside.
fn crlf_in_tree(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = fs::read_dir(&d) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            if [".git", "target", ".direnv"].iter().any(|n| name == *n) {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file()
                && fs::read(&path).is_ok_and(|b| {
                    std::str::from_utf8(&b).is_ok() && b.windows(2).any(|w| w == b"\r\n")
                })
            {
                found.push(path.display().to_string());
            }
        }
    }
    found
}
