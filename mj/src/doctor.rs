// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! `mj doctor` — the read-only health surface the M0 daily-driver week is
//! judged on (PRD #1 §8 M0): every journal in the state directory inspected
//! in check mode (never repaired — that is the next open's job), the
//! quarantined journals counted, and the incident ledger summarized.
//!
//! The verdict is `ok` when no journal sits torn or corrupt at rest and the
//! ledger holds no quarantine (an unsaved change that could not be
//! recovered onto its file); `attention` otherwise.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;

use majestic_core::{Fault, Ledger, StateDir};
use serde_json::{Value, json};
use stratum::journal;

use crate::session::fault_envelope;

/// The doctor's report.
#[must_use]
pub fn report(state: &StateDir) -> Value {
    let mut journals = Vec::new();
    let mut quarantined = 0;
    let mut unhealthy = 0;
    if let Ok(entries) = fs::read_dir(state.journal_dir()) {
        let mut paths: Vec<_> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if name.contains(".quarantined-") {
                quarantined += 1;
                continue;
            }
            if !name.ends_with(".mjjournal") {
                continue;
            }
            let entry = match journal::inspect(&path) {
                Ok(Some(i)) => {
                    if i.state != "clean" {
                        unhealthy += 1;
                    }
                    let mut entry = json!({
                        "journal": name,
                        "state": i.state,
                        "steps": i.steps,
                        "intact_bytes": i.intact_bytes,
                        "total_bytes": i.total_bytes,
                    });
                    // Absent fields are omitted, never null (CLI Standard).
                    if let Some(h) = &i.header {
                        entry["file"] = Value::String(h.path.clone());
                    }
                    entry
                }
                Ok(None) => continue,
                Err(e) => {
                    unhealthy += 1;
                    let fault = Fault {
                        code: "journal.io",
                        message: format!("{name} could not be read: {e}"),
                    };
                    json!({"journal": name, "state": "unreadable", "error": fault_envelope(&fault)})
                }
            };
            journals.push(entry);
        }
    }
    let ledger = Ledger::in_state_dir(state.root());
    let (events, ledger_error) = match ledger.read() {
        Ok(events) => (events, None),
        Err(e) => (Vec::new(), Some(e.to_string())),
    };
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    for event in &events {
        let kind = event["kind"].as_str().unwrap_or("unreadable").to_owned();
        *counts.entry(kind).or_default() += 1;
    }
    let incidents = counts.get("quarantine").copied().unwrap_or(0)
        + counts.get("panic").copied().unwrap_or(0)
        + counts.get("unreadable").copied().unwrap_or(0);
    let verdict = if unhealthy == 0 && incidents == 0 && ledger_error.is_none() {
        "ok"
    } else {
        "attention"
    };
    let recent: Vec<&Value> = events.iter().rev().take(20).collect();
    let mut ledger_obj = json!({
        "path": ledger.path().display().to_string(),
        "counts": counts,
        "recent": recent,
    });
    if let Some(e) = ledger_error {
        let fault = Fault {
            code: "ledger.unreadable",
            message: e,
        };
        ledger_obj["error"] = fault_envelope(&fault);
    }
    json!({
        "verdict": verdict,
        "state_dir": state.root().display().to_string(),
        "journals": journals,
        "journals_at_rest_unhealthy": unhealthy,
        "quarantined_journals": quarantined,
        "ledger": ledger_obj,
    })
}

/// The human rendering.
#[must_use]
pub fn human(report: &Value) -> String {
    let mut out = format!(
        "{} mj doctor: {}\nstate directory: {}\njournals: {} ({} torn or corrupt at rest), {} quarantined\nledger: {}\n",
        if report["verdict"] == "ok" {
            "[OK]"
        } else {
            "[WARN]"
        },
        report["verdict"].as_str().unwrap_or_default(),
        report["state_dir"].as_str().unwrap_or_default(),
        report["journals"].as_array().map_or(0, Vec::len),
        report["journals_at_rest_unhealthy"],
        report["quarantined_journals"],
        report["ledger"]["path"].as_str().unwrap_or_default(),
    );
    if let Some(counts) = report["ledger"]["counts"].as_object() {
        for (kind, n) in counts {
            let _ = writeln!(out, "  {kind}: {n}");
        }
    }
    out
}
