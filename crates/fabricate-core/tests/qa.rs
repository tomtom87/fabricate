//! Acceptance tests for the QA request path (specs/qa-request.md, GH-79):
//! `qa::submit` validates the request, allocates a `qa-NNNNNN` id, writes
//! the queued record, and wakes the factory with exactly one inbox event.

mod common;

use fabricate_core::config::{Config, ConfigError};
use fabricate_core::dispatcher::Dispatcher;
use fabricate_core::inbox::Inbox;
use fabricate_core::qa::{
    format_atom_feed, format_cloudevents_feed, format_email_summary, init_config, probe_onboarding,
    propose_checks, propose_onboarding, propose_targets, run_started, schedule_qa, submit,
    QaConfigMode, QaMode, QaRecord, QaRequest, QaResultFormat, QaState, QaTargetAdapter,
};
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
        verdict: None,
        commit: None,
        checks: None,
        excerpt: None,
        failures: None,
        impact: None,
        deps: None,
        fuzz: None,
        repro_tests: None,
        testgen: None,
        eval: None,
        browser: None,
        grinder: None,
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

/// CI auto-detect (specs/qa-expo-eas.md, GH-133): a repo root holding
/// `eas.json` plus an Expo app config (`app.json`) is Expo/EAS —
/// `propose_checks` returns the Node proposals first and then appends
/// `expo-doctor` (`npx expo-doctor`, `path`/`results`/`format` unset),
/// and `propose_targets` offers exactly one `eas-mobile` target
/// (`platform = "ios,android"`, `adapter = Eas`, `distro`/`remote`
/// unset, no tags). Both functions read the fixture and write nothing.
#[test]
fn expo_eas_fixture_proposes_expo_doctor_and_eas_target() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // An Expo/EAS fixture: a Node project with a real `test` script,
    // the `eas.json` and the Expo app config `app.json`.
    std::fs::write(
        root.join("package.json"),
        r#"{"name": "fixture", "version": "0.1.0", "scripts": {"test": "node --test"}}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("eas.json"),
        r#"{"cli": {"version": ">= 0.50.0"}, "build": {}}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("app.json"),
        r#"{"expo": {"name": "fixture", "slug": "fixture"}}"#,
    )
    .unwrap();

    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-expo-eas"
state_root = "{root}/state"
"#,
        root = root.display(),
    ))
    .unwrap();
    assert!(
        cfg.qa.checks.is_empty(),
        "the fixture config has no [[qa.checks]]"
    );
    assert!(
        cfg.qa.targets.is_empty(),
        "the fixture config has no [[qa.targets]]"
    );

    // The fixture before the proposals: both functions must write
    // nothing.
    let before = snapshot_tree(root);

    let checks = propose_checks(root, &cfg);
    let targets = propose_targets(root, &cfg);

    // The fixture is read, never written.
    assert_eq!(
        snapshot_tree(root),
        before,
        "the Expo/EAS proposals wrote to the fixture"
    );

    // The Node `test` proposal comes first, then `expo-doctor`.
    let names: Vec<&str> = checks.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["test", "expo-doctor"]);
    assert_eq!(checks[0].command, vec!["npm", "test"]);
    assert_eq!(checks[1].command, vec!["npx", "expo-doctor"]);
    for check in &checks {
        assert!(check.path.is_none(), "`{}` carries a path", check.name);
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

    // Exactly one target: `eas-mobile` on `ios,android` with the Eas
    // adapter, no distro, no remote and no tags.
    assert_eq!(
        targets.len(),
        1,
        "expected exactly one proposed target, got {targets:?}"
    );
    let target = &targets[0];
    assert_eq!(target.name, "eas-mobile");
    assert_eq!(target.platform.as_deref(), Some("ios,android"));
    assert_eq!(target.adapter, QaTargetAdapter::Eas);
    assert!(
        target.distro.is_none(),
        "`eas-mobile` carries a distro: {:?}",
        target.distro
    );
    assert!(
        target.remote.is_none(),
        "`eas-mobile` carries a remote: {:?}",
        target.remote
    );
    assert!(
        target.tags.is_empty(),
        "`eas-mobile` carries tags: {:?}",
        target.tags
    );
}

/// CI auto-detect (specs/qa-expo-eas.md, GH-133): the same Expo/EAS
/// fixture but with the app config as `app.config.js` instead of
/// `app.json` is still Expo/EAS — `propose_checks` still appends
/// `expo-doctor` after the Node proposals and `propose_targets` still
/// offers the single `eas-mobile` target.
#[test]
fn app_config_js_variant_is_expo() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // An Expo/EAS fixture with the app config as `app.config.js`.
    std::fs::write(
        root.join("package.json"),
        r#"{"name": "fixture", "version": "0.1.0", "scripts": {"test": "node --test"}}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("eas.json"),
        r#"{"cli": {"version": ">= 0.50.0"}, "build": {}}"#,
    )
    .unwrap();
    std::fs::write(root.join("app.config.js"), "module.exports = {};\n").unwrap();

    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-expo-eas"
state_root = "{root}/state"
"#,
        root = root.display(),
    ))
    .unwrap();
    assert!(
        cfg.qa.checks.is_empty(),
        "the fixture config has no [[qa.checks]]"
    );
    assert!(
        cfg.qa.targets.is_empty(),
        "the fixture config has no [[qa.targets]]"
    );

    let checks = propose_checks(root, &cfg);
    let targets = propose_targets(root, &cfg);

    // The Node `test` proposal comes first, then `expo-doctor`.
    let names: Vec<&str> = checks.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["test", "expo-doctor"]);
    assert_eq!(checks[0].command, vec!["npm", "test"]);
    assert_eq!(checks[1].command, vec!["npx", "expo-doctor"]);

    // The single `eas-mobile` target with the Eas adapter.
    assert_eq!(targets.len(), 1, "expected one target, got {targets:?}");
    assert_eq!(targets[0].name, "eas-mobile");
    assert_eq!(targets[0].platform.as_deref(), Some("ios,android"));
    assert_eq!(targets[0].adapter, QaTargetAdapter::Eas);
}

/// CI auto-detect (specs/qa-expo-eas.md, GH-133): a Node repo with an
/// `app.json` but no `eas.json` is not Expo/EAS — `propose_checks`
/// returns only the Node proposals (no `expo-doctor`) and
/// `propose_targets` returns no targets.
#[test]
fn app_json_without_eas_json_is_not_expo() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // A Node fixture with an `app.json` but no `eas.json`.
    std::fs::write(
        root.join("package.json"),
        r#"{"name": "fixture", "version": "0.1.0", "scripts": {"test": "node --test"}}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("app.json"),
        r#"{"expo": {"name": "fixture", "slug": "fixture"}}"#,
    )
    .unwrap();

    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-expo-eas"
state_root = "{root}/state"
"#,
        root = root.display(),
    ))
    .unwrap();
    assert!(
        cfg.qa.checks.is_empty(),
        "the fixture config has no [[qa.checks]]"
    );
    assert!(
        cfg.qa.targets.is_empty(),
        "the fixture config has no [[qa.targets]]"
    );

    let checks = propose_checks(root, &cfg);
    let targets = propose_targets(root, &cfg);

    // Only the Node `test` proposal, no `expo-doctor`.
    let names: Vec<&str> = checks.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["test"]);
    assert_eq!(checks[0].command, vec!["npm", "test"]);

    // No targets.
    assert!(targets.is_empty(), "expected no targets, got {targets:?}");
}

/// CI auto-detect (specs/qa-expo-eas.md, GH-133): an Expo/EAS repo with
/// a config whose `[[qa.checks]]` and `[[qa.targets]]` are both
/// non-empty — `propose_checks` returns the configured checks unchanged
/// (same names, commands, order) and `propose_targets` returns the
/// configured targets unchanged, even though the repo would otherwise
/// propose `expo-doctor` and `eas-mobile`.
#[test]
fn configured_checks_and_targets_are_kept_for_expo() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // The Expo/EAS fixture.
    std::fs::write(
        root.join("package.json"),
        r#"{"name": "fixture", "version": "0.1.0", "scripts": {"test": "node --test"}}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("eas.json"),
        r#"{"cli": {"version": ">= 0.50.0"}, "build": {}}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("app.json"),
        r#"{"expo": {"name": "fixture", "slug": "fixture"}}"#,
    )
    .unwrap();

    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-expo-eas"
state_root = "{root}/state"

[[qa.checks]]
name = "custom-check"
command = ["make", "custom-check"]

[[qa.targets]]
name = "custom-target"
platform = "linux"
adapter = "local"
"#,
        root = root.display(),
    ))
    .unwrap();
    assert!(
        !cfg.qa.checks.is_empty(),
        "the fixture config has [[qa.checks]]"
    );
    assert!(
        !cfg.qa.targets.is_empty(),
        "the fixture config has [[qa.targets]]"
    );

    let checks = propose_checks(root, &cfg);
    let targets = propose_targets(root, &cfg);

    // The configured checks, unchanged.
    let names: Vec<&str> = checks.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["custom-check"]);
    assert_eq!(checks[0].command, vec!["make", "custom-check"]);

    // The configured targets, unchanged.
    assert_eq!(targets.len(), 1, "expected one target, got {targets:?}");
    assert_eq!(targets[0].name, "custom-target");
    assert_eq!(targets[0].platform.as_deref(), Some("linux"));
    assert_eq!(targets[0].adapter, QaTargetAdapter::Local);
}

/// CI auto-detect (specs/qa-legacy-custom-stacks.md, GH-135): a repo
/// root holding `composer.json` and `phpunit.xml.dist` — a Symfony
/// fixture with no other language markers — with an empty
/// `[[qa.checks]]` config gets exactly one proposed check, `phpunit`
/// (`vendor/bin/phpunit --log-junit qa-junit.xml`,
/// `results = Some("qa-junit.xml")`, `format = Some(Junit)`,
/// `path = None`), and the fixture tree is byte-identical after the
/// call (the proposals are pure).
#[test]
fn symfony_fixture_proposes_phpunit_with_junit_results() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // A Symfony fixture: the `composer.json` and `phpunit.xml.dist`
    // PHP markers, no other language markers.
    std::fs::write(
        root.join("composer.json"),
        r#"{"name": "fixture/symfony", "require": {"php": ">=8.1", "symfony/framework-bundle": "^6.4"}}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("phpunit.xml.dist"),
        r#"<?xml version="1.0" encoding="UTF-8"?>
<phpunit xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" bootstrap="vendor/autoload.php">
  <testsuites>
    <testsuite name="fixture">
      <directory>tests/</directory>
    </testsuite>
  </testsuites>
</phpunit>
"#,
    )
    .unwrap();

    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-legacy-custom-stacks"
state_root = "{root}/state"
"#,
        root = root.display(),
    ))
    .unwrap();
    assert!(
        cfg.qa.checks.is_empty(),
        "the fixture config has no [[qa.checks]]"
    );

    // The fixture before the proposals: the function must write
    // nothing.
    let before = snapshot_tree(root);

    let proposed = propose_checks(root, &cfg);

    // The fixture is read, never written.
    assert_eq!(
        snapshot_tree(root),
        before,
        "the PHP proposals wrote to the fixture"
    );

    // Exactly one proposed check: `phpunit` with the JUnit results.
    assert_eq!(
        proposed.len(),
        1,
        "expected exactly one proposed check, got {proposed:?}"
    );
    let check = &proposed[0];
    assert_eq!(check.name, "phpunit");
    assert_eq!(
        check.command,
        vec!["vendor/bin/phpunit", "--log-junit", "qa-junit.xml"]
    );
    assert_eq!(check.results.as_deref(), Some("qa-junit.xml"));
    assert_eq!(check.format, Some(QaResultFormat::Junit));
    assert!(
        check.path.is_none(),
        "`phpunit` carries a path: {:?}",
        check.path
    );
}

/// CI auto-detect (specs/qa-legacy-custom-stacks.md, GH-135): a
/// Makefile-only fixture whose root `Makefile` defines `test:` and
/// `lint:` targets, with an empty `[[qa.checks]]` config, gets
/// `make-test` (`make test`) proposed first and then `make-lint`
/// (`make lint`) — the same names and argv as the L18 onboarding
/// proposal — each with `path`/`results`/`format` unset, and the
/// fixture tree is byte-identical after the call (the proposals are
/// pure).
#[test]
fn makefile_fixture_proposes_make_test_and_make_lint() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // A Makefile-only fixture: the `Makefile` marker with `test` and
    // `lint` targets, no other language markers.
    std::fs::write(
        root.join("Makefile"),
        "all:\n\t@echo all\n\ntest:\n\t@echo test\n\nlint:\n\t@echo lint\n",
    )
    .unwrap();

    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-legacy-custom-stacks"
state_root = "{root}/state"
"#,
        root = root.display(),
    ))
    .unwrap();
    assert!(
        cfg.qa.checks.is_empty(),
        "the fixture config has no [[qa.checks]]"
    );

    // The fixture before the proposals: the function must write
    // nothing.
    let before = snapshot_tree(root);

    let proposed = propose_checks(root, &cfg);

    // The fixture is read, never written.
    assert_eq!(
        snapshot_tree(root),
        before,
        "the Makefile proposals wrote to the fixture"
    );

    // `make-test` first, then `make-lint`, with nothing else set.
    assert_eq!(
        proposed.len(),
        2,
        "expected exactly two proposed checks, got {proposed:?}"
    );
    assert_eq!(proposed[0].name, "make-test");
    assert_eq!(proposed[0].command, vec!["make", "test"]);
    assert_eq!(proposed[1].name, "make-lint");
    assert_eq!(proposed[1].command, vec!["make", "lint"]);
    for check in &proposed {
        assert!(
            check.path.is_none(),
            "`{}` carries a path: {:?}",
            check.name,
            check.path
        );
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

/// CI auto-detect (specs/qa-legacy-custom-stacks.md, GH-135): a
/// non-empty `[[qa.checks]]` is returned by `propose_checks` unchanged
/// — same names, commands, order — for both a PHP fixture (which would
/// otherwise propose `phpunit`) and a Makefile fixture (which would
/// otherwise propose `make-test` and `make-lint`). Guard for the
/// configured-checks short-circuit.
#[test]
fn configured_checks_are_kept_for_php_and_makefile() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // The PHP fixture: `composer.json` and `phpunit.xml.dist`.
    std::fs::write(root.join("composer.json"), r#"{"name": "fixture"}"#).unwrap();
    std::fs::write(root.join("phpunit.xml.dist"), "<phpunit/>\n").unwrap();
    // The Makefile fixture: a root `Makefile` with `test` and `lint`.
    std::fs::create_dir_all(root.join("makefile-fixture")).unwrap();
    std::fs::write(
        root.join("makefile-fixture/Makefile"),
        "test:\n\t@echo test\n\nlint:\n\t@echo lint\n",
    )
    .unwrap();

    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-legacy-custom-stacks"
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

    // Both fixtures return the configured checks unchanged.
    for fixture in [root, &root.join("makefile-fixture")] {
        let proposed = propose_checks(fixture, &cfg);
        let names: Vec<&str> = proposed.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["custom-a", "custom-b"]);
        assert_eq!(proposed[0].command, vec!["make", "check-a"]);
        assert_eq!(proposed[1].command, vec!["make", "check-b"]);
    }
}

/// Repo onboarding scan (specs/repo-onboarding-scan.md, GH-100): a
/// multi-stack repo — a root Node project, a `services/api` Rust project,
/// a `legacy` PHP project, an existing `Jenkinsfile`, and a
/// `node_modules` that must be ignored — gets path-scoped proposed
/// `[[qa.checks]]`, the `Jenkinsfile` recorded as existing CI, the
/// `qa-only` profile, a proposed `fabricate.toml` that parses with the
/// config loader and carries the paths, and an Onboarding Report that
/// names every stack, the CI file and the profile. The scan reads the
/// fixture and writes nothing.
#[test]
fn onboarding_multi_stack_fixture_proposes_path_scoped_checks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // A root Node project with a real `test` script.
    std::fs::write(
        root.join("package.json"),
        r#"{"name": "fixture", "version": "0.1.0", "scripts": {"test": "node --test"}}"#,
    )
    .unwrap();
    // A Rust service under `services/api` carrying the rustfmt marker.
    std::fs::create_dir_all(root.join("services/api")).unwrap();
    std::fs::write(
        root.join("services/api/Cargo.toml"),
        "[package]\nname = \"api\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(
        root.join("services/api/rustfmt.toml"),
        "hard_max_width = 100\n",
    )
    .unwrap();
    // A legacy PHP project under `legacy`.
    std::fs::create_dir_all(root.join("legacy")).unwrap();
    std::fs::write(root.join("legacy/composer.json"), r#"{"name": "legacy"}"#).unwrap();
    std::fs::write(root.join("legacy/phpunit.xml"), "<phpunit/>\n").unwrap();
    // An existing CI file at the root.
    std::fs::write(root.join("Jenkinsfile"), "node {}\n").unwrap();
    // A `node_modules` that the scan must ignore.
    std::fs::create_dir_all(root.join("node_modules/x")).unwrap();
    std::fs::write(root.join("node_modules/x/package.json"), r#"{"name": "x"}"#).unwrap();

    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "onboarding"
state_root = "{root}/state"
"#,
        root = root.display(),
    ))
    .unwrap();
    assert!(
        cfg.qa.checks.is_empty(),
        "the fixture config has no [[qa.checks]]"
    );

    // The fixture before the scan: the scan must write nothing.
    let before = snapshot_tree(root);

    let proposal = propose_onboarding(root, &cfg);

    // The fixture is read, never written.
    assert_eq!(
        snapshot_tree(root),
        before,
        "the onboarding scan wrote to the fixture"
    );

    // The project directories: the root, the legacy PHP project and the
    // Rust service, sorted by path; the `node_modules` is not a project.
    let projects: Vec<(&str, Vec<&str>)> = proposal
        .scan
        .projects
        .iter()
        .map(|p| {
            (
                p.path.as_str(),
                p.stacks.iter().map(|s| s.as_str()).collect(),
            )
        })
        .collect();
    assert_eq!(
        projects,
        vec![
            (".", vec!["node"]),
            ("legacy", vec!["php"]),
            ("services/api", vec!["cargo"]),
        ]
    );

    // The proposed checks, in order: the root node `test` with no path,
    // the legacy `phpunit` scoped to `legacy`, and the Rust service's
    // `fmt` and `test` scoped to `services/api`.
    let checks: Vec<(&str, Option<&str>, Vec<String>)> = proposal
        .checks
        .iter()
        .map(|c| (c.name.as_str(), c.path.as_deref(), c.command.clone()))
        .collect();
    assert_eq!(
        checks,
        vec![
            ("test", None, vec!["npm".to_owned(), "test".to_owned()]),
            (
                "legacy:phpunit",
                Some("legacy"),
                vec![
                    "vendor/bin/phpunit".to_owned(),
                    "--log-junit".to_owned(),
                    "phpunit-junit.xml".to_owned(),
                ]
            ),
            (
                "services/api:fmt",
                Some("services/api"),
                vec![
                    "cargo".to_owned(),
                    "fmt".to_owned(),
                    "--all".to_owned(),
                    "--check".to_owned(),
                ]
            ),
            (
                "services/api:test",
                Some("services/api"),
                vec!["cargo".to_owned(), "test".to_owned(), "-q".to_owned()]
            ),
        ]
    );

    // The `phpunit` check carries its junit result file; the others carry
    // none.
    let phpunit = proposal
        .checks
        .iter()
        .find(|c| c.name == "legacy:phpunit")
        .unwrap_or_else(|| panic!("no `legacy:phpunit` check: {checks:?}"));
    assert_eq!(phpunit.results.as_deref(), Some("phpunit-junit.xml"));
    assert_eq!(phpunit.format, Some(QaResultFormat::Junit));
    for check in &proposal.checks {
        if check.name != "legacy:phpunit" {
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

    // The existing CI file is recorded; there are no compose files.
    assert_eq!(proposal.scan.ci_files, vec!["Jenkinsfile".to_owned()]);
    assert!(
        proposal.scan.compose_files.is_empty(),
        "no compose files in the fixture: {:?}",
        proposal.scan.compose_files
    );

    // Existing CI was found: the profile is `qa-only`.
    assert_eq!(proposal.profile, "qa-only");

    // The proposed `fabricate.toml` parses with the config loader, turns
    // the QA stage on in `qa-only` mode, and its checks carry the paths.
    let parsed = Config::from_toml_str(&proposal.toml_text).unwrap_or_else(|e| {
        panic!(
            "the proposed fabricate.toml does not parse: {e}\n{}",
            proposal.toml_text
        )
    });
    assert!(
        parsed.qa.enabled,
        "the proposed config does not enable [qa]"
    );
    assert_eq!(
        parsed.qa.mode,
        QaConfigMode::QaOnly,
        "the proposed config is not in qa-only mode"
    );
    let parsed_checks: Vec<(&str, Option<&str>, Vec<String>)> = parsed
        .qa
        .checks
        .iter()
        .map(|c| (c.name.as_str(), c.path.as_deref(), c.command.clone()))
        .collect();
    assert_eq!(parsed_checks, checks);
    for (parsed_check, proposed_check) in parsed.qa.checks.iter().zip(&proposal.checks) {
        assert_eq!(
            parsed_check.results, proposed_check.results,
            "`{}` results differ",
            proposed_check.name
        );
        assert_eq!(
            parsed_check.format, proposed_check.format,
            "`{}` format differs",
            proposed_check.name
        );
    }

    // The Onboarding Report names every stack, the existing CI file and
    // the recommended profile.
    for needle in ["node", "cargo", "php", "Jenkinsfile", "qa-only"] {
        assert!(
            proposal.report.contains(needle),
            "the report does not name `{needle}`:\n{}",
            proposal.report
        );
    }
}

/// The files under `root` as sorted `(relative path, content)` pairs, to
/// prove the onboarding scan reads the fixture and writes nothing.
fn snapshot_tree(root: &std::path::Path) -> Vec<(String, String)> {
    fn go(base: &std::path::Path, dir: &std::path::Path, out: &mut Vec<(String, String)>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.filter_map(Result::ok) {
            let p = e.path();
            if p.is_dir() {
                go(base, &p, out);
            } else if let Ok(rel) = p.strip_prefix(base) {
                let content = std::fs::read_to_string(&p).unwrap_or_default();
                out.push((rel.to_string_lossy().replace('\\', "/"), content));
            }
        }
    }
    let mut out = Vec::new();
    go(root, root, &mut out);
    out.sort();
    out
}

/// A minimal factory config for the onboarding-scan tests: no
/// `[[qa.checks]]`, so `propose_onboarding` proposes from the scan.
fn onboarding_config(root: &std::path::Path) -> Config {
    Config::from_toml_str(&format!(
        r#"
[factory]
name = "onboarding"
state_root = "{root}/state"
"#,
        root = root.display(),
    ))
    .unwrap()
}

/// Repo onboarding scan (specs/repo-onboarding-scan.md, GH-100): one
/// Rust project with a test check and no existing CI recommends
/// `full-factory`.
#[test]
fn onboarding_single_rust_project_recommends_full_factory() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(root.join("rustfmt.toml"), "hard_max_width = 100\n").unwrap();

    let cfg = onboarding_config(root);
    let proposal = propose_onboarding(root, &cfg);

    assert_eq!(proposal.profile, "full-factory");
    assert_eq!(proposal.scan.projects.len(), 1);
    assert!(proposal.scan.ci_files.is_empty());
    // The Rust project proposes a `test` check.
    assert!(
        proposal.checks.iter().any(|c| c.name == "test"),
        "no `test` check proposed: {:?}",
        proposal.checks
    );
}

/// Repo onboarding scan (specs/repo-onboarding-scan.md, GH-100): a root
/// Node project plus a Python project, both with tests and no existing
/// CI, recommends `gradual` (more than one project directory).
#[test]
fn onboarding_node_and_python_recommends_gradual() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // A root Node project with a real `test` script.
    std::fs::write(
        root.join("package.json"),
        r#"{"name": "fixture", "version": "0.1.0", "scripts": {"test": "node --test"}}"#,
    )
    .unwrap();
    // A Python project under `tools/py` with a `tests` directory.
    std::fs::create_dir_all(root.join("tools/py/tests")).unwrap();
    std::fs::write(
        root.join("tools/py/pyproject.toml"),
        "[project]\nname = \"py\"\n",
    )
    .unwrap();
    std::fs::write(
        root.join("tools/py/tests/test_a.py"),
        "def test_a():\n    assert True\n",
    )
    .unwrap();

    let cfg = onboarding_config(root);
    let proposal = propose_onboarding(root, &cfg);

    assert_eq!(proposal.profile, "gradual");
    assert_eq!(proposal.scan.projects.len(), 2);
    assert!(proposal.scan.ci_files.is_empty());
}

/// Repo onboarding scan (specs/repo-onboarding-scan.md, GH-100): a repo
/// with no detectable tests recommends `qa-only`.
#[test]
fn onboarding_no_tests_recommends_qa_only() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // No stack markers: no project directories, no checks.
    std::fs::write(root.join("README.md"), "# fixture\n").unwrap();

    let cfg = onboarding_config(root);
    let proposal = propose_onboarding(root, &cfg);

    assert_eq!(proposal.profile, "qa-only");
    assert!(proposal.scan.projects.is_empty());
    assert!(proposal.checks.is_empty());
}

/// Repo onboarding scan (specs/repo-onboarding-scan.md, GH-100): a
/// config with non-empty `[[qa.checks]]` keeps exactly those checks in
/// the `propose_onboarding` proposal, and the proposed `fabricate.toml`
/// writes the configured checks.
#[test]
fn onboarding_configured_checks_are_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // A Rust fixture that would otherwise propose `fmt` and `test`.
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(root.join("rustfmt.toml"), "hard_max_width = 100\n").unwrap();

    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "onboarding"
state_root = "{root}/state"

[[qa.checks]]
name = "custom-a"
command = ["make", "check-a"]
path = "svc/a"

[[qa.checks]]
name = "custom-b"
command = ["make", "check-b"]
"#,
        root = root.display(),
    ))
    .unwrap();
    assert!(!cfg.qa.checks.is_empty());

    let proposal = propose_onboarding(root, &cfg);

    // Exactly the configured checks, same names, commands, paths, order.
    let checks: Vec<(&str, Option<&str>, Vec<String>)> = proposal
        .checks
        .iter()
        .map(|c| (c.name.as_str(), c.path.as_deref(), c.command.clone()))
        .collect();
    assert_eq!(
        checks,
        vec![
            (
                "custom-a",
                Some("svc/a"),
                vec!["make".to_owned(), "check-a".to_owned()]
            ),
            (
                "custom-b",
                None,
                vec!["make".to_owned(), "check-b".to_owned()]
            ),
        ]
    );

    // The proposed `fabricate.toml` writes the configured checks.
    let parsed = Config::from_toml_str(&proposal.toml_text).unwrap();
    let parsed_checks: Vec<(&str, Option<&str>)> = parsed
        .qa
        .checks
        .iter()
        .map(|c| (c.name.as_str(), c.path.as_deref()))
        .collect();
    assert_eq!(
        parsed_checks,
        vec![("custom-a", Some("svc/a")), ("custom-b", None)]
    );
}

/// Local CI runner (specs/repo-onboarding-scan.md, GH-100): a check with
/// `path = "sub"` runs with its working directory at `<worktree>/sub`,
/// so a script that passes only inside `sub/` passes the run.
#[test]
fn onboarding_runner_pathed_check_runs_in_subdir() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // A git checkout whose `sub/` holds a script that passes only when
    // run with its working directory at `sub/`.
    let checkout = root.join("checkout");
    std::fs::create_dir_all(checkout.join("sub")).unwrap();
    git_run(&checkout, &["init", "-q", "-b", "main"]);
    std::fs::write(checkout.join("sub/only_in_sub.txt"), "marker\n").unwrap();
    std::fs::write(
        checkout.join("sub/check.sh"),
        "#!/bin/sh\ntest -f only_in_sub.txt || exit 1\nexit 0\n",
    )
    .unwrap();
    git_run(&checkout, &["add", "."]);
    git_run(&checkout, &["commit", "-q", "-m", "sub check"]);
    git_run(&checkout, &["branch", "sub-branch"]);

    let state_root = root.join("state");
    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-ci-runner"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[qa]
enabled = true
slots = 2
background = ["fuzz"]
reserve_land_slots = 1

[[lanes]]
name = "qa"
slots = 2
stage = "qa"

[[routes]]
kind = "land.requested"
lane = "qa"

[[routes]]
kind = "qa.requested"
lane = "qa"

[[qa.checks]]
name = "sub-check"
command = ["sh", "check.sh"]
path = "sub"
"#,
        root = root.display(),
        co = checkout.display(),
    ))
    .unwrap();
    let disp = Dispatcher::open(&cfg).unwrap();

    let request = QaRequest {
        mode: QaMode::Land,
        r#ref: Some("sub-branch".to_owned()),
        patch: None,
        jobs: vec!["ci".to_owned()],
        targets: vec![],
        project: "qa-ci-runner".to_owned(),
    };
    let request_id = submit(&state_root, &request).unwrap();
    let _reports = settle(&cfg, &disp);

    let record_path = state_root
        .join("state")
        .join("qa")
        .join(format!("{request_id}.json"));
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    assert_eq!(
        record["state"],
        json!("passed"),
        "the pathed check should pass: {record:?}"
    );
    assert_eq!(record["verdict"], json!("pass"));
    let checks = record["checks"].as_array().unwrap();
    assert_eq!(checks[0]["name"], json!("sub-check"));
    assert_eq!(checks[0]["status"], json!("pass"));
}

