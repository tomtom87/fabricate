//! Acceptance tests for the QA request path (specs/qa-request.md, GH-79):
//! `qa::submit` validates the request, allocates a `qa-NNNNNN` id, writes
//! the queued record, and wakes the factory with exactly one inbox event.

use fabricate_core::config::Config;
use fabricate_core::dispatcher::Dispatcher;
use fabricate_core::inbox::Inbox;
use fabricate_core::qa::{propose_checks, submit, QaMode, QaRecord, QaRequest, QaState};
use fabricate_core::worker::{self, WorkReport};
use serde_json::json;

/// A valid branch request in `Land` mode: `submit` allocates a
/// `qa-NNNNNN` id, writes the queued record to
/// `<state_root>/state/qa/<request_id>.json`, and emits exactly one
/// `land.requested` wake event carrying the request.
#[test]
fn valid_branch_request_writes_queued_record_and_emits_land_requested() {
    let dir = tempfile::tempdir().unwrap();
    let state_root = dir.path().join("state");

    let request = QaRequest {
        mode: QaMode::Land,
        r#ref: Some("fabricate/GH-79".to_owned()),
        patch: None,
        jobs: vec!["ci".to_owned(), "impact".to_owned()],
        targets: vec!["linux-x86_64".to_owned()],
        project: "demo".to_owned(),
    };

    let request_id = submit(&state_root, &request).unwrap();

    // The id is a `qa-NNNNNN` and the record lives at the contract path.
    let digits = request_id
        .strip_prefix("qa-")
        .unwrap_or_else(|| panic!("request id `{request_id}` does not start with `qa-`"));
    assert_eq!(
        digits.len(),
        6,
        "request id `{request_id}` is not `qa-NNNNNN`"
    );
    assert!(
        digits.bytes().all(|b| b.is_ascii_digit()),
        "request id `{request_id}` is not `qa-NNNNNN`"
    );

    let record_path = state_root
        .join("state")
        .join("qa")
        .join(format!("{request_id}.json"));
    assert!(record_path.is_file(), "{} missing", record_path.display());

    // The record holds the normalized request in the queued state.
    let text = std::fs::read_to_string(&record_path).unwrap();
    let record: QaRecord = serde_json::from_str(&text).unwrap();
    assert_eq!(record.request_id, request_id);
    assert_eq!(record.state, QaState::Queued);
    assert_eq!(record.request, request);

    // Exactly one wake event: `land.requested`, carrying the request.
    let events = Inbox::attach(&state_root).history().unwrap();
    assert_eq!(
        events.len(),
        1,
        "expected exactly one inbox event, got {events:?}"
    );
    let event = &events[0];
    assert_eq!(event.kind, "land.requested");
    assert_eq!(event.payload["request_id"], request_id);
    assert_eq!(event.payload["mode"], "land");
    assert_eq!(event.payload["ref"], "fabricate/GH-79");
    assert_eq!(event.payload["jobs"], json!(["ci", "impact"]));
    assert_eq!(event.payload["targets"], json!(["linux-x86_64"]));
    assert_eq!(event.payload["project"], "demo");
}

/// `Check` mode emits `qa.requested`, and empty `jobs` normalize to
/// `["ci"]` in both the record and the event payload.
#[test]
fn check_mode_emits_qa_requested_and_defaults_jobs_to_ci() {
    let dir = tempfile::tempdir().unwrap();
    let state_root = dir.path().join("state");

    let request = QaRequest {
        mode: QaMode::Check,
        r#ref: Some("main".to_owned()),
        patch: None,
        jobs: vec![],
        targets: vec![],
        project: "demo".to_owned(),
    };

    let request_id = submit(&state_root, &request).unwrap();

    let record_path = state_root
        .join("state")
        .join("qa")
        .join(format!("{request_id}.json"));
    let text = std::fs::read_to_string(&record_path).unwrap();
    let record: QaRecord = serde_json::from_str(&text).unwrap();
    assert_eq!(record.state, QaState::Queued);
    assert_eq!(record.request.jobs, vec!["ci".to_owned()]);

    let events = Inbox::attach(&state_root).history().unwrap();
    assert_eq!(events.len(), 1);
    let event = &events[0];
    assert_eq!(event.kind, "qa.requested");
    assert_eq!(event.payload["request_id"], request_id);
    assert_eq!(event.payload["mode"], "check");
    assert_eq!(event.payload["ref"], "main");
    assert_eq!(event.payload["jobs"], json!(["ci"]));
}

