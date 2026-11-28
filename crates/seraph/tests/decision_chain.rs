// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>

//! The M0.0 Seraph floor: decision records against the Frozen
//! `seraph.decision.v1` schema, one chained record per decision, the
//! policy-version pin, chain verification, and the fail-closed audit write.

#![expect(
    clippy::expect_used,
    reason = "test helpers fail loudly; clippy's test carve-out covers only #[test] bodies"
)]

use std::cell::Cell;
use std::io;

use seraph::chain::{self, Chain, ChainError};
use seraph::gate::{Clock, GateError, RecordSink};
use seraph::{Capability, DecisionRecord, Gate, Policy, PolicyResult, Request, Verdict};
use serde_json::json;

/// A clock that returns fixed instants in order, then repeats the last.
struct Script(Vec<jiff::Timestamp>, Cell<usize>);

impl Clock for Script {
    fn now(&self) -> jiff::Timestamp {
        let i = self.1.get();
        self.1.set(i + 1);
        self.0[i.min(self.0.len() - 1)]
    }
}

fn at(s: &str) -> jiff::Timestamp {
    s.parse().expect("timestamp")
}

fn policy() -> Policy {
    Policy::new([
        (Capability::FileRead, PolicyResult::Allow),
        (Capability::BufferEditPropose, PolicyResult::RequireApproval),
        (Capability::FileWriteInSession, PolicyResult::Allow),
    ])
    .expect("no duplicate rules")
}

fn request(id: &str, capability: Capability) -> Request {
    Request {
        actor: "agent:test".into(),
        request_id: id.into(),
        capability,
        resource: Some("/tmp/example.txt".into()),
        args: json!({"path": "/tmp/example.txt", "n": 1}),
    }
}

fn gate(session: &str) -> Gate<Vec<DecisionRecord>, Script> {
    Gate::with_clock(
        Chain::new(session),
        policy(),
        Vec::new(),
        Script(
            vec![
                at("2026-11-28T10:00:00Z"),
                at("2026-11-28T10:00:01Z"),
                at("2026-11-28T10:00:02.5Z"),
            ],
            Cell::new(0),
        ),
    )
}

/// MJ-SER-0012: a record per decision, exactly one chained record per allow.
#[test]
fn every_decision_emits_exactly_one_chained_record() {
    let mut gate = gate("s1");
    let requests = [
        request("r1", Capability::FileRead),
        request("r2", Capability::NetworkHttp),
        request("r3", Capability::BufferEditPropose),
        request("r4", Capability::FileWriteInSession),
    ];
    let mut permits = Vec::new();
    for (i, req) in requests.iter().enumerate() {
        let verdict = gate.decide(req).expect("decides");
        assert_eq!(gate.sink().len(), i + 1, "one record per decision");
        assert_eq!(gate.chain().len(), i + 1);
        if let Verdict::Allow(permit) = verdict {
            permits.push(permit);
        }
    }
    let records = gate.sink();
    assert_eq!(permits.len(), 2);
    for permit in &permits {
        let matching: Vec<&DecisionRecord> = records
            .iter()
            .filter(|r| seraph::record::record_hash(r) == permit.record_hash())
            .collect();
        assert_eq!(matching.len(), 1, "exactly one record behind each permit");
        assert_eq!(matching[0].policy_result, PolicyResult::Allow);
        assert_eq!(matching[0].request_id, permit.request_id());
    }
    assert_eq!(
        chain::verify("s1", records).expect("chain verifies"),
        gate.chain().head()
    );
}

/// MJ-SER-0013: every record pins the policy version it was decided under,
/// and a different policy is a different version.
#[test]
fn every_record_pins_its_policy_version() {
    let mut gate = gate("s2");
    for (i, cap) in Capability::ALL.into_iter().enumerate() {
        let _ = gate
            .decide(&request(&format!("r{i}"), cap))
            .expect("decides");
    }
    let version = policy().version().to_owned();
    assert!(version.starts_with("blake3:") && version.len() == 7 + 64);
    for record in gate.sink() {
        assert_eq!(record.policy_version, version);
    }
    assert_ne!(Policy::deny_all().version(), version);
    assert_eq!(policy().version(), version, "the version is reproducible");
}