/// Local CI runner (specs/repo-onboarding-scan.md, GH-100): a check
/// whose `path` is missing from the worktree fails the run with an
/// excerpt naming the missing path.
#[test]
fn onboarding_runner_missing_path_fails_naming_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    let checkout = root.join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    git_run(&checkout, &["init", "-q", "-b", "main"]);
    std::fs::write(checkout.join("run_test.sh"), "#!/bin/sh\nexit 0\n").unwrap();
    git_run(&checkout, &["add", "."]);
    git_run(&checkout, &["commit", "-q", "-m", "base"]);
    git_run(&checkout, &["branch", "missing-branch"]);

    let state_root = root.join("state");
    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-ci-runner"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[qa]
enabled = true
slots = 2
background = ["fuzz"]
reserve_land_slots = 1

[[lanes]]
name = "qa"
slots = 2
stage = "qa"

[[routes]]
kind = "land.requested"
lane = "qa"

[[routes]]
kind = "qa.requested"
lane = "qa"

[[qa.checks]]
name = "missing-check"
command = ["sh", "run_test.sh"]
path = "missing"
"#,
        root = root.display(),
        co = checkout.display(),
    ))
    .unwrap();
    let disp = Dispatcher::open(&cfg).unwrap();

    let request = QaRequest {
        mode: QaMode::Land,
        r#ref: Some("missing-branch".to_owned()),
        patch: None,
        jobs: vec!["ci".to_owned()],
        targets: vec![],
        project: "qa-ci-runner".to_owned(),
    };
    let request_id = submit(&state_root, &request).unwrap();
    let _reports = settle(&cfg, &disp);

    let record_path = state_root
        .join("state")
        .join("qa")
        .join(format!("{request_id}.json"));
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    assert_eq!(
        record["state"],
        json!("failed"),
        "the missing path should fail the run: {record:?}"
    );
    assert_eq!(record["verdict"], json!("fail"));
    let checks = record["checks"].as_array().unwrap();
    assert_eq!(checks[0]["name"], json!("missing-check"));
    assert_eq!(checks[0]["status"], json!("fail"));
    assert!(
        checks[0]["excerpt"]
            .as_str()
            .unwrap_or_default()
            .contains("missing"),
        "the excerpt does not name the missing path: {:?}",
        checks[0]["excerpt"]
    );
}

/// Repo onboarding scan (specs/repo-onboarding-scan.md, GH-100): a
/// `[[qa.checks]]` `path` that is not relative, or that contains `..`,
/// is rejected at config load with an error naming the check.
#[test]
fn onboarding_invalid_check_path_is_rejected_at_config_load() {
    // `path = "../x"` contains `..`.
    let bad = r#"
[factory]
name = "onboarding"
state_root = "state"

[[qa.checks]]
name = "bad-dotdot"
command = ["make", "check"]
path = "../x"
"#;
    match Config::from_toml_str(bad) {
        Err(ConfigError::Qa(msg)) => {
            assert!(msg.contains("bad-dotdot"), "{msg}");
            assert!(msg.contains(".."), "{msg}");
        }
        other => panic!("expected Qa error, got {other:?}"),
    }

    // An absolute path.
    let bad = r#"
[factory]
name = "onboarding"
state_root = "state"

[[qa.checks]]
name = "bad-abs"
command = ["make", "check"]
path = "/etc/passwd"
"#;
    match Config::from_toml_str(bad) {
        Err(ConfigError::Qa(msg)) => {
            assert!(msg.contains("bad-abs"), "{msg}");
        }
        other => panic!("expected Qa error, got {other:?}"),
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

/// Local CI runner (specs/qa-local-ci-runner.md, GH-95): a `ci` run for a
/// ref whose check fails is run to completion by the qa stage. The record
/// ends `failed` with `verdict = "fail"`, the full `commit` SHA, one
/// failing `checks` entry whose `excerpt` carries the test's error line,
/// the record `excerpt`, its `slot` cleared, exactly one `qa.finished`
/// inbox event carrying `request_id`, `verdict`, `commit`, `mode` and
/// `excerpt`, and the scratch worktree removed.
#[test]
fn failing_commit_stores_fail_verdict_with_the_test_error_line() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // A real git checkout holding a tiny project whose check fails and
    // prints its own error line.
    let checkout = root.join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    git_run(&checkout, &["init", "-q", "-b", "main"]);
    let error_line = "failing-test: expected 1, got 2";
    std::fs::write(
        checkout.join("run_test.sh"),
        format!("#!/bin/sh\necho '{error_line}'\nexit 1\n"),
    )
    .unwrap();
    git_run(&checkout, &["add", "."]);
    git_run(&checkout, &["commit", "-q", "-m", "failing test"]);
    git_run(&checkout, &["branch", "failing-branch"]);
    let sha = git_run(&checkout, &["rev-parse", "HEAD"]);

    let state_root = root.join("state");
    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-ci-runner"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[qa]
enabled = true
slots = 2
background = ["fuzz"]
reserve_land_slots = 1

[[lanes]]
name = "qa"
slots = 2
stage = "qa"

[[routes]]
kind = "land.requested"
lane = "qa"

[[routes]]
kind = "qa.requested"
lane = "qa"

[[qa.checks]]
name = "test"
command = ["sh", "run_test.sh"]
"#,
        root = root.display(),
        co = checkout.display(),
    ))
    .unwrap();
    let disp = Dispatcher::open(&cfg).unwrap();

    // Submit a `ci` run for the failing ref and settle the qa stage.
    let request = QaRequest {
        mode: QaMode::Land,
        r#ref: Some("failing-branch".to_owned()),
        patch: None,
        jobs: vec!["ci".to_owned()],
        targets: vec![],
        project: "qa-ci-runner".to_owned(),
    };
    let request_id = submit(&state_root, &request).unwrap();
    let _reports = settle(&cfg, &disp);

    // The record ends failed with the stored result. Read it as raw JSON:
    // the runner's result fields are asserted against the on-disk contract.
    let record_path = state_root
        .join("state")
        .join("qa")
        .join(format!("{request_id}.json"));
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    assert_eq!(
        record["state"],
        json!("failed"),
        "the record is not `failed`: {record:?}"
    );
    assert_eq!(record["verdict"], json!("fail"));
    assert_eq!(record["commit"], json!(sha));
    // One failing check whose excerpt carries the test's error line.
    let checks = record["checks"]
        .as_array()
        .unwrap_or_else(|| panic!("no `checks` on the record: {record:?}"));
    assert_eq!(checks.len(), 1, "expected one check, got {checks:?}");
    assert_eq!(checks[0]["name"], json!("test"));
    assert_eq!(checks[0]["status"], json!("fail"));
    assert!(
        checks[0]["excerpt"]
            .as_str()
            .unwrap_or_default()
            .contains(error_line),
        "the check excerpt does not carry the error line: {:?}",
        checks[0]["excerpt"]
    );
    // The record excerpt carries the error line too.
    assert!(
        record["excerpt"]
            .as_str()
            .unwrap_or_default()
            .contains(error_line),
        "the record excerpt does not carry the error line: {:?}",
        record["excerpt"]
    );
    // The slot is cleared.
    assert!(
        record["slot"].is_null(),
        "the slot is not cleared: {record:?}"
    );

    // Exactly one `qa.finished` inbox event, found by scanning the inbox
    // directories (it is unrouted in the fixture, so the dispatcher moved
    // it to `rejected/`).
    let finished = find_inbox_events(&state_root, "qa.finished");
    assert_eq!(
        finished.len(),
        1,
        "expected exactly one `qa.finished` event, got {finished:?}"
    );
    let ev = &finished[0];
    assert_eq!(ev["payload"]["request_id"], json!(request_id));
    assert_eq!(ev["payload"]["verdict"], json!("fail"));
    assert_eq!(ev["payload"]["commit"], json!(sha));
    assert_eq!(ev["payload"]["mode"], json!("land"));
    assert!(
        ev["payload"]["excerpt"]
            .as_str()
            .unwrap_or_default()
            .contains(error_line),
        "the `qa.finished` excerpt does not carry the error line: {:?}",
        ev["payload"]["excerpt"]
    );

    // The scratch worktree is gone.
    let wt = cfg.worktrees_root().join(format!("qa-{request_id}"));
    assert!(
        !wt.exists(),
        "the scratch worktree was not removed: {}",
        wt.display()
    );
}

/// A factory config for the local CI runner tests: a git `checkout`, a
/// `qa` lane with the given fixed slots, `fuzz` as the only background
/// job, one reserved land slot, and one `[[qa.checks]]` entry running
/// `sh run_test.sh` in the worktree.
fn runner_config(root: &std::path::Path, checkout: &std::path::Path, slots: u32) -> Config {
    Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-ci-runner"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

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

[[qa.checks]]
name = "test"
command = ["sh", "run_test.sh"]
"#,
        root = root.display(),
        co = checkout.display(),
    ))
    .unwrap()
}

/// Local CI runner (specs/qa-local-ci-runner.md, GH-95): a `ci` run for a
/// ref whose check passes ends the record `passed` with `verdict =
/// "pass"`, the full `commit` SHA, one passing `checks` entry, no record
/// `excerpt`, its `slot` cleared, exactly one `qa.finished` inbox event
/// carrying `request_id`, `verdict`, `commit` and `mode` with no
/// `excerpt`, and the scratch worktree removed.
#[test]
fn passing_commit_stores_pass_verdict_and_removes_the_scratch_worktree() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // A real git checkout holding a tiny project whose check passes.
    let checkout = root.join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    git_run(&checkout, &["init", "-q", "-b", "main"]);
    std::fs::write(checkout.join("run_test.sh"), "#!/bin/sh\necho ok\nexit 0\n").unwrap();
    git_run(&checkout, &["add", "."]);
    git_run(&checkout, &["commit", "-q", "-m", "passing test"]);
    git_run(&checkout, &["branch", "passing-branch"]);
    let sha = git_run(&checkout, &["rev-parse", "HEAD"]);

    let state_root = root.join("state");
    let cfg = runner_config(root, &checkout, 2);
    let disp = Dispatcher::open(&cfg).unwrap();

    // Submit a `ci` run for the passing ref and settle the qa stage.
    let request = QaRequest {
        mode: QaMode::Land,
        r#ref: Some("passing-branch".to_owned()),
        patch: None,
        jobs: vec!["ci".to_owned()],
        targets: vec![],
        project: "qa-ci-runner".to_owned(),
    };
    let request_id = submit(&state_root, &request).unwrap();
    let _reports = settle(&cfg, &disp);

    // The record ends passed with the stored result. Read it as raw JSON:
    // the runner's result fields are asserted against the on-disk contract.
    let record_path = state_root
        .join("state")
        .join("qa")
        .join(format!("{request_id}.json"));
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    assert_eq!(
        record["state"],
        json!("passed"),
        "the record is not `passed`: {record:?}"
    );
    assert_eq!(record["verdict"], json!("pass"));
    assert_eq!(record["commit"], json!(sha));
    // One passing check.
    let checks = record["checks"]
        .as_array()
        .unwrap_or_else(|| panic!("no `checks` on the record: {record:?}"));
    assert_eq!(checks.len(), 1, "expected one check, got {checks:?}");
    assert_eq!(checks[0]["name"], json!("test"));
    assert_eq!(checks[0]["status"], json!("pass"));
    assert_eq!(checks[0]["exit_code"], json!(0));
    // A pass carries no record excerpt, and the slot is cleared.
    assert!(
        record["excerpt"].is_null(),
        "a pass carries no record excerpt: {record:?}"
    );
    assert!(
        record["slot"].is_null(),
        "the slot is not cleared: {record:?}"
    );

    // Exactly one `qa.finished` inbox event, with no `excerpt` on pass.
    let finished = find_inbox_events(&state_root, "qa.finished");
    assert_eq!(
        finished.len(),
        1,
        "expected exactly one `qa.finished` event, got {finished:?}"
    );
    let ev = &finished[0];
    assert_eq!(ev["payload"]["request_id"], json!(request_id));
    assert_eq!(ev["payload"]["verdict"], json!("pass"));
    assert_eq!(ev["payload"]["commit"], json!(sha));
    assert_eq!(ev["payload"]["mode"], json!("land"));
    assert!(
        ev["payload"].get("excerpt").is_none(),
        "a pass carries no `qa.finished` excerpt: {ev:?}"
    );

    // The scratch worktree is gone.
    let wt = cfg.worktrees_root().join(format!("qa-{request_id}"));
    assert!(
        !wt.exists(),
        "the scratch worktree was not removed: {}",
        wt.display()
    );
}

/// L16a pluggable reporting (specs/qa-reporters.md, GH-127): a
/// `[[qa.reporters]]` entry with `kind = "github_pr"` keeps exactly one
/// pull-request comment per PR — found by the
/// `<!-- fabricate-qa-report -->` marker and updated in place — and writes
/// a commit status for each checked commit. Two `mode=land` `ci` runs on
/// the same branch (the second after one more commit) create the marker
/// comment once, on the first run, and patch it in place on the second,
/// and set one `success` status with context `fabricate/qa` per checked
/// commit. A reporter never changes the verdict: both records end
/// `passed`/`pass`, and the inbox still carries exactly one `qa.finished`
/// plus one `land.passed` per run, with unchanged payloads.
#[test]
fn github_pr_reporter_updates_one_comment_in_place_and_sets_commit_status() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // A real git checkout holding a tiny project whose check passes.
    let checkout = root.join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    git_run(&checkout, &["init", "-q", "-b", "main"]);
    std::fs::write(checkout.join("run_test.sh"), "#!/bin/sh\necho ok\nexit 0\n").unwrap();
    git_run(&checkout, &["add", "."]);
    git_run(&checkout, &["commit", "-q", "-m", "first"]);
    git_run(&checkout, &["branch", "pr-branch"]);
    let sha1 = git_run(&checkout, &["rev-parse", "pr-branch"]);

    // A fake `gh` that appends each call's argv to `gh.log` and answers the
    // PR list, the comment list/create, the comment edit and the commit
    // status write the `github_pr` reporter uses.
    let bin = root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let gh = common::script(
        &bin,
        "gh",
        r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
[ "$#" -eq 0 ] && exit 0
case "$1" in
pr)
  echo '[{"number":123,"url":"https://github.com/o/n/pull/123"}]'
  ;;
issue)
  touch "$here/comment-created"
  echo "https://github.com/o/n/pull/123#issuecomment-456"
  ;;
