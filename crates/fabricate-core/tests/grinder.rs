//! Acceptance tests for the QA grinder job (specs/qa-grinder-job.md,
//! GH-131, L17): when a started record's `jobs` include `grinder`, the
//! qa runner runs Fabricate's Grinder over the scratch worktree and
//! records a `grinder` result on the record. Grinder findings never
//! change the verdict: a grinder-only record (no `ci`) ends
//! `passed`/`pass`, and records whose jobs do not include `grinder`
//! carry no `grinder` field.

mod common;

use fabricate_core::config::Config;
use fabricate_core::qa::{run_started, schedule_qa, submit, QaMode, QaRequest};
use serde_json::json;

/// The `src/calls.js` fixture: a directly recursive `fact`, the mutually
/// recursive pair `a`/`b`, a 13-level chain `c1`..`c13` (only `c1`'s
/// depth, 13, exceeds the default `max_call_depth` of 12), and `hub`
/// (fan-out 10, depth 1).
const CALLS_JS: &str = "\
function fact(n) { if (n > 1) { fact(n - 1) } }
function a() { b() }
function b() { a() }
function c1() { c2() }
function c2() { c3() }
function c3() { c4() }
function c4() { c5() }
function c5() { c6() }
function c6() { c7() }
function c7() { c8() }
function c8() { c9() }
function c9() { c10() }
function c10() { c11() }
function c11() { c12() }
function c12() { c13() }
function c13() {}
function hub() { h1(); h2(); h3(); h4(); h5(); h6(); h7(); h8(); h9(); h10(); }
";

/// A factory config for the grinder job test: the same shape as the
/// browser job's — the git `checkout`, `slots = 2`, one reserved land
/// slot, one `[[qa.checks]]` entry running `sh run_test.sh` in the
/// worktree — plus the given `[qa.grinder]` TOML fragment (possibly
/// empty) and the given state root, with no `background` key, so
/// `grinder` keeps its default background class. The scenarios keep
/// separate state roots beside one checkout.
fn grinder_job_config(
    checkout: &std::path::Path,
    state_root: &std::path::Path,
    grinder: &str,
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
{grinder}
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
        grinder = grinder,
    ))
    .unwrap()
}