#[test]
fn records_satisfy_the_frozen_schema() {
    let corpus = datum::Corpus::vendored().expect("corpus");
    let validator = corpus.validator("seraph.decision.v1").expect("schema");
    let mut gate = gate("s3");
    for (i, cap) in Capability::ALL.into_iter().enumerate() {
        let _ = gate
            .decide(&request(&format!("r{i}"), cap))
            .expect("decides");
    }
    for record in gate.sink() {
        let doc = serde_json::to_value(record).expect("serializes");
        if let Err(v) = validator.check(&doc) {
            panic!("{doc}: {v:#?}");
        }
    }
}

#[test]
fn the_capability_set_matches_the_schema() {
    let corpus = datum::Corpus::vendored().expect("corpus");
    let schema = corpus.schema("capability.v1").expect("schema");
    let wire: Vec<&str> = schema["enum"]
        .as_array()
        .expect("enum")
        .iter()
        .map(|v| v.as_str().expect("string"))
        .collect();
    let ours: Vec<&str> = Capability::ALL.iter().map(|c| c.as_str()).collect();
    assert_eq!(ours, wire);
    for cap in Capability::ALL {
        assert_eq!(cap.as_str().parse::<Capability>(), Ok(cap));
    }
}

#[test]
fn tampering_breaks_the_chain_at_the_tampered_record() {
    let mut gate = gate("s4");
    for i in 0..3 {
        let _ = gate
            .decide(&request(&format!("r{i}"), Capability::FileRead))
            .expect("decides");
    }
    let mut records = gate.sink().clone();
    records[1].policy_result = PolicyResult::Deny;
    assert_eq!(
        chain::verify("s4", &records),
        Err(ChainError::Broken { index: 2 })
    );

    let mut dropped = gate.sink().clone();
    dropped.remove(1);
    assert_eq!(
        chain::verify("s4", &dropped),
        Err(ChainError::Broken { index: 1 })
    );

    let spliced = gate.sink().clone();
    assert!(matches!(
        chain::verify("another", &spliced),
        Err(ChainError::WrongSession { index: 0, .. })
    ));
}

#[test]
fn a_chain_resumes_from_its_records() {
    let mut first = gate("s5");
    let _ = first
        .decide(&request("r1", Capability::FileRead))
        .expect("decides");
    let resumed = Chain::resume("s5", first.sink()).expect("resumes");
    assert_eq!(resumed.head(), first.chain().head());
    assert_eq!(resumed.len(), 1);
}

#[test]
fn timestamps_never_run_backwards_along_a_chain() {
    let mut gate = Gate::with_clock(
        Chain::new("s6"),
        policy(),
        Vec::new(),
        Script(
            vec![at("2026-11-28T10:00:05Z"), at("2026-11-28T09:00:00Z")],
            Cell::new(0),
        ),
    );
    let _ = gate
        .decide(&request("r1", Capability::FileRead))
        .expect("decides");
    let _ = gate
        .decide(&request("r2", Capability::FileRead))
        .expect("decides");
    let records = gate.sink();
    assert_eq!(records[1].ts, "2026-11-28T10:00:05Z");
    chain::verify("s6", records).expect("the clamped chain verifies");
}

struct Broken;

impl RecordSink for Broken {
    fn persist(&mut self, _: &DecisionRecord) -> io::Result<()> {
        Err(io::Error::other("disk full"))
    }
}

/// F6: when the audit record cannot be made durable, nothing is allowed and
/// the chain does not advance.
#[test]
fn an_unpersistable_record_fails_the_gate_closed() {
    let mut gate = Gate::new("s7", policy(), Broken);
    let head = gate.chain().head().to_owned();
    let result = gate.decide(&request("r1", Capability::FileRead));
    assert!(matches!(result, Err(GateError::AuditUnavailable(_))));
    assert_eq!(gate.chain().head(), head);
    assert!(gate.chain().is_empty());
    // F6 is a state: the gate refuses every later decision too.
    let again = gate.decide(&request("r2", Capability::FileRead));
    assert!(matches!(again, Err(GateError::Failed)));
}

