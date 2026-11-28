// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! The single source of `mj`'s identity (PRD #1 §6.10, version-identity
//! fields): the human banner, `--version --json`, the headless `hello`, and
//! `describe` all read these constants, so they cannot disagree
//! (MJ-GER-0017, MJ-GER-0019). A donor build once shipped "M3" in its
//! banner while its JSON said "M4"; a test asserts all three surfaces
//! agree, and another forbids the codename and milestone literals anywhere
//! else in the binary.

use majestic_cli::envelope::Tool;

/// The binary name, whatever `argv[0]` says.
pub const TOOL: &str = "mj";

/// The version, from the workspace manifest.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The bake-off concept (PRD #1 §14.1; the C-ID is the normative key).
pub const CONCEPT: &str = "C1";

/// The concept's codename, an alias of [`CONCEPT`].
pub const CODENAME: &str = "Lodestar";

/// The highest milestone whose exit criteria have all been machine-verified
/// (MJ-GER-0018). It moves only in a milestone-close commit; M0.0 closed
/// 2026-11-28 (`docs/m0.0-exit.md`).
pub const MILESTONE: &str = "M0.0";

/// The Standard §15.2 maintainer line.
pub const MAINTAINER: &str = "Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>";

/// The project URL (Standard §15.1 subdomain registry).
pub const WEBSITE: &str = "https://Majestic.SpacecraftSoftware.org/";

/// Where error codes are documented (`docs_url` = this + `errors/<code>`).
pub const DOCS_BASE: &str = "https://Majestic.SpacecraftSoftware.org/manual/";

/// The envelope identity.
pub const IDENTITY: Tool = Tool {
    name: TOOL,
    version: VERSION,
    maintainer: MAINTAINER,
    website: WEBSITE,
};

/// The human version banner — the only place it is assembled.
#[must_use]
pub fn banner() -> String {
    format!("{TOOL} {VERSION} (Majestic {CONCEPT} {CODENAME}, milestone {MILESTONE})")
}

/// The attribution block for `--version` and the `--help` footer.
#[must_use]
pub fn attribution() -> String {
    format!(
        "Maintained by {MAINTAINER}\n{WEBSITE}\nCopyright (C) 2026 Mohamed Hammad & Spacecraft Software. License: GPL-3.0-or-later."
    )
}

/// The `data` of `--version --json`, which also carries the banner so one
/// surface proves the two personalities agree.
#[must_use]
pub fn version_data() -> serde_json::Value {
    serde_json::json!({
        "version": VERSION,
        "concept": CONCEPT,
        "codename": CODENAME,
        "milestone": MILESTONE,
        "banner": banner(),
    })
}