/// The grinder's static call-tree/DRY scan (specs/qa-grinder-job.md,
/// GH-131, L17): with `[qa.grinder] enabled = true` the grinder-only
/// record runs the static analysis over the scratch worktree and records
/// `grinder.status == "ran"` with `deep_calls` the direct and mutual
/// recursive functions plus the chain top whose depth exceeds the default
/// `max_call_depth` of 12, `hotspots` those plus the fan-out-10 `hub`,
/// `dry_dupes` the one 40-token line shared by `src/dry_a.js` and
/// `src/dry_b.js`, no `coverage_pct` (coverage false), `bench_regressions
/// == []` (the bench file is present but no baseline is saved), and
/// `security_findings == []` (no checks configured) — and the record ends
/// `passed`/`pass` with the slot cleared. A second state root with
/// `[qa.grinder] enabled = false` records
/// `grinder == {"status": "skipped", "reason": "grinder disabled"}` with
/// every detail field absent, still `passed`/`pass`; a third state root
/// with a `ci`-only record carries no `grinder` field at all.
#[test]
fn grinder_flags_deep_recursion_and_duplicated_blocks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // A git checkout holding the passing check script and the grinder
    // fixture files, committed to `grinder-branch`.
    let checkout = root.join("checkout");
    std::fs::create_dir_all(checkout.join("src")).unwrap();
    std::fs::create_dir_all(checkout.join("grinder-security")).unwrap();

    // The passing check the `ci` scenarios run.
    std::fs::write(checkout.join("run_test.sh"), "#!/bin/sh\nexit 0\n").unwrap();

    // The call-tree/DRY fixtures.
    std::fs::write(checkout.join("src").join("calls.js"), CALLS_JS).unwrap();

    // The same 40-token line in two files: one dry dupe of exactly
    // `dry_min_tokens` (40) tokens, on line 1 of each.
    let dry_line = (0..40)
        .map(|i| format!("dryword{i:02}"))
        .collect::<Vec<_>>()
        .join(" ");
    std::fs::write(
        checkout.join("src").join("dry_a.js"),
        format!("{dry_line}\n"),
    )
    .unwrap();
    std::fs::write(
        checkout.join("src").join("dry_b.js"),
        format!("{dry_line}\n"),
    )
    .unwrap();

    // The security fixtures (not read by this test: no `security_checks`
    // are configured), kept for the branch's completeness.
    std::fs::write(
        checkout.join("src").join("config.py"),
        "api_key = \"sk-live-abcdef123456\"\n",
    )
    .unwrap();
    std::fs::write(
        checkout.join("src").join("app.js"),
        "eval(userInput)\n\"SELECT * FROM users WHERE id = \" + uid + \" ORDER BY name\"\n",
    )
    .unwrap();

    // The grinder artifacts. `grinder-coverage.json` is present but
    // `coverage` is false, so it is not read; `grinder-bench.json` is
    // present but no baseline is saved, so `bench_regressions == []`.
    std::fs::write(
        checkout.join("grinder-coverage.json"),
        "{\"coverage_pct\": 87.5}\n",
    )
    .unwrap();
    std::fs::write(
        checkout.join("grinder-bench.json"),
        "{\"p50_latency_ms\": 10.0, \"p95_latency_ms\": 50.0, \"p99_latency_ms\": 90.0, \"peak_rss_kb\": 2048.0, \"cpu_pct\": 40.0}\n",
    )
    .unwrap();
    std::fs::write(
        checkout.join("grinder-security").join("headers.json"),
        "{\"Content-Security-Policy\": \"default-src 'self'\", \"X-Frame-Options\": \"DENY\"}\n",
    )
    .unwrap();
    std::fs::write(
        checkout.join("grinder-security").join("endpoints.json"),
        "[\n  {\"path\": \"/admin\", \"protected\": true, \"status\": 200, \"authenticated\": false},\n  {\"path\": \"/public\", \"protected\": false, \"status\": 200, \"authenticated\": false},\n  {\"path\": \"/login\", \"protected\": true, \"status\": 401, \"authenticated\": false}\n]\n",
    )
    .unwrap();

    common::git(&checkout, &["init", "-q", "-b", "main"]);
    common::git(&checkout, &["add", "."]);
    common::git(&checkout, &["commit", "-q", "-m", "fixture"]);
    common::git(&checkout, &["branch", "grinder-branch"]);

    // Submit a request with the given jobs against `grinder-branch` on
    // `state_root` and return its request id. A grinder-only request is
    // a background-class request under `submit`'s default background
    // list (the config has no `background` key), so it emits no wake
    // event and must be started by the scheduler; a `ci`-only request is
    // an agent check.
    let submit_jobs = |state_root: &std::path::Path, jobs: Vec<String>| {
        submit(
            state_root,
            &QaRequest {
                mode: QaMode::Check,
                r#ref: Some("grinder-branch".to_owned()),
                patch: None,
                jobs,
                targets: vec![],
                project: "qa-grinder".to_owned(),
            },
        )
        .unwrap()
    };

    // Read the finished record as raw JSON: the runner's result fields
    // are asserted against the on-disk contract.
    let read_record = |state_root: &std::path::Path, id: &str| -> serde_json::Value {
        let path = state_root
            .join("state")
            .join("qa")
            .join(format!("{id}.json"));
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap())
            .unwrap_or_else(|e| panic!("cannot read the record at {}: {e}", path.display()))
    };

    // Scenario A: `[qa.grinder] enabled = true` (a grinder-only record)
    // runs the static analysis and records the result; the record ends
    // `passed` with verdict `pass` and the slot cleared.
    let state_root = root.join("state");
    let cfg = grinder_job_config(&checkout, &state_root, "[qa.grinder]\nenabled = true\n");
    let grinder_id = submit_jobs(&state_root, vec!["grinder".to_owned()]);

    schedule_qa(&state_root, &cfg.qa, 2).unwrap();
    run_started(&cfg).unwrap();

    let record = read_record(&state_root, &grinder_id);
    assert_eq!(
        record["state"],
        json!("passed"),
        "the grinder record is not `passed`: {record:?}"
    );
    assert_eq!(
        record["verdict"],
        json!("pass"),
        "grinder findings must never fail the run: {record:?}"
    );
    assert!(
        record["slot"].is_null(),
        "the slot is not cleared: {record:?}"
    );

    // The grinder ran and flagged the deep recursion and the duplicated
    // 40-token block.
    assert_eq!(
        record["grinder"]["status"],
        json!("ran"),
        "the grinder did not run: {record:?}"
    );
    assert_eq!(
        record["grinder"]["deep_calls"],
        json!(["a", "b", "c1", "fact"]),
        "the `deep_calls` differ (direct and mutual recursion plus the \
         chain top over the depth limit; `c2`-`c13` and `hub` excluded): \
         {record:?}"
    );
    assert_eq!(
        record["grinder"]["hotspots"],
        json!(["a", "b", "c1", "fact", "hub"]),
        "the `hotspots` differ (`deep_calls` plus the fan-out-10 `hub`): \
         {record:?}"
    );
    assert_eq!(
        record["grinder"]["dry_dupes"],
        json!([{ "tokens": 40, "places": ["src/dry_a.js:1", "src/dry_b.js:1"] }]),
        "the `dry_dupes` differ (the one 40-token line in two places): \
         {record:?}"
    );

    // `coverage` is false, so no `coverage_pct`; the bench file is
    // present but no baseline is saved, so no regressions; no
    // `security_checks` are configured, so no findings.
    assert!(
        record["grinder"].get("coverage_pct").is_none(),
        "a `coverage_pct` is recorded with `coverage` false: {record:?}"
    );
    assert_eq!(
        record["grinder"]["bench_regressions"],
        json!([]),
        "the `bench_regressions` differ (no baseline is saved): {record:?}"
    );
    assert_eq!(
        record["grinder"]["security_findings"],
        json!([]),
        "the `security_findings` differ (no checks configured): {record:?}"
    );

    // Scenario B: `[qa.grinder] enabled = false` records
    // `grinder == {"status": "skipped", "reason": "grinder disabled"}`
    // with every detail field absent, and the record still ends
    // `passed` with verdict `pass` and the slot cleared.
    let state_root_b = root.join("state-b");
    let cfg_b = grinder_job_config(&checkout, &state_root_b, "[qa.grinder]\nenabled = false\n");
    let grinder_b_id = submit_jobs(&state_root_b, vec!["grinder".to_owned()]);

    schedule_qa(&state_root_b, &cfg_b.qa, 2).unwrap();
    run_started(&cfg_b).unwrap();

    let record_b = read_record(&state_root_b, &grinder_b_id);
    assert_eq!(
        record_b["state"],
        json!("passed"),
        "a disabled grinder must not fail the run: {record_b:?}"
    );
    assert_eq!(record_b["verdict"], json!("pass"));
    assert!(
        record_b["slot"].is_null(),
        "the slot is not cleared: {record_b:?}"
    );
    assert_eq!(
        record_b["grinder"],
        json!({ "status": "skipped", "reason": "grinder disabled" }),
        "the `grinder` result differs (skipped with every detail field \
         absent): {record_b:?}"
    );

    // Scenario C: a `ci`-only record (the passing check) carries no
    // `grinder` field at all and ends `passed` with verdict `pass`.
    let state_root_c = root.join("state-c");
    let cfg_c = grinder_job_config(&checkout, &state_root_c, "[qa.grinder]\nenabled = true\n");
    let ci_c_id = submit_jobs(&state_root_c, vec!["ci".to_owned()]);

    schedule_qa(&state_root_c, &cfg_c.qa, 2).unwrap();
    run_started(&cfg_c).unwrap();

    let record_c = read_record(&state_root_c, &ci_c_id);
    assert_eq!(
        record_c["state"],
        json!("passed"),
        "the `ci`-only record is not `passed`: {record_c:?}"
    );
    assert_eq!(record_c["verdict"], json!("pass"));
    assert!(
        record_c["slot"].is_null(),
        "the slot is not cleared: {record_c:?}"
    );
    assert!(
        record_c.get("grinder").is_none(),
        "the `ci`-only record carries a `grinder` field: {record_c:?}"
    );
}