/// Without a non-blank `ref` or `patch`, `submit` rejects the request and
/// leaves no record and no inbox event behind.
#[test]
fn missing_ref_and_patch_is_rejected_without_side_effects() {
    let dir = tempfile::tempdir().unwrap();
    let state_root = dir.path().join("state");

    let request = QaRequest {
        mode: QaMode::Land,
        r#ref: None,
        patch: None,
        jobs: vec!["ci".to_owned()],
        targets: vec![],
        project: "demo".to_owned(),
    };
    assert!(submit(&state_root, &request).is_err());

    let blank = QaRequest {
        r#ref: Some("   ".to_owned()),
        patch: Some(String::new()),
        ..request
    };
    assert!(submit(&state_root, &blank).is_err());

    assert!(!state_root.join("state").join("qa").exists());
    assert!(Inbox::attach(&state_root).history().unwrap().is_empty());
}

/// A `ref` with whitespace, a leading `-`, or a NUL is rejected, as is an
/// unknown job; none of them writes a record or emits an event.
#[test]
fn invalid_ref_and_unknown_job_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let state_root = dir.path().join("state");

    let base = QaRequest {
        mode: QaMode::Land,
        r#ref: Some("main".to_owned()),
        patch: None,
        jobs: vec!["ci".to_owned()],
        targets: vec![],
        project: "demo".to_owned(),
    };

    let spaced = QaRequest {
        r#ref: Some("has space".to_owned()),
        ..base.clone()
    };
    assert!(submit(&state_root, &spaced).is_err());

    let dashed = QaRequest {
        r#ref: Some("-rf".to_owned()),
        ..base.clone()
    };
    assert!(submit(&state_root, &dashed).is_err());

    let nulled = QaRequest {
        r#ref: Some("bad\0ref".to_owned()),
        ..base.clone()
    };
    assert!(submit(&state_root, &nulled).is_err());

    let unknown_job = QaRequest {
        jobs: vec!["ci".to_owned(), "nope".to_owned()],
        ..base.clone()
    };
    assert!(submit(&state_root, &unknown_job).is_err());

    assert!(!state_root.join("state").join("qa").exists());
    assert!(Inbox::attach(&state_root).history().unwrap().is_empty());
}

/// Back-to-back submissions get distinct `qa-NNNNNN` ids, one per record
/// on disk, each with its own wake event.
#[test]
fn sequential_submissions_allocate_distinct_request_ids() {
    let dir = tempfile::tempdir().unwrap();
    let state_root = dir.path().join("state");

    let mut ids = Vec::new();
    for i in 0..3u32 {
        let request = QaRequest {
            mode: QaMode::Check,
            r#ref: Some(format!("branch-{i}")),
            patch: None,
            jobs: vec!["ci".to_owned()],
            targets: vec![],
            project: "demo".to_owned(),
        };
        ids.push(submit(&state_root, &request).unwrap());
    }

    let unique: std::collections::HashSet<_> = ids.iter().collect();
    assert_eq!(unique.len(), ids.len(), "ids were not distinct: {ids:?}");
    for id in &ids {
        let record_path = state_root
            .join("state")
            .join("qa")
            .join(format!("{id}.json"));
        assert!(record_path.is_file(), "{} missing", record_path.display());
    }
    assert_eq!(Inbox::attach(&state_root).history().unwrap().len(), 3);
}

/// The qa scheduler (specs/qa-scheduler.md, GH-91): when a background-class
/// run holds the only non-reserved slot, a `Land` request still lands on
/// the reserved slot and is not held behind the background run.
#[test]
fn land_runs_on_the_reserved_slot_when_background_holds_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let state_root = dir.path().join("state");
    let cfg = scheduler_config(&dir, 2);
    let disp = Dispatcher::open(&cfg).unwrap();

    // A background record already running on slot 0 (0 is the only
    // non-reserved slot): a background submit emits no lane event, so the
    // record is written directly.
    let qa_dir = state_root.join("state").join("qa");
    std::fs::create_dir_all(&qa_dir).unwrap();
    let background = QaRecord {
        request_id: "qa-000001".to_owned(),
        state: QaState::Running,
        request: QaRequest {
            mode: QaMode::Check,
            r#ref: Some("bg-0".to_owned()),
            patch: None,
            jobs: vec!["fuzz".to_owned()],
            targets: vec![],
            project: "qa-scheduler".to_owned(),
        },
        slot: Some(0),
        shared_with: None,
    };
    std::fs::write(
        qa_dir.join("qa-000001.json"),
        serde_json::to_string(&background).unwrap(),
    )
    .unwrap();

    // Submit a `Land` request: the non-reserved slot is held, so it must
    // land on the reserved slot (1), not be held behind the background run.
    let request = QaRequest {
        mode: QaMode::Land,
        r#ref: Some("land-1".to_owned()),
        patch: None,
        jobs: vec!["ci".to_owned()],
        targets: vec![],
        project: "qa-scheduler".to_owned(),
    };
    let land_request_id = submit(&state_root, &request).unwrap();
    let reports = settle(&cfg, &disp);

    let land = reports
        .iter()
        .find(|r| r.result == "land.queued")
        .unwrap_or_else(|| panic!("no `land.queued` announcement: {reports:?}"));
    assert_eq!(land.detail["request_id"], json!(land_request_id));

    // The land record on disk is now running on the reserved slot (1).
    let record = read_record(&state_root, &land_request_id);
    assert_eq!(record.state, QaState::Running);
    assert_eq!(record.slot, Some(1));
}

