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

/// The grinder fixture checkout: the passing check script, the
/// call-tree/DRY fixtures (`src/calls.js`, the two 40-token
/// `src/dry_*.js` files), the security fixtures (`src/config.py`,
/// `src/app.js`, `grinder-security/headers.json`,
/// `grinder-security/endpoints.json`), and the grinder artifacts
/// (`grinder-coverage.json` as a JSON object, `grinder-bench.json`),
/// committed to `main` with `grinder-branch` on the same commit, plus
/// three more branches off that commit: `grinder-branch-flat` (a bench
/// with p95 exactly 10% over the bench scenario's baseline and every
/// other metric at baseline), `grinder-branch-covline` (a line-form
/// `coverage_pct: 62.5` coverage file), and `grinder-branch-nobench`
/// (no bench file).
fn grinder_fixture_checkout(root: &std::path::Path) -> std::path::PathBuf {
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

    // The security fixtures.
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

    // The grinder artifacts: `grinder-coverage.json` as a JSON object
    // and `grinder-bench.json` (the `grinder-branch` values).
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

    // `grinder-branch-flat`, off the same commit: p95 exactly 10% over
    // the bench scenario's baseline (the strict threshold keeps it out
    // of the regressions), every other metric at baseline.
    common::git(&checkout, &["checkout", "-q", "-b", "grinder-branch-flat"]);
    std::fs::write(
        checkout.join("grinder-bench.json"),
        "{\"p50_latency_ms\": 10.0, \"p95_latency_ms\": 44.0, \"p99_latency_ms\": 90.0, \"peak_rss_kb\": 1024.0, \"cpu_pct\": 40.0}\n",
    )
    .unwrap();
    common::git(&checkout, &["add", "-A"]);
    common::git(&checkout, &["commit", "-q", "-m", "flat bench"]);
    common::git(&checkout, &["checkout", "-q", "main"]);

    // `grinder-branch-covline`, off the same commit: the coverage file
    // as a single text line, not JSON.
    common::git(
        &checkout,
        &["checkout", "-q", "-b", "grinder-branch-covline"],
    );
    std::fs::write(
        checkout.join("grinder-coverage.json"),
        "coverage_pct: 62.5\n",
    )
    .unwrap();
    common::git(&checkout, &["add", "-A"]);
    common::git(&checkout, &["commit", "-q", "-m", "line coverage"]);
    common::git(&checkout, &["checkout", "-q", "main"]);

    // `grinder-branch-nobench`, off the same commit: no bench file.
    common::git(
        &checkout,
        &["checkout", "-q", "-b", "grinder-branch-nobench"],
    );
    std::fs::remove_file(checkout.join("grinder-bench.json")).unwrap();
    common::git(&checkout, &["add", "-A"]);
    common::git(&checkout, &["commit", "-q", "-m", "no bench"]);
    common::git(&checkout, &["checkout", "-q", "main"]);

    checkout
}

/// Submit a request with the given jobs against `branch` on
/// `state_root` and return its request id. A grinder-only request is a
/// background-class request under `submit`'s default background list
/// (the config has no `background` key), so it emits no wake event and
/// must be started by the scheduler; a `ci`-only request is an agent
/// check.
fn submit_jobs(state_root: &std::path::Path, branch: &str, jobs: &[&str]) -> String {
    submit(
        state_root,
        &QaRequest {
            mode: QaMode::Check,
            r#ref: Some(branch.to_owned()),
            patch: None,
            jobs: jobs.iter().map(|j| j.to_string()).collect(),
            targets: vec![],
            project: "qa-grinder".to_owned(),
        },
    )
    .unwrap()
}