api)
  for a in "$@"; do
    case "$a" in
      repos/o/n/issues/123/comments)
        if [ -f "$here/comment-created" ]; then
          echo '[{"id":456,"body":"<!-- fabricate-qa-report --> stale"}]'
        else
          echo '[]'
        fi
        ;;
      repos/o/n/issues/comments/456)
        touch "$here/comment-patched"
        ;;
      repos/o/n/statuses/*)
        touch "$here/status-set"
        ;;
    esac
  done
  ;;
esac
exit 0
"#,
    );

    let state_root = root.join("state");
    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-reporters"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[tools]
gh = "{gh}"

[qa]
enabled = true
slots = 2
background = ["fuzz"]
reserve_land_slots = 1

[[lanes]]
name = "qa"
slots = 2
stage = "qa"

[[routes]]
kind = "land.requested"
lane = "qa"

[[routes]]
kind = "qa.requested"
lane = "qa"

[[qa.checks]]
name = "test"
command = ["sh", "run_test.sh"]

[[qa.reporters]]
kind = "github_pr"
"#,
        root = root.display(),
        co = checkout.display(),
        gh = gh.display(),
    ))
    .unwrap();
    let disp = Dispatcher::open(&cfg).unwrap();

    // Run 1: a `mode=land` `ci` run for the branch, settled.
    let request = QaRequest {
        mode: QaMode::Land,
        r#ref: Some("pr-branch".to_owned()),
        patch: None,
        jobs: vec!["ci".to_owned()],
        targets: vec![],
        project: "qa-reporters".to_owned(),
    };
    let request_id1 = submit(&state_root, &request).unwrap();
    settle(&cfg, &disp);

    // Run 2: one more commit on the branch, then another `ci` run.
    git_run(&checkout, &["checkout", "-q", "pr-branch"]);
    std::fs::write(
        checkout.join("run_test.sh"),
        "#!/bin/sh\necho ok2\nexit 0\n",
    )
    .unwrap();
    git_run(&checkout, &["add", "."]);
    git_run(&checkout, &["commit", "-q", "-m", "second"]);
    let sha2 = git_run(&checkout, &["rev-parse", "pr-branch"]);

    let request_id2 = submit(&state_root, &request).unwrap();
    settle(&cfg, &disp);

    // A reporter never changes the verdict: both records end `passed`/`pass`
    // with their checked commit.
    for (id, sha) in [
        (request_id1.as_str(), sha1.as_str()),
        (request_id2.as_str(), sha2.as_str()),
    ] {
        let record_path = state_root
            .join("state")
            .join("qa")
            .join(format!("{id}.json"));
        let record: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
        assert_eq!(
            record["state"],
            json!("passed"),
            "record {id} is not `passed`: {record:?}"
        );
        assert_eq!(
            record["verdict"],
            json!("pass"),
            "record {id} is not `pass`: {record:?}"
        );
        assert_eq!(
            record["commit"],
            json!(sha),
            "record {id} has the wrong commit: {record:?}"
        );
    }

    // The inbox still carries exactly one `qa.finished` and one
    // `land.passed` per run, with the unchanged payloads.
    let finished = find_inbox_events(&state_root, "qa.finished");
    assert_eq!(
        finished.len(),
        2,
        "expected two `qa.finished` events, got {finished:?}"
    );
    let land_passed = find_inbox_events(&state_root, "land.passed");
    assert_eq!(
        land_passed.len(),
        2,
        "expected two `land.passed` events, got {land_passed:?}"
    );
    for (id, sha) in [
        (request_id1.as_str(), sha1.as_str()),
        (request_id2.as_str(), sha2.as_str()),
    ] {
        let ev = finished
            .iter()
            .find(|e| e["payload"]["request_id"] == json!(id))
            .unwrap_or_else(|| panic!("no `qa.finished` for {id}: {finished:?}"));
        assert_eq!(ev["payload"]["verdict"], json!("pass"));
        assert_eq!(ev["payload"]["commit"], json!(sha));
        assert_eq!(ev["payload"]["mode"], json!("land"));
        assert!(
            ev["payload"].get("excerpt").is_none(),
            "a pass carries no `qa.finished` excerpt: {ev:?}"
        );
        let land = land_passed
            .iter()
            .find(|e| e["payload"]["request_id"] == json!(id))
            .unwrap_or_else(|| panic!("no `land.passed` for {id}: {land_passed:?}"));
        assert_eq!(land["payload"]["commit"], json!(sha));
        assert_eq!(land["payload"]["ref"], json!("pr-branch"));
    }

    // The `gh` log: across both runs, exactly one comment create, exactly
    // one in-place patch of that comment, and one status per checked commit.
    let log = std::fs::read_to_string(bin.join("gh.log")).unwrap_or_default();

    // Exactly one `issue comment 123` (create) across both runs; its body
    // carries the marker, the verdict and sha1.
    let creates: Vec<&str> = log
        .lines()
        .filter(|l| l.contains("issue comment 123"))
        .collect();
    assert_eq!(
        creates.len(),
        1,
        "expected exactly one `issue comment 123` across both runs, got {creates:?}:\n{log}"
    );
    let created = &log[log.find("issue comment 123").unwrap()..];
    assert!(
        created.contains("<!-- fabricate-qa-report -->"),
        "the created comment body lacks the marker:\n{created}"
    );
    assert!(
        created.contains("pass"),
        "the created comment body lacks the verdict:\n{created}"
    );
    assert!(
        created.contains(sha1.as_str()),
        "the created comment body lacks sha1:\n{created}"
    );

    // Run 2 updated the one comment in place: exactly one `api` PATCH of
    // comment 456, and no second create.
    let patches: Vec<&str> = log
        .lines()
        .filter(|l| l.contains("PATCH") && l.contains("repos/o/n/issues/comments/456"))
        .collect();
    assert_eq!(
        patches.len(),
        1,
        "expected exactly one PATCH of comment 456, got {patches:?}:\n{log}"
    );

    // One commit status per checked commit, each `success` with context
    // `fabricate/qa`.
    for sha in [sha1.as_str(), sha2.as_str()] {
        let path = format!("repos/o/n/statuses/{sha}");
        let statuses: Vec<&str> = log
            .lines()
            .filter(|l| {
                l.contains("POST")
                    && l.contains(path.as_str())
                    && l.contains("state=success")
                    && l.contains("context=fabricate/qa")
            })
            .collect();
        assert_eq!(
            statuses.len(),
            1,
            "expected exactly one status POST for {sha}, got {statuses:?}:\n{log}"
        );
    }
}

/// L16a pluggable reporting (specs/qa-reporters.md, GH-127): the
/// `[[qa.reporters]]` entry with `kind = "email"` sends a plain-text
/// summary of the finished record to `FABRICATE_QA_EMAIL_TO` via
/// localhost sendmail. The summary carries the request's identity, its
/// verdict and — on a fail — the scrubbed excerpt, and never the
/// request's patch or a secret's value. A reporter failure never changes
/// the verdict: with `FABRICATE_QA_EMAIL_TO` unset the run still ends
/// `failed`/`fail`.
#[test]
fn email_reporter_formats_scrubbed_summary_without_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let secret = "s3cr3t-email-value";
    std::fs::write(root.join("secret.txt"), format!("{secret}\n")).unwrap();

    // A finished failing record whose excerpt carries the secret and
    // whose request carries a patch.
    let rec = QaRecord {
        request_id: "qa-000123".to_owned(),
        state: QaState::Failed,
        request: QaRequest {
            mode: QaMode::Land,
            r#ref: Some("email-branch".to_owned()),
            patch: Some("MARKER-EMAIL-PATCH-TEXT".to_owned()),
            jobs: vec!["ci".to_owned()],
            targets: vec![],
            project: "qa-reporters".to_owned(),
        },
        slot: None,
        shared_with: None,
        verdict: Some("fail".to_owned()),
        commit: Some("e15m0c0mm17".to_owned()),
        checks: None,
        excerpt: Some(format!("boom: token={secret}")),
        failures: None,
        impact: None,
        deps: None,
        fuzz: None,
        repro_tests: None,
        testgen: None,
        eval: None,
        browser: None,
        grinder: None,
    };

    // The summary carries the identity, the verdict and the scrubbed
    // excerpt, and never the patch or the raw secret.
    let fmt_cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-reporters"
state_root = "{root}/state"

[secrets.report_secret]
file = "{sec}"
"#,
        root = root.display(),
        sec = root.join("secret.txt").display(),
    ))
    .unwrap();
    let summary = format_email_summary(&fmt_cfg, &rec);
    assert!(
        summary.contains("qa-000123"),
        "the summary lacks the request id: {summary}"
    );
    assert!(
        summary.contains("fail"),
        "the summary lacks the verdict: {summary}"
    );
    assert!(
        summary.contains("e15m0c0mm17"),
        "the summary lacks the commit: {summary}"
    );
    assert!(
        summary.contains("[redacted]"),
        "the summary does not carry `[redacted]`: {summary}"
    );
    assert!(
        !summary.contains(secret),
        "the summary carries the raw secret: {summary}"
    );
    assert!(
        !summary.contains("MARKER-EMAIL-PATCH-TEXT"),
        "the summary carries the patch: {summary}"
    );

    // Delivery: a `mode=land` `ci` run whose check fails printing the
    // secret, with a fake sendmail on PATH that appends its stdin to
    // `mail.txt`.
    let checkout = root.join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    git_run(&checkout, &["init", "-q", "-b", "main"]);
    std::fs::write(
        checkout.join("run_test.sh"),
        format!("#!/bin/sh\necho 'token={secret}'\nexit 1\n"),
    )
    .unwrap();
    git_run(&checkout, &["add", "."]);
    git_run(&checkout, &["commit", "-q", "-m", "leaky test"]);
    git_run(&checkout, &["branch", "email-branch"]);

    let bin = root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let _sendmail = common::script(
        &bin,
        "sendmail",
        r#"
here=$(dirname "$0")
[ "$#" -eq 0 ] && exit 0
cat >> "$here/mail.txt"
"#,
    );

    let state_root = root.join("state");
    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-reporters"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[qa]
enabled = true
slots = 2
background = ["fuzz"]
reserve_land_slots = 1

[secrets.report_secret]
file = "{sec}"

[[lanes]]
name = "qa"
slots = 2
stage = "qa"

[[routes]]
kind = "land.requested"
lane = "qa"

[[routes]]
kind = "qa.requested"
lane = "qa"

[[qa.checks]]
name = "test"
command = ["sh", "run_test.sh"]

[[qa.reporters]]
kind = "email"
"#,
        root = root.display(),
        co = checkout.display(),
        sec = root.join("secret.txt").display(),
    ))
    .unwrap();
    let disp = Dispatcher::open(&cfg).unwrap();

    // The request carries a valid diff patch; the summary must never
    // carry it.
    let patch = "diff --git a/patched.txt b/patched.txt\nnew file mode 100644\nindex 0000000..e69de29\n--- /dev/null\n+++ b/patched.txt\n@@ -0,0 +1 @@\n+MARKER-EMAIL-PATCH-DELIVERY\n";
    let request = QaRequest {
        mode: QaMode::Land,
        r#ref: Some("email-branch".to_owned()),
        patch: Some(patch.to_owned()),
        jobs: vec!["ci".to_owned()],
        targets: vec![],
        project: "qa-reporters".to_owned(),
    };

    // The fake sendmail is first on PATH, and the recipient is set.
    let old_path = std::env::var_os("PATH");
    std::env::set_var(
        "PATH",
        format!(
            "{}:{}",
            bin.display(),
            old_path
                .as_deref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default()
        ),
    );
    std::env::set_var("FABRICATE_QA_EMAIL_TO", "qa@example.test");

    let request_id = submit(&state_root, &request).unwrap();
    let _reports = settle(&cfg, &disp);

    std::env::remove_var("FABRICATE_QA_EMAIL_TO");
    std::env::set_var("PATH", old_path.unwrap_or_default());

    // The run ends failed/fail, and the mail carries the identity, the
    // verdict and the scrubbed excerpt, and never the patch or the raw
    // secret.
    let record_path = state_root
        .join("state")
        .join("qa")
        .join(format!("{request_id}.json"));
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    assert_eq!(
        record["state"],
        json!("failed"),
        "the record is not `failed`: {record:?}"
    );
    assert_eq!(
        record["verdict"],
        json!("fail"),
        "the record is not `fail`: {record:?}"
    );
    let mail = std::fs::read_to_string(bin.join("mail.txt")).unwrap_or_default();
    assert!(
        mail.contains(request_id.as_str()),
        "the mail does not carry the request id:\n{mail}"
    );
    assert!(
        mail.contains("fail"),
        "the mail does not carry the verdict:\n{mail}"
    );
    assert!(
        mail.contains("[redacted]"),
        "the mail does not carry `[redacted]`:\n{mail}"
    );
    assert!(
        !mail.contains(secret),
        "the mail carries the raw secret:\n{mail}"
    );
    assert!(
        !mail.contains("MARKER-EMAIL-PATCH-DELIVERY"),
        "the mail carries the patch:\n{mail}"
    );

    // A reporter failure never changes the verdict: with
    // `FABRICATE_QA_EMAIL_TO` unset the run still ends `failed`/`fail`.
    let request_id2 = submit(&state_root, &request).unwrap();
    let _reports = settle(&cfg, &disp);
    let record_path = state_root
        .join("state")
        .join("qa")
        .join(format!("{request_id2}.json"));
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    assert_eq!(
        record["state"],
        json!("failed"),
        "the record is not `failed`: {record:?}"
    );
    assert_eq!(
        record["verdict"],
        json!("fail"),
        "the record is not `fail`: {record:?}"
    );
}

/// L16a pluggable reporting (specs/qa-reporters.md, GH-127): the
/// `[[qa.reporters]]` entry with `kind = "webhook"` POSTs a CloudEvents
/// 1.0 JSON payload of the finished run to the URL in the env var named
/// by the reporter's `url_env`. A reporter fires only when its `on` list
/// is empty or names an emitted event: for a failing `mode=land` run, a
/// reporter with no `on` and one with `on = ["land.failed"]` fire, and
/// one with `on = ["land.passed"]` does not. The payload carries the
/// run's identity, verdict, commit, mode and scrubbed excerpt, and never
/// the request's patch or a secret's value.
#[test]
fn webhook_reporter_posts_cloudevents_payload_and_respects_on_filter() {
    use std::io::Write;
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let secret = "s3cr3t-webhook-value";
    std::fs::write(root.join("secret.txt"), format!("{secret}\n")).unwrap();

    // A real git checkout whose check fails printing the secret.
    let checkout = root.join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    git_run(&checkout, &["init", "-q", "-b", "main"]);
    std::fs::write(
        checkout.join("run_test.sh"),
        format!("#!/bin/sh\necho 'token={secret}'\nexit 1\n"),
    )
    .unwrap();
    git_run(&checkout, &["add", "."]);
    git_run(&checkout, &["commit", "-q", "-m", "leaky test"]);
    git_run(&checkout, &["branch", "webhook-branch"]);

    // A local server that accepts exactly two connections and records
    // each request's path and body.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let received = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let server = {
        let received = received.clone();
        std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let (path, body) = read_webhook_request(&mut stream);
                received.lock().unwrap().push((path, body));
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .unwrap();
            }
        })
    };

    let state_root = root.join("state");
    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-reporters"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[qa]
enabled = true
slots = 2
background = ["fuzz"]
reserve_land_slots = 1

[secrets.webhook_secret]
file = "{sec}"

[[lanes]]
name = "qa"
slots = 2
stage = "qa"

[[routes]]
kind = "land.requested"
lane = "qa"

[[routes]]
kind = "qa.requested"
lane = "qa"

[[qa.checks]]
name = "test"
command = ["sh", "run_test.sh"]

[[qa.reporters]]
kind = "webhook"
url_env = "FABRICATE_TEST_QA_WEBHOOK_A"

[[qa.reporters]]
kind = "webhook"
url_env = "FABRICATE_TEST_QA_WEBHOOK_B"
on = ["land.passed"]

[[qa.reporters]]
kind = "webhook"
url_env = "FABRICATE_TEST_QA_WEBHOOK_C"
on = ["land.failed"]
"#,
        root = root.display(),
        co = checkout.display(),
        sec = root.join("secret.txt").display(),
    ))
    .unwrap();
    let disp = Dispatcher::open(&cfg).unwrap();

    std::env::set_var(
        "FABRICATE_TEST_QA_WEBHOOK_A",
        format!("http://{addr}/hook-a"),
    );
    std::env::set_var(
        "FABRICATE_TEST_QA_WEBHOOK_B",
        format!("http://{addr}/hook-b"),
    );
    std::env::set_var(
        "FABRICATE_TEST_QA_WEBHOOK_C",
        format!("http://{addr}/hook-c"),
    );

    // One failing `mode=land` `ci` run, carrying a valid diff patch the
    // payload must never carry.
    let patch = "diff --git a/patched.txt b/patched.txt\nnew file mode 100644\nindex 0000000..e69de29\n--- /dev/null\n+++ b/patched.txt\n@@ -0,0 +1 @@\n+MARKER-WEBHOOK-PATCH-TEXT\n";
    let request = QaRequest {
        mode: QaMode::Land,
        r#ref: Some("webhook-branch".to_owned()),
        patch: Some(patch.to_owned()),
        jobs: vec!["ci".to_owned()],
        targets: vec![],
        project: "qa-reporters".to_owned(),
    };
    let request_id = submit(&state_root, &request).unwrap();
    let _reports = settle(&cfg, &disp);

    std::env::remove_var("FABRICATE_TEST_QA_WEBHOOK_A");
    std::env::remove_var("FABRICATE_TEST_QA_WEBHOOK_B");
    std::env::remove_var("FABRICATE_TEST_QA_WEBHOOK_C");

    // The run ends failed/fail.
    let record_path = state_root
        .join("state")
        .join("qa")
        .join(format!("{request_id}.json"));
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    assert_eq!(
        record["state"],
        json!("failed"),
        "the record is not `failed`: {record:?}"
    );
    assert_eq!(
        record["verdict"],
        json!("fail"),
        "the record is not `fail`: {record:?}"
    );

    // Both firing reporters were answered, so the server has finished.
    server.join().unwrap();

    // Exactly the two reporters that fire on a failing `mode=land` run:
    // the one with no `on` and the one with `on = ["land.failed"]`.
    let received = received.lock().unwrap().clone();
    let paths: Vec<&str> = received.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(
        paths,
        vec!["/hook-a", "/hook-c"],
        "expected exactly /hook-a and /hook-c, got {paths:?}"
    );
    assert!(
        !paths.contains(&"/hook-b"),
        "the `land.passed`-only reporter must not fire on a fail: {paths:?}"
    );

    // Each payload is a CloudEvents 1.0 event carrying the run's
    // identity, verdict, commit, mode and scrubbed excerpt, and never the
    // patch or the raw secret.
    for (_, body) in &received {
        let v: serde_json::Value =
            serde_json::from_str(body).unwrap_or_else(|e| panic!("not JSON: {e}: {body}"));
        assert_eq!(v["specversion"], json!("1.0"), "payload: {v:?}");
        assert_eq!(v["id"], json!(request_id), "payload: {v:?}");
        assert_eq!(v["type"], json!("qa.finished"), "payload: {v:?}");
        let time = v["time"].as_str().unwrap_or_default();
        assert!(
            is_iso8601(time),
            "the `time` is not `YYYY-MM-DDTHH:MM:SS.mmmZ`: {time:?}"
        );
        assert_eq!(
            v["datacontenttype"],
            json!("application/json"),
            "payload: {v:?}"
        );
        assert_eq!(v["data"]["request_id"], json!(request_id), "payload: {v:?}");
        assert_eq!(v["data"]["verdict"], json!("fail"), "payload: {v:?}");
        assert!(
            v["data"]["commit"]
                .as_str()
                .map(|s| !s.is_empty())
                .unwrap_or(false),
            "the `data.commit` is empty: {v:?}"
        );
        assert_eq!(v["data"]["mode"], json!("land"), "payload: {v:?}");
        let excerpt = v["data"]["excerpt"].as_str().unwrap_or_default();
        assert!(
            excerpt.contains("[redacted]"),
            "the excerpt does not carry `[redacted]`: {excerpt:?}"
        );
        assert!(
            !excerpt.contains(secret),
            "the excerpt carries the raw secret: {excerpt:?}"
        );
        assert!(
            !body.contains("MARKER-WEBHOOK-PATCH-TEXT"),
            "the payload carries the patch: {body}"
        );
        assert!(
            !body.contains(secret),
            "the payload carries the raw secret: {body}"
        );
    }
}

/// L16a pluggable reporting (specs/qa-reporters.md, GH-127):
/// `qa::format_atom_feed` and `qa::format_cloudevents_feed` build a
/// scrubbed Atom XML feed and a CloudEvents JSON feed from the finished
/// records: one entry per record with a verdict, in input order, carrying
/// the verdicts and scrubbed excerpts only — never the request's patch,
/// never a secret's value. A record without a verdict is omitted.
#[test]
fn atom_and_cloudevents_feed_builders_emit_scrubbed_entries() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let secret = "s3cr3t-feed-value";
    std::fs::write(root.join("secret.txt"), format!("{secret}\n")).unwrap();

    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-reporters"
state_root = "{root}/state"

[secrets.feed_secret]
file = "{sec}"
"#,
        root = root.display(),
        sec = root.join("secret.txt").display(),
    ))
    .unwrap();

    // A finished pass, a finished fail whose excerpt carries the secret
    // and whose request carries a patch, and a queued record with no
    // verdict.
    let rec_pass = QaRecord {
        request_id: "qa-000001".to_owned(),
        state: QaState::Passed,
        request: QaRequest {
            mode: QaMode::Land,
            r#ref: Some("feed-pass".to_owned()),
            patch: None,
            jobs: vec!["ci".to_owned()],
            targets: vec![],
            project: "qa-reporters".to_owned(),
        },
        slot: None,
        shared_with: None,
        verdict: Some("pass".to_owned()),
        commit: Some("aaa111".to_owned()),
        checks: None,
        excerpt: None,
        failures: None,
        impact: None,
        deps: None,
        fuzz: None,
        repro_tests: None,
        testgen: None,
        eval: None,
        browser: None,
        grinder: None,
    };
    let rec_fail = QaRecord {
        request_id: "qa-000002".to_owned(),
        state: QaState::Failed,
        request: QaRequest {
            mode: QaMode::Check,
            r#ref: Some("feed-fail".to_owned()),
            patch: Some("MARKER-PATCH-TEXT".to_owned()),
            jobs: vec!["ci".to_owned()],
            targets: vec![],
            project: "qa-reporters".to_owned(),
        },
        slot: None,
        shared_with: None,
        verdict: Some("fail".to_owned()),
        commit: Some("bbb222".to_owned()),
        checks: None,
        excerpt: Some(format!("boom: token={secret} & more")),
        failures: None,
        impact: None,
        deps: None,
        fuzz: None,
        repro_tests: None,
        testgen: None,
        eval: None,
        browser: None,
        grinder: None,
    };
    let rec_queued = QaRecord {
        request_id: "qa-000003".to_owned(),
        state: QaState::Queued,
        request: QaRequest {
            mode: QaMode::Check,
            r#ref: Some("feed-queued".to_owned()),
            patch: None,
            jobs: vec!["ci".to_owned()],
            targets: vec![],
            project: "qa-reporters".to_owned(),
        },
        slot: None,
        shared_with: None,
        verdict: None,
        commit: None,
        checks: None,
        excerpt: None,
        failures: None,
        impact: None,
        deps: None,
        fuzz: None,
        repro_tests: None,
        testgen: None,
        eval: None,
        browser: None,
        grinder: None,
    };
    let records = vec![rec_pass, rec_fail, rec_queued];
    let now_ms = 1_700_000_000_000;

    // The Atom feed: one entry per finished record, in input order,
    // scrubbed, with the `&` in the fail excerpt escaped.
    let atom = format_atom_feed(&cfg, &records, now_ms);
    assert!(
        atom.contains("<feed xmlns=\"http://www.w3.org/2005/Atom\">"),
        "the feed lacks the Atom root:\n{atom}"
    );
    assert_eq!(
        atom.matches("<entry>").count(),
        2,
        "expected two entries:\n{atom}"
    );
    assert!(
        atom.contains("qa-000001"),
        "the feed lacks the pass record:\n{atom}"
    );
    assert!(
        atom.contains("qa-000002"),
        "the feed lacks the fail record:\n{atom}"
    );
    assert!(
        !atom.contains("qa-000003"),
        "the feed carries the verdict-less record:\n{atom}"
    );
    assert!(
        atom.contains("qa-000001: pass"),
        "the feed lacks the pass title:\n{atom}"
    );
    assert!(
        atom.contains("qa-000002: fail"),
        "the feed lacks the fail title:\n{atom}"
    );
    assert!(
        atom.contains("[redacted]"),
        "the feed does not carry `[redacted]`:\n{atom}"
    );
    assert!(
        atom.contains("&amp;"),
        "the feed does not escape `&`:\n{atom}"
    );
    assert!(
        !atom.contains(secret),
        "the feed carries the raw secret:\n{atom}"
    );
    assert!(
        !atom.contains("MARKER-PATCH-TEXT"),
        "the feed carries the patch:\n{atom}"
    );

    // The CloudEvents feed: a JSON array with one event per finished
    // record, in input order, scrubbed.
    let feed = format_cloudevents_feed(&cfg, &records, now_ms);
    let events: Vec<serde_json::Value> =
        serde_json::from_str(&feed).unwrap_or_else(|e| panic!("not a JSON array: {e}: {feed}"));
    assert_eq!(events.len(), 2, "expected two events: {feed}");
    for ev in &events {
        assert_eq!(ev["specversion"], json!("1.0"), "event: {ev:?}");
        assert_eq!(ev["type"], json!("qa.finished"), "event: {ev:?}");
        assert!(
            ev["id"]
                .as_str()
                .map(|s| s.starts_with("qa-"))
                .unwrap_or(false),
            "the `id` is not a request id: {ev:?}"
        );
        assert!(
            ev["data"]["verdict"].as_str().is_some(),
            "the `data.verdict` is missing: {ev:?}"
        );
        assert!(
            ev["data"]["commit"].as_str().is_some(),
            "the `data.commit` is missing: {ev:?}"
        );
        assert!(
            ev["data"]["mode"].as_str().is_some(),
            "the `data.mode` is missing: {ev:?}"
        );
    }
    let fail_ev = events
        .iter()
        .find(|e| e["id"] == json!("qa-000002"))
        .unwrap_or_else(|| panic!("no event for qa-000002: {feed}"));
    assert_eq!(
        fail_ev["data"]["verdict"],
        json!("fail"),
        "event: {fail_ev:?}"
    );
    assert_eq!(
        fail_ev["data"]["mode"],
        json!("check"),
        "event: {fail_ev:?}"
    );
    let excerpt = fail_ev["data"]["excerpt"].as_str().unwrap_or_default();
    assert!(
        excerpt.contains("[redacted]"),
        "the excerpt does not carry `[redacted]`: {excerpt:?}"
    );
    assert!(
        !feed.contains(secret),
        "the feed carries the raw secret:\n{feed}"
    );
    assert!(
        !feed.contains("MARKER-PATCH-TEXT"),
        "the feed carries the patch:\n{feed}"
    );
}

/// Read one HTTP request (request line, headers, body) from `stream`;
/// return (path, body).
fn read_webhook_request(stream: &mut std::net::TcpStream) -> (String, String) {
    use std::io::Read;
    let mut buf: Vec<u8> = Vec::new();
    let mut tmp = [0u8; 4096];
    let head_end = loop {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
        let n = stream.read(&mut tmp).unwrap();
        assert!(n > 0, "the client closed the connection");
        buf.extend_from_slice(&tmp[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut body = buf[head_end..].to_vec();
    let content_length = head
        .lines()
        .skip(1)
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while body.len() < content_length {
        let n = stream.read(&mut tmp).unwrap();
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_length);
    let path = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or_default()
        .to_owned();
    (path, String::from_utf8_lossy(&body).into_owned())
}

/// `t` is a `YYYY-MM-DDTHH:MM:SS.mmmZ` timestamp.
fn is_iso8601(t: &str) -> bool {
    let b = t.as_bytes();
    if b.len() != 24 {
        return false;
    }
    let is_digit =
        |i: usize| matches!(i, 0..=3 | 5..=6 | 8..=9 | 11..=12 | 14..=15 | 17..=18 | 20..=22);
    b.iter().enumerate().all(|(i, c)| {
        if is_digit(i) {
            c.is_ascii_digit()
        } else {
            true
        }
    }) && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b'T'
        && b[13] == b':'
        && b[16] == b':'
        && b[19] == b'.'
        && b[23] == b'Z'
}

/// L14 baseline and flake tracker (specs/qa-baseline-flake.md, GH-123):
/// a `ci` run with a failing `[[qa.checks]]` check stores one structured
/// `failures` packet per failed test parsed from that check's scrubbed
/// output (or one packet for the check itself when no test failure is
/// parsed), tags each packet `new_vs_main` against the main baseline,
/// reruns a suspicious (new-versus-main) failing check right away up to
/// `[qa] flake_retries` times, and tags a flaky pass `flaky`. Four
/// scenarios, each in its own temp dir, in the local CI runner fixture
/// style (a real git checkout, `submit`, `settle`, and the raw record
/// JSON):
///
/// 1. A pre-existing main failure — the Day-0 baseline's failing `test`
///    check's excerpt names the test — is tagged `new_vs_main = false`,
///    is not rerun (the script runs exactly once), and ends the run
///    `failed`.
/// 2. An intermittent failure that passes on the rerun (no baseline, so
///    `new_vs_main = true`) ends the run `passed` with the check entry
///    replaced by the passing rerun, the script runs exactly twice, and
///    the packet is tagged `flaky = true`.
/// 3. A new failure that keeps failing (no baseline, `flake_retries = 1`)
///    ends the run `failed`, the script runs exactly twice, and the
///    packet is a `check` packet tagged `new_vs_main = true`,
///    `flaky = false`.
/// 4. A passing `ci` run stores `failures` as `[]`.
#[test]
fn baseline_and_flake_tracker_tags_failures_and_emits_failure_packets() {
    // Scenario 1: a pre-existing main failure is tagged
    // `new_vs_main = false` and is not rerun.
    {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        // A real git checkout whose check always fails, printing
        // libtest-style output, and counting its runs in a file outside
        // the checkout.
        let checkout = root.join("checkout");
        std::fs::create_dir(&checkout).unwrap();
        git_run(&checkout, &["init", "-q", "-b", "main"]);
        let count = root.join("runs-old.txt");
        std::fs::write(
            checkout.join("run_test.sh"),
            format!(
                "#!/bin/sh\nn=$(cat '{c}' 2>/dev/null || echo 0)\nn=$((n+1))\necho \"$n\" > '{c}'\necho 'test tests::old_case ... FAILED'\necho \"thread 'tests::old_case' panicked at src/lib.rs:12:5:\"\nexit 1\n",
                c = count.display(),
            ),
        )
        .unwrap();
        git_run(&checkout, &["add", "."]);
        git_run(&checkout, &["commit", "-q", "-m", "old failing test"]);
        git_run(&checkout, &["branch", "old-fail-branch"]);
        let sha = git_run(&checkout, &["rev-parse", "HEAD"]);

        let state_root = root.join("state");
        // The Day-0 baseline: the `test` check failed on main, and its
        // excerpt names the failing test, so the packet is pre-existing.
        let onboarding = state_root.join("onboarding");
        std::fs::create_dir_all(&onboarding).unwrap();
        let baseline = json!({
            "commit": sha,
            "profile": "qa-only",
            "checks": [
                {
                    "name": "test",
                    "path": null,
                    "command": ["sh", "run_test.sh"],
                    "status": "failed",
                    "exit_code": 1,
                    "excerpt": "test tests::old_case ... FAILED",
                }
            ],
        });
        std::fs::write(
            onboarding.join("baseline.json"),
            serde_json::to_string(&baseline).unwrap(),
        )
        .unwrap();

        let cfg = runner_config(root, &checkout, 2);
        let disp = Dispatcher::open(&cfg).unwrap();

        let request = QaRequest {
            mode: QaMode::Land,
            r#ref: Some("old-fail-branch".to_owned()),
            patch: None,
            jobs: vec!["ci".to_owned()],
            targets: vec![],
            project: "qa-ci-runner".to_owned(),
        };
        let request_id = submit(&state_root, &request).unwrap();
        let _reports = settle(&cfg, &disp);

        let record_path = state_root
            .join("state")
            .join("qa")
            .join(format!("{request_id}.json"));
        let record: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
        assert_eq!(
            record["state"],
            json!("failed"),
            "scenario 1: the record is not `failed`: {record:?}"
        );
        assert_eq!(record["verdict"], json!("fail"));
        assert_eq!(record["commit"], json!(sha));

        // One failing check.
        let checks = record["checks"]
            .as_array()
            .unwrap_or_else(|| panic!("scenario 1: no `checks` on the record: {record:?}"));
        assert_eq!(
            checks.len(),
            1,
            "scenario 1: expected one check, got {checks:?}"
        );
        assert_eq!(checks[0]["name"], json!("test"));
        assert_eq!(checks[0]["status"], json!("fail"));

        // A pre-existing failure is not rerun: the script ran exactly
        // once.
        assert_eq!(
            std::fs::read_to_string(&count).unwrap().trim(),
            "1",
            "scenario 1: a pre-existing failure must not be rerun"
        );

        // One failure packet, tagged pre-existing and not flaky, with the
        // parsed test, file, line and the repro command.
        let failures = record["failures"]
            .as_array()
            .unwrap_or_else(|| panic!("scenario 1: no `failures` on the record: {record:?}"));
        assert_eq!(
            failures.len(),
            1,
            "scenario 1: expected one packet, got {failures:?}"
        );
        let f = &failures[0];
        assert_eq!(f["test"], json!("tests::old_case"));
        assert_eq!(f["file"], json!("src/lib.rs"));
        assert_eq!(f["line"], json!(12));
        assert_eq!(f["kind"], json!("test"));
        assert_eq!(
            f["repro_cmd"],
            json!(["sh", "run_test.sh", "tests::old_case"])
        );
        assert_eq!(f["new_vs_main"], json!(false));
        assert_eq!(f["flaky"], json!(false));
    }

    // Scenario 2: an intermittent failure that passes on the rerun is
    // tagged `flaky = true`, the run ends `passed`, and the check entry
    // is replaced by the passing rerun.
    {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        // A real git checkout whose check fails on its first run and
        // passes on its second, counting runs in a file outside the
        // checkout.
        let checkout = root.join("checkout");
        std::fs::create_dir(&checkout).unwrap();
        git_run(&checkout, &["init", "-q", "-b", "main"]);
        let count = root.join("runs-flaky.txt");
        std::fs::write(
            checkout.join("run_test.sh"),
            format!(
                "#!/bin/sh\nn=$(cat '{c}' 2>/dev/null || echo 0)\nn=$((n+1))\necho \"$n\" > '{c}'\nif [ \"$n\" -eq 1 ]; then\n  echo 'test tests::flaky_case ... FAILED'\n  echo \"thread 'tests::flaky_case' panicked at src/lib.rs:7:9:\"\n  exit 1\nfi\necho ok\nexit 0\n",
                c = count.display(),
            ),
        )
        .unwrap();
        git_run(&checkout, &["add", "."]);
        git_run(&checkout, &["commit", "-q", "-m", "flaky test"]);
        git_run(&checkout, &["branch", "flaky-branch"]);
        let sha = git_run(&checkout, &["rev-parse", "HEAD"]);

        let state_root = root.join("state");
        // No baseline: the failure is new versus main.

        let cfg = runner_config(root, &checkout, 2);
        let disp = Dispatcher::open(&cfg).unwrap();

        let request = QaRequest {
            mode: QaMode::Land,
            r#ref: Some("flaky-branch".to_owned()),
            patch: None,
            jobs: vec!["ci".to_owned()],
            targets: vec![],
            project: "qa-ci-runner".to_owned(),
        };
        let request_id = submit(&state_root, &request).unwrap();
        let _reports = settle(&cfg, &disp);

        let record_path = state_root
            .join("state")
            .join("qa")
            .join(format!("{request_id}.json"));
        let record: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
        assert_eq!(
            record["state"],
            json!("passed"),
            "scenario 2: the record is not `passed`: {record:?}"
        );
        assert_eq!(record["verdict"], json!("pass"));
        assert_eq!(record["commit"], json!(sha));

        // The check entry is replaced by the passing rerun.
        let checks = record["checks"]
            .as_array()
            .unwrap_or_else(|| panic!("scenario 2: no `checks` on the record: {record:?}"));
        assert_eq!(
            checks.len(),
            1,
            "scenario 2: expected one check, got {checks:?}"
        );
        assert_eq!(checks[0]["name"], json!("test"));
        assert_eq!(checks[0]["status"], json!("pass"));

        // The script ran exactly twice: the original run and the one
        // flake rerun.
        assert_eq!(
            std::fs::read_to_string(&count).unwrap().trim(),
            "2",
            "scenario 2: the flaky check must be rerun exactly once"
        );

        // One failure packet, tagged new-versus-main and flaky, with the
        // parsed test, file, line and the repro command.
        let failures = record["failures"]
            .as_array()
            .unwrap_or_else(|| panic!("scenario 2: no `failures` on the record: {record:?}"));
        assert_eq!(
            failures.len(),
            1,
            "scenario 2: expected one packet, got {failures:?}"
        );
        let f = &failures[0];
        assert_eq!(f["test"], json!("tests::flaky_case"));
        assert_eq!(f["file"], json!("src/lib.rs"));
        assert_eq!(f["line"], json!(7));
        assert_eq!(f["kind"], json!("test"));
        assert_eq!(
            f["repro_cmd"],
            json!(["sh", "run_test.sh", "tests::flaky_case"])
        );
        assert_eq!(f["new_vs_main"], json!(true));
        assert_eq!(f["flaky"], json!(true));
    }

    // Scenario 3: a new failure that keeps failing is rerun once
    // (`flake_retries = 1`) and still fails, so the run ends `failed`
    // with a `check` packet tagged `new_vs_main = true`, `flaky = false`.
    {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        // A real git checkout whose check always fails with no test
        // lines, counting runs in a file outside the checkout.
        let checkout = root.join("checkout");
        std::fs::create_dir(&checkout).unwrap();
        git_run(&checkout, &["init", "-q", "-b", "main"]);
        let count = root.join("runs-new.txt");
        std::fs::write(
            checkout.join("run_test.sh"),
            format!(
                "#!/bin/sh\nn=$(cat '{c}' 2>/dev/null || echo 0)\nn=$((n+1))\necho \"$n\" > '{c}'\necho 'boom: no test lines'\nexit 1\n",
                c = count.display(),
            ),
        )
        .unwrap();
        git_run(&checkout, &["add", "."]);
        git_run(&checkout, &["commit", "-q", "-m", "new failing test"]);
        git_run(&checkout, &["branch", "new-fail-branch"]);
        let sha = git_run(&checkout, &["rev-parse", "HEAD"]);

        let state_root = root.join("state");
        // No baseline: the failure is new versus main.

        // The config sets `flake_retries = 1` explicitly.
        let cfg = Config::from_toml_str(&format!(
            r#"
[factory]
name = "qa-ci-runner"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[qa]
enabled = true
slots = 2
background = ["fuzz"]
reserve_land_slots = 1
flake_retries = 1

[[lanes]]
name = "qa"
slots = 2
stage = "qa"

[[routes]]
kind = "land.requested"
lane = "qa"

[[routes]]
kind = "qa.requested"
lane = "qa"

[[qa.checks]]
name = "test"
command = ["sh", "run_test.sh"]
"#,
            root = root.display(),
            co = checkout.display(),
        ))
        .unwrap();
        let disp = Dispatcher::open(&cfg).unwrap();

        let request = QaRequest {
            mode: QaMode::Land,
            r#ref: Some("new-fail-branch".to_owned()),
            patch: None,
            jobs: vec!["ci".to_owned()],
            targets: vec![],
            project: "qa-ci-runner".to_owned(),
        };
        let request_id = submit(&state_root, &request).unwrap();
        let _reports = settle(&cfg, &disp);

        let record_path = state_root
            .join("state")
            .join("qa")
            .join(format!("{request_id}.json"));
        let record: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
        assert_eq!(
            record["state"],
            json!("failed"),
            "scenario 3: the record is not `failed`: {record:?}"
        );
        assert_eq!(record["verdict"], json!("fail"));
        assert_eq!(record["commit"], json!(sha));

        // The script ran exactly twice: the original run and the one
        // flake rerun, which also failed.
        assert_eq!(
            std::fs::read_to_string(&count).unwrap().trim(),
            "2",
            "scenario 3: the new failure must be rerun exactly once"
        );

        // One `check` packet (no test lines to parse), tagged
        // new-versus-main and not flaky, with the repro command as
        // configured (no test name appended).
        let failures = record["failures"]
            .as_array()
            .unwrap_or_else(|| panic!("scenario 3: no `failures` on the record: {record:?}"));
        assert_eq!(
            failures.len(),
            1,
            "scenario 3: expected one packet, got {failures:?}"
        );
        let f = &failures[0];
        assert_eq!(f["kind"], json!("check"));
        assert!(f["test"].is_null(), "scenario 3: test must be null: {f:?}");
        assert!(f["file"].is_null(), "scenario 3: file must be null: {f:?}");
        assert!(f["line"].is_null(), "scenario 3: line must be null: {f:?}");
        assert_eq!(f["repro_cmd"], json!(["sh", "run_test.sh"]));
        assert_eq!(f["new_vs_main"], json!(true));
        assert_eq!(f["flaky"], json!(false));
    }

    // Scenario 4: a passing `ci` run stores `failures` as `[]`.
    {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        // A real git checkout whose check passes.
        let checkout = root.join("checkout");
        std::fs::create_dir(&checkout).unwrap();
        git_run(&checkout, &["init", "-q", "-b", "main"]);
        std::fs::write(checkout.join("run_test.sh"), "#!/bin/sh\necho ok\nexit 0\n").unwrap();
        git_run(&checkout, &["add", "."]);
        git_run(&checkout, &["commit", "-q", "-m", "passing test"]);
        git_run(&checkout, &["branch", "passing-branch"]);
        let sha = git_run(&checkout, &["rev-parse", "HEAD"]);

        let state_root = root.join("state");
        let cfg = runner_config(root, &checkout, 2);
        let disp = Dispatcher::open(&cfg).unwrap();

        let request = QaRequest {
            mode: QaMode::Land,
            r#ref: Some("passing-branch".to_owned()),
            patch: None,
            jobs: vec!["ci".to_owned()],
            targets: vec![],
            project: "qa-ci-runner".to_owned(),
        };
        let request_id = submit(&state_root, &request).unwrap();
        let _reports = settle(&cfg, &disp);

        let record_path = state_root
            .join("state")
            .join("qa")
            .join(format!("{request_id}.json"));
        let record: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
        assert_eq!(
            record["state"],
            json!("passed"),
            "scenario 4: the record is not `passed`: {record:?}"
        );
        assert_eq!(record["verdict"], json!("pass"));
        assert_eq!(record["commit"], json!(sha));

        // A finished `ci` run with no failures stores `failures` as `[]`.
        assert_eq!(
            record["failures"],
            json!([]),
            "scenario 4: a passing `ci` run must store `failures` as `[]`: {record:?}"
        );
    }
}

/// Local CI runner (specs/qa-local-ci-runner.md, GH-95): a check's output
/// is scrubbed of every `[secrets.*]` value before it is stored — the
/// check `excerpt`, the record `excerpt` and the `qa.finished` payload
/// `excerpt` all carry `[redacted]`, and none carries the raw secret.
#[test]
fn check_output_is_scrubbed_of_configured_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // A real git checkout whose check prints the secret's value and
    // fails; the secret lives in a file referenced by `[secrets.token]`.
    let checkout = root.join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    git_run(&checkout, &["init", "-q", "-b", "main"]);
    let secret = "s3cr3t-value-123";
    std::fs::write(root.join("secret.txt"), format!("{secret}\n")).unwrap();
    std::fs::write(
        checkout.join("run_test.sh"),
        format!("#!/bin/sh\necho 'token={secret}'\nexit 1\n"),
    )
    .unwrap();
    git_run(&checkout, &["add", "."]);
    git_run(&checkout, &["commit", "-q", "-m", "leaky test"]);
    git_run(&checkout, &["branch", "leaky-branch"]);

    let state_root = root.join("state");
    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-ci-runner"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[qa]
enabled = true
slots = 2
background = ["fuzz"]
reserve_land_slots = 1

[secrets.token]
file = "{sec}"

[[lanes]]
name = "qa"
slots = 2
stage = "qa"

[[routes]]
kind = "land.requested"
lane = "qa"

[[routes]]
kind = "qa.requested"
lane = "qa"

[[qa.checks]]
name = "test"
command = ["sh", "run_test.sh"]
"#,
        root = root.display(),
        co = checkout.display(),
        sec = root.join("secret.txt").display(),
    ))
    .unwrap();
    let disp = Dispatcher::open(&cfg).unwrap();

    // Submit a `ci` run for the leaky ref and settle the qa stage.
    let request = QaRequest {
        mode: QaMode::Land,
        r#ref: Some("leaky-branch".to_owned()),
        patch: None,
        jobs: vec!["ci".to_owned()],
        targets: vec![],
        project: "qa-ci-runner".to_owned(),
    };
    let request_id = submit(&state_root, &request).unwrap();
    let _reports = settle(&cfg, &disp);

    // The record ends failed, and every stored excerpt is scrubbed.
    let record_path = state_root
        .join("state")
        .join("qa")
        .join(format!("{request_id}.json"));
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    assert_eq!(
        record["state"],
        json!("failed"),
        "the record is not `failed`: {record:?}"
    );
    let check_excerpt = record["checks"][0]["excerpt"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let record_excerpt = record["excerpt"].as_str().unwrap_or_default().to_owned();
    for excerpt in [&check_excerpt, &record_excerpt] {
        assert!(
            excerpt.contains("[redacted]"),
            "the excerpt does not carry `[redacted]`: {excerpt:?}"
        );
        assert!(
            !excerpt.contains(secret),
            "the excerpt carries the raw secret: {excerpt:?}"
        );
    }

    // The `qa.finished` payload excerpt is scrubbed too.
    let finished = find_inbox_events(&state_root, "qa.finished");
    assert_eq!(finished.len(), 1);
    let ev_excerpt = finished[0]["payload"]["excerpt"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(
        ev_excerpt.contains("[redacted]"),
        "the `qa.finished` excerpt does not carry `[redacted]`: {ev_excerpt:?}"
    );
    assert!(
        !ev_excerpt.contains(secret),
        "the `qa.finished` excerpt carries the raw secret: {ev_excerpt:?}"
    );
}

/// Local CI runner (specs/qa-local-ci-runner.md, GH-95): with one slot,
/// the first `ci` run frees its slot as it finishes, and the same drain
/// starts and completes the second queued run — both records end
/// `passed` with their slots cleared, two `qa.finished` events are
/// emitted, and both scratch worktrees are removed.
#[test]
fn freed_slot_starts_the_second_queued_run_in_one_drain() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // A real git checkout with two branches, both passing.
    let checkout = root.join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    git_run(&checkout, &["init", "-q", "-b", "main"]);
    std::fs::write(checkout.join("run_test.sh"), "#!/bin/sh\nexit 0\n").unwrap();
    git_run(&checkout, &["add", "."]);
    git_run(&checkout, &["commit", "-q", "-m", "one"]);
    git_run(&checkout, &["branch", "first-branch"]);
    git_run(&checkout, &["commit", "-q", "--allow-empty", "-m", "two"]);
    git_run(&checkout, &["branch", "second-branch"]);

    let state_root = root.join("state");
    let cfg = runner_config(root, &checkout, 1);
    let disp = Dispatcher::open(&cfg).unwrap();

    // Two `ci` runs for two different refs, submitted before one settle.
    let first = QaRequest {
        mode: QaMode::Land,
        r#ref: Some("first-branch".to_owned()),
        patch: None,
        jobs: vec!["ci".to_owned()],
        targets: vec![],
        project: "qa-ci-runner".to_owned(),
    };
    let second = QaRequest {
        mode: QaMode::Land,
        r#ref: Some("second-branch".to_owned()),
        patch: None,
        jobs: vec!["ci".to_owned()],
        targets: vec![],
        project: "qa-ci-runner".to_owned(),
    };
    let first_id = submit(&state_root, &first).unwrap();
    let second_id = submit(&state_root, &second).unwrap();
    let _reports = settle(&cfg, &disp);

    // Both records end passed with their slots cleared.
    for id in [&first_id, &second_id] {
        let record = read_record(&state_root, id);
        assert_eq!(
            record.state,
            QaState::Passed,
            "the record is not `passed`: {record:?}"
        );
        assert_eq!(record.verdict.as_deref(), Some("pass"));
        assert!(record.slot.is_none(), "the slot is not cleared: {record:?}");
    }

    // Two `qa.finished` events, one per run.
    let finished = find_inbox_events(&state_root, "qa.finished");
    assert_eq!(
        finished.len(),
        2,
        "expected two `qa.finished` events, got {finished:?}"
    );
    let ids: Vec<&str> = finished
        .iter()
        .map(|ev| ev["payload"]["request_id"].as_str().unwrap_or_default())
        .collect();
    assert!(
        ids.contains(&first_id.as_str()),
        "no `qa.finished` for the first run: {finished:?}"
    );
    assert!(
        ids.contains(&second_id.as_str()),
        "no `qa.finished` for the second run: {finished:?}"
    );

    // Both scratch worktrees are gone.
    for id in [&first_id, &second_id] {
        let wt = cfg.worktrees_root().join(format!("qa-{id}"));
        assert!(
            !wt.exists(),
            "the scratch worktree was not removed: {}",
            wt.display()
        );
    }
}

/// Impact job (specs/qa-impact-job.md, GH-106): a `mode=check` record
/// whose jobs are `["impact"]` is run by the qa runner: the blast
/// radius of the branch's changed file is computed from the module
/// graph of the checked-out commit and stored on the record as
/// `impact`, with the untested direct dependant flagged; the record
/// ends `passed` with verdict `pass`, its slot cleared and the scratch
/// worktree removed. A `ci`-only run's record carries no `impact`.
#[test]
fn impact_job_stores_blast_radius_and_untested_on_the_record() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // A git checkout like the code_graph acceptance fixture: the crate
    // root, the modules `x`, `tested_user` (with tests) and `bare_user`
    // (without), plus the passing check script `runner_config` runs.
    let checkout = root.join("checkout");
    std::fs::create_dir_all(checkout.join("src")).unwrap();
    std::fs::write(
        checkout.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(
        checkout.join("src/lib.rs"),
        "pub mod x;\npub mod tested_user;\npub mod bare_user;\n",
    )
    .unwrap();
    std::fs::write(checkout.join("src/x.rs"), "pub fn f() {}\n").unwrap();
    std::fs::write(
        checkout.join("src/tested_user.rs"),
        "use crate::x::f;\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn it_runs() {\n        crate::x::f();\n    }\n}\n",
    )
    .unwrap();
    std::fs::write(checkout.join("src/bare_user.rs"), "use crate::x::f;\n").unwrap();
    std::fs::write(checkout.join("run_test.sh"), "#!/bin/sh\nexit 0\n").unwrap();
    git_run(&checkout, &["init", "-q", "-b", "main"]);
    git_run(&checkout, &["add", "."]);
    git_run(&checkout, &["commit", "-q", "-m", "fixture"]);

    // The branch changes the fixture module x's file.
    git_run(&checkout, &["checkout", "-q", "-b", "impact-branch"]);
    std::fs::write(checkout.join("src/x.rs"), "pub fn f() {}\npub fn g() {}\n").unwrap();
    git_run(&checkout, &["add", "src/x.rs"]);
    git_run(&checkout, &["commit", "-q", "-m", "change x"]);
    git_run(&checkout, &["checkout", "-q", "main"]);
    let sha = git_run(&checkout, &["rev-parse", "impact-branch"]);

    let state_root = root.join("state");
    let cfg = runner_config(root, &checkout, 2);

    // The impact-only request is a background-class request under
    // `submit`'s default background list, so it emits no wake event
    // and must be started by the scheduler; the `ci`-only request is an
    // agent check.
    let impact_id = submit(
        &state_root,
        &QaRequest {
            mode: QaMode::Check,
            r#ref: Some("impact-branch".to_owned()),
            patch: None,
            jobs: vec!["impact".to_owned()],
            targets: vec![],
            project: "qa-impact".to_owned(),
        },
    )
    .unwrap();
    let ci_id = submit(
        &state_root,
        &QaRequest {
            mode: QaMode::Check,
            r#ref: Some("impact-branch".to_owned()),
            patch: None,
            jobs: vec!["ci".to_owned()],
            targets: vec![],
            project: "qa-impact".to_owned(),
        },
    )
    .unwrap();

    // Start the queued records and run every started run to completion.
    schedule_qa(&state_root, &cfg.qa, 2).unwrap();
    run_started(&cfg).unwrap();

    // The impact record ends passed with the stored impact: the blast
    // radius carries the files of the changed module and both of its
    // importers, and `untested` is exactly the importer without tests.
    let record_path = state_root
        .join("state")
        .join("qa")
        .join(format!("{impact_id}.json"));
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    assert_eq!(
        record["state"],
        json!("passed"),
        "the impact record is not `passed`: {record:?}"
    );
    assert_eq!(record["verdict"], json!("pass"));
    assert_eq!(record["commit"], json!(sha));
    let impact = record
        .get("impact")
        .unwrap_or_else(|| panic!("no `impact` on the record: {record:?}"));
    let blast = impact["blast_radius"]
        .as_array()
        .unwrap_or_else(|| panic!("no `blast_radius`: {impact:?}"));
    for file in ["src/x.rs", "src/tested_user.rs", "src/bare_user.rs"] {
        assert!(
            blast.iter().any(|f| f == file),
            "the blast radius does not carry `{file}`: {impact:?}"
        );
    }
    assert_eq!(
        impact["untested"],
        json!(["src/bare_user.rs"]),
        "`untested` is not exactly the untested importer: {impact:?}"
    );
    // The slot is cleared and the scratch worktree removed.
    assert!(
        record["slot"].is_null(),
        "the slot is not cleared: {record:?}"
    );
    let wt = cfg.worktrees_root().join(format!("qa-{impact_id}"));
    assert!(
        !wt.exists(),
        "the scratch worktree was not removed: {}",
        wt.display()
    );

    // The `ci`-only run's record carries no `impact` field.
    let ci_path = state_root
        .join("state")
        .join("qa")
        .join(format!("{ci_id}.json"));
    let ci_record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&ci_path).unwrap()).unwrap();
    assert_eq!(ci_record["state"], json!("passed"), "{ci_record:?}");
    assert!(
        ci_record.get("impact").is_none(),
        "the `ci`-only record carries an `impact` field: {ci_record:?}"
    );
}

/// Deps job (specs/qa-deps-job.md, GH-108): a `mode=check` record whose
/// jobs are `["deps"]` is run by the qa runner: `[qa] deps_cmd` runs in
/// the scratch worktree, and each line of its scrubbed output whose
/// trimmed text contains `advisory` (case-insensitive) or a
/// `RUSTSEC-YYYY-NNNN` id is stored on the record as a `deps` finding
/// `{"status": "finding", "message": <the trimmed line>}`, in output
/// order, duplicates kept once; noise lines are absent and the exit
/// code does not matter. The record ends `passed` with verdict `pass`
/// (a deps-only run runs no checks), its slot cleared and the scratch
/// worktree removed. A `ci`-only run's record carries no `deps` field.
/// When the tool cannot start, the record still ends `passed` with
/// verdict `pass` (the run is not failed) and carries one `deps`
/// finding `{"status": "skipped", "reason": "missing tool:
/// <program>"}`; an empty `deps_cmd` stores
/// `{"status": "skipped", "reason": "no deps_cmd configured"}`.
#[test]
fn deps_job_records_advisory_finding_and_skips_missing_tool() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // A git checkout holding the fake audit tool (a noise header, an
    // advisory line, an advisory line without the word "advisory" but
    // with a RUSTSEC id, an upper-case `ADVISORY` line, a duplicated
    // advisory line, a noise summary, and a non-zero exit) and the
    // passing check script the config's check runs.
    let checkout = root.join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    git_run(&checkout, &["init", "-q", "-b", "main"]);
    let advisory_foo = "advisory: crate foo 1.0.0 has a known vulnerability (RUSTSEC-2026-0001)";
    let advisory_bar = "RUSTSEC-2026-0002: crate bar 2.0.0 is unmaintained";
    let advisory_baz = "ADVISORY: crate baz 3.0.0 is yanked";
    std::fs::write(
        checkout.join("deps_audit.sh"),
        format!(
            "#!/bin/sh\necho '    Checking foo v1.0.0'\necho '{advisory_foo}'\necho '{advisory_bar}'\necho '{advisory_baz}'\necho '{advisory_foo}'\necho 'Audited 3 packages in 0.5s'\nexit 1\n"
        ),
    )
    .unwrap();
    std::fs::write(checkout.join("run_test.sh"), "#!/bin/sh\nexit 0\n").unwrap();
    git_run(&checkout, &["add", "."]);
    git_run(&checkout, &["commit", "-q", "-m", "fixture"]);
    git_run(&checkout, &["branch", "deps-branch"]);

    // Submit a deps-only or `ci`-only request against `deps-branch` on
    // `state_root` and return its request id. The deps-only request is
    // a background-class request under `submit`'s default background
    // list, so it emits no wake event and must be started by the
    // scheduler; under the config's background list (`fuzz` only) it is
    // an agent check, as is the `ci`-only request.
    let submit_job = |state_root: &std::path::Path, job: &str| {
        submit(
            state_root,
            &QaRequest {
                mode: QaMode::Check,
                r#ref: Some("deps-branch".to_owned()),
                patch: None,
                jobs: vec![job.to_owned()],
                targets: vec![],
                project: "qa-deps".to_owned(),
            },
        )
        .unwrap()
    };

    // Scenario A: `[qa] deps_cmd` runs and its advisory lines — the
    // word match, the RUSTSEC-id match, the upper-case match, and the
    // duplicate kept once — are stored on the deps-only record, in
    // output order, with the noise lines absent, although the tool
    // exits non-zero.
    let state_root = root.join("state");
    let cfg = deps_job_config(&checkout, &state_root, r#"["sh", "deps_audit.sh"]"#);
    let deps_id = submit_job(&state_root, "deps");
    let ci_id = submit_job(&state_root, "ci");

    // Start the queued records and run every started run to completion:
    // both runs finish in the one drain, as in the impact test.
    schedule_qa(&state_root, &cfg.qa, 2).unwrap();
    run_started(&cfg).unwrap();

    // The deps record ends passed with the three advisory findings, in
    // output order. Read it as raw JSON: the runner's result fields are
    // asserted against the on-disk contract.
    let record_path = state_root
        .join("state")
        .join("qa")
        .join(format!("{deps_id}.json"));
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    assert_eq!(
        record["state"],
        json!("passed"),
        "the deps record is not `passed`: {record:?}"
    );
    assert_eq!(record["verdict"], json!("pass"));
    let deps = record
        .get("deps")
        .unwrap_or_else(|| panic!("no `deps` on the record: {record:?}"));
    assert_eq!(
        *deps,
        json!([
            { "status": "finding", "message": advisory_foo },
            { "status": "finding", "message": advisory_bar },
            { "status": "finding", "message": advisory_baz }
        ]),
        "the `deps` findings differ: {record:?}"
    );
    // The slot is cleared and the scratch worktree removed.
    assert!(
        record["slot"].is_null(),
        "the slot is not cleared: {record:?}"
    );
    let wt = cfg.worktrees_root().join(format!("qa-{deps_id}"));
    assert!(
        !wt.exists(),
        "the scratch worktree was not removed: {}",
        wt.display()
    );

    // The `ci`-only run's record carries no `deps` field.
    let ci_path = state_root
        .join("state")
        .join("qa")
        .join(format!("{ci_id}.json"));
    let ci_record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&ci_path).unwrap()).unwrap();
    assert_eq!(ci_record["state"], json!("passed"), "{ci_record:?}");
    assert!(
        ci_record.get("deps").is_none(),
        "the `ci`-only record carries a `deps` field: {ci_record:?}"
    );

    // Scenario B: a tool that cannot start stores one `skipped` finding
    // naming the missing program, and the run is not failed. A second
    // state root beside the first, the same checkout, the same config
    // shape.
    let state_root_b = root.join("state-b");
    let cfg_b = deps_job_config(
        &checkout,
        &state_root_b,
        r#"["fabricate-no-such-deps-tool"]"#,
    );
    let deps_b_id = submit_job(&state_root_b, "deps");

    schedule_qa(&state_root_b, &cfg_b.qa, 2).unwrap();
    run_started(&cfg_b).unwrap();

    let record_b_path = state_root_b
        .join("state")
        .join("qa")
        .join(format!("{deps_b_id}.json"));
    let record_b: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_b_path).unwrap()).unwrap();
    assert_eq!(
        record_b["state"],
        json!("passed"),
        "a tool that cannot start must not fail the run: {record_b:?}"
    );
    assert_eq!(record_b["verdict"], json!("pass"));
    assert_eq!(
        record_b["deps"],
        json!([
            {
                "status": "skipped",
                "reason": "missing tool: fabricate-no-such-deps-tool"
            }
        ]),
        "the `deps` findings differ: {record_b:?}"
    );
    // The slot is cleared and the scratch worktree removed.
    assert!(
        record_b["slot"].is_null(),
        "the slot is not cleared: {record_b:?}"
    );
    let wt_b = cfg_b.worktrees_root().join(format!("qa-{deps_b_id}"));
    assert!(
        !wt_b.exists(),
        "the scratch worktree was not removed: {}",
        wt_b.display()
    );

    // Scenario C: an empty `deps_cmd` stores one `skipped` finding
    // naming that no command is configured, and the run is not failed.
    // A third state root beside the first two, the same checkout, the
    // same config shape.
    let state_root_c = root.join("state-c");
    let cfg_c = deps_job_config(&checkout, &state_root_c, "[]");
    let deps_c_id = submit_job(&state_root_c, "deps");

    schedule_qa(&state_root_c, &cfg_c.qa, 2).unwrap();
    run_started(&cfg_c).unwrap();

    let record_c_path = state_root_c
        .join("state")
        .join("qa")
        .join(format!("{deps_c_id}.json"));
    let record_c: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_c_path).unwrap()).unwrap();
    assert_eq!(
        record_c["state"],
        json!("passed"),
        "an empty deps_cmd must not fail the run: {record_c:?}"
    );
    assert_eq!(record_c["verdict"], json!("pass"));
    assert_eq!(
        record_c["deps"],
        json!([
            {
                "status": "skipped",
                "reason": "no deps_cmd configured"
            }
        ]),
        "the `deps` findings differ: {record_c:?}"
    );
}

/// Fuzz job (specs/qa-fuzz-job.md, GH-111): a `mode=check` record whose
/// jobs include `fuzz` is run by the qa runner: `[qa] fuzz_cmd` runs in
/// the scratch worktree with every `{fuzz_runs}` placeholder replaced by
/// `[qa] fuzz_runs` (and, when no argument contains the placeholder, the
/// decimal run count is appended as one extra final argument). On a
/// crash (a non-zero exit) the crash input (the contents of the file
/// `crash-input` the fuzzer wrote into the scratch worktree root) and a
/// `repro-test.md` repro test are saved under
/// `<state_root>/state/qa/<request_id>/`, and the repro test path is
/// recorded in the record's `repro_tests`; a record without a `ci` job
/// ends `failed` with verdict `fail` and an excerpt
/// `fuzz crash: <crash input path>`. A passing fuzzer (exit 0) ends the
/// record `passed` with verdict `pass` and `fuzz == {"status": "pass",
/// "runs": <fuzz_runs>}`. A fuzz crash never changes the verdict of a
/// record with a `ci` job: the checks decide, and the crash is only
/// stored. A tool that cannot start stores `fuzz == {"status":
/// "skipped", "reason": "missing tool: <program>"}`, and an empty
/// `fuzz_cmd` stores `{"status": "skipped", "reason": "no fuzz_cmd
/// configured"}` — neither fails the run nor writes an artifacts
/// directory. A `ci`-only run's record carries no `fuzz` field and no
/// `repro_tests` field.
#[test]
fn fuzz_job_saves_crash_input_and_repro_test_and_skips_missing_tool() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // A git checkout holding the fake fuzzer that crashes (writes the
    // `crash-input` file into the scratch worktree root, prints one panic
    // line, records the run-count argument it received at an absolute
    // path under the temp root outside the checkout, and exits 1), the
    // fake fuzzer that passes (exits 0), and the passing check script the
    // config's check runs.
    let checkout = root.join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    git_run(&checkout, &["init", "-q", "-b", "main"]);
    let panic_line = "fuzz target panicked: crashed on bad input";
    let runs_file = root.join("fuzz-runs.txt");
    std::fs::write(
        checkout.join("fuzz_target.sh"),
        format!(
            "#!/bin/sh\nprintf 'bad-input-42' > crash-input\necho '{panic_line}'\necho \"$1\" > '{runs}'\nexit 1\n",
            runs = runs_file.display(),
        ),
    )
    .unwrap();
    std::fs::write(checkout.join("fuzz_pass.sh"), "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::write(checkout.join("run_test.sh"), "#!/bin/sh\nexit 0\n").unwrap();
    git_run(&checkout, &["add", "."]);
    git_run(&checkout, &["commit", "-q", "-m", "fixture"]);
    git_run(&checkout, &["branch", "fuzz-branch"]);

    // Submit a request with the given jobs against `fuzz-branch` on
    // `state_root` and return its request id. A fuzz-only request is a
    // background-class request under `submit`'s default background list
    // (the config has no `background` key), so it emits no wake event and
    // must be started by the scheduler; a `ci`-only or `ci`+`fuzz`
    // request is an agent check.
    let submit_jobs = |state_root: &std::path::Path, jobs: Vec<String>| {
        submit(
            state_root,
            &QaRequest {
                mode: QaMode::Check,
                r#ref: Some("fuzz-branch".to_owned()),
                patch: None,
                jobs,
                targets: vec![],
                project: "qa-fuzz".to_owned(),
            },
        )
        .unwrap()
    };

    // Scenario A: `[qa] fuzz_cmd` runs with the `{fuzz_runs}` placeholder
    // replaced by `[qa] fuzz_runs` (7), and the fuzzer crashes (a
    // non-zero exit). The fuzz-only record ends `failed` with verdict
    // `fail`, the crash `fuzz` result, the `repro_tests`, the saved crash
    // input (the fuzzer's `crash-input` contents) and the `repro-test.md`
    // repro test, and an excerpt naming the crash input. A `ci`-only
    // record in the same state root ends `passed` and carries no `fuzz`
    // field and no `repro_tests` field.
    let state_root = root.join("state");
    let cfg = fuzz_job_config(
        &checkout,
        &state_root,
        r#"["sh", "fuzz_target.sh", "{fuzz_runs}"]"#,
    );
    let fuzz_id = submit_jobs(&state_root, vec!["fuzz".to_owned()]);
    let ci_id = submit_jobs(&state_root, vec!["ci".to_owned()]);

    // Start the queued records and run every started run to completion.
    schedule_qa(&state_root, &cfg.qa, 2).unwrap();
    run_started(&cfg).unwrap();

    // The fuzz record ends failed with the stored crash result. Read it
    // as raw JSON: the runner's result fields are asserted against the
    // on-disk contract.
    let record_path = state_root
        .join("state")
        .join("qa")
        .join(format!("{fuzz_id}.json"));
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    assert_eq!(
        record["state"],
        json!("failed"),
        "the fuzz record is not `failed`: {record:?}"
    );
    assert_eq!(record["verdict"], json!("fail"));

    let artifacts_dir = state_root.join("state").join("qa").join(&fuzz_id);
    let crash_input_path = artifacts_dir.join("crash-input");
    let repro_test_path = artifacts_dir.join("repro-test.md");

    assert_eq!(
        record["fuzz"],
        json!({
            "status": "crash",
            "runs": 7,
            "crash_input": crash_input_path.display().to_string()
        }),
        "the `fuzz` result differs: {record:?}"
    );
    assert_eq!(
        record["repro_tests"],
        json!([repro_test_path.display().to_string()]),
        "the `repro_tests` differ: {record:?}"
    );
    assert_eq!(
        record["excerpt"],
        json!(format!("fuzz crash: {}", crash_input_path.display())),
        "the excerpt does not name the crash input: {record:?}"
    );
    // The slot is cleared and the scratch worktree removed.
    assert!(
        record["slot"].is_null(),
        "the slot is not cleared: {record:?}"
    );
    let wt = cfg.worktrees_root().join(format!("qa-{fuzz_id}"));
    assert!(
        !wt.exists(),
        "the scratch worktree was not removed: {}",
        wt.display()
    );

    // The crash input is saved with the fuzzer's `crash-input` contents.
    let saved = std::fs::read_to_string(&crash_input_path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", crash_input_path.display()));
    assert!(
        saved.contains("bad-input-42"),
        "the saved crash input does not carry the fuzzer's contents: {saved:?}"
    );

    // The fuzzer's recorded run-count argument is `[qa] fuzz_runs`.
    let runs_arg = std::fs::read_to_string(&runs_file)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", runs_file.display()));
    assert_eq!(
        runs_arg.trim(),
        "7",
        "the fuzzer's run-count argument is not `[qa] fuzz_runs`: {runs_arg:?}"
    );

    // The repro test is a markdown artifact naming the request id, the
    // commit SHA, the argv that ran (space-joined), the crash input path,
    // and the scrubbed fuzzer output tail.
    let repro = std::fs::read_to_string(&repro_test_path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", repro_test_path.display()));
    assert!(
        repro.contains(&fuzz_id),
        "the repro test does not name the request id: {repro}"
    );
    let commit_sha = record["commit"]
        .as_str()
        .unwrap_or_else(|| panic!("the record carries no commit: {record:?}"));
    assert!(
        repro.contains(commit_sha),
        "the repro test does not name the commit SHA: {repro}"
    );
    assert!(
        repro.contains("sh fuzz_target.sh 7"),
        "the repro test does not carry the argv that ran: {repro}"
    );
    assert!(
        repro.contains(&crash_input_path.display().to_string()),
        "the repro test does not name the crash input path: {repro}"
    );
    assert!(
        repro.contains(panic_line),
        "the repro test does not carry the scrubbed fuzzer output tail: {repro}"
    );

    // The `ci`-only run's record carries no `fuzz` field and no
    // `repro_tests` field.
    let ci_path = state_root
        .join("state")
        .join("qa")
        .join(format!("{ci_id}.json"));
    let ci_record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&ci_path).unwrap()).unwrap();
    assert_eq!(ci_record["state"], json!("passed"), "{ci_record:?}");
    assert!(
        ci_record.get("fuzz").is_none(),
        "the `ci`-only record carries a `fuzz` field: {ci_record:?}"
    );
    assert!(
        ci_record.get("repro_tests").is_none(),
        "the `ci`-only record carries a `repro_tests` field: {ci_record:?}"
    );

    // Scenario B: a fuzzer that exits 0 ends the record `passed` with
    // verdict `pass` and `fuzz == {"status": "pass", "runs": 7}`, and no
    // `repro_tests`. A fresh state root beside the first, the same
    // checkout, the same config shape.
    let state_root_b = root.join("state-b");
    let cfg_b = fuzz_job_config(
        &checkout,
        &state_root_b,
        r#"["sh", "fuzz_pass.sh", "{fuzz_runs}"]"#,
    );
    let fuzz_b_id = submit_jobs(&state_root_b, vec!["fuzz".to_owned()]);

    schedule_qa(&state_root_b, &cfg_b.qa, 2).unwrap();
    run_started(&cfg_b).unwrap();

    let record_b_path = state_root_b
        .join("state")
        .join("qa")
        .join(format!("{fuzz_b_id}.json"));
    let record_b: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_b_path).unwrap()).unwrap();
    assert_eq!(
        record_b["state"],
        json!("passed"),
        "a passing fuzzer must end the record `passed`: {record_b:?}"
    );
    assert_eq!(record_b["verdict"], json!("pass"));
    assert_eq!(
        record_b["fuzz"],
        json!({ "status": "pass", "runs": 7 }),
        "the `fuzz` result differs: {record_b:?}"
    );
    assert!(
        record_b.get("repro_tests").is_none(),
        "a passing fuzzer carries no `repro_tests`: {record_b:?}"
    );
    // The slot is cleared and the scratch worktree removed.
    assert!(
        record_b["slot"].is_null(),
        "the slot is not cleared: {record_b:?}"
    );
    let wt_b = cfg_b.worktrees_root().join(format!("qa-{fuzz_b_id}"));
    assert!(
        !wt_b.exists(),
        "the scratch worktree was not removed: {}",
        wt_b.display()
    );

    // Scenario C: no argument contains the `{fuzz_runs}` placeholder, so
    // the decimal run count is appended as one extra final argument. The
    // fuzzer's recorded run-count argument is still `[qa] fuzz_runs`, and
    // the crash is recorded as in scenario A. A fresh state root, the same
    // checkout, the same config shape.
    let state_root_c = root.join("state-c");
    let cfg_c = fuzz_job_config(&checkout, &state_root_c, r#"["sh", "fuzz_target.sh"]"#);
    let fuzz_c_id = submit_jobs(&state_root_c, vec!["fuzz".to_owned()]);

    schedule_qa(&state_root_c, &cfg_c.qa, 2).unwrap();
    run_started(&cfg_c).unwrap();

    let record_c_path = state_root_c
        .join("state")
        .join("qa")
        .join(format!("{fuzz_c_id}.json"));
    let record_c: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_c_path).unwrap()).unwrap();
    assert_eq!(
        record_c["state"],
        json!("failed"),
        "the fuzz record is not `failed`: {record_c:?}"
    );
    assert_eq!(record_c["verdict"], json!("fail"));
    let crash_input_c = state_root_c
        .join("state")
        .join("qa")
        .join(&fuzz_c_id)
        .join("crash-input");
    assert_eq!(
        record_c["fuzz"],
        json!({
            "status": "crash",
            "runs": 7,
            "crash_input": crash_input_c.display().to_string()
        }),
        "the `fuzz` result differs: {record_c:?}"
    );
    // The fuzzer's recorded run-count argument is the appended
    // `[qa] fuzz_runs`.
    let runs_arg_c = std::fs::read_to_string(&runs_file)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", runs_file.display()));
    assert_eq!(
        runs_arg_c.trim(),
        "7",
        "the fuzzer's run-count argument is not the appended `[qa] fuzz_runs`: {runs_arg_c:?}"
    );

    // Scenario D: a `ci` + `fuzz` record whose `ci` check passes ends
    // `passed` with verdict `pass` and its `checks` (a fuzz crash never
    // changes the verdict of a record with `ci`), yet still carries the
    // crash `fuzz` result, the `repro_tests`, and the saved artifacts. A
    // fresh state root, the same checkout, the same config shape.
    let state_root_d = root.join("state-d");
    let cfg_d = fuzz_job_config(
        &checkout,
        &state_root_d,
        r#"["sh", "fuzz_target.sh", "{fuzz_runs}"]"#,
    );
    let fuzz_d_id = submit_jobs(&state_root_d, vec!["ci".to_owned(), "fuzz".to_owned()]);

    schedule_qa(&state_root_d, &cfg_d.qa, 2).unwrap();
    run_started(&cfg_d).unwrap();

    let record_d_path = state_root_d
        .join("state")
        .join("qa")
        .join(format!("{fuzz_d_id}.json"));
    let record_d: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_d_path).unwrap()).unwrap();
    assert_eq!(
        record_d["state"],
        json!("passed"),
        "a fuzz crash must not change the verdict of a record with `ci`: {record_d:?}"
    );
    assert_eq!(record_d["verdict"], json!("pass"));
    // The `ci` check ran and passed.
    let checks_d = record_d["checks"]
        .as_array()
        .unwrap_or_else(|| panic!("no `checks` on the record: {record_d:?}"));
    assert_eq!(checks_d.len(), 1, "expected one check, got {checks_d:?}");
    assert_eq!(checks_d[0]["name"], json!("test"));
    assert_eq!(checks_d[0]["status"], json!("pass"));
    // The crash `fuzz` result, the `repro_tests`, and the saved artifacts.
    let crash_input_d = state_root_d
        .join("state")
        .join("qa")
        .join(&fuzz_d_id)
        .join("crash-input");
    let repro_test_d = state_root_d
        .join("state")
        .join("qa")
        .join(&fuzz_d_id)
        .join("repro-test.md");
    assert_eq!(
        record_d["fuzz"],
        json!({
            "status": "crash",
            "runs": 7,
            "crash_input": crash_input_d.display().to_string()
        }),
        "the `fuzz` result differs: {record_d:?}"
    );
    assert_eq!(
        record_d["repro_tests"],
        json!([repro_test_d.display().to_string()]),
        "the `repro_tests` differ: {record_d:?}"
    );
    assert!(
        crash_input_d.is_file(),
        "the crash input was not saved: {}",
        crash_input_d.display()
    );
    assert!(
        repro_test_d.is_file(),
        "the repro test was not saved: {}",
        repro_test_d.display()
    );

    // Scenario E: a tool that cannot start stores `fuzz ==
    // {"status": "skipped", "reason": "missing tool: <program>"}`, and the
    // run is not failed. A fresh state root, the same checkout, the same
    // config shape.
    let state_root_e = root.join("state-e");
    let cfg_e = fuzz_job_config(
        &checkout,
        &state_root_e,
        r#"["fabricate-no-such-fuzz-tool"]"#,
    );
    let fuzz_e_id = submit_jobs(&state_root_e, vec!["fuzz".to_owned()]);

    schedule_qa(&state_root_e, &cfg_e.qa, 2).unwrap();
    run_started(&cfg_e).unwrap();

    let record_e_path = state_root_e
        .join("state")
        .join("qa")
        .join(format!("{fuzz_e_id}.json"));
    let record_e: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_e_path).unwrap()).unwrap();
    assert_eq!(
        record_e["state"],
        json!("passed"),
        "a tool that cannot start must not fail the run: {record_e:?}"
    );
    assert_eq!(record_e["verdict"], json!("pass"));
    assert_eq!(
        record_e["fuzz"],
        json!({
            "status": "skipped",
            "reason": "missing tool: fabricate-no-such-fuzz-tool"
        }),
        "the `fuzz` result differs: {record_e:?}"
    );
    assert!(
        record_e.get("repro_tests").is_none(),
        "a skipped fuzz carries no `repro_tests`: {record_e:?}"
    );
    // No artifacts directory.
    let artifacts_e = state_root_e.join("state").join("qa").join(&fuzz_e_id);
    assert!(
        !artifacts_e.exists(),
        "a skipped fuzz must not create an artifacts directory: {}",
        artifacts_e.display()
    );

    // Scenario F: an empty `fuzz_cmd` stores `fuzz ==
    // {"status": "skipped", "reason": "no fuzz_cmd configured"}`, and the
    // run is not failed. A fresh state root, the same checkout, the same
    // config shape.
    let state_root_f = root.join("state-f");
    let cfg_f = fuzz_job_config(&checkout, &state_root_f, "[]");
    let fuzz_f_id = submit_jobs(&state_root_f, vec!["fuzz".to_owned()]);

    schedule_qa(&state_root_f, &cfg_f.qa, 2).unwrap();
    run_started(&cfg_f).unwrap();

    let record_f_path = state_root_f
        .join("state")
        .join("qa")
        .join(format!("{fuzz_f_id}.json"));
    let record_f: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_f_path).unwrap()).unwrap();
    assert_eq!(
        record_f["state"],
        json!("passed"),
        "an empty fuzz_cmd must not fail the run: {record_f:?}"
    );
    assert_eq!(record_f["verdict"], json!("pass"));
    assert_eq!(
        record_f["fuzz"],
        json!({
            "status": "skipped",
            "reason": "no fuzz_cmd configured"
        }),
        "the `fuzz` result differs: {record_f:?}"
    );
}

/// Testgen job (specs/qa-testgen-job.md, GH-113, L12a): a started QA
/// record whose `jobs` include `testgen` is run by the qa runner:
/// `[qa] testgen` runs in the scratch worktree with the record's
/// changed files (the impact job's changed-file rule) appended as extra
/// arguments. On exit 0 the command's scrubbed stdout is saved as the
/// proposed tests at `<state_root>/state/qa/<request_id>/proposed-tests.md`
/// and the record stores `testgen == {"status": "proposed", "artifact":
/// <that path>, "changed_files": [...]}`; the proposals are artifacts
/// only — never written into the checkout or committed — and the record
/// ends `passed` with verdict `pass`, its slot cleared and the scratch
/// worktree removed. A tool that cannot start stores `{"status":
/// "skipped", "reason": "missing tool: <program>"}`, an empty `testgen`
/// stores `{"status": "skipped", "reason": "no testgen configured"}`,
/// and a non-zero exit or a kill stores `{"status": "skipped", "reason":
/// "testgen failed"}` and writes no `proposed-tests.md` — none of them
/// fails the run, and testgen never changes the verdict of a record
/// with a `ci` job. A `ci`-only record carries no `testgen` field.
#[test]
fn testgen_job_stores_proposed_tests_uncommitted_and_skips_missing_tool() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // A git checkout holding a tiny Rust crate (the `main` commit with a
    // source file), the fake testgen tool (records the changed files it
    // receives as arguments to a file outside the checkout, prints the
    // proposed tests, and exits 0), the failing variant (prints a line and
    // exits 1), and the passing check script the config's check runs.
    let checkout = root.join("checkout");
    std::fs::create_dir_all(checkout.join("src")).unwrap();
    std::fs::write(
        checkout.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(checkout.join("src/lib.rs"), "pub mod x;\n").unwrap();
    std::fs::write(checkout.join("src/x.rs"), "pub fn f() {}\n").unwrap();
    let argv_file = root.join("testgen-argv.txt");
    let proposed = "proposed tests for src/x.rs: add a unit test for fn g";
    std::fs::write(
        checkout.join("testgen.sh"),
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{argv}'\necho '{proposed}'\nexit 0\n",
            argv = argv_file.display(),
            proposed = proposed,
        ),
    )
    .unwrap();
    let fail_line = "testgen: no testable code found";
    std::fs::write(
        checkout.join("testgen_fail.sh"),
        format!("#!/bin/sh\necho '{fail_line}'\nexit 1\n"),
    )
    .unwrap();
    std::fs::write(checkout.join("run_test.sh"), "#!/bin/sh\nexit 0\n").unwrap();
    git_run(&checkout, &["init", "-q", "-b", "main"]);
    git_run(&checkout, &["add", "."]);
    git_run(&checkout, &["commit", "-q", "-m", "fixture"]);

    // The branch changes one source file.
    git_run(&checkout, &["checkout", "-q", "-b", "testgen-branch"]);
    std::fs::write(checkout.join("src/x.rs"), "pub fn f() {}\npub fn g() {}\n").unwrap();
    git_run(&checkout, &["add", "src/x.rs"]);
    git_run(&checkout, &["commit", "-q", "-m", "change x"]);
    git_run(&checkout, &["checkout", "-q", "main"]);

    // The checkout's HEAD and working tree before the run: the proposals
    // are artifacts only, so neither may change.
    let head_before = git_run(&checkout, &["rev-parse", "HEAD"]);
    let status_before = git_run(&checkout, &["status", "--porcelain"]);

    // Submit a request with the given jobs against `testgen-branch` on
    // `state_root` and return its request id. A testgen-only request is a
    // background-class request under `submit`'s default background list
    // (the config has no `background` key), so it emits no wake event and
    // must be started by the scheduler; a `ci`-only or `ci`+`testgen`
    // request is an agent check.
    let submit_jobs = |state_root: &std::path::Path, jobs: Vec<String>| {
        submit(
            state_root,
            &QaRequest {
                mode: QaMode::Check,
                r#ref: Some("testgen-branch".to_owned()),
                patch: None,
                jobs,
                targets: vec![],
                project: "qa-testgen".to_owned(),
            },
        )
        .unwrap()
    };

    // Scenario A: `[qa] testgen` runs in the scratch worktree with the
    // record's changed file appended as an extra argument, and exits 0.
    // The testgen-only record ends `passed` with verdict `pass` and
    // `testgen == {"status": "proposed", "artifact": <path>,
    // "changed_files": ["src/x.rs"]}`, the scrubbed stdout saved at the
    // artifact path, the checkout untouched, its slot cleared and the
    // scratch worktree removed. A `ci`-only record in the same state root
    // ends `passed` and carries no `testgen` field.
    let state_root = root.join("state");
    let cfg = testgen_job_config(&checkout, &state_root, r#"["sh", "testgen.sh"]"#);
    let testgen_id = submit_jobs(&state_root, vec!["testgen".to_owned()]);
    let ci_id = submit_jobs(&state_root, vec!["ci".to_owned()]);

    // Start the queued records and run every started run to completion.
    schedule_qa(&state_root, &cfg.qa, 2).unwrap();
    run_started(&cfg).unwrap();

    // The testgen record ends passed with the stored proposed result.
    // Read it as raw JSON: the runner's result fields are asserted against
    // the on-disk contract.
    let record_path = state_root
        .join("state")
        .join("qa")
        .join(format!("{testgen_id}.json"));
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    assert_eq!(
        record["state"],
        json!("passed"),
        "the testgen record is not `passed`: {record:?}"
    );
    assert_eq!(record["verdict"], json!("pass"));

    let artifact_path = state_root
        .join("state")
        .join("qa")
        .join(&testgen_id)
        .join("proposed-tests.md");
    assert_eq!(
        record["testgen"],
        json!({
            "status": "proposed",
            "artifact": artifact_path.display().to_string(),
            "changed_files": ["src/x.rs"]
        }),
        "the `testgen` result differs: {record:?}"
    );

    // The scrubbed stdout is saved as the proposed tests at the artifact
    // path.
    assert!(
        artifact_path.is_file(),
        "the proposed tests artifact is missing: {}",
        artifact_path.display()
    );
    let artifact = std::fs::read_to_string(&artifact_path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", artifact_path.display()));
    assert!(
        artifact.contains(proposed),
        "the artifact does not carry the proposed tests: {artifact:?}"
    );

    // The record's changed file was appended to the command as an extra
    // argument.
    let argv = std::fs::read_to_string(&argv_file)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", argv_file.display()));
    assert_eq!(
        argv.trim(),
        "src/x.rs",
        "the changed file was not appended as an extra argument: {argv:?}"
    );

    // The checkout is untouched: the proposals are artifacts only, never
    // written into the checkout or committed.
    assert_eq!(
        git_run(&checkout, &["rev-parse", "HEAD"]),
        head_before,
        "the checkout's HEAD changed"
    );
    assert_eq!(
        git_run(&checkout, &["status", "--porcelain"]),
        status_before,
        "the checkout's working tree changed"
    );

    // The slot is cleared and the scratch worktree removed.
    assert!(
        record["slot"].is_null(),
        "the slot is not cleared: {record:?}"
    );
    let wt = cfg.worktrees_root().join(format!("qa-{testgen_id}"));
    assert!(
        !wt.exists(),
        "the scratch worktree was not removed: {}",
        wt.display()
    );

    // The `ci`-only run's record carries no `testgen` field.
    let ci_path = state_root
        .join("state")
        .join("qa")
        .join(format!("{ci_id}.json"));
    let ci_record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&ci_path).unwrap()).unwrap();
    assert_eq!(
        ci_record["state"],
        json!("passed"),
        "the `ci`-only record is not `passed`: {ci_record:?}"
    );
    assert!(
        ci_record.get("testgen").is_none(),
        "the `ci`-only record carries a `testgen` field: {ci_record:?}"
    );

    // Scenario B: a tool that cannot start stores `testgen ==
    // {"status": "skipped", "reason": "missing tool: <program>"}`, and the
    // run is not failed. A fresh state root, the same checkout, the same
    // config shape.
    let state_root_b = root.join("state-b");
    let cfg_b = testgen_job_config(
        &checkout,
        &state_root_b,
        r#"["fabricate-no-such-testgen-tool"]"#,
    );
    let testgen_b_id = submit_jobs(&state_root_b, vec!["testgen".to_owned()]);

    schedule_qa(&state_root_b, &cfg_b.qa, 2).unwrap();
    run_started(&cfg_b).unwrap();

    let record_b_path = state_root_b
        .join("state")
        .join("qa")
        .join(format!("{testgen_b_id}.json"));
    let record_b: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_b_path).unwrap()).unwrap();
    assert_eq!(
        record_b["state"],
        json!("passed"),
        "a tool that cannot start must not fail the run: {record_b:?}"
    );
    assert_eq!(record_b["verdict"], json!("pass"));
    assert_eq!(
        record_b["testgen"],
        json!({
            "status": "skipped",
            "reason": "missing tool: fabricate-no-such-testgen-tool"
        }),
        "the `testgen` result differs: {record_b:?}"
    );
    // No artifacts directory.
    let artifacts_b = state_root_b.join("state").join("qa").join(&testgen_b_id);
    assert!(
        !artifacts_b.exists(),
        "a skipped testgen must not create an artifacts directory: {}",
        artifacts_b.display()
    );

    // Scenario C: an empty `testgen` stores `testgen ==
    // {"status": "skipped", "reason": "no testgen configured"}`, and
    // the run is not failed. A fresh state root, the same checkout, the
    // same config shape.
    let state_root_c = root.join("state-c");
    let cfg_c = testgen_job_config(&checkout, &state_root_c, "[]");
    let testgen_c_id = submit_jobs(&state_root_c, vec!["testgen".to_owned()]);

    schedule_qa(&state_root_c, &cfg_c.qa, 2).unwrap();
    run_started(&cfg_c).unwrap();

    let record_c_path = state_root_c
        .join("state")
        .join("qa")
        .join(format!("{testgen_c_id}.json"));
    let record_c: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_c_path).unwrap()).unwrap();
    assert_eq!(
        record_c["state"],
        json!("passed"),
        "an empty testgen must not fail the run: {record_c:?}"
    );
    assert_eq!(record_c["verdict"], json!("pass"));
    assert_eq!(
        record_c["testgen"],
        json!({
            "status": "skipped",
            "reason": "no testgen configured"
        }),
        "the `testgen` result differs: {record_c:?}"
    );

    // Scenario D: a non-zero exit stores `testgen == {"status": "skipped",
    // "reason": "testgen failed"}`, writes no `proposed-tests.md`, and the
    // run is not failed. A fresh state root, the same checkout, the same
    // config shape.
    let state_root_d = root.join("state-d");
    let cfg_d = testgen_job_config(&checkout, &state_root_d, r#"["sh", "testgen_fail.sh"]"#);
    let testgen_d_id = submit_jobs(&state_root_d, vec!["testgen".to_owned()]);

    schedule_qa(&state_root_d, &cfg_d.qa, 2).unwrap();
    run_started(&cfg_d).unwrap();

    let record_d_path = state_root_d
        .join("state")
        .join("qa")
        .join(format!("{testgen_d_id}.json"));
    let record_d: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_d_path).unwrap()).unwrap();
    assert_eq!(
        record_d["state"],
        json!("passed"),
        "a non-zero testgen exit must not fail the run: {record_d:?}"
    );
    assert_eq!(record_d["verdict"], json!("pass"));
    assert_eq!(
        record_d["testgen"],
        json!({
            "status": "skipped",
            "reason": "testgen failed"
        }),
        "the `testgen` result differs: {record_d:?}"
    );
    // A failed generator writes no proposed tests artifact.
    let artifact_d = state_root_d
        .join("state")
        .join("qa")
        .join(&testgen_d_id)
        .join("proposed-tests.md");
    assert!(
        !artifact_d.exists(),
        "a failed testgen must not write a proposed tests artifact: {}",
        artifact_d.display()
    );

    // Scenario E: a `ci` + `testgen` record whose `ci` check passes ends
    // `passed` with verdict `pass` (testgen never changes the verdict of a
    // record with `ci`), yet still carries the `skipped` `testgen` result
    // for the failing testgen command. A fresh state root, the same
    // checkout, the same config shape.
    let state_root_e = root.join("state-e");
    let cfg_e = testgen_job_config(&checkout, &state_root_e, r#"["sh", "testgen_fail.sh"]"#);
    let testgen_e_id = submit_jobs(&state_root_e, vec!["ci".to_owned(), "testgen".to_owned()]);

    schedule_qa(&state_root_e, &cfg_e.qa, 2).unwrap();
    run_started(&cfg_e).unwrap();

    let record_e_path = state_root_e
        .join("state")
        .join("qa")
        .join(format!("{testgen_e_id}.json"));
    let record_e: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_e_path).unwrap()).unwrap();
    assert_eq!(
        record_e["state"],
        json!("passed"),
        "testgen must not change the verdict of a record with `ci`: {record_e:?}"
    );
    assert_eq!(record_e["verdict"], json!("pass"));
    // The `ci` check ran and passed.
    let checks_e = record_e["checks"]
        .as_array()
        .unwrap_or_else(|| panic!("no `checks` on the record: {record_e:?}"));
    assert_eq!(checks_e.len(), 1, "expected one check, got {checks_e:?}");
    assert_eq!(checks_e[0]["name"], json!("test"));
    assert_eq!(checks_e[0]["status"], json!("pass"));
    // The failing testgen is stored as skipped.
    assert_eq!(
        record_e["testgen"],
        json!({
            "status": "skipped",
            "reason": "testgen failed"
        }),
        "the `testgen` result differs: {record_e:?}"
    );
}

/// L12b eval job (specs/qa-eval-job.md, GH-115): a started QA record whose
/// `jobs` include `eval` loads the sealed calibration set at `[qa]
/// eval_set` (a string, relative to the scratch worktree; default
/// `recipes/sbak-assurance/calibration.json`, the same default as
/// `fabricated calibrate`) with `calibration::check_set`, runs the
/// configured `[grill] reviewer` once, blind, in the scratch worktree with
/// `calibration::blind_prompt` on its stdin, keeps the verdict lines with
/// `calibration::verdict_lines`, scores them with `calibration::score`, and
/// records the calibration score. A set file that does not exist, an empty
/// `[grill] reviewer`, a set that fails `check_set`, a reviewer that cannot
/// start or exits non-zero, or verdicts `score` rejects record `skipped`
/// with the error text as the reason; every skip does not fail the run, and
/// eval never changes the verdict. A record whose jobs do not include
/// `eval` carries no `eval` field.
#[test]
fn eval_job_records_the_calibration_score_and_skips_missing_set() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // The shipped sealed calibration set, read from the repo root (this
    // crate lives in `crates/fabricate-core`).
    let set_file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("recipes/sbak-assurance/calibration.json");
    let set: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&set_file).unwrap()).unwrap();
    let seal = set["seal"].as_str().unwrap().to_owned();

    // A git checkout committing the shipped sealed set at
    // `recipes/sbak-assurance/calibration.json` and the passing check
    // script the config's check runs.
    let checkout = root.join("checkout");
    std::fs::create_dir_all(checkout.join("recipes/sbak-assurance")).unwrap();
    std::fs::copy(
        &set_file,
        checkout.join("recipes/sbak-assurance/calibration.json"),
    )
    .unwrap();
    std::fs::write(checkout.join("run_test.sh"), "#!/bin/sh\necho ok\nexit 0\n").unwrap();
    git_run(&checkout, &["init", "-q", "-b", "main"]);
    git_run(&checkout, &["add", "."]);
    git_run(&checkout, &["commit", "-q", "-m", "fixture"]);

    // A checkout without the set file, and a checkout whose check fails.
    let checkout_noset = root.join("checkout-noset");
    std::fs::create_dir(&checkout_noset).unwrap();
    std::fs::write(
        checkout_noset.join("run_test.sh"),
        "#!/bin/sh\necho ok\nexit 0\n",
    )
    .unwrap();
    git_run(&checkout_noset, &["init", "-q", "-b", "main"]);
    git_run(&checkout_noset, &["add", "."]);
    git_run(&checkout_noset, &["commit", "-q", "-m", "no set"]);

    let checkout_fail = root.join("checkout-fail");
    std::fs::create_dir(&checkout_fail).unwrap();
    std::fs::write(
        checkout_fail.join("run_test.sh"),
        "#!/bin/sh\necho 'check failed'\nexit 1\n",
    )
    .unwrap();
    git_run(&checkout_fail, &["init", "-q", "-b", "main"]);
    git_run(&checkout_fail, &["add", "."]);
    git_run(&checkout_fail, &["commit", "-q", "-m", "failing check"]);

    // The fake blind reviewers, beside the checkout: each records its
    // stdin and its working directory and prints one `<fixture>: <class>`
    // line per fixture of the shipped set, in set order — the sealed class
    // for every fixture, or `clean` for the named seed.
    let reviewer_ok = write_reviewer(
        root,
        "reviewer.sh",
        &root.join("eval-stdin-a.txt"),
        &root.join("eval-cwd-a.txt"),
        &set,
        None,
    );
    let reviewer_miss = write_reviewer(
        root,
        "reviewer_miss.sh",
        &root.join("eval-stdin-b.txt"),
        &root.join("eval-cwd-b.txt"),
        &set,
        Some("fixture-004"),
    );

    // Submit a request with the given jobs against `main` on `state_root`
    // and return its request id. An eval-only request is a
    // background-class request under `submit`'s default background list
    // (the config has no `background` key), so it emits no wake event and
    // must be started by the scheduler; a `ci`-only or `ci`+`eval` request
    // is an agent check.
    let submit_jobs = |state_root: &std::path::Path, jobs: Vec<String>| {
        submit(
            state_root,
            &QaRequest {
                mode: QaMode::Check,
                r#ref: Some("main".to_owned()),
                patch: None,
                jobs,
                targets: vec![],
                project: "qa-eval".to_owned(),
            },
        )
        .unwrap()
    };

    // Scenario A: an eval-only record whose reviewer answers every fixture
    // with its sealed class ends `passed` with verdict `pass` and the full
    // calibration score, with the blind prompt fed on the reviewer's stdin
    // in the scratch worktree.
    let state_root = root.join("state");
    let cfg = eval_job_config(
        &checkout,
        &state_root,
        &format!(r#"["sh", "{}"]"#, reviewer_ok.display()),
        None,
    );
    let eval_id = submit_jobs(&state_root, vec!["eval".to_owned()]);

    // Start the queued record and run every started run to completion.
    schedule_qa(&state_root, &cfg.qa, 2).unwrap();
    run_started(&cfg).unwrap();

    // The eval record ends passed with the stored score. Read it as raw
    // JSON: the runner's result fields are asserted against the on-disk
    // contract.
    let record_path = state_root
        .join("state")
        .join("qa")
        .join(format!("{eval_id}.json"));
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    assert_eq!(
        record["state"],
        json!("passed"),
        "the eval record is not `passed`: {record:?}"
    );
    assert_eq!(record["verdict"], json!("pass"));
    assert_eq!(
        record["eval"],
        json!({
            "status": "scored",
            "set": "recipes/sbak-assurance/calibration.json",
            "seeds": 4,
            "caught": 4,
            "missed": [],
            "clean": 1,
            "false_alarms": [],
            "fnr": 0.0
        }),
        "the `eval` result differs: {record:?}"
    );

    // The blind prompt was fed on the reviewer's stdin: every fixture by
    // name and content, the allowed answers (`clean` and each labelled
    // class), and no label, seal or fixture class.
    let prompt = std::fs::read_to_string(root.join("eval-stdin-a.txt"))
        .unwrap_or_else(|e| panic!("cannot read the reviewer's stdin: {e}"));
    for f in set["fixtures"].as_array().unwrap() {
        let fixture = f["name"].as_str().unwrap();
        let content = f["content"].as_str().unwrap();
        assert!(
            prompt.contains(&format!("Fixture {fixture}:")),
            "the prompt names the fixture `{fixture}`:\n{prompt}"
        );
        assert!(
            prompt.contains(content),
            "the prompt carries the content of `{fixture}`:\n{prompt}"
        );
    }
    assert!(
        prompt.contains("clean"),
        "the prompt lists the allowed answer `clean`:\n{prompt}"
    );
    for l in set["labels"].as_array().unwrap() {
        let fixture = l["fixture"].as_str().unwrap();
        let class = l["class"].as_str().unwrap();
        assert!(
            prompt.contains(class),
            "the prompt lists the allowed answer `{class}`:\n{prompt}"
        );
        assert!(
            !prompt.contains(&format!("{fixture}: {class}")),
            "the prompt carries the label of `{fixture}`:\n{prompt}"
        );
    }
    assert!(
        !prompt.contains(&seal),
        "the prompt carries the seal:\n{prompt}"
    );

    // The reviewer ran in the scratch worktree.
    let cwd = std::fs::read_to_string(root.join("eval-cwd-a.txt"))
        .unwrap_or_else(|e| panic!("cannot read the reviewer's working directory: {e}"))
        .trim()
        .to_owned();
    let scratch = cfg.worktrees_root().join(format!("qa-{eval_id}"));
    assert_eq!(
        cwd,
        scratch.display().to_string(),
        "the reviewer did not run in the scratch worktree: {cwd}"
    );

    // The slot is cleared and the scratch worktree removed.
    assert!(
        record["slot"].is_null(),
        "the slot is not cleared: {record:?}"
    );
    assert!(
        !scratch.exists(),
        "the scratch worktree was not removed: {}",
        scratch.display()
    );

    // Scenario B: a reviewer that answers one seed (fixture-004) `clean`
    // records the missed seed and the false-negative rate.
    let state_root_b = root.join("state-b");
    let cfg_b = eval_job_config(
        &checkout,
        &state_root_b,
        &format!(r#"["sh", "{}"]"#, reviewer_miss.display()),
        None,
    );
    let eval_b_id = submit_jobs(&state_root_b, vec!["eval".to_owned()]);

    schedule_qa(&state_root_b, &cfg_b.qa, 2).unwrap();
    run_started(&cfg_b).unwrap();

    let record_b_path = state_root_b
        .join("state")
        .join("qa")
        .join(format!("{eval_b_id}.json"));
    let record_b: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_b_path).unwrap()).unwrap();
    assert_eq!(
        record_b["state"],
        json!("passed"),
        "the eval record is not `passed`: {record_b:?}"
    );
    assert_eq!(record_b["verdict"], json!("pass"));
    assert_eq!(
        record_b["eval"],
        json!({
            "status": "scored",
            "set": "recipes/sbak-assurance/calibration.json",
            "seeds": 4,
            "caught": 3,
            "missed": ["fixture-004"],
            "clean": 1,
            "false_alarms": [],
            "fnr": 0.25
        }),
        "the `eval` result differs: {record_b:?}"
    );

    // Scenario C: a `[qa] eval_set` that does not exist records `skipped`
    // with reason `no eval set: <eval_set path>`, and the run is not
    // failed.
    let state_root_c = root.join("state-c");
    let cfg_c = eval_job_config(
        &checkout,
        &state_root_c,
        &format!(r#"["sh", "{}"]"#, reviewer_ok.display()),
        Some("evals/missing.json"),
    );
    let eval_c_id = submit_jobs(&state_root_c, vec!["eval".to_owned()]);

    schedule_qa(&state_root_c, &cfg_c.qa, 2).unwrap();
    run_started(&cfg_c).unwrap();

    let record_c_path = state_root_c
        .join("state")
        .join("qa")
        .join(format!("{eval_c_id}.json"));
    let record_c: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_c_path).unwrap()).unwrap();
    assert_eq!(
        record_c["state"],
        json!("passed"),
        "a missing eval set must not fail the run: {record_c:?}"
    );
    assert_eq!(record_c["verdict"], json!("pass"));
    assert_eq!(
        record_c["eval"],
        json!({
            "status": "skipped",
            "reason": "no eval set: evals/missing.json"
        }),
        "the `eval` result differs: {record_c:?}"
    );

    // Scenario D: a checkout without the default set file records
    // `skipped` with reason `no eval set:
    // recipes/sbak-assurance/calibration.json`, and the run is not failed.
    let state_root_d = root.join("state-d");
    let cfg_d = eval_job_config(
        &checkout_noset,
        &state_root_d,
        &format!(r#"["sh", "{}"]"#, reviewer_ok.display()),
        None,
    );
    let eval_d_id = submit_jobs(&state_root_d, vec!["eval".to_owned()]);

    schedule_qa(&state_root_d, &cfg_d.qa, 2).unwrap();
    run_started(&cfg_d).unwrap();

    let record_d_path = state_root_d
        .join("state")
        .join("qa")
        .join(format!("{eval_d_id}.json"));
    let record_d: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_d_path).unwrap()).unwrap();
    assert_eq!(
        record_d["state"],
        json!("passed"),
        "a missing default set must not fail the run: {record_d:?}"
    );
    assert_eq!(record_d["verdict"], json!("pass"));
    assert_eq!(
        record_d["eval"],
        json!({
            "status": "skipped",
            "reason": "no eval set: recipes/sbak-assurance/calibration.json"
        }),
        "the `eval` result differs: {record_d:?}"
    );

    // Scenario E: an empty `[grill] reviewer` records `skipped` with
    // reason `no [grill] reviewer configured`, and the run is not failed.
    let state_root_e = root.join("state-e");
    let cfg_e = eval_job_config(&checkout, &state_root_e, "[]", None);
    let eval_e_id = submit_jobs(&state_root_e, vec!["eval".to_owned()]);

    schedule_qa(&state_root_e, &cfg_e.qa, 2).unwrap();
    run_started(&cfg_e).unwrap();

    let record_e_path = state_root_e
        .join("state")
        .join("qa")
        .join(format!("{eval_e_id}.json"));
    let record_e: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_e_path).unwrap()).unwrap();
    assert_eq!(
        record_e["state"],
        json!("passed"),
        "an empty reviewer must not fail the run: {record_e:?}"
    );
    assert_eq!(record_e["verdict"], json!("pass"));
    assert_eq!(
        record_e["eval"],
        json!({
            "status": "skipped",
            "reason": "no [grill] reviewer configured"
        }),
        "the `eval` result differs: {record_e:?}"
    );

    // Scenario F: a reviewer that cannot start, or that exits non-zero,
    // records `skipped` with the error text as the reason, and the run is
    // not failed.
    let state_root_f = root.join("state-f");
    let cfg_f = eval_job_config(
        &checkout,
        &state_root_f,
        r#"["fabricate-no-such-reviewer-tool"]"#,
        None,
    );
    let eval_f_id = submit_jobs(&state_root_f, vec!["eval".to_owned()]);

    schedule_qa(&state_root_f, &cfg_f.qa, 2).unwrap();
    run_started(&cfg_f).unwrap();

    let record_f_path = state_root_f
        .join("state")
        .join("qa")
        .join(format!("{eval_f_id}.json"));
    let record_f: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_f_path).unwrap()).unwrap();
    assert_eq!(
        record_f["state"],
        json!("passed"),
        "a reviewer that cannot start must not fail the run: {record_f:?}"
    );
    assert_eq!(record_f["verdict"], json!("pass"));
    assert_eq!(
        record_f["eval"]["status"],
        json!("skipped"),
        "the `eval` result differs: {record_f:?}"
    );
    let reason_f = record_f["eval"]["reason"]
        .as_str()
        .unwrap_or_else(|| panic!("no `eval` skip reason: {record_f:?}"));
    assert!(
        reason_f.contains("fabricate-no-such-reviewer-tool"),
        "the reason should name the reviewer that cannot start: {reason_f}"
    );

    // A reviewer that exits non-zero: the error text carries its stderr.
    let reviewer_fail = root.join("reviewer_fail.sh");
    std::fs::write(
        &reviewer_fail,
        "#!/bin/sh\ncat > /dev/null\necho 'reviewer exploded' >&2\nexit 1\n",
    )
    .unwrap();
    let state_root_f2 = root.join("state-f2");
    let cfg_f2 = eval_job_config(
        &checkout,
        &state_root_f2,
        &format!(r#"["sh", "{}"]"#, reviewer_fail.display()),
        None,
    );
    let eval_f2_id = submit_jobs(&state_root_f2, vec!["eval".to_owned()]);

    schedule_qa(&state_root_f2, &cfg_f2.qa, 2).unwrap();
    run_started(&cfg_f2).unwrap();

    let record_f2_path = state_root_f2
        .join("state")
        .join("qa")
        .join(format!("{eval_f2_id}.json"));
    let record_f2: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_f2_path).unwrap()).unwrap();
    assert_eq!(
        record_f2["state"],
        json!("passed"),
        "a non-zero reviewer exit must not fail the run: {record_f2:?}"
    );
    assert_eq!(record_f2["verdict"], json!("pass"));
    assert_eq!(
        record_f2["eval"]["status"],
        json!("skipped"),
        "the `eval` result differs: {record_f2:?}"
    );
    let reason_f2 = record_f2["eval"]["reason"]
        .as_str()
        .unwrap_or_else(|| panic!("no `eval` skip reason: {record_f2:?}"));
    assert!(
        reason_f2.contains("reviewer exploded"),
        "the reason should carry the reviewer's error: {reason_f2}"
    );

    // Scenario G: a `ci` + `eval` record whose check passes but whose eval
    // is skipped (no set in this checkout) still ends `passed` with verdict
    // `pass`, and a failing check still fails the run — eval never changes
    // the verdict.
    let state_root_g = root.join("state-g");
    let cfg_g = eval_job_config(
        &checkout_noset,
        &state_root_g,
        &format!(r#"["sh", "{}"]"#, reviewer_ok.display()),
        None,
    );
    let eval_g_id = submit_jobs(&state_root_g, vec!["ci".to_owned(), "eval".to_owned()]);

    schedule_qa(&state_root_g, &cfg_g.qa, 2).unwrap();
    run_started(&cfg_g).unwrap();

    let record_g_path = state_root_g
        .join("state")
        .join("qa")
        .join(format!("{eval_g_id}.json"));
    let record_g: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_g_path).unwrap()).unwrap();
    assert_eq!(
        record_g["state"],
        json!("passed"),
        "a skipped eval must not fail a passing `ci` run: {record_g:?}"
    );
    assert_eq!(record_g["verdict"], json!("pass"));
    // The `ci` check ran and passed.
    let checks_g = record_g["checks"]
        .as_array()
        .unwrap_or_else(|| panic!("no `checks` on the record: {record_g:?}"));
    assert_eq!(checks_g.len(), 1, "expected one check, got {checks_g:?}");
    assert_eq!(checks_g[0]["name"], json!("test"));
    assert_eq!(checks_g[0]["status"], json!("pass"));
    // The eval is stored as skipped.
    assert_eq!(
        record_g["eval"],
        json!({
            "status": "skipped",
            "reason": "no eval set: recipes/sbak-assurance/calibration.json"
        }),
        "the `eval` result differs: {record_g:?}"
    );

    // The failing check still fails the run.
    let state_root_g2 = root.join("state-g2");
    let cfg_g2 = eval_job_config(
        &checkout_fail,
        &state_root_g2,
        &format!(r#"["sh", "{}"]"#, reviewer_ok.display()),
        None,
    );
    let eval_g2_id = submit_jobs(&state_root_g2, vec!["ci".to_owned(), "eval".to_owned()]);

    schedule_qa(&state_root_g2, &cfg_g2.qa, 2).unwrap();
    run_started(&cfg_g2).unwrap();

    let record_g2_path = state_root_g2
        .join("state")
        .join("qa")
        .join(format!("{eval_g2_id}.json"));
    let record_g2: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_g2_path).unwrap()).unwrap();
    assert_eq!(
        record_g2["state"],
        json!("failed"),
        "a failing check must fail the run: {record_g2:?}"
    );
    assert_eq!(record_g2["verdict"], json!("fail"));
    // The failing check is stored.
    let checks_g2 = record_g2["checks"]
        .as_array()
        .unwrap_or_else(|| panic!("no `checks` on the record: {record_g2:?}"));
    assert_eq!(checks_g2.len(), 1, "expected one check, got {checks_g2:?}");
    assert_eq!(checks_g2[0]["status"], json!("fail"));
    // The eval is stored as skipped.
    assert_eq!(
        record_g2["eval"],
        json!({
            "status": "skipped",
            "reason": "no eval set: recipes/sbak-assurance/calibration.json"
        }),
        "the `eval` result differs: {record_g2:?}"
    );

    // Scenario H: a `ci`-only record carries no `eval` field.
    let state_root_h = root.join("state-h");
    let cfg_h = eval_job_config(
        &checkout,
        &state_root_h,
        &format!(r#"["sh", "{}"]"#, reviewer_ok.display()),
        None,
    );
    let ci_h_id = submit_jobs(&state_root_h, vec!["ci".to_owned()]);

    schedule_qa(&state_root_h, &cfg_h.qa, 2).unwrap();
    run_started(&cfg_h).unwrap();

    let record_h_path = state_root_h
        .join("state")
        .join("qa")
        .join(format!("{ci_h_id}.json"));
    let record_h: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_h_path).unwrap()).unwrap();
    assert_eq!(
        record_h["state"],
        json!("passed"),
        "the `ci`-only record is not `passed`: {record_h:?}"
    );
    assert!(
        record_h.get("eval").is_none(),
        "the `ci`-only record carries an `eval` field: {record_h:?}"
    );
}

/// Browser job (specs/qa-browser-job.md, GH-117, L12c): a started QA
/// record whose `jobs` include `browser` runs every configured
/// `[[qa.browser]]` suite once, headless, in the scratch worktree, with
/// the suite's settings in its environment
/// (`FABRICATE_QA_BROWSER_SUITE`, `FABRICATE_QA_BROWSERS`,
/// `FABRICATE_QA_VIEWPORTS`, `FABRICATE_QA_VISUAL_DIFF_BASELINE`,
/// `FABRICATE_QA_ARTIFACT_DIR`), the artifact directory
/// `<state_root>/state/qa/<request_id>/browser/<suite name>/` created
/// first. After the suite exits, the runner reads `visual-diffs.json`
/// in that directory (a JSON array of
/// `{ "viewport", "browser", "diff_pct", "artifact_url" }`) and lists
/// the other files in it as artifacts; it records
/// `browser: { "status": "ran" | "failed" | "skipped", "suites": [...],
/// "visual_diffs": [...], "reason" }`. No `[[qa.browser]]` entry
/// records `browser: { "status": "skipped", "reason": "no
/// [[qa.browser]] configured" }`; a suite whose command cannot start
/// records that suite `skipped` with reason `missing tool:
/// <command[0]>`; a suite that exits non-zero or is killed records that
/// suite `failed`; a `visual-diffs.json` that is not valid records that
/// suite `failed` with reason `invalid visual-diffs.json: <error>`; a
/// missing `visual-diffs.json` means no visual diffs. The job's
/// `status` is `failed` when any suite failed, else `skipped` when
/// every suite was skipped, else `ran`. A failed browser job fails a
/// record without a `ci` job (state `failed`, verdict `fail`, excerpt
/// naming the failed suite) and never changes the verdict of a record
/// with `ci`; skipped suites never fail the run; a record without a
/// `ci` job and without a failed browser suite ends `passed` with
/// verdict `pass`; records whose jobs do not include `browser` are
/// unchanged.
#[test]
fn browser_job_captures_viewport_diffs_and_skips_unconfigured_or_missing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // The env and cwd files the fake suites record, outside the
    // checkout (the suites run in the scratch worktree, which is
    // removed after the run).
    let env_file = root.join("browser-env.txt");
    let cwd_file = root.join("browser-cwd.txt");

    // A git checkout holding the passing check script and the fake
    // browser-suite scripts. Each suite records the five
    // `FABRICATE_QA_*` env vars to `env_file` and its working directory
    // to `cwd_file`, then behaves per its name.
    let checkout = root.join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    std::fs::write(checkout.join("run_test.sh"), "#!/bin/sh\nexit 0\n").unwrap();
    write_browser_suite(
        &checkout,
        "suite_pass.sh",
        &env_file,
        &cwd_file,
        BROWSER_BODY_PASS,
    );
    write_browser_suite(
        &checkout,
        "suite_no_diffs.sh",
        &env_file,
        &cwd_file,
        BROWSER_BODY_NO_DIFFS,
    );
    write_browser_suite(
        &checkout,
        "suite_fail.sh",
        &env_file,
        &cwd_file,
        BROWSER_BODY_FAIL,
    );
    write_browser_suite(
        &checkout,
        "suite_bad_diffs.sh",
        &env_file,
        &cwd_file,
        BROWSER_BODY_BAD_DIFFS,
    );
    git_run(&checkout, &["init", "-q", "-b", "main"]);
    git_run(&checkout, &["add", "."]);
    git_run(&checkout, &["commit", "-q", "-m", "fixture"]);
    git_run(&checkout, &["branch", "browser-branch"]);

    // Submit a request with the given jobs against `browser-branch` on
    // `state_root` and return its request id. A browser-only request is
    // a background-class request under `submit`'s default background
    // list (the config has no `background` key), so it emits no wake
    // event and must be started by the scheduler; a `ci`-only or
    // `ci`+`browser` request is an agent check.
    let submit_jobs = |state_root: &std::path::Path, jobs: Vec<String>| {
        submit(
            state_root,
            &QaRequest {
                mode: QaMode::Check,
                r#ref: Some("browser-branch".to_owned()),
                patch: None,
                jobs,
                targets: vec![],
                project: "qa-browser".to_owned(),
            },
        )
        .unwrap()
    };

    // The `visual-diffs.json` entries the passing suite writes.
    let diffs = json!([
        {
            "viewport": "1280x800",
            "browser": "chromium",
            "diff_pct": 0.42,
            "artifact_url": "diffs/home-chromium-1280x800.png"
        },
        {
            "viewport": "390x844",
            "browser": "firefox",
            "diff_pct": 1.7,
            "artifact_url": "diffs/home-firefox-390x844.png"
        }
    ]);

    // Scenario A: a configured passing suite (browser-only record) ends
    // the record `passed` with verdict `pass`, the `browser` result with
    // the suite's and the job's `visual_diffs` equal to the file's
    // entries (the job's concatenated in suite order) and `artifacts`
    // the other files in the artifact dir, the env file carrying the
    // suite's settings, and the suite having run in the scratch
    // worktree. The slot is cleared and the scratch worktree removed.
    let state_root = root.join("state");
    let cfg = browser_job_config(
        &checkout,
        &state_root,
        r#"
[[qa.browser]]
name = "web"
command = ["sh", "suite_pass.sh"]
browsers = ["chromium", "firefox"]
viewports = ["1280x800", "390x844"]
visual_diff_baseline = "baselines"
"#,
    );
    let browser_id = submit_jobs(&state_root, vec!["browser".to_owned()]);

    // Start the queued record and run every started run to completion.
    schedule_qa(&state_root, &cfg.qa, 2).unwrap();
    run_started(&cfg).unwrap();

    // The record ends passed with the stored result. Read it as raw
    // JSON: the runner's result fields are asserted against the on-disk
    // contract.
    let record_path = state_root
        .join("state")
        .join("qa")
        .join(format!("{browser_id}.json"));
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    assert_eq!(
        record["state"],
        json!("passed"),
        "the browser record is not `passed`: {record:?}"
    );
    assert_eq!(record["verdict"], json!("pass"));

    // The artifact dir is `<state_root>/state/qa/<id>/browser/<suite
    // name>/`; the suite's `artifacts` are the other files in it (the
    // two screenshot/trace files, sorted), and the suite's and the
    // job's `visual_diffs` are the file's entries.
    let artifact_dir = state_root
        .join("state")
        .join("qa")
        .join(&browser_id)
        .join("browser")
        .join("web");
    let artifacts = json!([
        artifact_dir
            .join("home-chromium-1280x800.png")
            .display()
            .to_string(),
        artifact_dir
            .join("home-chromium-1280x800.trace")
            .display()
            .to_string(),
    ]);
    assert_eq!(
        record["browser"],
        json!({
            "status": "ran",
            "suites": [{
                "name": "web",
                "status": "passed",
                "exit_code": 0,
                "visual_diffs": diffs.clone(),
                "artifacts": artifacts
            }],
            "visual_diffs": diffs
        }),
        "the `browser` result differs: {record:?}"
    );

    // The artifact dir was created and holds the suite's files.
    assert!(
        artifact_dir.is_dir(),
        "the artifact dir was not created: {}",
        artifact_dir.display()
    );
    assert!(
        artifact_dir.join("visual-diffs.json").is_file(),
        "the suite did not write `visual-diffs.json`: {}",
        artifact_dir.display()
    );

    // The env file carries the suite's settings: the suite name, the
    // comma-joined browsers, the comma-joined viewports, the baseline,
    // and the artifact dir.
    let env = std::fs::read_to_string(&env_file)
        .unwrap_or_else(|e| panic!("cannot read the env file: {e}"));
    assert!(
        env.contains("FABRICATE_QA_BROWSER_SUITE=web\n"),
        "the env file does not carry the suite name:\n{env}"
    );
    assert!(
        env.contains("FABRICATE_QA_BROWSERS=chromium,firefox\n"),
        "the env file does not carry the comma-joined browsers:\n{env}"
    );
    assert!(
        env.contains("FABRICATE_QA_VIEWPORTS=1280x800,390x844\n"),
        "the env file does not carry the comma-joined viewports:\n{env}"
    );
    assert!(
        env.contains("FABRICATE_QA_VISUAL_DIFF_BASELINE=baselines\n"),
        "the env file does not carry the baseline:\n{env}"
    );
    assert!(
        env.contains(&format!(
            "FABRICATE_QA_ARTIFACT_DIR={}\n",
            artifact_dir.display()
        )),
        "the env file does not carry the artifact dir:\n{env}"
    );

    // The suite ran in the scratch worktree.
    let cwd = std::fs::read_to_string(&cwd_file)
        .unwrap_or_else(|e| panic!("cannot read the cwd file: {e}"))
        .trim()
        .to_owned();
    let scratch = cfg.worktrees_root().join(format!("qa-{browser_id}"));
    assert_eq!(
        cwd,
        scratch.display().to_string(),
        "the suite did not run in the scratch worktree: {cwd}"
    );

    // The slot is cleared and the scratch worktree removed.
    assert!(
        record["slot"].is_null(),
        "the slot is not cleared: {record:?}"
    );
    assert!(
        !scratch.exists(),
        "the scratch worktree was not removed: {}",
        scratch.display()
    );

    // Scenario B: a passing suite that writes no `visual-diffs.json`
    // ends the record `passed` with verdict `pass`, the suite `passed`
    // with `visual_diffs == []`.
    let state_root_b = root.join("state-b");
    let cfg_b = browser_job_config(
        &checkout,
        &state_root_b,
        r#"
[[qa.browser]]
name = "web"
command = ["sh", "suite_no_diffs.sh"]
browsers = ["chromium"]
viewports = ["1280x800"]
"#,
    );
    let browser_b_id = submit_jobs(&state_root_b, vec!["browser".to_owned()]);

    schedule_qa(&state_root_b, &cfg_b.qa, 2).unwrap();
    run_started(&cfg_b).unwrap();

    let record_b_path = state_root_b
        .join("state")
        .join("qa")
        .join(format!("{browser_b_id}.json"));
    let record_b: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_b_path).unwrap()).unwrap();
    assert_eq!(
        record_b["state"],
        json!("passed"),
        "a passing suite with no diffs must end the record `passed`: {record_b:?}"
    );
    assert_eq!(record_b["verdict"], json!("pass"));
    assert_eq!(
        record_b["browser"],
        json!({
            "status": "ran",
            "suites": [{
                "name": "web",
                "status": "passed",
                "exit_code": 0,
                "visual_diffs": [],
                "artifacts": []
            }],
            "visual_diffs": []
        }),
        "the `browser` result differs: {record_b:?}"
    );

    // Scenario C: no `[[qa.browser]]` configured records
    // `browser == {"status": "skipped", "reason": "no [[qa.browser]]
    // configured"}` (with `suites` and `visual_diffs` absent), and the
    // record ends `passed` with verdict `pass`.
    let state_root_c = root.join("state-c");
    let cfg_c = browser_job_config(&checkout, &state_root_c, "");
    let browser_c_id = submit_jobs(&state_root_c, vec!["browser".to_owned()]);

    schedule_qa(&state_root_c, &cfg_c.qa, 2).unwrap();
    run_started(&cfg_c).unwrap();

    let record_c_path = state_root_c
        .join("state")
        .join("qa")
        .join(format!("{browser_c_id}.json"));
    let record_c: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_c_path).unwrap()).unwrap();
    assert_eq!(
        record_c["state"],
        json!("passed"),
        "an unconfigured browser job must not fail the run: {record_c:?}"
    );
    assert_eq!(record_c["verdict"], json!("pass"));
    assert_eq!(
        record_c["browser"],
        json!({
            "status": "skipped",
            "reason": "no [[qa.browser]] configured"
        }),
        "the `browser` result differs: {record_c:?}"
    );
    assert!(
        record_c["browser"].get("suites").is_none(),
        "an unconfigured browser job carries `suites`: {record_c:?}"
    );
    assert!(
        record_c["browser"].get("visual_diffs").is_none(),
        "an unconfigured browser job carries `visual_diffs`: {record_c:?}"
    );

    // Scenario D: a suite whose command cannot start (a missing binary)
    // records the suite `skipped` with `exit_code` null and reason
    // `missing tool: <command[0]>`, the job `skipped`, and the record
    // ends `passed` with verdict `pass` (skipped suites never fail the
    // run).
    let state_root_d = root.join("state-d");
    let cfg_d = browser_job_config(
        &checkout,
        &state_root_d,
        r#"
[[qa.browser]]
name = "web"
command = ["fabricate-no-such-browser-tool"]
browsers = ["chromium"]
viewports = ["1280x800"]
"#,
    );
    let browser_d_id = submit_jobs(&state_root_d, vec!["browser".to_owned()]);

    schedule_qa(&state_root_d, &cfg_d.qa, 2).unwrap();
    run_started(&cfg_d).unwrap();

    let record_d_path = state_root_d
        .join("state")
        .join("qa")
        .join(format!("{browser_d_id}.json"));
    let record_d: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_d_path).unwrap()).unwrap();
    assert_eq!(
        record_d["state"],
        json!("passed"),
        "a suite that cannot start must not fail the run: {record_d:?}"
    );
    assert_eq!(record_d["verdict"], json!("pass"));
    assert_eq!(
        record_d["browser"],
        json!({
            "status": "skipped",
            "suites": [{
                "name": "web",
                "status": "skipped",
                "exit_code": null,
                "visual_diffs": [],
                "artifacts": [],
                "reason": "missing tool: fabricate-no-such-browser-tool"
            }],
            "visual_diffs": [],
            "reason": "missing tool: fabricate-no-such-browser-tool"
        }),
        "the `browser` result differs: {record_d:?}"
    );

    // Scenario E: a suite that exits 1 records the suite `failed`, the
    // job `failed`, and the record ends `failed` with verdict `fail`
    // and an excerpt naming the failed suite.
    let state_root_e = root.join("state-e");
    let cfg_e = browser_job_config(
        &checkout,
        &state_root_e,
        r#"
[[qa.browser]]
name = "web"
command = ["sh", "suite_fail.sh"]
browsers = ["chromium"]
viewports = ["1280x800"]
"#,
    );
    let browser_e_id = submit_jobs(&state_root_e, vec!["browser".to_owned()]);

    schedule_qa(&state_root_e, &cfg_e.qa, 2).unwrap();
    run_started(&cfg_e).unwrap();

    let record_e_path = state_root_e
        .join("state")
        .join("qa")
        .join(format!("{browser_e_id}.json"));
    let record_e: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_e_path).unwrap()).unwrap();
    assert_eq!(
        record_e["state"],
        json!("failed"),
        "a failing suite must fail the record: {record_e:?}"
    );
    assert_eq!(record_e["verdict"], json!("fail"));
    assert_eq!(
        record_e["browser"],
        json!({
            "status": "failed",
            "suites": [{
                "name": "web",
                "status": "failed",
                "exit_code": 1,
                "visual_diffs": [],
                "artifacts": []
            }],
            "visual_diffs": []
        }),
        "the `browser` result differs: {record_e:?}"
    );
    assert_eq!(
        record_e["excerpt"],
        json!("browser suite failed: web"),
        "the excerpt does not name the failed suite: {record_e:?}"
    );

    // Scenario F: a suite that writes an invalid `visual-diffs.json`
    // records the suite `failed` with reason `invalid visual-diffs.json:
    // <error>`, and the record ends `failed` with verdict `fail`.
    let state_root_f = root.join("state-f");
    let cfg_f = browser_job_config(
        &checkout,
        &state_root_f,
        r#"
[[qa.browser]]
name = "web"
command = ["sh", "suite_bad_diffs.sh"]
browsers = ["chromium"]
viewports = ["1280x800"]
"#,
    );
    let browser_f_id = submit_jobs(&state_root_f, vec!["browser".to_owned()]);

    schedule_qa(&state_root_f, &cfg_f.qa, 2).unwrap();
    run_started(&cfg_f).unwrap();

    let record_f_path = state_root_f
        .join("state")
        .join("qa")
        .join(format!("{browser_f_id}.json"));
    let record_f: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_f_path).unwrap()).unwrap();
    assert_eq!(
        record_f["state"],
        json!("failed"),
        "an invalid `visual-diffs.json` must fail the record: {record_f:?}"
    );
    assert_eq!(record_f["verdict"], json!("fail"));
    assert_eq!(
        record_f["browser"]["status"],
        json!("failed"),
        "the `browser` result differs: {record_f:?}"
    );
    assert_eq!(
        record_f["browser"]["suites"][0]["status"],
        json!("failed"),
        "the suite is not `failed`: {record_f:?}"
    );
    let reason_f = record_f["browser"]["suites"][0]["reason"]
        .as_str()
        .unwrap_or_else(|| panic!("no suite failure reason: {record_f:?}"));
    assert!(
        reason_f.starts_with("invalid visual-diffs.json:"),
        "the reason is not `invalid visual-diffs.json: <error>`: {reason_f}"
    );
    assert_eq!(
        record_f["excerpt"],
        json!("browser suite failed: web"),
        "the excerpt does not name the failed suite: {record_f:?}"
    );

    // Scenario G: a `ci` + `browser` record with a passing check and a
    // failing suite ends `passed` with verdict `pass` (a failed browser
    // job never changes the verdict of a record with `ci`) and stores
    // the `browser` result; a `ci`-only record carries no `browser`
    // field.
    let state_root_g = root.join("state-g");
    let cfg_g = browser_job_config(
        &checkout,
        &state_root_g,
        r#"
[[qa.browser]]
name = "web"
command = ["sh", "suite_fail.sh"]
browsers = ["chromium"]
viewports = ["1280x800"]
"#,
    );
    let browser_g_id = submit_jobs(&state_root_g, vec!["ci".to_owned(), "browser".to_owned()]);

    schedule_qa(&state_root_g, &cfg_g.qa, 2).unwrap();
    run_started(&cfg_g).unwrap();

    let record_g_path = state_root_g
        .join("state")
        .join("qa")
        .join(format!("{browser_g_id}.json"));
    let record_g: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_g_path).unwrap()).unwrap();
    assert_eq!(
        record_g["state"],
        json!("passed"),
        "a failed browser job must not change the verdict of a record with `ci`: {record_g:?}"
    );
    assert_eq!(record_g["verdict"], json!("pass"));
    // The `ci` check ran and passed.
    let checks_g = record_g["checks"]
        .as_array()
        .unwrap_or_else(|| panic!("no `checks` on the record: {record_g:?}"));
    assert_eq!(checks_g.len(), 1, "expected one check, got {checks_g:?}");
    assert_eq!(checks_g[0]["name"], json!("test"));
    assert_eq!(checks_g[0]["status"], json!("pass"));
    // The failed `browser` result is stored.
    assert_eq!(
        record_g["browser"]["status"],
        json!("failed"),
        "the `browser` result differs: {record_g:?}"
    );
    assert_eq!(
        record_g["browser"]["suites"][0]["status"],
        json!("failed"),
        "the suite is not `failed`: {record_g:?}"
    );

    // A `ci`-only record carries no `browser` field.
    let state_root_g2 = root.join("state-g2");
    let cfg_g2 = browser_job_config(
        &checkout,
        &state_root_g2,
        r#"
[[qa.browser]]
name = "web"
command = ["sh", "suite_fail.sh"]
browsers = ["chromium"]
viewports = ["1280x800"]
"#,
    );
    let ci_g2_id = submit_jobs(&state_root_g2, vec!["ci".to_owned()]);

    schedule_qa(&state_root_g2, &cfg_g2.qa, 2).unwrap();
    run_started(&cfg_g2).unwrap();

    let record_g2_path = state_root_g2
        .join("state")
        .join("qa")
        .join(format!("{ci_g2_id}.json"));
    let record_g2: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_g2_path).unwrap()).unwrap();
    assert_eq!(
        record_g2["state"],
        json!("passed"),
        "the `ci`-only record is not `passed`: {record_g2:?}"
    );
    assert!(
        record_g2.get("browser").is_none(),
        "the `ci`-only record carries a `browser` field: {record_g2:?}"
    );
}

/// `qa::init_config` (specs/qa-init-config.md, GH-119): the minimal
/// drop-in `fabricate.toml` for the repo at `root` — the `[factory]`
/// placeholders, a `[qa]` section with `enabled = true` and
/// `mode = "qa-only"`, and one `[[qa.checks]]` per `propose_checks`
/// proposal. Pure: the repo's tree is unchanged after the call. The
/// text loads with `Config::load_resolved` as a `qa-only` config whose
/// checks are exactly the proposed ones.
#[test]
fn init_config_is_minimal_and_loads_as_qa_only() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // A minimal Rust repo: the `Cargo.toml` language marker, a
    // `rustfmt.toml` (the fmt marker) and a `clippy.toml` (the clippy
    // marker) — `propose_checks` proposes `fmt`, `clippy` and `test`.
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(root.join("rustfmt.toml"), "hard_max_width = 100\n").unwrap();
    std::fs::write(root.join("clippy.toml"), "msrv = \"1.75\"\n").unwrap();

    let before = snapshot_tree(root);

    let text = init_config(root);

    // Pure: the repo's tree is unchanged.
    assert_eq!(snapshot_tree(root), before);

    // The minimal text: the `[factory]` placeholders, `[qa]` enabled in
    // `qa-only` mode, one `[[qa.checks]]` per proposal.
    assert!(text.contains("[factory]"), "no `[factory]`:\n{text}");
    assert!(
        text.contains("enabled = true"),
        "no `enabled = true`:\n{text}"
    );
    assert!(
        text.contains("mode = \"qa-only\""),
        "no `mode = \"qa-only\"`:\n{text}"
    );
    assert_eq!(
        text.matches("[[qa.checks]]").count(),
        3,
        "not one `[[qa.checks]]` per proposal:\n{text}"
    );
    for name in ["fmt", "clippy", "test"] {
        assert!(
            text.contains(&format!("name = \"{name}\"")),
            "no `{name}` check:\n{text}"
        );
    }

    // The text loads as a `qa-only` config whose checks are exactly the
    // proposed ones.
    let out = tempfile::tempdir().unwrap();
    let cfg_path = out.path().join("fabricate.toml");
    std::fs::write(&cfg_path, &text).unwrap();
    let loaded = Config::load_resolved(&cfg_path).unwrap();
    assert!(loaded.qa.enabled, "the loaded config is not enabled");
    assert_eq!(
        loaded.qa.mode,
        QaConfigMode::QaOnly,
        "the loaded config is not `qa-only`"
    );
    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-init-config"
state_root = "{root}/state"
"#,
        root = root.display(),
    ))
    .unwrap();
    let proposed = propose_checks(root, &cfg);
    assert_eq!(loaded.qa.checks, proposed);
}

/// `[qa.env]` slot environment (specs/qa-init-config.md, GH-119): every
/// QA run is wrapped in the `[qa.env]` slot environment —
/// `FABRICATE_SLOT_PORT = 20000 + <the record's 0-based slot>` (0 when
/// absent) and `FABRICATE_WORKTREE = <the absolute scratch worktree>` —
/// set on the `[qa.env] setup` entries, the `[qa.env] teardown`
/// entries, the `[[qa.checks]]` checks and the jobs. With `[qa] slots =
/// 2`, two `Land` records on two branches land on slots 0 and 1, and
/// their setup, teardown and check each see the distinct ports `20000`
/// and `20001` and their own absolute scratch worktree, and both
/// records pass with their teardown run. A failing setup entry fails
/// the run with an excerpt `qa.env setup failed: <entry>` (the failed
/// entry's argv, space-joined), skips the checks and jobs, and every
/// teardown entry still runs — the setup excerpt is kept when the
/// teardown fails too. A run whose only failure is a failing teardown
/// entry fails with an excerpt `qa.env teardown failed: <entry>`.
#[test]
fn qa_env_slots_get_distinct_ports_and_always_run_teardown() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // The slot env the scripts record, outside the checkout and the
    // scratch worktrees (the worktrees are removed after the run): one
    // file per script per record, `<prefix>-<scratch worktree dir>`,
    // where the scratch worktree dir is `qa-<request_id>`. The prefix
    // is scenario-unique, so the files never collide across scenarios
    // (each state root numbers its first record `qa-000001`).
    let records_dir = root.join("records");
    std::fs::create_dir_all(&records_dir).unwrap();

    // A git checkout holding, per scenario, the fast passing check and
    // the setup and teardown scripts. Each script records
    // `FABRICATE_SLOT_PORT` and `FABRICATE_WORKTREE` to its own file
    // before it exits.
    let checkout = root.join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    write_slot_env_script(&checkout, "qa-check-a.sh", &records_dir, "a-check", 0);
    write_slot_env_script(&checkout, "qa-setup-a.sh", &records_dir, "a-setup", 0);
    write_slot_env_script(&checkout, "qa-teardown-a.sh", &records_dir, "a-teardown", 0);
    write_slot_env_script(&checkout, "qa-check-b.sh", &records_dir, "b-check", 0);
    write_slot_env_script(
        &checkout,
        "qa-setup-fail-b.sh",
        &records_dir,
        "b-setupfail",
        1,
    );
    write_slot_env_script(
        &checkout,
        "qa-teardown-fail-b.sh",
        &records_dir,
        "b-teardownfail",
        1,
    );
    write_slot_env_script(&checkout, "qa-teardown-b.sh", &records_dir, "b-teardown", 0);
    write_slot_env_script(&checkout, "qa-check-c.sh", &records_dir, "c-check", 0);
    write_slot_env_script(&checkout, "qa-setup-c.sh", &records_dir, "c-setup", 0);
    write_slot_env_script(
        &checkout,
        "qa-teardown-fail-c.sh",
        &records_dir,
        "c-teardownfail",
        1,
    );
    git_run(&checkout, &["init", "-q", "-b", "main"]);
    git_run(&checkout, &["add", "."]);
    git_run(&checkout, &["commit", "-q", "-m", "fixture"]);
    git_run(&checkout, &["branch", "first-branch"]);
    git_run(&checkout, &["commit", "-q", "--allow-empty", "-m", "two"]);
    git_run(&checkout, &["branch", "second-branch"]);

    // Submit a `Land` request for `ref` on `state_root` and return its
    // request id.
    let submit_land = |state_root: &std::path::Path, r#ref: &str| {
        submit(
            state_root,
            &QaRequest {
                mode: QaMode::Land,
                r#ref: Some(r#ref.to_owned()),
                patch: None,
                jobs: vec!["ci".to_owned()],
                targets: vec![],
                project: "qa-env-slots".to_owned(),
            },
        )
        .unwrap()
    };

    // Scenario A: `[qa] slots = 2`, two `Land` records on two branches:
    // the records land on slots 0 and 1, and their setup, teardown and
    // check each see the distinct ports `20000` and `20001` and their
    // own absolute scratch worktree, and both records pass with their
    // teardown run.
    let state_root = root.join("state");
    let cfg = env_slots_config(
        &state_root,
        &checkout,
        "qa-check-a.sh",
        r#"
[qa.env]
setup = [["sh", "qa-setup-a.sh"]]
teardown = [["sh", "qa-teardown-a.sh"]]
"#,
    );
    let disp = Dispatcher::open(&cfg).unwrap();
    let first_id = submit_land(&state_root, "first-branch");
    let second_id = submit_land(&state_root, "second-branch");
    let _reports = settle(&cfg, &disp);

    // The records land on slots 0 and 1, oldest first: the first record
    // on the non-reserved slot 0 (port 20000), the second on the
    // reserved slot 1 (port 20001).
    let scratch_a = cfg.worktrees_root().join(format!("qa-{first_id}"));
    let scratch_b = cfg.worktrees_root().join(format!("qa-{second_id}"));
    assert!(
        scratch_a.is_absolute(),
        "the scratch worktree is not absolute: {}",
        scratch_a.display()
    );
    for (id, port, scratch) in [
        (first_id.as_str(), 20000u32, &scratch_a),
        (second_id.as_str(), 20001u32, &scratch_b),
    ] {
        for prefix in ["a-setup", "a-teardown", "a-check"] {
            assert_slot_env_recorded(&records_dir, prefix, id, port, scratch);
        }
        // The scratch worktree is gone.
        assert!(
            !scratch.exists(),
            "the scratch worktree was not removed: {}",
            scratch.display()
        );
    }

    // Both records pass with their teardown run.
    for id in [&first_id, &second_id] {
        let record_path = state_root
            .join("state")
            .join("qa")
            .join(format!("{id}.json"));
        let record: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
        assert_eq!(
            record["state"],
            json!("passed"),
            "the record is not `passed`: {record:?}"
        );
        assert_eq!(record["verdict"], json!("pass"));
        let checks = record["checks"]
            .as_array()
            .unwrap_or_else(|| panic!("no `checks` on the record: {record:?}"));
        assert_eq!(checks.len(), 1, "expected one check, got {checks:?}");
        assert_eq!(checks[0]["name"], json!("test"));
        assert_eq!(checks[0]["status"], json!("pass"));
    }

    // Scenario B: a failing setup entry fails the run with an excerpt
    // `qa.env setup failed: <entry>` (the failed entry's argv,
    // space-joined), skips the checks and jobs, and every teardown
    // entry still runs — the setup excerpt is kept when the teardown
    // fails too.
    let state_root_b = root.join("state-b");
    let cfg_b = env_slots_config(
        &state_root_b,
        &checkout,
        "qa-check-b.sh",
        r#"
[qa.env]
setup = [["sh", "qa-setup-fail-b.sh"]]
teardown = [["sh", "qa-teardown-fail-b.sh"], ["sh", "qa-teardown-b.sh"]]
"#,
    );
    let disp_b = Dispatcher::open(&cfg_b).unwrap();
    let setup_fail_id = submit_land(&state_root_b, "first-branch");
    let _reports_b = settle(&cfg_b, &disp_b);

    let record_path_b = state_root_b
        .join("state")
        .join("qa")
        .join(format!("{setup_fail_id}.json"));
    let record_b: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_path_b).unwrap()).unwrap();
    assert_eq!(
        record_b["state"],
        json!("failed"),
        "a failing setup must fail the run: {record_b:?}"
    );
    assert_eq!(record_b["verdict"], json!("fail"));
    assert_eq!(
        record_b["excerpt"],
        json!("qa.env setup failed: sh qa-setup-fail-b.sh"),
        "the excerpt is not `qa.env setup failed: <entry>`: {record_b:?}"
    );
    // The checks and jobs are skipped: the check never ran, and no
    // check result is stored.
    assert!(
        !slot_env_record(&records_dir, "b-check", &setup_fail_id).exists(),
        "the check ran although the setup failed"
    );
    if let Some(checks) = record_b.get("checks") {
        let arr = checks
            .as_array()
            .unwrap_or_else(|| panic!("`checks` is not an array: {record_b:?}"));
        assert!(
            arr.is_empty(),
            "the skipped checks are stored: {record_b:?}"
        );
    }
    // The failed setup entry ran in the slot environment ...
    let scratch_setup_fail = cfg_b.worktrees_root().join(format!("qa-{setup_fail_id}"));
    assert_slot_env_recorded(
        &records_dir,
        "b-setupfail",
        &setup_fail_id,
        20000,
        &scratch_setup_fail,
    );
    // ... and every teardown entry still ran, even though the first
    // failed: the setup excerpt is kept, not the teardown's.
    assert_slot_env_recorded(
        &records_dir,
        "b-teardownfail",
        &setup_fail_id,
        20000,
        &scratch_setup_fail,
    );
    assert_slot_env_recorded(
        &records_dir,
        "b-teardown",
        &setup_fail_id,
        20000,
        &scratch_setup_fail,
    );
    assert!(
        !scratch_setup_fail.exists(),
        "the scratch worktree was not removed: {}",
        scratch_setup_fail.display()
    );

    // Scenario C: only the teardown entry fails: an otherwise passing
    // run fails with an excerpt `qa.env teardown failed: <entry>`.
    let state_root_c = root.join("state-c");
    let cfg_c = env_slots_config(
        &state_root_c,
        &checkout,
        "qa-check-c.sh",
        r#"
[qa.env]
setup = [["sh", "qa-setup-c.sh"]]
teardown = [["sh", "qa-teardown-fail-c.sh"]]
"#,
    );
    let disp_c = Dispatcher::open(&cfg_c).unwrap();
    let teardown_fail_id = submit_land(&state_root_c, "first-branch");
    let _reports_c = settle(&cfg_c, &disp_c);

    let record_path_c = state_root_c
        .join("state")
        .join("qa")
        .join(format!("{teardown_fail_id}.json"));
    let record_c: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_path_c).unwrap()).unwrap();
    assert_eq!(
        record_c["state"],
        json!("failed"),
        "a failing teardown must fail an otherwise passing run: {record_c:?}"
    );
    assert_eq!(record_c["verdict"], json!("fail"));
    assert_eq!(
        record_c["excerpt"],
        json!("qa.env teardown failed: sh qa-teardown-fail-c.sh"),
        "the excerpt is not `qa.env teardown failed: <entry>`: {record_c:?}"
    );
    // The run was otherwise passing: the setup and the check ran and
    // passed, in the slot environment.
    let scratch_teardown_fail = cfg_c
        .worktrees_root()
        .join(format!("qa-{teardown_fail_id}"));
    assert_slot_env_recorded(
        &records_dir,
        "c-setup",
        &teardown_fail_id,
        20000,
        &scratch_teardown_fail,
    );
    assert_slot_env_recorded(
        &records_dir,
        "c-check",
        &teardown_fail_id,
        20000,
        &scratch_teardown_fail,
    );
    let checks_c = record_c["checks"]
        .as_array()
        .unwrap_or_else(|| panic!("no `checks` on the record: {record_c:?}"));
    assert_eq!(checks_c.len(), 1, "expected one check, got {checks_c:?}");
    assert_eq!(checks_c[0]["name"], json!("test"));
    assert_eq!(checks_c[0]["status"], json!("pass"));
    // The failing teardown entry ran, in the slot environment.
    assert_slot_env_recorded(
        &records_dir,
        "c-teardownfail",
        &teardown_fail_id,
        20000,
        &scratch_teardown_fail,
    );
    assert!(
        !scratch_teardown_fail.exists(),
        "the scratch worktree was not removed: {}",
        scratch_teardown_fail.display()
    );
}

/// A setup/teardown/check script in `checkout`: it records
/// `FABRICATE_SLOT_PORT` and `FABRICATE_WORKTREE` to
/// `<records_dir>/<prefix>-<scratch worktree dir>` — outside the
/// scratch worktree, which is removed after the run — then exits with
/// `exit`. Invoked as `["sh", <path>]`, so it needs no execute bit.
fn write_slot_env_script(
    checkout: &std::path::Path,
    name: &str,
    records_dir: &std::path::Path,
    prefix: &str,
    exit: u8,
) {
    let script = format!(
        "#!/bin/sh\nid=$(basename \"$FABRICATE_WORKTREE\")\n{{\necho \"FABRICATE_SLOT_PORT=$FABRICATE_SLOT_PORT\"\necho \"FABRICATE_WORKTREE=$FABRICATE_WORKTREE\"\n}} > \"{dir}/{prefix}-$id\"\nexit {exit}\n",
        dir = records_dir.display(),
        prefix = prefix,
        exit = exit,
    );
    std::fs::write(checkout.join(name), script).unwrap();
}

/// The `<records_dir>/<prefix>-qa-<request_id>` file the slot-env
/// script wrote for the record.
fn slot_env_record(
    records_dir: &std::path::Path,
    prefix: &str,
    request_id: &str,
) -> std::path::PathBuf {
    records_dir.join(format!("{prefix}-qa-{request_id}"))
}

/// The slot-env script ran for the record: its file carries the slot's
/// port and the record's own absolute scratch worktree.
fn assert_slot_env_recorded(
    records_dir: &std::path::Path,
    prefix: &str,
    request_id: &str,
    port: u32,
    scratch: &std::path::Path,
) {
    let path = slot_env_record(records_dir, prefix, request_id);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("the {prefix} command did not record its slot env ({e})"));
    assert!(
        text.contains(&format!("FABRICATE_SLOT_PORT={port}\n")),
        "the {prefix} command did not see the slot port {port}:\n{text}"
    );
    assert!(
        text.contains(&format!("FABRICATE_WORKTREE={}\n", scratch.display())),
        "the {prefix} command did not see its own scratch worktree:\n{text}"
    );
}

/// A factory config for the `[qa.env]` slot-environment test: the git
/// `checkout`, `[qa] slots = 2`, `fuzz` as the only background job, one
/// reserved land slot, one `[[qa.checks]]` entry running the given
/// check script in the worktree, and the given `[qa.env]` TOML fragment
/// (`setup` and `teardown` are lists of one-argv entries, like
/// `[qa] deps_cmd`). The scenarios keep separate state roots beside one
/// checkout.
fn env_slots_config(
    state_root: &std::path::Path,
    checkout: &std::path::Path,
    check_script: &str,
    env_toml: &str,
) -> Config {
    Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-env-slots"
state_root = "{state}"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[qa]
enabled = true
slots = 2
background = ["fuzz"]
reserve_land_slots = 1
{env}
[[lanes]]
name = "qa"
slots = 2
stage = "qa"

[[routes]]
kind = "land.requested"
lane = "qa"

[[routes]]
kind = "qa.requested"
lane = "qa"

[[qa.checks]]
name = "test"
command = ["sh", "{check}"]
"#,
        state = state_root.display(),
        co = checkout.display(),
        env = env_toml,
        check = check_script,
    ))
    .unwrap()
}

/// A factory config for the deps job test: the same shape as
/// `runner_config` — the git `checkout`, `fuzz` as the only background
/// job, one reserved land slot, `slots = 2`, and one `[[qa.checks]]`
/// entry running `sh run_test.sh` in the worktree — plus the given
/// `[qa] deps_cmd` (a TOML array literal) and the given state root, so
/// the two scenarios keep separate state roots beside one checkout.
fn deps_job_config(
    checkout: &std::path::Path,
    state_root: &std::path::Path,
    deps_cmd: &str,
) -> Config {
    Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-ci-runner"
state_root = "{state}"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[qa]
enabled = true
slots = 2
background = ["fuzz"]
reserve_land_slots = 1
deps_cmd = {cmd}

[[lanes]]
name = "qa"
slots = 2
stage = "qa"

[[routes]]
kind = "land.requested"
lane = "qa"

[[routes]]
kind = "qa.requested"
lane = "qa"

[[qa.checks]]
name = "test"
command = ["sh", "run_test.sh"]
"#,
        state = state_root.display(),
        co = checkout.display(),
        cmd = deps_cmd,
    ))
    .unwrap()
}

/// A factory config for the fuzz job test: the same shape as
/// `deps_job_config` — the git `checkout`, `slots = 2`, one reserved land
/// slot, `[qa] fuzz_runs = 7`, one `[[qa.checks]]` entry running
/// `sh run_test.sh` in the worktree, and the given `[qa] fuzz_cmd` (a
/// TOML array literal) and state root — but with no `background` key, so
/// `fuzz` keeps its default background class. The scenarios keep separate
/// state roots beside one checkout.
fn fuzz_job_config(
    checkout: &std::path::Path,
    state_root: &std::path::Path,
    fuzz_cmd: &str,
) -> Config {
    Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-ci-runner"
state_root = "{state}"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[qa]
enabled = true
slots = 2
reserve_land_slots = 1
fuzz_runs = 7
fuzz_cmd = {cmd}

[[lanes]]
name = "qa"
slots = 2
stage = "qa"

[[routes]]
kind = "land.requested"
lane = "qa"

[[routes]]
kind = "qa.requested"
lane = "qa"

[[qa.checks]]
name = "test"
command = ["sh", "run_test.sh"]
"#,
        state = state_root.display(),
        co = checkout.display(),
        cmd = fuzz_cmd,
    ))
    .unwrap()
}

/// A factory config for the testgen job test: the same shape as
/// `fuzz_job_config` — the git `checkout`, `slots = 2`, one reserved land
/// slot, one `[[qa.checks]]` entry running `sh run_test.sh` in the
/// worktree, and the given `[qa] testgen` (a TOML array literal) and
/// state root — but with no `background` key, so `testgen` keeps its
/// default background class. The scenarios keep separate state roots
/// beside one checkout.
fn testgen_job_config(
    checkout: &std::path::Path,
    state_root: &std::path::Path,
    testgen: &str,
) -> Config {
    Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-ci-runner"
state_root = "{state}"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[qa]
enabled = true
slots = 2
reserve_land_slots = 1
testgen = {cmd}

[[lanes]]
name = "qa"
slots = 2
stage = "qa"

[[routes]]
kind = "land.requested"
lane = "qa"

[[routes]]
kind = "qa.requested"
lane = "qa"

[[qa.checks]]
name = "test"
command = ["sh", "run_test.sh"]
"#,
        state = state_root.display(),
        co = checkout.display(),
        cmd = testgen,
    ))
    .unwrap()
}

/// A factory config for the eval job test: the same shape as
/// `testgen_job_config` — the git `checkout`, `slots = 2`, one reserved
/// land slot, one `[[qa.checks]]` entry running `sh run_test.sh` in the
/// worktree, and the given `[grill] reviewer` (a TOML array literal) and
/// state root — with no `background` key, so `eval` keeps its default
/// background class, and the given `[qa] eval_set` (a path string, relative
/// to the scratch worktree) when `Some`. The scenarios keep separate state
/// roots beside one checkout.
fn eval_job_config(
    checkout: &std::path::Path,
    state_root: &std::path::Path,
    reviewer: &str,
    eval_set: Option<&str>,
) -> Config {
    let eval_set_line = eval_set
        .map(|p| format!("eval_set = \"{p}\"\n"))
        .unwrap_or_default();
    Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-ci-runner"
state_root = "{state}"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[qa]
enabled = true
slots = 2
reserve_land_slots = 1
{eval_set_line}
[grill]
reviewer = {reviewer}

[[lanes]]
name = "qa"
slots = 2
stage = "qa"

[[routes]]
kind = "land.requested"
lane = "qa"

[[routes]]
kind = "qa.requested"
lane = "qa"

[[qa.checks]]
name = "test"
command = ["sh", "run_test.sh"]
"#,
        state = state_root.display(),
        co = checkout.display(),
    ))
    .unwrap()
}

/// A factory config for the browser job test: the same shape as
/// `eval_job_config` — the git `checkout`, `slots = 2`, one reserved
/// land slot, one `[[qa.checks]]` entry running `sh run_test.sh` in the
/// worktree — plus the given `[[qa.browser]]` entries (a TOML fragment,
/// possibly empty) and the given state root, with no `background` key,
/// so `browser` keeps its default background class. The scenarios keep
/// separate state roots beside one checkout.
fn browser_job_config(
    checkout: &std::path::Path,
    state_root: &std::path::Path,
    browser: &str,
) -> Config {
    Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-ci-runner"
state_root = "{state}"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[qa]
enabled = true
slots = 2
reserve_land_slots = 1
{browser}
[[lanes]]
name = "qa"
slots = 2
stage = "qa"

[[routes]]
kind = "land.requested"
lane = "qa"

[[routes]]
kind = "qa.requested"
lane = "qa"

[[qa.checks]]
name = "test"
command = ["sh", "run_test.sh"]
"#,
        state = state_root.display(),
        co = checkout.display(),
        browser = browser,
    ))
    .unwrap()
}

/// The body of the passing browser-suite script: it writes
/// `visual-diffs.json` (two `{viewport, browser, diff_pct,
/// artifact_url}` entries) plus two screenshot/trace files into
/// `$FABRICATE_QA_ARTIFACT_DIR`, and exits 0.
const BROWSER_BODY_PASS: &str = r#"mkdir -p "$FABRICATE_QA_ARTIFACT_DIR"
cat > "$FABRICATE_QA_ARTIFACT_DIR/visual-diffs.json" <<'JSON'
[
  {"viewport": "1280x800", "browser": "chromium", "diff_pct": 0.42, "artifact_url": "diffs/home-chromium-1280x800.png"},
  {"viewport": "390x844", "browser": "firefox", "diff_pct": 1.7, "artifact_url": "diffs/home-firefox-390x844.png"}
]
JSON
echo 'screenshot' > "$FABRICATE_QA_ARTIFACT_DIR/home-chromium-1280x800.png"
echo 'trace' > "$FABRICATE_QA_ARTIFACT_DIR/home-chromium-1280x800.trace"
exit 0"#;

/// The body of the passing browser-suite script that writes no
/// `visual-diffs.json`: it exits 0, leaving the artifact dir empty.
const BROWSER_BODY_NO_DIFFS: &str = "exit 0";

/// The body of the failing browser-suite script: it exits 1.
const BROWSER_BODY_FAIL: &str = "exit 1";

/// The body of the browser-suite script that writes an invalid
/// `visual-diffs.json`: it writes a non-JSON file and exits 0.
const BROWSER_BODY_BAD_DIFFS: &str = r#"mkdir -p "$FABRICATE_QA_ARTIFACT_DIR"
echo '{ not valid json' > "$FABRICATE_QA_ARTIFACT_DIR/visual-diffs.json"
exit 0"#;

/// A fake browser-suite script in `checkout`: it records the five
/// `FABRICATE_QA_*` env vars to `env_file` and its working directory to
/// `cwd_file`, then runs `body`. Invoked as `["sh", <path>]`, so it
/// needs no execute bit.
fn write_browser_suite(
    checkout: &std::path::Path,
    name: &str,
    env_file: &std::path::Path,
    cwd_file: &std::path::Path,
    body: &str,
) {
    let template = r#"#!/bin/sh
{
echo "FABRICATE_QA_BROWSER_SUITE=$FABRICATE_QA_BROWSER_SUITE"
echo "FABRICATE_QA_BROWSERS=$FABRICATE_QA_BROWSERS"
echo "FABRICATE_QA_VIEWPORTS=$FABRICATE_QA_VIEWPORTS"
echo "FABRICATE_QA_VISUAL_DIFF_BASELINE=$FABRICATE_QA_VISUAL_DIFF_BASELINE"
echo "FABRICATE_QA_ARTIFACT_DIR=$FABRICATE_QA_ARTIFACT_DIR"
} > '__ENV_FILE__'
pwd > '__CWD_FILE__'
__BODY__
"#;
    let script = template
        .replace("__ENV_FILE__", &env_file.display().to_string())
        .replace("__CWD_FILE__", &cwd_file.display().to_string())
        .replace("__BODY__", body);
    std::fs::write(checkout.join(name), script).unwrap();
}

/// A fake blind reviewer script in `root` (beside the checkout): it
/// records its stdin to `stdin_file` and its working directory to
/// `cwd_file`, then prints one `<fixture>: <class>` line per fixture of
/// the sealed set `set`, in set order — the sealed class for every
/// fixture, or `clean` for the fixture named by `missed`, when `Some`.
/// Invoked as `["sh", <path>]`, so it needs no execute bit.
fn write_reviewer(
    root: &std::path::Path,
    script_name: &str,
    stdin_file: &std::path::Path,
    cwd_file: &std::path::Path,
    set: &serde_json::Value,
    missed: Option<&str>,
) -> std::path::PathBuf {
    let mut body = format!(
        "cat > '{}'\npwd > '{}'\n",
        stdin_file.display(),
        cwd_file.display()
    );
    let labels = set["labels"].as_array().unwrap();
    for f in set["fixtures"].as_array().unwrap() {
        let fixture = f["name"].as_str().unwrap();
        let label = labels
            .iter()
            .find(|l| l["fixture"] == json!(fixture))
            .expect("the shipped set labels every fixture");
        let class = label["class"].as_str().unwrap();
        let answer = if missed == Some(fixture) {
            "clean"
        } else {
            class
        };
        body.push_str(&format!("echo '{fixture}: {answer}'\n"));
    }
    let p = root.join(script_name);
    std::fs::write(&p, format!("#!/bin/sh\n{body}")).unwrap();
    p
}

/// Run git in `dir` with a throwaway identity; return trimmed stdout.
fn git_run(dir: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// Every inbox event of `kind`, scanning `events/`, `processed/` and
/// `rejected/` (not only `Inbox::history()`, which reads the first two).
fn find_inbox_events(state_root: &std::path::Path, kind: &str) -> Vec<serde_json::Value> {
    let inbox = state_root.join("inbox");
    let mut out = Vec::new();
    for sub in ["events", "processed", "rejected"] {
        let dir = inbox.join(sub);
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.filter_map(Result::ok) {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.starts_with("event-") || !name.ends_with(".json") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(ev) = serde_json::from_str::<serde_json::Value>(&text) else {
                continue;
            };
            if ev["kind"] == json!(kind) {
                out.push(ev);
            }
        }
    }
    out
}

/// Repo onboarding probe (specs/repo-onboarding-probe.md, GH-102, L18b):
/// a committed git fixture whose `[[qa.checks]]` carry a passing `sh`
/// check, a failing check that prints an env/secret-bound line, a failing
/// check with an ordinary error line, a check scoped to `path = "sub"`,
/// and a check whose program does not exist. `probe_onboarding` checks
/// the fixture's HEAD out into a detached scratch worktree, runs every
/// check there (honouring each check's `path`, never stopping at the
/// first failure), marks them `verified`, `unverified`, `failed`,
/// `verified`, `unverified` in order, writes the Day-0 baseline
/// atomically to `<state_root>/onboarding/baseline.json`, renders the
/// Onboarding Report with each check's probe status and the Day-0
/// baseline line, removes the scratch worktree, and leaves the fixture's
/// HEAD, branch and working tree unchanged.
#[test]
fn onboarding_probe_marks_verified_and_unverified_and_writes_day0_baseline() {
    let dir = tempfile::tempdir().unwrap();
    // The git fixture lives in `repo/`; the state root lives beside it, so
    // the probe's baseline and scratch worktree never land inside the
    // fixture and the working-tree assertion stays clean.
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();

    // Five checks: one passes, one fails env/secret-bound, one fails with
    // an ordinary error line, one is scoped to `sub/`, and one names a
    // program that does not exist.
    std::fs::write(root.join("ok.sh"), "#!/bin/sh\nexit 0\n").unwrap();
    let env_line = "environment variable DEPLOY_TOKEN is not set";
    std::fs::write(
        root.join("needs_env.sh"),
        format!("#!/bin/sh\necho '{env_line}'\nexit 1\n"),
    )
    .unwrap();
    let error_line = "boom: the widget exploded";
    std::fs::write(
        root.join("broken.sh"),
        format!("#!/bin/sh\necho '{error_line}'\nexit 1\n"),
    )
    .unwrap();
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(root.join("sub/sub_marker.txt"), "marker\n").unwrap();
    std::fs::write(
        root.join("sub/sub_ok.sh"),
        "#!/bin/sh\ntest -f sub_marker.txt || exit 1\nexit 0\n",
    )
    .unwrap();

    git_run(&root, &["init", "-q", "-b", "main"]);
    git_run(&root, &["add", "."]);
    git_run(&root, &["commit", "-q", "-m", "fixture"]);
    let sha = git_run(&root, &["rev-parse", "HEAD"]);
    let branch = git_run(&root, &["rev-parse", "--abbrev-ref", "HEAD"]);
    let status_before = git_run(&root, &["status", "--porcelain"]);

    let state_root = dir.path().join("state");
    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "onboarding-probe"
state_root = "{state}"

[[qa.checks]]
name = "ok"
command = ["sh", "ok.sh"]

[[qa.checks]]
name = "needs-env"
command = ["sh", "needs_env.sh"]

[[qa.checks]]
name = "broken"
command = ["sh", "broken.sh"]

[[qa.checks]]
name = "sub"
command = ["sh", "sub_ok.sh"]
path = "sub"

[[qa.checks]]
name = "missing-tool"
command = ["fabricate-no-such-tool-xyz"]
"#,
        state = state_root.display(),
    ))
    .unwrap();
    assert_eq!(
        cfg.qa.checks.len(),
        5,
        "the fixture config carries five [[qa.checks]]"
    );

    let probe =
        probe_onboarding(&cfg, &root).unwrap_or_else(|e| panic!("probe_onboarding failed: {e}"));

    // The probed commit is the fixture's HEAD.
    assert_eq!(
        probe.commit, sha,
        "the probe did not probe the fixture's HEAD"
    );

    // The checks, in proposal order, carry verified, unverified, failed,
    // verified, unverified — the env/secret-bound failure is
    // `unverified`, the ordinary failure is `failed`, the `sub`-scoped
    // check passes, and the missing program is `unverified` (the
    // environment lacks it), with no exit code.
    assert_eq!(probe.checks.len(), 5, "one probe entry per check");
    let names: Vec<&str> = probe.checks.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["ok", "needs-env", "broken", "sub", "missing-tool"]
    );
    let statuses: Vec<&str> = probe.checks.iter().map(|c| c.status.as_str()).collect();
    assert_eq!(
        statuses,
        vec!["verified", "unverified", "failed", "verified", "unverified"],
        "the probe statuses are not in proposal order: {statuses:?}"
    );

    // Exit codes: the passing checks exited 0, the failing ones exited 1,
    // and the missing program never started.
    assert_eq!(probe.checks[0].exit_code, Some(0));
    assert_eq!(probe.checks[1].exit_code, Some(1));
    assert_eq!(probe.checks[2].exit_code, Some(1));
    assert_eq!(probe.checks[3].exit_code, Some(0));
    assert_eq!(
        probe.checks[4].exit_code, None,
        "the missing program has no exit code"
    );

    // The `unverified` checks carry the matched env/secret reason; the
    // others carry none.
    let unverified = &probe.checks[1];
    let reason = unverified
        .reason
        .as_deref()
        .unwrap_or_else(|| panic!("the unverified check carries no reason: {unverified:?}"));
    assert!(!reason.is_empty(), "the unverified reason is blank");
    let missing = &probe.checks[4];
    let missing_reason = missing
        .reason
        .as_deref()
        .unwrap_or_else(|| panic!("the missing-program check carries no reason: {missing:?}"));
    assert!(
        !missing_reason.is_empty(),
        "the missing-program reason is blank"
    );
    for (i, c) in probe.checks.iter().enumerate() {
        if i == 1 || i == 4 {
            continue;
        }
        assert!(
            c.reason.is_none(),
            "check `{}` (status `{}`) carries a reason: {:?}",
            c.name,
            c.status,
            c.reason
        );
    }

    // The excerpts carry the checks' own output lines.
    assert!(
        probe.checks[1].excerpt.contains(env_line),
        "the unverified check's excerpt does not carry the env line: {:?}",
        probe.checks[1].excerpt
    );
    assert!(
        probe.checks[2].excerpt.contains(error_line),
        "the failed check's excerpt does not carry the error line: {:?}",
        probe.checks[2].excerpt
    );

    // The `sub` check honoured its `path`.
    assert_eq!(
        probe.checks[3].path.as_deref(),
        Some("sub"),
        "the `sub` check did not keep its path"
    );

    // The report carries each check's probe status in place of
    // `not probed`, and names the Day-0 baseline after the
    // proposed-checks table.
    for needle in ["verified", "unverified", "failed"] {
        assert!(
            probe.report.contains(needle),
            "the report does not carry `{needle}`:\n{}",
            probe.report
        );
    }
    assert!(
        !probe.report.contains("not probed"),
        "the report still says `not probed`:\n{}",
        probe.report
    );
    let baseline_path = state_root.join("onboarding").join("baseline.json");
    assert!(
        probe
            .report
            .contains(&format!("Day-0 baseline: {}", baseline_path.display())),
        "the report does not name the Day-0 baseline:\n{}",
        probe.report
    );

    // The L18a proposal report still says `not probed` and carries no
    // Day-0 baseline line.
    let proposal = propose_onboarding(&root, &cfg);
    assert!(
        proposal.report.contains("not probed"),
        "the proposal report lost `not probed`:\n{}",
        proposal.report
    );
    assert!(
        !proposal.report.contains("Day-0 baseline:"),
        "the proposal report gained the Day-0 baseline line:\n{}",
        proposal.report
    );

    // The Day-0 baseline exists at the contract path.
    assert!(
        baseline_path.is_file(),
        "the Day-0 baseline is missing: {}",
        baseline_path.display()
    );
    let baseline: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&baseline_path).unwrap())
            .unwrap_or_else(|e| panic!("the Day-0 baseline is not JSON: {e}"));

    // The baseline holds the probed commit and the recommended profile.
    assert_eq!(
        baseline["commit"],
        json!(sha),
        "the baseline commit differs"
    );
    assert!(
        baseline["profile"].is_string(),
        "the baseline carries no profile: {baseline:?}"
    );
    assert_eq!(
        baseline["profile"],
        json!(proposal.profile),
        "the baseline profile differs from the proposal profile"
    );

    // One entry per check, in order, with name, path, command, status,
    // exit_code and the scrubbed excerpt.
    let entries = baseline["checks"]
        .as_array()
        .unwrap_or_else(|| panic!("the baseline has no `checks` array: {baseline:?}"));
    assert_eq!(
        entries.len(),
        5,
        "the baseline has one entry per check: {baseline:?}"
    );
    for (i, entry) in entries.iter().enumerate() {
        let check = &probe.checks[i];
        assert_eq!(
            entry["name"],
            json!(check.name),
            "baseline entry {i} name differs"
        );
        assert_eq!(
            entry["command"],
            json!(check.command),
            "baseline entry {i} command differs"
        );
        assert_eq!(
            entry["status"],
            json!(check.status),
            "baseline entry {i} status differs"
        );
        assert_eq!(
            entry["exit_code"],
            json!(check.exit_code),
            "baseline entry {i} exit_code differs"
        );
        let expected_path: serde_json::Value = match check.path.as_deref() {
            Some(p) => json!(p),
            None => json!(null),
        };
        assert_eq!(
            entry["path"], expected_path,
            "baseline entry {i} path differs"
        );
        assert_eq!(
            entry["excerpt"],
            json!(check.excerpt),
            "baseline entry {i} excerpt differs"
        );
    }
    // The failed check's baseline excerpt carries the ordinary error line.
    assert!(
        entries[2]["excerpt"]
            .as_str()
            .unwrap_or_default()
            .contains(error_line),
        "the baseline excerpt for `broken` does not carry the error line: {:?}",
        entries[2]["excerpt"]
    );

    // The scratch worktree is gone.
    let scratch = cfg.worktrees_root().join("onboard-probe");
    assert!(
        !scratch.exists(),
        "the scratch worktree was not removed: {}",
        scratch.display()
    );

    // The fixture's HEAD, branch and working tree are unchanged.
    assert_eq!(
        git_run(&root, &["rev-parse", "HEAD"]),
        sha,
        "the fixture's HEAD changed"
    );
    assert_eq!(
        git_run(&root, &["rev-parse", "--abbrev-ref", "HEAD"]),
        branch,
        "the fixture's branch changed"
    );
    assert_eq!(
        git_run(&root, &["status", "--porcelain"]),
        status_before,
        "the fixture's working tree changed"
    );
}

/// Repo onboarding probe (specs/repo-onboarding-probe.md, GH-102, L18b):
/// a directory that is not a git repository — `probe_onboarding` returns
/// an `Err` naming the reason and writes no Day-0 baseline.
#[test]
fn onboarding_probe_non_git_repo_returns_err_and_writes_no_baseline() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("README.md"), "# not a git repo\n").unwrap();

    let state_root = dir.path().join("state");
    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "onboarding-probe"
state_root = "{state}"
"#,
        state = state_root.display(),
    ))
    .unwrap();

    let err = probe_onboarding(&cfg, &root)
        .err()
        .unwrap_or_else(|| panic!("probe_onboarding succeeded on a non-git repo"));
    assert!(!err.is_empty(), "the probe error is blank");

    let baseline_path = state_root.join("onboarding").join("baseline.json");
    assert!(
        !baseline_path.exists(),
        "the probe wrote a Day-0 baseline on a non-git repo: {}",
        baseline_path.display()
    );
}

/// Local CI runner (specs/qa-legacy-custom-stacks.md, GH-135): a `ci`
/// run whose failing `[[qa.checks]]` entry carries `results` and
/// `format = "junit"` and whose script leaves a JUnit report in the
/// scratch worktree — the record's `failures` carries one packet per
/// failing `<testcase>` (`kind = "test"`, the XML's `file`/`line`,
/// `repro_cmd` from the check's argv, tagged against the baseline),
/// and the record ends `failed` with verdict `fail`. Pins the existing
/// results-file ingestion path.
#[test]
fn failing_check_junit_results_store_failure_packets() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // A git checkout holding the failing check's script, which leaves
    // a JUnit report in the worktree (two failing `<testcase>`s and one
    // passing one) and exits non-zero.
    let checkout = root.join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    git_run(&checkout, &["init", "-q", "-b", "main"]);
    std::fs::write(
        checkout.join("run_junit.sh"),
        r#"#!/bin/sh
cat > qa-junit.xml <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<testsuites>
  <testsuite name="fixture">
    <testcase name="test_add" file="src/add.rs" line="12">
      <failure message="expected 3, got 4">expected 3, got 4</failure>
    </testcase>
    <testcase name="test_sub" file="src/sub.rs" line="7">
      <error message="boom">boom</error>
    </testcase>
    <testcase name="test_ok" file="src/ok.rs" line="1"/>
  </testsuite>
</testsuites>
EOF
echo 'junit check failed'
exit 1
"#,
    )
    .unwrap();
    git_run(&checkout, &["add", "."]);
    git_run(&checkout, &["commit", "-q", "-m", "fixture"]);
    git_run(&checkout, &["branch", "junit-branch"]);
    let sha = git_run(&checkout, &["rev-parse", "HEAD"]);

    let state_root = root.join("state");
    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-junit-results"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[qa]
enabled = true
slots = 2
background = ["fuzz"]
reserve_land_slots = 1

[[lanes]]
name = "qa"
slots = 2
stage = "qa"

[[routes]]
kind = "land.requested"
lane = "qa"

[[routes]]
kind = "qa.requested"
lane = "qa"

[[qa.checks]]
name = "junit"
command = ["sh", "run_junit.sh"]
results = "qa-junit.xml"
format = "junit"
"#,
        root = root.display(),
        co = checkout.display(),
    ))
    .unwrap();
    let disp = Dispatcher::open(&cfg).unwrap();

    // Submit a `ci` run for the branch and settle the qa stage.
    let request = QaRequest {
        mode: QaMode::Check,
        r#ref: Some("junit-branch".to_owned()),
        patch: None,
        jobs: vec!["ci".to_owned()],
        targets: vec![],
        project: "qa-junit-results".to_owned(),
    };
    let request_id = submit(&state_root, &request).unwrap();
    let _reports = settle(&cfg, &disp);

    // The record ends failed with one failing check and one packet per
    // failing `<testcase>`.
    let record = read_record(&state_root, &request_id);
    assert_eq!(record.state, QaState::Failed, "{record:?}");
    assert_eq!(record.verdict.as_deref(), Some("fail"));
    assert_eq!(record.commit.as_deref(), Some(sha.as_str()));
    let checks = record
        .checks
        .clone()
        .unwrap_or_else(|| panic!("no `checks` on the record: {record:?}"));
    assert_eq!(checks.len(), 1, "{checks:?}");
    assert_eq!(checks[0].name, "junit");
    assert_eq!(checks[0].status, "fail");
    let failures = record
        .failures
        .clone()
        .unwrap_or_else(|| panic!("no `failures` on the record: {record:?}"));
    assert_eq!(failures.len(), 2, "{failures:?}");
    assert_eq!(failures[0].test.as_deref(), Some("test_add"));
    assert_eq!(failures[0].file.as_deref(), Some("src/add.rs"));
    assert_eq!(failures[0].line, Some(12));
    assert_eq!(failures[0].kind, "test");
    assert_eq!(
        failures[0].repro_cmd,
        vec!["sh", "run_junit.sh", "test_add"]
    );
    assert!(failures[0].new_vs_main, "{failures:?}");
    assert!(!failures[0].flaky, "{failures:?}");
    assert_eq!(failures[1].test.as_deref(), Some("test_sub"));
    assert_eq!(failures[1].file.as_deref(), Some("src/sub.rs"));
    assert_eq!(failures[1].line, Some(7));
    assert_eq!(failures[1].kind, "test");
    assert_eq!(
        failures[1].repro_cmd,
        vec!["sh", "run_junit.sh", "test_sub"]
    );
    assert!(failures[1].new_vs_main, "{failures:?}");
    assert!(!failures[1].flaky, "{failures:?}");
}

/// Local CI runner (specs/qa-legacy-custom-stacks.md, GH-135): a
/// failing check with `results` and `format = "tap"` whose report
/// carries `not ok` tests each followed by the indented YAML
/// diagnostic block between `---` and `...` — one with top-level
/// `file:`/`line:` keys (quoted values) and one nested under `at:` —
/// and a `# SKIP` line that stays ignored: the record's `failures`
/// packets carry the file and line with surrounding quotes stripped,
/// and a `not ok` without a block keeps `file`/`line` `None`.
#[test]
fn failing_check_tap_results_store_file_line_from_yaml_block() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // A git checkout holding the failing check's script, which leaves
    // a TAP report in the worktree and exits non-zero.
    let checkout = root.join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    git_run(&checkout, &["init", "-q", "-b", "main"]);
    std::fs::write(
        checkout.join("run_tap.sh"),
        r#"#!/bin/sh
cat > qa.tap <<'EOF'
1..4
not ok 1 add two numbers
    ---
    message: 'expected 3, got 4'
    severity: fail
    file: 'src/add.rs'
    line: 12
    ...
not ok 2 subtract
    ---
    message: "boom"
    at:
        file: "src/sub.rs"
        line: 17
    ...
not ok 3 skipped test # SKIP not installed
not ok 4 no block here
EOF
echo 'tap check failed'
exit 1
"#,
    )
    .unwrap();
    git_run(&checkout, &["add", "."]);
    git_run(&checkout, &["commit", "-q", "-m", "fixture"]);
    git_run(&checkout, &["branch", "tap-branch"]);
    let sha = git_run(&checkout, &["rev-parse", "HEAD"]);

    let state_root = root.join("state");
    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-tap-results"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[qa]
enabled = true
slots = 2
background = ["fuzz"]
reserve_land_slots = 1

[[lanes]]
name = "qa"
slots = 2
stage = "qa"

[[routes]]
kind = "land.requested"
lane = "qa"

[[routes]]
kind = "qa.requested"
lane = "qa"

[[qa.checks]]
name = "tap"
command = ["sh", "run_tap.sh"]
results = "qa.tap"
format = "tap"
"#,
        root = root.display(),
        co = checkout.display(),
    ))
    .unwrap();
    let disp = Dispatcher::open(&cfg).unwrap();

    // Submit a `ci` run for the branch and settle the qa stage.
    let request = QaRequest {
        mode: QaMode::Check,
        r#ref: Some("tap-branch".to_owned()),
        patch: None,
        jobs: vec!["ci".to_owned()],
        targets: vec![],
        project: "qa-tap-results".to_owned(),
    };
    let request_id = submit(&state_root, &request).unwrap();
    let _reports = settle(&cfg, &disp);

    // The record ends failed, with one packet per non-skipped
    // `not ok` test: the `# SKIP` test is ignored, the quoted values
    // are stripped, and the block-less test keeps `file`/`line` `None`.
    let record = read_record(&state_root, &request_id);
    assert_eq!(record.state, QaState::Failed, "{record:?}");
    assert_eq!(record.verdict.as_deref(), Some("fail"));
    assert_eq!(record.commit.as_deref(), Some(sha.as_str()));
    let failures = record
        .failures
        .clone()
        .unwrap_or_else(|| panic!("no `failures` on the record: {record:?}"));
    assert_eq!(failures.len(), 3, "{failures:?}");
    assert_eq!(failures[0].test.as_deref(), Some("add two numbers"));
    assert_eq!(failures[0].file.as_deref(), Some("src/add.rs"));
    assert_eq!(failures[0].line, Some(12));
    assert_eq!(failures[0].kind, "test");
    assert_eq!(
        failures[0].repro_cmd,
        vec!["sh", "run_tap.sh", "add two numbers"]
    );
    assert!(failures[0].new_vs_main, "{failures:?}");
    assert!(!failures[0].flaky, "{failures:?}");
    assert_eq!(failures[1].test.as_deref(), Some("subtract"));
    assert_eq!(failures[1].file.as_deref(), Some("src/sub.rs"));
    assert_eq!(failures[1].line, Some(17));
    assert_eq!(failures[1].kind, "test");
    assert_eq!(failures[1].repro_cmd, vec!["sh", "run_tap.sh", "subtract"]);
    assert!(failures[1].new_vs_main, "{failures:?}");
    assert!(!failures[1].flaky, "{failures:?}");
    assert_eq!(failures[2].test.as_deref(), Some("no block here"));
    assert_eq!(failures[2].file, None, "{failures:?}");
    assert_eq!(failures[2].line, None, "{failures:?}");
    assert_eq!(failures[2].kind, "test");
    assert_eq!(
        failures[2].repro_cmd,
        vec!["sh", "run_tap.sh", "no block here"]
    );
    assert!(failures[2].new_vs_main, "{failures:?}");
    assert!(!failures[2].flaky, "{failures:?}");
}

/// Local CI runner (specs/qa-legacy-custom-stacks.md, GH-135): a
/// `[[qa.targets]]` entry with `adapter = "jenkins"` whose `remote`
/// names a script committed in the checkout — the script writes a
/// failing JUnit report named after the target and exits non-zero:
/// the run's `checks` carries one entry named after the target with
/// `status = "fail"`, the record's `failures` carries the parsed
/// packets (`kind = "test"`, file/line, `repro_cmd`, baseline-tagged),
/// and the record ends `failed` with verdict `fail`.
#[test]
fn jenkins_target_triggers_remote_script_and_ingests_failures() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // A git checkout holding the passing check script and the Jenkins
    // job script, which leaves a failing JUnit report named after the
    // target in the worktree and exits non-zero.
    let checkout = root.join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    git_run(&checkout, &["init", "-q", "-b", "main"]);
    std::fs::write(checkout.join("run_test.sh"), "#!/bin/sh\necho ok\nexit 0\n").unwrap();
    std::fs::write(
        checkout.join("jenkins_job.sh"),
        r#"#!/bin/sh
cat > my-target.xml <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<testsuites>
  <testsuite name="fixture">
    <testcase name="test_add" file="src/add.rs" line="12">
      <failure message="expected 3, got 4">expected 3, got 4</failure>
    </testcase>
  </testsuite>
</testsuites>
EOF
echo 'jenkins job failed'
exit 1
"#,
    )
    .unwrap();
    git_run(&checkout, &["add", "."]);
    git_run(&checkout, &["commit", "-q", "-m", "fixture"]);
    git_run(&checkout, &["branch", "jenkins-branch"]);
    let sha = git_run(&checkout, &["rev-parse", "HEAD"]);

    let state_root = root.join("state");
    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-jenkins-target"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[qa]
enabled = true
slots = 2
background = ["fuzz"]
reserve_land_slots = 1

[[lanes]]
name = "qa"
slots = 2
stage = "qa"

[[routes]]
kind = "land.requested"
lane = "qa"

[[routes]]
kind = "qa.requested"
lane = "qa"

[[qa.checks]]
name = "test"
command = ["sh", "run_test.sh"]

[[qa.targets]]
name = "my-target"
adapter = "jenkins"
remote = "jenkins_job.sh"
"#,
        root = root.display(),
        co = checkout.display(),
    ))
    .unwrap();
    let disp = Dispatcher::open(&cfg).unwrap();

    // Submit a `ci` run whose `targets` is empty (every target is
    // selected) and settle the qa stage.
    let request = QaRequest {
        mode: QaMode::Check,
        r#ref: Some("jenkins-branch".to_owned()),
        patch: None,
        jobs: vec!["ci".to_owned()],
        targets: vec![],
        project: "qa-jenkins-target".to_owned(),
    };
    let request_id = submit(&state_root, &request).unwrap();
    let _reports = settle(&cfg, &disp);

    // The record ends failed: the passing `test` check, then the
    // failing `my-target` entry (the trigger exited non-zero and the
    // JUnit report carries a failure).
    let record = read_record(&state_root, &request_id);
    assert_eq!(record.state, QaState::Failed, "{record:?}");
    assert_eq!(record.verdict.as_deref(), Some("fail"));
    assert_eq!(record.commit.as_deref(), Some(sha.as_str()));
    let checks = record
        .checks
        .clone()
        .unwrap_or_else(|| panic!("no `checks` on the record: {record:?}"));
    assert_eq!(checks.len(), 2, "{checks:?}");
    assert_eq!(checks[0].name, "test");
    assert_eq!(checks[0].status, "pass");
    assert_eq!(checks[1].name, "my-target");
    assert_eq!(checks[1].status, "fail");
    assert_eq!(checks[1].exit_code, Some(1));
    assert!(
        checks[1].excerpt.contains("jenkins job failed"),
        "the target's excerpt does not carry the job's line: {:?}",
        checks[1].excerpt
    );
    // The record's excerpt names the failed target's output.
    assert!(
        record
            .excerpt
            .as_deref()
            .is_some_and(|e| e.contains("jenkins job failed")),
        "the record's excerpt does not carry the job's line: {record:?}"
    );
    // One packet from the JUnit report, tagged against the baseline.
    let failures = record
        .failures
        .clone()
        .unwrap_or_else(|| panic!("no `failures` on the record: {record:?}"));
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert_eq!(failures[0].test.as_deref(), Some("test_add"));
    assert_eq!(failures[0].file.as_deref(), Some("src/add.rs"));
    assert_eq!(failures[0].line, Some(12));
    assert_eq!(failures[0].kind, "test");
    assert_eq!(
        failures[0].repro_cmd,
        vec!["sh", "jenkins_job.sh", "test_add"]
    );
    assert!(failures[0].new_vs_main, "{failures:?}");
    assert!(!failures[0].flaky, "{failures:?}");
}

/// Local CI runner (specs/qa-legacy-custom-stacks.md, GH-135): a
/// `jenkins` target whose `remote` names no file in the worktree and
/// leaves no results file — the target's `checks` entry is
/// `status = "pass"` with no `failures` packets, and an otherwise
/// passing run ends `passed` with verdict `pass`.
#[test]
fn jenkins_target_import_only_passes_without_results() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // A git checkout holding only the passing check script: no Jenkins
    // job script, so the target's `remote` names no file in the
    // worktree (import only), and no results file is left.
    let checkout = root.join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    git_run(&checkout, &["init", "-q", "-b", "main"]);
    std::fs::write(checkout.join("run_test.sh"), "#!/bin/sh\necho ok\nexit 0\n").unwrap();
    git_run(&checkout, &["add", "."]);
    git_run(&checkout, &["commit", "-q", "-m", "fixture"]);
    git_run(&checkout, &["branch", "jenkins-import-branch"]);
    let sha = git_run(&checkout, &["rev-parse", "HEAD"]);

    let state_root = root.join("state");
    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "qa-jenkins-import"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[qa]
enabled = true
slots = 2
background = ["fuzz"]
reserve_land_slots = 1

[[lanes]]
name = "qa"
slots = 2
stage = "qa"

[[routes]]
kind = "land.requested"
lane = "qa"

[[routes]]
kind = "qa.requested"
lane = "qa"

[[qa.checks]]
name = "test"
command = ["sh", "run_test.sh"]

[[qa.targets]]
name = "my-target"
adapter = "jenkins"
remote = "missing-job.sh"
"#,
        root = root.display(),
        co = checkout.display(),
    ))
    .unwrap();
    let disp = Dispatcher::open(&cfg).unwrap();

    // Submit a `ci` run whose `targets` names the target and settle
    // the qa stage.
    let request = QaRequest {
        mode: QaMode::Check,
        r#ref: Some("jenkins-import-branch".to_owned()),
        patch: None,
        jobs: vec!["ci".to_owned()],
        targets: vec!["my-target".to_owned()],
        project: "qa-jenkins-import".to_owned(),
    };
    let request_id = submit(&state_root, &request).unwrap();
    let _reports = settle(&cfg, &disp);

    // The record ends passed: the passing `test` check, then the
    // import-only `my-target` entry (no trigger, no results file),
    // with no failure packets.
    let record = read_record(&state_root, &request_id);
    assert_eq!(record.state, QaState::Passed, "{record:?}");
    assert_eq!(record.verdict.as_deref(), Some("pass"));
    assert_eq!(record.commit.as_deref(), Some(sha.as_str()));
    let checks = record
        .checks
        .clone()
        .unwrap_or_else(|| panic!("no `checks` on the record: {record:?}"));
    assert_eq!(checks.len(), 2, "{checks:?}");
    assert_eq!(checks[0].name, "test");
    assert_eq!(checks[0].status, "pass");
    assert_eq!(checks[1].name, "my-target");
    assert_eq!(checks[1].status, "pass");
    assert_eq!(checks[1].exit_code, None);
    assert!(
        checks[1].excerpt.contains("import only"),
        "the target's excerpt does not say import only: {:?}",
        checks[1].excerpt
    );
    // No failure packets.
    let failures = record
        .failures
        .clone()
        .unwrap_or_else(|| panic!("no `failures` on the record: {record:?}"));
    assert!(failures.is_empty(), "{failures:?}");
    // No record excerpt on a pass.
    assert!(record.excerpt.is_none(), "{record:?}");
}