/// A `Check` request whose jobs are all in the background list writes its
/// queued record but emits no inbox event: it stays out of the lane queue.
#[test]
fn background_request_writes_a_record_but_emits_no_lane_event() {
    let dir = tempfile::tempdir().unwrap();
    let state_root = dir.path().join("state");

    let request = QaRequest {
        mode: QaMode::Check,
        r#ref: Some("bg-1".to_owned()),
        patch: None,
        jobs: vec!["fuzz".to_owned()],
        targets: vec![],
        project: "demo".to_owned(),
    };
    let request_id = submit(&state_root, &request).unwrap();

    // The queued record is written ...
    let record = read_record(&state_root, &request_id);
    assert_eq!(record.state, QaState::Queued);
    // ... but the inbox history gains no event.
    assert!(Inbox::attach(&state_root).history().unwrap().is_empty());
}

/// Two queued land records with the same `ref` and the same jobs share one
/// run: the later one gets `shared_with` set to the earlier `request_id`
/// and is not started separately.
#[test]
fn duplicate_commit_and_jobs_share_one_run() {
    let dir = tempfile::tempdir().unwrap();
    let state_root = dir.path().join("state");
    let cfg = scheduler_config(&dir, 2);
    let disp = Dispatcher::open(&cfg).unwrap();

    // Two land requests with the same ref and the same jobs.
    let request = QaRequest {
        mode: QaMode::Land,
        r#ref: Some("dup-1".to_owned()),
        patch: None,
        jobs: vec!["ci".to_owned(), "impact".to_owned()],
        targets: vec![],
        project: "qa-scheduler".to_owned(),
    };
    let first = submit(&state_root, &request).unwrap();
    let second = submit(&state_root, &request).unwrap();
    let _reports = settle(&cfg, &disp);

    // The earlier record runs; the later one shares its run and is not
    // running separately.
    let earlier = read_record(&state_root, &first);
    let later = read_record(&state_root, &second);
    assert_eq!(earlier.state, QaState::Running);
    assert_eq!(later.state, QaState::Queued);
    assert_eq!(later.shared_with, Some(first.clone()));
}

/// With one slot and one reserved, the only slot is reserved: an agent
/// check (a `ci` job is never background) never takes it — it stays queued
/// and its claim announces `qa.deferred`.
#[test]
fn agent_check_never_takes_the_reserved_slot() {
    let dir = tempfile::tempdir().unwrap();
    let state_root = dir.path().join("state");
    let cfg = scheduler_config(&dir, 1);
    let disp = Dispatcher::open(&cfg).unwrap();

    let request = QaRequest {
        mode: QaMode::Check,
        r#ref: Some("check-1".to_owned()),
        patch: None,
        jobs: vec!["ci".to_owned()],
        targets: vec![],
        project: "qa-scheduler".to_owned(),
    };
    let request_id = submit(&state_root, &request).unwrap();
    let reports = settle(&cfg, &disp);

    let deferred = reports
        .iter()
        .find(|r| r.result == "qa.deferred")
        .unwrap_or_else(|| panic!("no `qa.deferred` announcement: {reports:?}"));
    assert_eq!(deferred.detail["request_id"], json!(request_id));

    // The check record is still queued, on no slot.
    let record = read_record(&state_root, &request_id);
    assert_eq!(record.state, QaState::Queued);
    assert_eq!(record.slot, None);
}