/// Read the finished record as raw JSON: the runner's result fields are
/// asserted against the on-disk contract.
fn read_record(state_root: &std::path::Path, id: &str) -> serde_json::Value {
    let path = state_root
        .join("state")
        .join("qa")
        .join(format!("{id}.json"));
    serde_json::from_str(&std::fs::read_to_string(&path).unwrap())
        .unwrap_or_else(|e| panic!("cannot read the record at {}: {e}", path.display()))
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

    // The fixture checkout, committed to `main` with `grinder-branch`
    // on the same commit.
    let checkout = grinder_fixture_checkout(root);

    // Scenario A: `[qa.grinder] enabled = true` (a grinder-only record)
    // runs the static analysis and records the result; the record ends
    // `passed` with verdict `pass` and the slot cleared.
    let state_root = root.join("state");
    let cfg = grinder_job_config(&checkout, &state_root, "[qa.grinder]\nenabled = true\n");
    let grinder_id = submit_jobs(&state_root, "grinder-branch", &["grinder"]);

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
    let grinder_b_id = submit_jobs(&state_root_b, "grinder-branch", &["grinder"]);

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
    let ci_c_id = submit_jobs(&state_root_c, "grinder-branch", &["ci"]);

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

/// The bench comparison (specs/qa-grinder-job.md, GH-131, L17): with
/// `[qa.grinder] enabled = true` and the saved main baseline
/// `<state_root>/state/qa/grinder-baseline.json` written after `submit`,
/// before `run_started`, the grinder records, in the fixed metric
/// order, every bench metric that exceeds the baseline by more than the
/// strict 10% threshold — against `grinder-branch`, `p95_latency_ms`
/// (50.0 over 40.0, +25.0%) and `peak_rss_kb` (2048.0 over 1024.0,
/// +100.0%) — and none against `grinder-branch-flat` (p95 exactly 10%
/// over, the threshold is strict; the other metrics at baseline) or
/// `grinder-branch-nobench` (no bench file); each record ends `passed`
/// with verdict `pass` and the slot cleared.
#[test]
fn grinder_flags_p95_latency_and_peak_rss_regression_over_threshold() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let checkout = grinder_fixture_checkout(root);

    // The saved main baseline, written to each scenario's state root
    // after `submit`, before `run_started`.
    let baseline = "{\"p50_latency_ms\": 10.0, \"p95_latency_ms\": 40.0, \"p99_latency_ms\": 90.0, \"peak_rss_kb\": 1024.0, \"cpu_pct\": 40.0}\n";

    // Scenario A: against `grinder-branch`, the two metrics over the
    // strict 10% threshold are reported, in the fixed metric order.
    let state_root = root.join("state");
    let cfg = grinder_job_config(&checkout, &state_root, "[qa.grinder]\nenabled = true\n");
    let id = submit_jobs(&state_root, "grinder-branch", &["grinder"]);
    std::fs::write(
        state_root
            .join("state")
            .join("qa")
            .join("grinder-baseline.json"),
        baseline,
    )
    .unwrap();

    schedule_qa(&state_root, &cfg.qa, 2).unwrap();
    run_started(&cfg).unwrap();

    let record = read_record(&state_root, &id);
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
    assert_eq!(
        record["grinder"]["bench_regressions"],
        json!([
            { "metric": "p95_latency_ms", "baseline": 40.0, "actual": 50.0, "pct": 25.0 },
            { "metric": "peak_rss_kb", "baseline": 1024.0, "actual": 2048.0, "pct": 100.0 }
        ]),
        "the `bench_regressions` differ (p95 +25.0% and peak_rss +100.0%, \
         in the fixed metric order): {record:?}"
    );

    // Scenario B: against `grinder-branch-flat`, p95 is exactly 10%
    // over the baseline — the threshold is strict, so no regressions.
    let state_root_b = root.join("state-b");
    let cfg_b = grinder_job_config(&checkout, &state_root_b, "[qa.grinder]\nenabled = true\n");
    let id_b = submit_jobs(&state_root_b, "grinder-branch-flat", &["grinder"]);
    std::fs::write(
        state_root_b
            .join("state")
            .join("qa")
            .join("grinder-baseline.json"),
        baseline,
    )
    .unwrap();

    schedule_qa(&state_root_b, &cfg_b.qa, 2).unwrap();
    run_started(&cfg_b).unwrap();

    let record_b = read_record(&state_root_b, &id_b);
    assert_eq!(
        record_b["state"],
        json!("passed"),
        "the grinder record is not `passed`: {record_b:?}"
    );
    assert_eq!(
        record_b["verdict"],
        json!("pass"),
        "grinder findings must never fail the run: {record_b:?}"
    );
    assert!(
        record_b["slot"].is_null(),
        "the slot is not cleared: {record_b:?}"
    );
    assert_eq!(
        record_b["grinder"]["bench_regressions"],
        json!([]),
        "the `bench_regressions` differ (p95 exactly 10% over is within \
         the strict threshold; the other metrics are at baseline): \
         {record_b:?}"
    );

    // Scenario C: against `grinder-branch-nobench`, the missing bench
    // file means no regressions; the record still ends `passed` with
    // verdict `pass` and the slot cleared.
    let state_root_c = root.join("state-c");
    let cfg_c = grinder_job_config(&checkout, &state_root_c, "[qa.grinder]\nenabled = true\n");
    let id_c = submit_jobs(&state_root_c, "grinder-branch-nobench", &["grinder"]);
    std::fs::write(
        state_root_c
            .join("state")
            .join("qa")
            .join("grinder-baseline.json"),
        baseline,
    )
    .unwrap();

    schedule_qa(&state_root_c, &cfg_c.qa, 2).unwrap();
    run_started(&cfg_c).unwrap();

    let record_c = read_record(&state_root_c, &id_c);
    assert_eq!(
        record_c["state"],
        json!("passed"),
        "the grinder record is not `passed`: {record_c:?}"
    );
    assert_eq!(
        record_c["verdict"],
        json!("pass"),
        "grinder findings must never fail the run: {record_c:?}"
    );
    assert!(
        record_c["slot"].is_null(),
        "the slot is not cleared: {record_c:?}"
    );
    assert_eq!(
        record_c["grinder"]["bench_regressions"],
        json!([]),
        "the `bench_regressions` differ (no bench file): {record_c:?}"
    );
}