/// Review of #3, finding 2: a resumed chain carries its last timestamp, so
/// a clock that stepped back across a restart cannot mint a record the
/// verifier rejects.
#[test]
fn timestamps_stay_monotone_across_a_resume() {
    let mut first = gate("s9");
    let _ = first
        .decide(&request("r1", Capability::FileRead))
        .expect("decides");
    let records = first.sink().clone();
    let chain = Chain::resume("s9", &records).expect("resumes");
    let mut resumed = Gate::with_clock(
        chain,
        policy(),
        records,
        Script(vec![at("2026-11-28T08:00:00Z")], Cell::new(0)),
    );
    let _ = resumed
        .decide(&request("r2", Capability::FileRead))
        .expect("decides");
    let trail = resumed.sink();
    assert_eq!(trail[1].ts, trail[0].ts);
    chain::verify("s9", trail).expect("the resumed trail verifies");
}

/// Review of #3, findings 1, 3 and 4: the file sink appends to a file it
/// opens itself, and a resumed session continues the same trail.
#[test]
fn the_file_sink_appends_and_resumes() {
    let dir = std::env::temp_dir().join(format!("seraph-sink-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let path = dir.join("audit.jsonl");
    let _ = std::fs::remove_file(&path);
    {
        let sink = seraph::gate::JsonLinesSink::open(&path).expect("opens");
        let mut gate = Gate::new("s10", policy(), sink);
        for i in 0..3 {
            let _ = gate
                .decide(&request(&format!("r{i}"), Capability::FileRead))
                .expect("decides");
        }
    }
    let read = || -> Vec<DecisionRecord> {
        std::fs::read_to_string(&path)
            .expect("reads")
            .lines()
            .map(|l| serde_json::from_str(l).expect("a record"))
            .collect()
    };
    let records = read();
    assert_eq!(records.len(), 3);
    let chain = Chain::resume("s10", &records).expect("resumes");
    let sink = seraph::gate::JsonLinesSink::open(&path).expect("reopens");
    let mut gate = Gate::with_clock(chain, policy(), sink, seraph::gate::SystemClock);
    let _ = gate
        .decide(&request("r3", Capability::FileRead))
        .expect("decides");
    let all = read();
    assert_eq!(all.len(), 4, "the reopened sink appended, never overwrote");
    chain::verify("s10", &all).expect("the whole trail verifies");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_capability_with_two_rules_is_refused() {
    let result = Policy::new([
        (Capability::FileWriteOutsideSession, PolicyResult::Deny),
        (Capability::FileWriteOutsideSession, PolicyResult::Allow),
    ]);
    assert_eq!(
        result,
        Err(seraph::gate::DuplicateRule(
            Capability::FileWriteOutsideSession
        ))
    );
}

#[test]
fn a_request_debug_shows_the_digest_not_the_args() {
    let mut req = request("r1", Capability::FileRead);
    req.args = json!({"token": "s3cr3t-value"});
    let shown = format!("{req:?}");
    assert!(!shown.contains("s3cr3t-value"), "{shown}");
    assert!(shown.contains("args_digest"), "{shown}");
}

#[test]
fn verification_rejects_malformed_records() {
    let mut gate = gate("s11");
    let _ = gate
        .decide(&request("r1", Capability::FileRead))
        .expect("decides");
    let mut bad_ts = gate.sink().clone();
    bad_ts[0].ts = "2026-11-28 10:00:00".into();
    assert!(matches!(
        chain::verify("s11", &bad_ts),
        Err(ChainError::Malformed { index: 0, .. })
    ));
    let mut bad_digest = gate.sink().clone();
    bad_digest[0].args_digest = "XYZ".into();
    assert!(matches!(
        chain::verify("s11", &bad_digest),
        Err(ChainError::Malformed { index: 0, .. })
    ));
}

#[test]
fn canonical_numbers_do_not_depend_on_serde_json_features() {
    let doc = json!({"u": 7, "i": -3, "f": 1.5, "big": 1e300});
    assert_eq!(
        seraph::record::canonical_json(&doc),
        r#"{"big":1e300,"f":1.5,"i":-3,"u":7}"#
    );
}

#[test]
fn args_are_digested_never_recorded() {
    let mut gate = gate("s8");
    let mut req = request("r1", Capability::FileRead);
    req.args = json!({"secret": "hunter2"});
    let _ = gate.decide(&req).expect("decides");
    let line = String::from_utf8(gate.sink()[0].canonical_bytes()).expect("utf-8");
    assert!(!line.contains("hunter2"));
    assert_eq!(gate.sink()[0].args_digest.len(), 64);
}