/// CI auto-detect (specs/qa-ci-auto-detect.md, GH-93): a Rust repo that
/// carries the `rustfmt.toml` and `clippy.toml` markers, with a config
/// that has no `[[qa.checks]]`, gets `fmt`, `clippy` and `test` proposed
/// in that order — `cargo fmt --all --check`, the exact clippy argv
/// `readiness::defaults` uses, and the detected test command — each with
/// `results` and `format` unset.
#[test]
fn rust_fixture_without_checks_proposes_fmt_clippy_test() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // A minimal Rust repo: the `Cargo.toml` language marker, a
    // `rustfmt.toml` (the fmt marker) and a `clippy.toml` (the clippy
    // marker).
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(root.join("rustfmt.toml"), "hard_max_width = 100\n").unwrap();
    std::fs::write(root.join("clippy.toml"), "msrv = \"1.75\"\n").unwrap();

    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-auto-detect"
state_root = "{root}/state"
"#,
        root = root.display(),
    ))
    .unwrap();
    assert!(
        cfg.qa.checks.is_empty(),
        "the fixture config has no [[qa.checks]]"
    );

    let proposed = propose_checks(root, &cfg);

    let names: Vec<&str> = proposed.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["fmt", "clippy", "test"]);
    assert_eq!(
        proposed[0].command,
        vec!["cargo", "fmt", "--all", "--check"]
    );
    assert_eq!(
        proposed[1].command,
        vec![
            "cargo",
            "clippy",
            "-q",
            "--all-targets",
            "--",
            "-D",
            "warnings"
        ]
    );
    assert_eq!(proposed[2].command, vec!["cargo", "test", "-q"]);
    for check in &proposed {
        assert!(
            check.results.is_none(),
            "`{}` carries a result file",
            check.name
        );
        assert!(
            check.format.is_none(),
            "`{}` carries a result format",
            check.name
        );
    }
}

/// CI auto-detect (specs/qa-ci-auto-detect.md, GH-93): a config whose
/// `[[qa.checks]]` is non-empty is returned by `propose_checks`
/// unchanged — same names, commands, order — even though the fixture
/// repo carries the Rust markers that would otherwise propose `fmt`,
/// `clippy` and `test`.
#[test]
fn configured_checks_are_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // The same Rust fixture as above: with no `[[qa.checks]]` it would
    // propose `fmt`, `clippy` and `test`.
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(root.join("rustfmt.toml"), "hard_max_width = 100\n").unwrap();
    std::fs::write(root.join("clippy.toml"), "msrv = \"1.75\"\n").unwrap();

    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-auto-detect"
state_root = "{root}/state"

[[qa.checks]]
name = "custom-a"
command = ["make", "check-a"]

[[qa.checks]]
name = "custom-b"
command = ["make", "check-b"]
"#,
        root = root.display(),
    ))
    .unwrap();
    assert!(
        !cfg.qa.checks.is_empty(),
        "the fixture config has [[qa.checks]]"
    );

    let proposed = propose_checks(root, &cfg);

    let names: Vec<&str> = proposed.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["custom-a", "custom-b"]);
    assert_eq!(proposed[0].command, vec!["make", "check-a"]);
    assert_eq!(proposed[1].command, vec!["make", "check-b"]);
    for check in &proposed {
        assert!(
            check.results.is_none(),
            "`{}` carries a result file",
            check.name
        );
        assert!(
            check.format.is_none(),
            "`{}` carries a result format",
            check.name
        );
    }
}

/// A factory config with a `qa` lane and a `[qa]` section with the given
/// fixed `slots` budget, `fuzz` as the only background job, and one
/// reserved land slot.
fn scheduler_config(dir: &tempfile::TempDir, slots: u32) -> Config {
    let toml = format!(
        r#"
[factory]
name = "qa-scheduler"
state_root = "{root}/state"

[qa]
enabled = true
slots = {slots}
background = ["fuzz"]
reserve_land_slots = 1

[[lanes]]
name = "qa"
slots = {slots}
stage = "qa"

[[routes]]
kind = "land.requested"
lane = "qa"

[[routes]]
kind = "qa.requested"
lane = "qa"
"#,
        root = dir.path().display(),
    );
    Config::from_toml_str(&toml).unwrap()
}

/// The stored record at `<state_root>/state/qa/<request_id>.json`.
fn read_record(state_root: &std::path::Path, request_id: &str) -> QaRecord {
    let path = state_root
        .join("state")
        .join("qa")
        .join(format!("{request_id}.json"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Drain the dispatcher and the `qa` worker until no more work is done,
/// returning the workers' reports in order.
fn settle(cfg: &Config, disp: &Dispatcher) -> Vec<WorkReport> {
    let mut reports = Vec::new();
    loop {
        disp.drain().unwrap();
        let ran = worker::drain(cfg, "qa").unwrap();
        let n = ran.len();
        reports.extend(ran);
        if n == 0 {
            return reports;
        }
    }
}