/// The coverage and hotspot summary (specs/qa-grinder-job.md, GH-131,
/// L17): with `[qa.grinder] enabled = true, coverage = true` the
/// grinder records `coverage_pct` parsed from the scratch worktree's
/// `grinder-coverage.json` — the JSON object's `coverage_pct` (87.5)
/// against `grinder-branch`, the line form `coverage_pct: 62.5` against
/// `grinder-branch-covline` — alongside the `deep_calls` and `hotspots`
/// summary; with `coverage = false` no `coverage_pct` field is
/// recorded; each record ends `passed` with verdict `pass` and the slot
/// cleared.
#[test]
fn grinder_emits_coverage_and_hotspot_summary() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let checkout = grinder_fixture_checkout(root);

    // Scenario A: `coverage = true` against `grinder-branch` records
    // the JSON-form coverage and the hotspot summary.
    let state_root = root.join("state");
    let cfg = grinder_job_config(
        &checkout,
        &state_root,
        "[qa.grinder]\nenabled = true\ncoverage = true\n",
    );
    let id = submit_jobs(&state_root, "grinder-branch", &["grinder"]);

    schedule_qa(&state_root, &cfg.qa, 2).unwrap();
    run_started(&cfg).unwrap();

    let record = read_record(&state_root, &id);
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
    assert_eq!(
        record["grinder"]["coverage_pct"],
        json!(87.5),
        "the `coverage_pct` differs (the JSON object's `coverage_pct`): \
         {record:?}"
    );
    assert_eq!(
        record["grinder"]["deep_calls"],
        json!(["a", "b", "c1", "fact"]),
        "the `deep_calls` differ: {record:?}"
    );
    assert_eq!(
        record["grinder"]["hotspots"],
        json!(["a", "b", "c1", "fact", "hub"]),
        "the `hotspots` differ: {record:?}"
    );

    // Scenario B: the same config against `grinder-branch-covline`
    // records the line-form coverage.
    let state_root_b = root.join("state-b");
    let cfg_b = grinder_job_config(
        &checkout,
        &state_root_b,
        "[qa.grinder]\nenabled = true\ncoverage = true\n",
    );
    let id_b = submit_jobs(&state_root_b, "grinder-branch-covline", &["grinder"]);

    schedule_qa(&state_root_b, &cfg_b.qa, 2).unwrap();
    run_started(&cfg_b).unwrap();

    let record_b = read_record(&state_root_b, &id_b);
    assert_eq!(
        record_b["state"],
        json!("passed"),
        "the grinder record is not `passed`: {record_b:?}"
    );
    assert_eq!(
        record_b["verdict"],
        json!("pass"),
        "grinder findings must never fail the run: {record_b:?}"
    );
    assert!(
        record_b["slot"].is_null(),
        "the slot is not cleared: {record_b:?}"
    );
    assert_eq!(
        record_b["grinder"]["coverage_pct"],
        json!(62.5),
        "the `coverage_pct` differs (the line form `coverage_pct: 62.5`): \
         {record_b:?}"
    );

    // Scenario C: `coverage = false` records no `coverage_pct` field.
    let state_root_c = root.join("state-c");
    let cfg_c = grinder_job_config(&checkout, &state_root_c, "[qa.grinder]\nenabled = true\n");
    let id_c = submit_jobs(&state_root_c, "grinder-branch", &["grinder"]);

    schedule_qa(&state_root_c, &cfg_c.qa, 2).unwrap();
    run_started(&cfg_c).unwrap();

    let record_c = read_record(&state_root_c, &id_c);
    assert_eq!(
        record_c["state"],
        json!("passed"),
        "the grinder record is not `passed`: {record_c:?}"
    );
    assert_eq!(
        record_c["verdict"],
        json!("pass"),
        "grinder findings must never fail the run: {record_c:?}"
    );
    assert!(
        record_c["slot"].is_null(),
        "the slot is not cleared: {record_c:?}"
    );
    assert!(
        record_c["grinder"].get("coverage_pct").is_none(),
        "a `coverage_pct` is recorded with `coverage` false: {record_c:?}"
    );
}

