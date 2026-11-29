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

/// MJ-PLT-0016: the Standard §5.2 posture files are present — the root
/// `LICENSE` a regular file and `LICENSES/<id>.txt` a symlink back to it
/// (§4.3) — and `reuse lint` runs both in the local gate and in CI.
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
    // In a checkout, the index itself must hold no CRLF text; a source
    // tarball without git has nothing to ask.
    let Ok(out) = Command::new("git")
        .args(["ls-files", "--eol"])
        .current_dir(root())
        .output()
    else {
        return;
    };
    if !out.status.success() {
        return;
    }
    let crlf: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| l.contains("i/crlf") || l.contains("i/mixed"))
        .map(str::to_owned)
        .collect();
    assert!(crlf.is_empty(), "CRLF in the index: {crlf:?}");
}