/// The defensive security audit (specs/qa-grinder-job.md, GH-131, L17):
/// with `[qa.grinder] enabled = true` and
/// `security_checks = ["headers", "authz", "secrets", "owasp"]`, the
/// grinder records, in check order, the two missing required headers
/// (X-Content-Type-Options, Strict-Transport-Security), the protected
/// `/admin` endpoint that answered 200 without credentials, one
/// `secrets` finding for `src/config.py` whose value is scrubbed to
/// `[redacted]` (the raw secret never appears in the record on disk),
/// and the two `owasp` findings (`eval`, `sql-concatenation` in
/// `src/app.js`); the record ends `passed` with verdict `pass` and the
/// slot cleared.
#[test]
fn grinder_security_audit_flags_missing_auth_headers_and_scrubs_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let checkout = grinder_fixture_checkout(root);

    let state_root = root.join("state");
    let cfg = grinder_job_config(
        &checkout,
        &state_root,
        "[qa.grinder]\nenabled = true\nsecurity_checks = [\"headers\", \"authz\", \"secrets\", \"owasp\"]\n",
    );
    let id = submit_jobs(&state_root, "grinder-branch", &["grinder"]);

    schedule_qa(&state_root, &cfg.qa, 2).unwrap();
    run_started(&cfg).unwrap();

    let record = read_record(&state_root, &id);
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

    // The findings, exactly, in check order: the two missing required
    // headers, the unauthenticated protected endpoint, the one scrubbed
    // secret, and the two owasp patterns.
    let findings = record["grinder"]["security_findings"]
        .as_array()
        .expect("the `security_findings` is not an array");
    assert_eq!(
        findings.len(),
        6,
        "the `security_findings` differ (six expected): {record:?}"
    );
    assert_eq!(
        findings[0],
        json!({ "check": "headers", "message": "missing X-Content-Type-Options" }),
        "the first finding differs: {record:?}"
    );
    assert_eq!(
        findings[1],
        json!({ "check": "headers", "message": "missing Strict-Transport-Security" }),
        "the second finding differs: {record:?}"
    );
    assert_eq!(
        findings[2],
        json!({ "check": "authz", "message": "protected endpoint /admin answered 200 without credentials" }),
        "the third finding differs: {record:?}"
    );
    assert_eq!(
        findings[3]["check"],
        json!("secrets"),
        "the fourth finding is not a `secrets` finding: {record:?}"
    );
    let secret_message = findings[3]["message"]
        .as_str()
        .expect("the `secrets` finding has no message");
    assert!(
        secret_message.contains("[redacted]"),
        "the secrets finding is not scrubbed: {secret_message:?}"
    );
    assert!(
        secret_message.contains("src/config.py"),
        "the secrets finding does not name the file: {secret_message:?}"
    );
    assert!(
        !secret_message.contains("sk-live-abcdef123456"),
        "the secrets finding carries the raw secret: {secret_message:?}"
    );
    assert_eq!(
        findings[4],
        json!({ "check": "owasp", "message": "eval at src/app.js:1" }),
        "the fifth finding differs: {record:?}"
    );
    assert_eq!(
        findings[5],
        json!({ "check": "owasp", "message": "sql-concatenation at src/app.js:2" }),
        "the sixth finding differs: {record:?}"
    );

    // The raw secret never appears in the record on disk.
    let raw = std::fs::read_to_string(
        state_root
            .join("state")
            .join("qa")
            .join(format!("{id}.json")),
    )
    .unwrap();
    assert!(
        !raw.contains("sk-live-abcdef123456"),
        "the record on disk carries the raw secret: {raw}"
    );
}
