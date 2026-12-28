//! QA requests: submit a QA run for a `ref` or `patch`, persist the queued
//! record, and wake the factory with exactly one inbox event.
//!
//! ```text
//! <state_root>/state/qa/<request_id>.json   one QaRecord per request
//! ```
//!
//! `submit` validates the request, allocates a unique `qa-NNNNNN`
//! `request_id` serialized under the shared `atomic::lock_for_edit` lock
//! (one plus the highest `qa-NNNNNN` record already on disk), and writes
//! the `Queued` record with the normalized request atomically. It then
//! emits one wake event to the factory inbox — `land.requested` for
//! `QaMode::Land`, `qa.requested` for a `QaMode::Check` that is not
//! background-class — but a background-class request (a `QaMode::Check`
//! whose jobs are all in the background list, classified with the default
//! list since `submit` has no config) emits no event: it stays out of the
//! lane queue until the qa-stage scheduler finds a slot for it. On
//! validation failure nothing is written and no event is emitted. No
//! timers (docs/RULES.md §1).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::atomic;
use crate::event::Event;
use crate::inbox::Inbox;

mod grinder;

/// The wake event for `QaMode::Land`: the QA run gates a land.
pub const LAND_REQUESTED: &str = "land.requested";
/// The wake event for `QaMode::Check`: the QA run only checks.
pub const QA_REQUESTED: &str = "qa.requested";
/// The run-finished event the local CI runner emits directly to the
/// inbox, once per finished run.
pub const QA_FINISHED: &str = "qa.finished";
/// The finished `mode=land` run's pass verdict, handed to the merge train
/// directly to the inbox, once per finished run.
pub const LAND_PASSED: &str = "land.passed";
/// The finished `mode=land` run's fail verdict, handed to the merge train
/// directly to the inbox, once per finished run.
pub const LAND_FAILED: &str = "land.failed";

/// The marker that identifies the `github_pr` reporter's comment on a
/// pull request; the reporter keeps exactly one comment per PR, found by
/// this marker and updated in place.
pub const QA_REPORT_MARKER: &str = "<!-- fabricate-qa-report -->";

/// The jobs a QA run may request.
pub const KNOWN_JOBS: &[&str] = &[
    "ci", "impact", "testgen", "fuzz", "deps", "eval", "browser", "grinder",
];

/// The jobs a request gets when it names none.
pub const DEFAULT_JOBS: &[&str] = &["ci"];

/// The jobs that run in the background when `[qa] background` is empty.
pub const DEFAULT_BACKGROUND_JOBS: &[&str] = &[
    "impact", "testgen", "fuzz", "deps", "eval", "browser", "grinder",
];

/// What a QA run does with its result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QaMode {
    /// The QA run gates landing the request.
    Land,
    /// The QA run only checks the request.
    Check,
}

/// The lifecycle state of a QA record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QaState {
    /// Accepted, waiting for a worker.
    Queued,
    /// Scheduled onto a slot; the run is going.
    Running,
    /// The run finished and every check passed.
    Passed,
    /// The run finished and a check failed, or the run could not start.
    Failed,
}

/// A QA request as submitted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaRequest {
    pub mode: QaMode,
    /// The branch or tag to QA. At least one of `ref` and `patch` must be
    /// non-blank; a present `ref` must not be blank, must not contain
    /// whitespace, NUL, or control characters, and must not start with `-`.
    #[serde(rename = "ref")]
    pub r#ref: Option<String>,
    /// A patch to QA in place of (or alongside) a `ref`.
    pub patch: Option<String>,
    /// The jobs to run, each within [`KNOWN_JOBS`]; normalized to
    /// [`DEFAULT_JOBS`] when empty.
    pub jobs: Vec<String>,
    /// The build targets; each entry must be non-blank.
    pub targets: Vec<String>,
    /// The project the request belongs to.
    pub project: String,
}

/// The persisted QA record at `<state_root>/state/qa/<request_id>.json`.
/// The records are the schedule: a running record carries the slot it
/// occupies, and a deduplicated record carries the `request_id` of the run
/// it shares.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaRecord {
    /// `qa-NNNNNN`, unique per state root.
    pub request_id: String,
    pub state: QaState,
    /// The normalized request: `jobs` defaulted to `["ci"]` when empty.
    pub request: QaRequest,
    /// The slot the record occupies while `state` is `running`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<u32>,
    /// The `request_id` of the run this record shares, when it was
    /// deduplicated against a running or an earlier queued record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_with: Option<String>,
    /// The run's verdict: `"pass"` or `"fail"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<String>,
    /// The full SHA of the commit the run checked out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// One entry per check that ran, in run order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<Vec<QaCheckResult>>,
    /// The failing check's scrubbed excerpt; absent on pass.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
    /// The failing checks' failure packets (specs/qa-baseline-flake.md,
    /// GH-123): one packet per failed test parsed from the first
    /// failing check's scrubbed output (or one packet for the check
    /// itself when no test failure is parsed), tagged against the main
    /// baseline and the flake rerun; `[]` on a finished `ci` run with
    /// no failures, absent without a `ci` job or when the run fails
    /// before any check runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failures: Option<Vec<QaFailure>>,
    /// The impact job's result (specs/qa-impact-job.md, GH-106): the
    /// blast radius of the files the run changes and the untested
    /// direct dependants; absent when the `impact` job did not run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub impact: Option<crate::code_graph::Impact>,
    /// The deps job's findings (specs/qa-deps-job.md, GH-108): one
    /// `finding` per line of `[qa] deps_cmd`'s scrubbed output whose
    /// trimmed text contains `advisory` (case-insensitive) or a
    /// `RUSTSEC-YYYY-NNNN` id, in output order, duplicates kept once,
    /// or one `skipped` finding when the job did not run; absent when
    /// the `deps` job did not run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deps: Option<Vec<QaDepsFinding>>,
    /// The fuzz job's result (specs/qa-fuzz-job.md, GH-111): the
    /// fuzzer's outcome — `pass` (with the `[qa] fuzz_runs` count),
    /// `crash` (with the count and the saved crash input path) or
    /// `skipped` (with the reason); absent when the `fuzz` job did not
    /// run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fuzz: Option<QaFuzzResult>,
    /// The repro test paths saved for a fuzz crash (one
    /// `repro-test.md` under `<state_root>/state/qa/<request_id>/`);
    /// absent when the `fuzz` job did not run or did not crash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repro_tests: Option<Vec<String>>,
    /// The testgen job's result (specs/qa-testgen-job.md, GH-113): the
    /// proposed tests' outcome — `proposed` (with the saved
    /// `proposed-tests.md` artifact path and the record's changed
    /// files) or `skipped` (with the reason); absent when the
    /// `testgen` job did not run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub testgen: Option<QaTestgenResult>,
    /// The eval job's result (specs/qa-eval-job.md, GH-115): the
    /// calibration score of the `[grill] reviewer` over the sealed eval
    /// set at `[qa] eval_set` — `scored` (with the set path and the
    /// score's fields) or `skipped` (with the reason); absent when the
    /// `eval` job did not run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eval: Option<QaEvalResult>,
    /// The browser job's result (specs/qa-browser-job.md, GH-117): the
    /// headless run of every `[[qa.browser]]` suite — `ran` (with the
    /// suites' results, their viewport visual diffs, and their
    /// artifacts), `failed` (a suite exited non-zero or was killed, or
    /// its `visual-diffs.json` is not valid) or `skipped` (with the
    /// reason); absent when the `browser` job did not run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser: Option<QaBrowserResult>,
    /// The grinder job's result (specs/qa-grinder-job.md, GH-131, L17):
    /// the static call-tree/DRY scan of the scratch worktree plus the
    /// coverage, bench, and defensive security audit — `ran` (with the
    /// detail fields) or `skipped` (with the reason); absent when the
    /// `grinder` job did not run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grinder: Option<QaGrinderResult>,
}

/// One deps-job finding (specs/qa-deps-job.md, GH-108): an advisory
/// line of `[qa] deps_cmd`'s scrubbed output, stored as
/// `{"status": "finding", "message": <the trimmed line>}`, or the
/// reason the job was skipped, stored as `{"status": "skipped",
/// "reason": <the reason>}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaDepsFinding {
    /// `"finding"` or `"skipped"`.
    pub status: String,
    /// The advisory line, when `status` is `"finding"`; absent on
    /// `skipped` findings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The skip reason, when `status` is `"skipped"`; absent on
    /// `finding` findings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// The result of the fuzz job (specs/qa-fuzz-job.md, GH-111): the
/// fuzzer's outcome, the `[qa] fuzz_runs` count it ran with, the skip
/// reason, and the saved crash input path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaFuzzResult {
    /// `"pass"`, `"crash"` or `"skipped"`.
    pub status: String,
    /// The `[qa] fuzz_runs` count; present on `pass` and `crash`,
    /// absent on `skipped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runs: Option<u32>,
    /// The skip reason, when `status` is `"skipped"`; absent on `pass`
    /// and `crash`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The saved crash input path, when `status` is `"crash"`; absent
    /// on `pass` and `skipped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crash_input: Option<String>,
}

/// The result of the testgen job (specs/qa-testgen-job.md, GH-113):
/// the proposed tests' outcome — `proposed` with the saved
/// `proposed-tests.md` artifact path and the record's changed files,
/// or `skipped` with the reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaTestgenResult {
    /// `"proposed"` or `"skipped"`.
    pub status: String,
    /// The saved proposed tests artifact path, when `status` is
    /// `"proposed"`; absent on `skipped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<String>,
    /// The record's changed files (the impact job's changed-file rule)
    /// appended to the command, when `status` is `"proposed"`; absent
    /// on `skipped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_files: Option<Vec<String>>,
    /// The skip reason, when `status` is `"skipped"`; absent on
    /// `proposed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// The result of the eval job (specs/qa-eval-job.md, GH-115): the
/// calibration score of the `[grill] reviewer` over the sealed eval set
/// at `[qa] eval_set` — `scored` with the set path and the score's
/// fields, or `skipped` with the reason.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaEvalResult {
    /// `"scored"` or `"skipped"`.
    pub status: String,
    /// The `[qa] eval_set` path, when `status` is `"scored"`; absent on
    /// `skipped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set: Option<String>,
    /// Seeded fixtures, when `status` is `"scored"`; absent on
    /// `skipped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seeds: Option<usize>,
    /// Seeded fixtures called back with their class, when `status` is
    /// `"scored"`; absent on `skipped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caught: Option<usize>,
    /// The names of the missed seeds, sorted, when `status` is
    /// `"scored"`; absent on `skipped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missed: Option<Vec<String>>,
    /// Clean fixtures called back clean, when `status` is `"scored"`;
    /// absent on `skipped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clean: Option<usize>,
    /// The names of the false alarms, sorted, when `status` is
    /// `"scored"`; absent on `skipped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub false_alarms: Option<Vec<String>>,
    /// The false-negative rate (`missed / seeds`), when `status` is
    /// `"scored"`; absent on `skipped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fnr: Option<f64>,
    /// The skip reason, when `status` is `"skipped"`; absent on
    /// `scored`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// The result of the browser job (specs/qa-browser-job.md, GH-117): the
/// headless run of every `[[qa.browser]]` suite — `ran` (with the
/// suites' results, their viewport visual diffs, and their artifacts),
/// `failed` (a suite exited non-zero or was killed, or its
/// `visual-diffs.json` is not valid) or `skipped` (with the reason).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaBrowserResult {
    /// `"ran"`, `"failed"` or `"skipped"`.
    pub status: String,
    /// One entry per `[[qa.browser]]` suite, in config order; absent
    /// when no `[[qa.browser]]` entry is configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suites: Option<Vec<QaBrowserSuiteResult>>,
    /// The suites' viewport visual diffs concatenated in suite order;
    /// absent when no `[[qa.browser]]` entry is configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual_diffs: Option<Vec<QaVisualDiff>>,
    /// The skip reason, when `status` is `"skipped"`; absent on `ran`
    /// and `failed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// One `[[qa.browser]]` suite's result (specs/qa-browser-job.md, GH-117):
/// the suite's headless run — `passed` (exit 0, with the viewport visual
/// diffs and the other artifact files), `failed` (a non-zero exit, a
/// kill, or an invalid `visual-diffs.json`) or `skipped` (the command
/// could not start).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaBrowserSuiteResult {
    /// The suite's `name`.
    pub name: String,
    /// `"passed"`, `"failed"` or `"skipped"`.
    pub status: String,
    /// The suite command's exit code; `null` when it was killed or could
    /// not start.
    pub exit_code: Option<i32>,
    /// The viewport visual diffs the suite's `visual-diffs.json`
    /// carried; `[]` when the file is missing or the suite did not pass.
    pub visual_diffs: Vec<QaVisualDiff>,
    /// The other files in the suite's artifact directory (sorted, full
    /// paths); `[]` when the suite did not run.
    pub artifacts: Vec<String>,
    /// The skip or failure reason, when `status` is `"skipped"` or the
    /// suite failed on an invalid `visual-diffs.json`; absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// One viewport visual diff (specs/qa-browser-job.md, GH-117): one entry
/// of a suite's `visual-diffs.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaVisualDiff {
    /// The viewport the diff was captured at (for example `1280x800`).
    pub viewport: String,
    /// The browser the diff was captured on (for example `chromium`).
    pub browser: String,
    /// The percentage of pixels that differ from the baseline.
    pub diff_pct: f64,
    /// The URL of the diff artifact.
    pub artifact_url: String,
}

/// The lenient shape of one entry of a suite-written
/// `visual-diffs.json` (no `deny_unknown_fields`: the file is written by
/// the suite, and unknown fields must not fail the run).
#[derive(Debug, Clone, Deserialize)]
struct VisualDiffEntry {
    viewport: String,
    browser: String,
    diff_pct: f64,
    artifact_url: String,
}

/// The result of the grinder job (specs/qa-grinder-job.md, GH-131, L17):
/// the static call-tree/DRY scan of the scratch worktree plus the
/// coverage, bench, and defensive security audit — `ran` (with the
/// detail fields) or `skipped` (with the reason, every detail field
/// absent).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaGrinderResult {
    /// `"ran"` or `"skipped"`.
    pub status: String,
    /// The coverage percentage parsed from the scratch worktree's
    /// `grinder-coverage.json`; absent when `coverage` is false, the
    /// file is missing or unreadable, or no number is found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage_pct: Option<f64>,
    /// The `deep_calls` functions plus the functions with fan-out >= 10,
    /// sorted and deduplicated; absent on `skipped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hotspots: Option<Vec<String>>,
    /// The functions whose static call-chain depth exceeds
    /// `[qa.grinder] max_call_depth` and the recursive functions (direct
    /// or mutual), sorted and deduplicated; absent on `skipped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deep_calls: Option<Vec<String>>,
    /// The duplicated token blocks of >= `[qa.grinder]
    /// dry_min_tokens` tokens appearing in two or more places; absent
    /// on `skipped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_dupes: Option<Vec<QaGrinderDryDupe>>,
    /// The bench metrics that exceed the saved main baseline by more
    /// than 10%; `[]` when the bench file or the baseline is absent;
    /// absent on `skipped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bench_regressions: Option<Vec<QaGrinderBenchRegression>>,
    /// The defensive local audit findings for the configured
    /// `[qa.grinder] security_checks`, in check order; `[]` when no
    /// checks are configured; absent on `skipped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security_findings: Option<Vec<QaGrinderSecurityFinding>>,
    /// The skip reason, when `status` is `"skipped"`; absent on `ran`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// One duplicated token block (specs/qa-grinder-job.md, GH-131, L17): a
/// token sequence of exactly `tokens` tokens occurring at two or more
/// distinct places in the scanned files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaGrinderDryDupe {
    /// The window size in tokens.
    pub tokens: u32,
    /// The sorted, deduplicated `<relpath>:<line>` of every occurrence
    /// (the line of the window's first token).
    pub places: Vec<String>,
}

/// One bench regression (specs/qa-grinder-job.md, GH-131, L17): a metric
/// of the scratch worktree's `grinder-bench.json` that exceeds the saved
/// main baseline by more than 10%.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaGrinderBenchRegression {
    /// The metric name (for example `p95_latency_ms`).
    pub metric: String,
    /// The baseline's value.
    pub baseline: f64,
    /// The bench's value.
    pub actual: f64,
    /// The regression, as a percentage over the baseline.
    pub pct: f64,
}

/// One defensive security audit finding (specs/qa-grinder-job.md,
/// GH-131, L17).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaGrinderSecurityFinding {
    /// The check that produced the finding (for example `headers`).
    pub check: String,
    /// The finding's message (a secret's value scrubbed to
    /// `[redacted]`).
    pub message: String,
}

/// The result of one check that ran in a local CI run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaCheckResult {
    /// The check's name.
    pub name: String,
    /// `"pass"` or `"fail"`.
    pub status: String,
    /// The check's exit code; `null` when it was killed or could not
    /// start.
    pub exit_code: Option<i32>,
    /// The check's combined stdout+stderr, scrubbed of every secret, at
    /// most the last 3 KB.
    pub excerpt: String,
}

/// One failure packet (specs/qa-baseline-flake.md, GH-123): a
/// structured failure of one failed test parsed from the failing
/// check's scrubbed output (or of the failing check itself when no test
/// failure is parsed), tagged against the main baseline and the flake
/// rerun.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaFailure {
    /// The file the test failed in; `null` when unknown.
    pub file: Option<String>,
    /// The line the test failed on; `null` when unknown.
    pub line: Option<u32>,
    /// The failed test's name; `null` on a `check` packet.
    pub test: Option<String>,
    /// `"test"` (a parsed failed test) or `"check"` (the failing check
    /// itself, when no test failure is parsed).
    pub kind: String,
    /// The repro command: the failing check's configured argv, plus the
    /// test name as one extra final argument when `test` is not `null`
    /// and the argv's first element is not `cargo`.
    pub repro_cmd: Vec<String>,
    /// `true` when the main baseline does not already carry this
    /// failure.
    pub new_vs_main: bool,
    /// `true` when a flake rerun of the failing check passed.
    pub flaky: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum QaError {
    /// The request failed validation: nothing was written, nothing emitted.
    #[error("invalid QA request: {0}")]
    Invalid(String),
    /// The state root already holds 999999 records: no `qa-NNNNNN` id is
    /// left to allocate.
    #[error("QA request id space exhausted: {0} records already exist")]
    IdSpaceExhausted(u64),
    /// I/O while locking, scanning, or writing the record.
    #[error("QA I/O on {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    /// The inbox could not be opened or the event could not be emitted.
    #[error("QA inbox: {0}")]
    Inbox(String),
}

/// Submit a QA request: validate it, allocate a unique `qa-NNNNNN`
/// `request_id` serialized under the shared `atomic::lock_for_edit` lock,
/// and write the `Queued` record with the normalized request to
/// `<state_root>/state/qa/<request_id>.json` atomically. A background-class
/// request (classified with [`DEFAULT_BACKGROUND_JOBS`], since `submit`
/// has no config) emits no inbox event — it stays out of the lane queue;
/// any other request emits exactly one wake event — [`LAND_REQUESTED`]
/// for `QaMode::Land`, [`QA_REQUESTED`] for `QaMode::Check` — with a
/// payload carrying `request_id`, `mode`, `ref`, `jobs`, `targets`, and
/// `project`. Returns the `request_id`. On validation failure nothing is
/// written and no event is emitted.
pub fn submit(state_root: &Path, request: &QaRequest) -> Result<String, QaError> {
    let jobs = validate(request)?;
    let qa_dir = state_root.join("state").join("qa");
    let _lock = atomic::lock_for_edit(&qa_dir).map_err(|e| QaError::Io {
        path: qa_dir.clone(),
        source: e,
    })?;
    let request_id = next_request_id(&qa_dir)?;
    std::fs::create_dir_all(&qa_dir).map_err(|e| QaError::Io {
        path: qa_dir.clone(),
        source: e,
    })?;
    let record = QaRecord {
        request_id: request_id.clone(),
        state: QaState::Queued,
        request: QaRequest {
            mode: request.mode,
            r#ref: request.r#ref.clone(),
            patch: request.patch.clone(),
            jobs,
            targets: request.targets.clone(),
            project: request.project.clone(),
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
    write_record(state_root, &record)?;
    // A background-class request writes its record but emits no inbox
    // event: it stays out of the lane queue until the qa-stage scheduler
    // finds a slot for it.
    let background = default_background();
    if classify(&record, &background) != QaClass::Background {
        emit_wake(state_root, &record)?;
    }
    Ok(record.request_id)
}

/// The project's state root and the project name a request will carry,
/// resolved from the registry: `projects::load` the registry,
/// `projects::resolve` the named project (or the selected one when
/// `project` is `None`) to its config path, and
/// `Config::load_resolved` the config, so a relative `state_root` comes
/// back absolute. `project_name` is the given `project` or, when absent,
/// `cfg.factory.name`. A registry, resolve, or config error is returned
/// as its message; the caller (the remote API dispatch) turns it into a
/// 400.
pub fn project_state_root(
    registry: &Path,
    project: Option<&str>,
) -> Result<(PathBuf, String), String> {
    let reg = crate::projects::load(registry)?;
    let config_path = crate::projects::resolve(&reg, project)?;
    let cfg = crate::config::Config::load_resolved(&config_path).map_err(|e| e.to_string())?;
    let project_name = project
        .map(str::to_owned)
        .unwrap_or_else(|| cfg.factory.name.clone());
    Ok((cfg.factory.state_root, project_name))
}

/// The stored QA record for `request_id`, read from
/// `<state_root>/state/qa/<request_id>.json`. The id must be non-empty
/// and contain no `/`, `\` or `..`: it names a file, so a traversal
/// would read outside the qa directory. Same rules and messages as
/// `mcp::read_qa_record`.
pub fn read_record(state_root: &Path, request_id: &str) -> Result<QaRecord, String> {
    if request_id.is_empty()
        || request_id.contains('/')
        || request_id.contains('\\')
        || request_id.contains("..")
    {
        return Err(format!(
            "`request_id` `{request_id}` is invalid: it must be non-empty and contain no `/`, `\\` or `..`"
        ));
    }
    let path = state_root
        .join("state")
        .join("qa")
        .join(format!("{request_id}.json"));
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("no QA record `{request_id}` at {}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| {
        format!(
            "the QA record at {} is not a QA record: {e}",
            path.display()
        )
    })
}

// ----------------------------------------------------------------------
// The qa-stage scheduler (specs/qa-scheduler.md, GH-91): classify the
// queued records into priority classes, deduplicate identical runs, and
// schedule them over the `[qa] slots` budget with `[qa] reserve_land_slots`
// held for land. The records are the schedule: a started record is written
// with `state = running` and its `slot`, so the schedule is observable on
// disk and survives a restart. No timers, no polling (docs/RULES.md §1).

/// The priority class of a queued QA record: merge-blocking land requests
/// first, agent checks next, background last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QaClass {
    /// A `Land` mode record: it gates a land, so it is scheduled first and
    /// may take a reserved slot.
    Land,
    /// A `Check` mode record with a job outside the background list: an
    /// agent check, scheduled next, on a non-reserved slot.
    Agent,
    /// A `Check` mode record whose jobs are all in the background list:
    /// scheduled last, and held (out of the lane queue) while no
    /// non-reserved slot is free.
    Background,
}

/// The qa directory under `state_root`.
fn qa_dir(state_root: &Path) -> PathBuf {
    state_root.join("state").join("qa")
}

/// The background list: `[qa] background` when non-empty, else
/// [`DEFAULT_BACKGROUND_JOBS`].
fn background_list(qa: &QaConfig) -> Vec<String> {
    if qa.background.is_empty() {
        default_background()
    } else {
        qa.background.clone()
    }
}

/// [`DEFAULT_BACKGROUND_JOBS`] as owned strings.
fn default_background() -> Vec<String> {
    DEFAULT_BACKGROUND_JOBS
        .iter()
        .map(|j| j.to_string())
        .collect()
}

/// The dedupe key of a record: `(ref, patch, jobs sorted)`, so identical
/// requests with differently ordered jobs share one run.
type QaKey = (Option<String>, Option<String>, Vec<String>);

fn record_key(record: &QaRecord) -> QaKey {
    let mut jobs = record.request.jobs.clone();
    jobs.sort();
    (
        record.request.r#ref.clone(),
        record.request.patch.clone(),
        jobs,
    )
}

/// Write `record` atomically to its contract path.
fn write_record(state_root: &Path, record: &QaRecord) -> Result<(), QaError> {
    let path = qa_dir(state_root).join(format!("{}.json", record.request_id));
    atomic::write_json_atomic(&path, record).map_err(|e| QaError::Io { path, source: e })
}

/// The slot budget: the fixed `[qa] slots`, or when `"auto"` the machine
/// tier's `coder_slots` from `<state_root>/state/machine.json` when the
/// wizard recorded a tier, else `lane_slots`, else 1. Capped by the qa
/// lane's slots, never below 1.
fn slot_budget(state_root: &Path, qa: &QaConfig, lane_slots: u32) -> u32 {
    let base = match &qa.slots {
        QaSlots::Fixed(n) => *n,
        QaSlots::Auto => crate::probe::MachineProfile::read(state_root)
            .ok()
            .flatten()
            .and_then(|profile| profile.tier)
            .map(|tier| tier.coder_slots)
            .unwrap_or(lane_slots),
    };
    base.min(lane_slots).max(1)
}

/// Every QA record on disk, in `request_id` order. Files that are not
/// `qa-NNNNNN` records are skipped, and an unreadable or malformed record
/// is skipped rather than fatal: the scheduler schedules what it can read.
fn read_all_records(state_root: &Path) -> Result<Vec<QaRecord>, QaError> {
    let dir = qa_dir(state_root);
    let mut records = Vec::new();
    if !dir.is_dir() {
        return Ok(records);
    }
    let read_dir = std::fs::read_dir(&dir).map_err(|e| QaError::Io {
        path: dir.clone(),
        source: e,
    })?;
    for entry in read_dir {
        let entry = entry.map_err(|e| QaError::Io {
            path: dir.clone(),
            source: e,
        })?;
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(stem) = name.strip_suffix(".json") else {
            continue;
        };
        // `qa-NNNNNN`, exactly six digits: the record name rule.
        let Some(digits) = stem.strip_prefix("qa-") else {
            continue;
        };
        if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        if let Ok(record) = serde_json::from_str::<QaRecord>(&text) {
            records.push(record);
        }
    }
    records.sort_by(|a, b| a.request_id.cmp(&b.request_id));
    Ok(records)
}

/// The priority class of `record`: `Land` mode is the land class, a
/// `Check` mode whose jobs are all in `background` is the background
/// class, any other `Check` is an agent check.
fn classify(record: &QaRecord, background: &[String]) -> QaClass {
    match record.request.mode {
        QaMode::Land => QaClass::Land,
        QaMode::Check => {
            let jobs = &record.request.jobs;
            if !jobs.is_empty() && jobs.iter().all(|j| background.contains(j)) {
                QaClass::Background
            } else {
                QaClass::Agent
            }
        }
    }
}

/// The lowest free slot in `[start, end)`, or `None` when all are taken.
fn lowest_free(start: u32, end: u32, taken: &std::collections::HashSet<u32>) -> Option<u32> {
    (start..end).find(|s| !taken.contains(s))
}

/// Start `rec` on `slot`: `state = running` and `slot`, written atomically.
fn start_record(state_root: &Path, rec: &QaRecord, slot: u32) -> Result<(), QaError> {
    let mut running = rec.clone();
    running.state = QaState::Running;
    running.slot = Some(slot);
    write_record(state_root, &running)
}

/// Run the qa-stage scheduler over every record on disk, under the
/// `state/qa` edit lock:
///
/// 1. Records with `state = running` occupy their `slot`.
/// 2. A queued record whose key — `(ref, patch, jobs sorted)` — equals
///    that of a running record, or of an earlier queued record (lowest
///    `request_id`), gets `shared_with` set to that `request_id`, written
///    atomically, and is never started separately. A record that already
///    has `shared_with` is not started.
/// 3. Merge-blocking (land) queued records start first, oldest
///    `request_id` first, on the lowest free slot (a non-reserved slot
///    when one is free, else a reserved slot).
/// 4. Agent checks next, oldest first, only on a free non-reserved slot,
///    only while no merge-blocking record is still waiting.
/// 5. Background last, oldest first, only on a free non-reserved slot,
///    only while no merge-blocking and no agent-check record is still
///    waiting.
/// 6. Starting a record sets `state = running` and `slot`, written
///    atomically. The records are the schedule: there is no side file.
pub fn schedule_qa(state_root: &Path, qa: &QaConfig, lane_slots: u32) -> Result<(), QaError> {
    let dir = qa_dir(state_root);
    let _lock = atomic::lock_for_edit(&dir).map_err(|e| QaError::Io {
        path: dir.clone(),
        source: e,
    })?;
    // `request_id` order is oldest first.
    let mut records = read_all_records(state_root)?;
    let budget = slot_budget(state_root, qa, lane_slots);
    let reserved = qa.reserve_land_slots().min(budget);
    let reserved_start = budget - reserved;
    let background = background_list(qa);

    // 1. Running records occupy their slot.
    let mut taken: std::collections::HashSet<u32> = records
        .iter()
        .filter(|r| r.state == QaState::Running)
        .filter_map(|r| r.slot)
        .collect();

    // 2. Dedupe: a queued record whose key equals a running record's, or
    //    an earlier queued record's (lowest `request_id`), shares that
    //    run.
    let mut running_owner: std::collections::HashMap<QaKey, String> =
        std::collections::HashMap::new();
    for rec in &records {
        if rec.state == QaState::Running {
            running_owner
                .entry(record_key(rec))
                .or_insert_with(|| rec.request_id.clone());
        }
    }
    let mut queued_owner: std::collections::HashMap<QaKey, String> =
        std::collections::HashMap::new();
    for rec in records.iter_mut() {
        if rec.state != QaState::Queued || rec.shared_with.is_some() {
            continue;
        }
        let key = record_key(rec);
        match running_owner
            .get(&key)
            .or_else(|| queued_owner.get(&key))
            .cloned()
        {
            Some(owner) => {
                rec.shared_with = Some(owner);
                write_record(state_root, rec)?;
            }
            None => {
                queued_owner.insert(key, rec.request_id.clone());
            }
        }
    }

    // The queued records that need their own slot, oldest first.
    let startable: Vec<(QaClass, &QaRecord)> = records
        .iter()
        .filter(|r| r.state == QaState::Queued && r.shared_with.is_none())
        .map(|r| (classify(r, &background), r))
        .collect();

    // 3. Merge-blocking (land) records start first, on the lowest free
    //    slot (a non-reserved slot when one is free, else a reserved
    //    slot).
    let mut land_waiting = false;
    for (class, rec) in &startable {
        if *class != QaClass::Land {
            continue;
        }
        let slot = lowest_free(0, reserved_start, &taken)
            .or_else(|| lowest_free(reserved_start, budget, &taken));
        match slot {
            Some(slot) => {
                taken.insert(slot);
                start_record(state_root, rec, slot)?;
            }
            // No slot at all: this and every later land record wait.
            None => {
                land_waiting = true;
                break;
            }
        }
    }

    // 4. Agent checks next, on a free non-reserved slot, only while no
    //    merge-blocking record is still waiting.
    let mut agent_waiting = false;
    if !land_waiting {
        for (class, rec) in &startable {
            if *class != QaClass::Agent {
                continue;
            }
            match lowest_free(0, reserved_start, &taken) {
                Some(slot) => {
                    taken.insert(slot);
                    start_record(state_root, rec, slot)?;
                }
                // No non-reserved slot: this and every later agent check
                // wait.
                None => {
                    agent_waiting = true;
                    break;
                }
            }
        }
    }

    // 5. Background last, on a free non-reserved slot, only while no
    //    merge-blocking and no agent-check record is still waiting.
    if !land_waiting && !agent_waiting {
        for (class, rec) in &startable {
            if *class != QaClass::Background {
                continue;
            }
            match lowest_free(0, reserved_start, &taken) {
                Some(slot) => {
                    taken.insert(slot);
                    start_record(state_root, rec, slot)?;
                }
                None => break,
            }
        }
    }
    Ok(())
}

/// Validate `request` and return its normalized jobs (`["ci"]` when none
/// were named).
fn validate(request: &QaRequest) -> Result<Vec<String>, QaError> {
    let has_ref = request
        .r#ref
        .as_deref()
        .is_some_and(|r| !r.trim().is_empty());
    let has_patch = request
        .patch
        .as_deref()
        .is_some_and(|p| !p.trim().is_empty());
    if !has_ref && !has_patch {
        return Err(QaError::Invalid(
            "a non-blank `ref` or `patch` is required".to_owned(),
        ));
    }
    if let Some(r) = request.r#ref.as_deref() {
        if r.trim().is_empty() {
            return Err(QaError::Invalid("`ref` must not be blank".to_owned()));
        }
        if r.starts_with('-') {
            return Err(QaError::Invalid(
                "`ref` must not start with `-` (it would read as a flag)".to_owned(),
            ));
        }
        if r.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(QaError::Invalid(
                "`ref` must not contain whitespace, NUL, or control characters".to_owned(),
            ));
        }
    }
    let mut jobs = request.jobs.clone();
    if jobs.is_empty() {
        jobs = DEFAULT_JOBS.iter().map(|j| j.to_string()).collect();
    }
    for job in &jobs {
        if !KNOWN_JOBS.contains(&job.as_str()) {
            return Err(QaError::Invalid(format!(
                "unknown job `{job}`; known jobs: {}",
                KNOWN_JOBS.join(", ")
            )));
        }
    }
    for target in &request.targets {
        if target.trim().is_empty() {
            return Err(QaError::Invalid(
                "`targets` entries must not be blank".to_owned(),
            ));
        }
    }
    Ok(jobs)
}

/// One plus the highest existing `qa-NNNNNN` record number in `qa_dir`
/// (an empty or missing directory starts at 1). The caller holds the
/// `qa_dir` edit lock, so two allocators never pick the same id.
fn next_request_id(qa_dir: &Path) -> Result<String, QaError> {
    let mut max = 0u64;
    if qa_dir.is_dir() {
        let read_dir = std::fs::read_dir(qa_dir).map_err(|e| QaError::Io {
            path: qa_dir.to_path_buf(),
            source: e,
        })?;
        for entry in read_dir {
            let name = entry
                .map_err(|e| QaError::Io {
                    path: qa_dir.to_path_buf(),
                    source: e,
                })?
                .file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            let Some(stem) = name.strip_suffix(".json") else {
                continue;
            };
            let Some(digits) = stem.strip_prefix("qa-") else {
                continue;
            };
            // `parse` accepts only ASCII digits, so six digits that parse
            // are exactly a `qa-NNNNNN` record name.
            if digits.len() == 6 {
                if let Ok(n) = digits.parse::<u64>() {
                    max = max.max(n);
                }
            }
        }
    }
    let next = max + 1;
    if next > 999_999 {
        return Err(QaError::IdSpaceExhausted(max));
    }
    Ok(format!("qa-{next:06}"))
}

/// Emit the one wake event for `record` to the factory inbox under
/// `state_root`: [`LAND_REQUESTED`] for `QaMode::Land`, [`QA_REQUESTED`]
/// for `QaMode::Check`, with a payload carrying `request_id`, `mode`,
/// `ref`, `jobs`, `targets`, and `project`.
fn emit_wake(state_root: &Path, record: &QaRecord) -> Result<(), QaError> {
    let kind = match record.request.mode {
        QaMode::Land => LAND_REQUESTED,
        QaMode::Check => QA_REQUESTED,
    };
    let payload = json!({
        "request_id": record.request_id,
        "mode": record.request.mode,
        "ref": record.request.r#ref,
        "jobs": record.request.jobs,
        "targets": record.request.targets,
        "project": record.request.project,
    });
    let event = Event::new(kind, "qa", payload).expect("static kind is valid");
    let inbox = Inbox::open(state_root).map_err(|e| QaError::Inbox(e.to_string()))?;
    inbox
        .emit(&event)
        .map(|_| ())
        .map_err(|e| QaError::Inbox(e.to_string()))
}

// ----------------------------------------------------------------------
// The `[qa]`, `[[qa.*]]` and `[[deploy.targets]]` config schema
// (specs/qa-deploy-config-schema.md). Parsed by `Config`; validated by
// `validate_config`, which `Config::validate` runs, so every loader
// (daemon startup, the `config.changed` reload, the MCP server at
// startup, the config-edit re-validation) checks it.

/// What the QA stage runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum QaConfigMode {
    /// The full QA suite. The default.
    #[default]
    Full,
    /// Checks only: the QA run does not gate a land.
    QaOnly,
}

/// How many QA slots the factory runs: `"auto"` (the default) or a fixed
/// number.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum QaSlots {
    /// Size the slots automatically. The default.
    #[default]
    Auto,
    /// A fixed number of QA slots.
    Fixed(u32),
}

impl<'de> Deserialize<'de> for QaSlots {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        // Untagged on the wire: the string `"auto"` or an integer. (An
        // untagged unit variant would only match `null`, so the visitor
        // is written by hand.)
        struct QaSlotsVisitor;

        impl<'de> serde::de::Visitor<'de> for QaSlotsVisitor {
            type Value = QaSlots;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str(r#""auto" or a non-negative integer"#)
            }

            fn visit_str<E>(self, v: &str) -> Result<QaSlots, E>
            where
                E: serde::de::Error,
            {
                if v == "auto" {
                    Ok(QaSlots::Auto)
                } else {
                    Err(E::invalid_value(serde::de::Unexpected::Str(v), &self))
                }
            }

            fn visit_i64<E>(self, v: i64) -> Result<QaSlots, E>
            where
                E: serde::de::Error,
            {
                match u32::try_from(v) {
                    Ok(n) => Ok(QaSlots::Fixed(n)),
                    Err(_) => Err(E::invalid_value(serde::de::Unexpected::Signed(v), &self)),
                }
            }

            fn visit_u64<E>(self, v: u64) -> Result<QaSlots, E>
            where
                E: serde::de::Error,
            {
                match u32::try_from(v) {
                    Ok(n) => Ok(QaSlots::Fixed(n)),
                    Err(_) => Err(E::invalid_value(serde::de::Unexpected::Unsigned(v), &self)),
                }
            }
        }

        deserializer.deserialize_any(QaSlotsVisitor)
    }
}

/// The `[qa]` section: the factory's QA stage. Off by default: a legacy
/// config without it loads unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaConfig {
    /// The QA stage is off unless turned on. Default false.
    #[serde(default)]
    pub enabled: bool,
    /// What the QA stage runs. Default `full`.
    #[serde(default)]
    pub mode: QaConfigMode,
    /// How many QA slots: `"auto"` (the default) or a fixed number.
    #[serde(default)]
    pub slots: QaSlots,
    /// Jobs that run in the background, each within [`KNOWN_JOBS`].
    #[serde(default)]
    pub background: Vec<String>,
    /// QA slots reserved for land-gated runs. Default 1.
    #[serde(default)]
    pub reserve_land_slots: Option<u32>,
    /// Fuzz runs per QA run. Default 2000.
    #[serde(default)]
    pub fuzz_runs: Option<u32>,
    /// Flake retries for a failing check. Default 1.
    #[serde(default)]
    pub flake_retries: Option<u32>,
    /// The dependency-audit command a QA run runs (for example
    /// `["cargo", "deny", "check"]`).
    #[serde(default)]
    pub deps_cmd: Vec<String>,
    /// The fuzz command a QA run runs (for example
    /// `["cargo", "fuzz", "run"]`); its `{fuzz_runs}` placeholders are
    /// replaced by `[qa] fuzz_runs` (and, when no argument contains the
    /// placeholder, the decimal run count is appended as one extra
    /// final argument).
    #[serde(default)]
    pub fuzz_cmd: Vec<String>,
    /// The test-writing command a QA run runs (for example
    /// `["cargo", "test", "--no-run"]`); the record's changed files
    /// (the impact job's changed-file rule) are appended as extra
    /// arguments.
    #[serde(default)]
    pub testgen: Vec<String>,
    /// The calibration set the `eval` job scores (a path relative to
    /// the scratch worktree). Default
    /// `recipes/sbak-assurance/calibration.json`, the same default as
    /// `fabricated calibrate`.
    #[serde(default)]
    pub eval_set: Option<String>,
    /// The code grinder (the `grinder` job).
    #[serde(default)]
    pub grinder: QaGrinderConfig,
    /// The commands that set up and tear down the environment around a QA
    /// run.
    #[serde(default)]
    pub env: QaEnvConfig,
    /// The build targets a QA run covers.
    #[serde(default)]
    pub targets: Vec<QaTarget>,
    /// Extra checks a QA run must pass.
    #[serde(default)]
    pub checks: Vec<QaCheck>,
    /// Browser suites a QA run must pass.
    #[serde(default)]
    pub browser: Vec<QaBrowser>,
    /// Where QA results are reported.
    #[serde(default)]
    pub reporters: Vec<QaReporter>,
}

impl QaConfig {
    /// `[qa] reserve_land_slots`: default 1.
    pub fn reserve_land_slots(&self) -> u32 {
        self.reserve_land_slots.unwrap_or(1)
    }
    /// `[qa] fuzz_runs`: default 2000.
    pub fn fuzz_runs(&self) -> u32 {
        self.fuzz_runs.unwrap_or(2000)
    }
    /// `[qa] flake_retries`: default 1.
    pub fn flake_retries(&self) -> u32 {
        self.flake_retries.unwrap_or(1)
    }
    /// `[qa] eval_set`: default
    /// `recipes/sbak-assurance/calibration.json`, the same default as
    /// `fabricated calibrate`.
    pub fn eval_set(&self) -> &str {
        self.eval_set
            .as_deref()
            .unwrap_or(crate::calibration::DEFAULT_SET)
    }
}

/// The `[qa.grinder]` section: the code grinder (the `grinder` job).
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaGrinderConfig {
    /// The grinder runs. Default false.
    #[serde(default)]
    pub enabled: bool,
    /// Gate the grinder on coverage. Default false.
    #[serde(default)]
    pub coverage: bool,
    /// The deepest call chain the grinder follows. Default 12.
    #[serde(default)]
    pub max_call_depth: Option<u32>,
    /// The minimum token count for a dry run. Default 40.
    #[serde(default)]
    pub dry_min_tokens: Option<u32>,
    /// Security checks the grinder runs.
    #[serde(default)]
    pub security_checks: Vec<String>,
}

impl QaGrinderConfig {
    /// `[qa.grinder] max_call_depth`: default 12.
    pub fn max_call_depth(&self) -> u32 {
        self.max_call_depth.unwrap_or(12)
    }
    /// `[qa.grinder] dry_min_tokens`: default 40.
    pub fn dry_min_tokens(&self) -> u32 {
        self.dry_min_tokens.unwrap_or(40)
    }
}

/// The `[qa.env]` section: the slot environment around a QA run
/// (specs/qa-init-config.md, GH-119).
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaEnvConfig {
    /// One argv per entry (like `[qa] deps_cmd`): each entry runs in
    /// order in the scratch worktree under the slot environment before
    /// the checks and jobs, stopping at the first failure. Empty means
    /// none.
    #[serde(default)]
    pub setup: Vec<Vec<String>>,
    /// One argv per entry (like `[qa] deps_cmd`): each entry runs in
    /// order in the scratch worktree under the slot environment before
    /// the scratch worktree is removed — all of them, even after one
    /// fails. Empty means none.
    #[serde(default)]
    pub teardown: Vec<Vec<String>>,
}

/// How a `[[qa.targets]]` entry is built and tested.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QaTargetAdapter {
    /// Built and tested on the factory host. The default.
    #[default]
    Local,
    /// Built and tested on the remote host named by `remote`.
    Remote,
    /// Built and tested by EAS.
    Eas,
    /// Built and tested by Jenkins.
    Jenkins,
}

/// One `[[qa.targets]]` entry: a build target a QA run covers.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaTarget {
    /// Non-empty; unique within `[[qa.targets]]`.
    pub name: String,
    /// The target platform (for example `linux`).
    #[serde(default)]
    pub platform: Option<String>,
    /// The target distribution (for example `ubuntu-24.04`).
    #[serde(default)]
    pub distro: Option<String>,
    /// How the target is built and tested. Default `local`.
    #[serde(default)]
    pub adapter: QaTargetAdapter,
    /// `remote` adapter: the remote host.
    #[serde(default)]
    pub remote: Option<String>,
    /// Free-form labels for the target.
    #[serde(default)]
    pub tags: Vec<String>,
}

/// The format of a `[[qa.checks]]` result file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QaResultFormat {
    /// An XUnit/JUnit XML report.
    Junit,
    /// A TAP (test Anything Protocol) report.
    Tap,
}

/// One `[[qa.checks]]` entry: an extra check a QA run must pass.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaCheck {
    /// Non-empty; unique within `[[qa.checks]]`.
    pub name: String,
    /// The check command and its arguments. Must not be empty.
    pub command: Vec<String>,
    /// The directory the check runs in, relative to the repo root
    /// (specs/repo-onboarding-scan.md, GH-100). Must be relative,
    /// non-empty, and must not contain `..`. `None` or `"."` is the repo
    /// root.
    #[serde(default)]
    pub path: Option<String>,
    /// The result file the check writes.
    #[serde(default)]
    pub results: Option<String>,
    /// The format of the result file.
    #[serde(default)]
    pub format: Option<QaResultFormat>,
}

/// One `[[qa.browser]]` entry: a browser suite a QA run must pass.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaBrowser {
    /// Non-empty; unique within `[[qa.browser]]`.
    pub name: String,
    /// The suite command and its arguments. Must not be empty.
    pub command: Vec<String>,
    /// The browsers the suite runs on.
    #[serde(default)]
    pub browsers: Vec<String>,
    /// The viewports the suite runs at.
    #[serde(default)]
    pub viewports: Vec<String>,
    /// The baseline directory for visual diffs.
    #[serde(default)]
    pub visual_diff_baseline: Option<String>,
}

/// The kind of a `[[qa.reporters]]` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QaReporterKind {
    /// A comment on the pull request.
    GithubPr,
    /// A plain-text summary to `FABRICATE_QA_EMAIL_TO` via sendmail (or
    /// SMTP when `FABRICATE_QA_SMTP_URL` is set).
    Email,
    /// A webhook POST. Needs a non-blank `url_env`.
    Webhook,
}

/// One `[[qa.reporters]]` entry: where QA results are reported.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaReporter {
    /// The reporter kind; `webhook` needs a non-blank `url_env`.
    pub kind: QaReporterKind,
    /// `webhook`: name of the env var holding the webhook URL.
    #[serde(default)]
    pub url_env: Option<String>,
    /// The events the reporter fires on.
    #[serde(default)]
    pub on: Vec<String>,
}

/// Validate the `[qa]` and `[[deploy.targets]]` sections of `cfg`. The
/// error names the offending field and value.
pub fn validate_config(cfg: &crate::config::Config) -> Result<(), String> {
    let qa = &cfg.qa;
    if let QaSlots::Fixed(0) = qa.slots {
        return Err("`[qa] slots` must be at least 1 (got 0)".to_owned());
    }
    for job in &qa.background {
        if !KNOWN_JOBS.contains(&job.as_str()) {
            return Err(format!(
                "`[qa] background` contains unknown job `{job}`; known jobs: {}",
                KNOWN_JOBS.join(", ")
            ));
        }
    }
    check_names(
        "qa.targets",
        &qa.targets.iter().map(|t| &t.name).collect::<Vec<_>>(),
    )?;
    check_names(
        "qa.checks",
        &qa.checks.iter().map(|c| &c.name).collect::<Vec<_>>(),
    )?;
    check_names(
        "qa.browser",
        &qa.browser.iter().map(|b| &b.name).collect::<Vec<_>>(),
    )?;
    check_names(
        "deploy.targets",
        &cfg.deploy
            .targets
            .iter()
            .map(|t| &t.name)
            .collect::<Vec<_>>(),
    )?;
    for (i, check) in qa.checks.iter().enumerate() {
        if check.command.is_empty() {
            return Err(format!(
                "`[[qa.checks]]` entry {i} (`{}`) has an empty `command`",
                check.name
            ));
        }
        if let Some(path) = &check.path {
            let p = Path::new(path);
            if path.trim().is_empty()
                || p.is_absolute()
                || p.components().any(|c| c == std::path::Component::ParentDir)
            {
                return Err(format!(
                    "`[[qa.checks]]` entry {i} (`{}`) has an invalid `path` `{path}`: it must be relative, non-empty and must not contain `..`",
                    check.name
                ));
            }
        }
    }
    for (i, suite) in qa.browser.iter().enumerate() {
        if suite.command.is_empty() {
            return Err(format!(
                "`[[qa.browser]]` entry {i} (`{}`) has an empty `command`",
                suite.name
            ));
        }
    }
    for (i, entry) in qa.env.setup.iter().enumerate() {
        if entry.is_empty() {
            return Err(format!("`[qa.env] setup` entry {i} has an empty command"));
        }
    }
    for (i, entry) in qa.env.teardown.iter().enumerate() {
        if entry.is_empty() {
            return Err(format!(
                "`[qa.env] teardown` entry {i} has an empty command"
            ));
        }
    }
    for (i, reporter) in qa.reporters.iter().enumerate() {
        if reporter.kind == QaReporterKind::Webhook
            && reporter
                .url_env
                .as_deref()
                .is_none_or(|env| env.trim().is_empty())
        {
            return Err(format!(
                "`[[qa.reporters]]` entry {i} needs a non-blank `url_env`"
            ));
        }
    }
    Ok(())
}

/// The `[[qa.*]]` and `[[deploy.targets]]` name rules: every name
/// non-empty, and unique within its section.
fn check_names(section: &str, names: &[&String]) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for (i, name) in names.iter().enumerate() {
        if name.trim().is_empty() {
            return Err(format!("`[[{section}]]` entry {i} has an empty `name`"));
        }
        if !seen.insert(name.as_str()) {
            return Err(format!(
                "`[[{section}]]` name `{name}` is declared more than once"
            ));
        }
    }
    Ok(())
}

// ----------------------------------------------------------------------
// CI auto-detect (specs/qa-ci-auto-detect.md, GH-93; the Expo/EAS
// proposal specs/qa-expo-eas.md, GH-133): propose `[[qa.checks]]` and
// `[[qa.targets]]` from readiness detection, never overwriting the
// operator's config.

/// A proposed check at the repo root: only `name` and `command`; `path`,
/// `results` and `format` are unset.
fn proposed(name: &str, command: Vec<String>) -> QaCheck {
    proposed_at(name, command, None)
}

/// A proposed check scoped to `path` (`None` for the repo root): only
/// `name`, `path` and `command`; `results` and `format` are unset.
fn proposed_at(name: &str, command: Vec<String>, path: Option<String>) -> QaCheck {
    QaCheck {
        name: name.to_owned(),
        command,
        path,
        results: None,
        format: None,
    }
}

/// `cmd` as owned strings.
fn argv(cmd: &[&str]) -> Vec<String> {
    cmd.iter().map(|s| (*s).to_owned()).collect()
}

/// The checks [`propose_checks`] proposes for one detected language at
/// `root`: Rust — `fmt` (only with the rustfmt marker), `clippy` (only
/// with the clippy marker), then `test` with the detected test command;
/// Go, Node and Python — `test` with the detected test command, plus
/// `lint` when a lint command was detected; anything else (including a
/// Makefile-only repo) — none.
fn checks_for_language(
    language: &str,
    root: &Path,
    test: Option<&Vec<String>>,
    lint: Option<&Vec<String>>,
) -> Vec<QaCheck> {
    let mut out = Vec::new();
    match language {
        "rust" => {
            let (rustfmt, clippy) = crate::readiness::rust_markers(root);
            if rustfmt {
                out.push(proposed("fmt", argv(&["cargo", "fmt", "--all", "--check"])));
            }
            if clippy {
                out.push(proposed("clippy", argv(crate::readiness::CLIPPY_CMD)));
            }
            if let Some(test) = test {
                out.push(proposed("test", test.clone()));
            }
        }
        // Go, Node and Python: `test` when a test command was detected,
        // plus `lint` when a lint command was detected.
        "go" | "node" | "python" => {
            if let Some(test) = test {
                out.push(proposed("test", test.clone()));
            }
            if let Some(lint) = lint {
                out.push(proposed("lint", lint.clone()));
            }
        }
        // Anything else (including a Makefile-only repo): none.
        _ => {}
    }
    out
}

/// Propose `[[qa.checks]]` for the repo at `root` from readiness
/// detection. The operator's config is never overwritten: when
/// `cfg.qa.checks` is non-empty, those checks are returned unchanged
/// (same names, commands, order). Otherwise, per detected language:
/// Rust — `fmt` (`cargo fmt --all --check`, only with the rustfmt
/// marker), `clippy` (the clippy argv `readiness::defaults` uses, only
/// with the clippy marker), then `test` with the detected test command;
/// Go, Node and Python — `test` with the detected test command, plus
/// `lint` when a lint command was detected; anything else (including a
/// Makefile-only repo) — none. After those, the legacy and custom-stack
/// proposals (specs/qa-legacy-custom-stacks.md, GH-135): a repo root
/// holding `composer.json`, `phpunit.xml` or `phpunit.xml.dist`
/// (`readiness::is_php`) gets `phpunit` (`vendor/bin/phpunit
/// --log-junit qa-junit.xml`, `results = "qa-junit.xml"`,
/// `format = Junit`) when no `phpunit` check is proposed yet; a root
/// Makefile defining a `test` target (`readiness::make_target`) gets
/// `make-test` (`make test`) when no test check (`test`, `phpunit`) is
/// proposed yet, and a `lint` target gets `make-lint` (`make lint`)
/// when no `lint`/`make-lint` check is proposed yet — the same names
/// and argv as the L18 onboarding proposal. Last, a repo root holding
/// `eas.json` plus an Expo app config (`app.json` or any `app.config.*`)
/// — Expo/EAS — gets `expo-doctor` (`npx expo-doctor`) appended
/// (specs/qa-expo-eas.md, GH-133). Each proposed check other than
/// `phpunit` carries only `name` and `command` (`path`, `results` and
/// `format` are `None`), the names are unique, and the function is
/// pure: it reads the repo and writes nothing.
pub fn propose_checks(root: &Path, cfg: &crate::config::Config) -> Vec<QaCheck> {
    if !cfg.qa.checks.is_empty() {
        return cfg.qa.checks.clone();
    }
    let det = crate::readiness::detect(root, &cfg.readiness);
    let mut out = match det.language.as_deref() {
        Some(language) => checks_for_language(
            language,
            root,
            det.commands.test.as_ref(),
            det.commands.lint.as_ref(),
        ),
        None => Vec::new(),
    };
    // Legacy PHP stacks: the `phpunit` check with its JUnit results,
    // when no `phpunit` check is proposed yet.
    if crate::readiness::is_php(root) && !out.iter().any(|c| c.name == "phpunit") {
        out.push(QaCheck {
            name: "phpunit".to_owned(),
            command: argv(&["vendor/bin/phpunit", "--log-junit", "qa-junit.xml"]),
            path: None,
            results: Some("qa-junit.xml".to_owned()),
            format: Some(QaResultFormat::Junit),
        });
    }
    // Custom-stack Makefiles: the same names and argv as the L18
    // onboarding proposal — `make-test` when no test check is proposed
    // yet, `make-lint` when no `lint`/`make-lint` check is proposed yet.
    if crate::readiness::make_target(root, "test")
        && !out.iter().any(|c| c.name == "test" || c.name == "phpunit")
    {
        out.push(proposed("make-test", argv(&["make", "test"])));
    }
    if crate::readiness::make_target(root, "lint")
        && !out
            .iter()
            .any(|c| c.name == "lint" || c.name == "make-lint")
    {
        out.push(proposed("make-lint", argv(&["make", "lint"])));
    }
    if crate::readiness::is_expo_eas(root) {
        out.push(proposed("expo-doctor", argv(&["npx", "expo-doctor"])));
    }
    out
}

/// Propose `[[qa.targets]]` for the repo at `root`. The operator's
/// config is never overwritten: when `cfg.qa.targets` is non-empty,
/// those targets are returned unchanged (a clone, same order).
/// Otherwise, a repo root holding `eas.json` plus an Expo app config
/// (`app.json` or any `app.config.*`) — Expo/EAS — gets exactly one
/// `eas-mobile` target (`platform = "ios,android"`, `adapter = Eas`,
/// no distro, no remote, no tags); anything else gets none
/// (specs/qa-expo-eas.md, GH-133). The function is pure: it reads the
/// repo and writes nothing.
pub fn propose_targets(root: &Path, cfg: &crate::config::Config) -> Vec<QaTarget> {
    if !cfg.qa.targets.is_empty() {
        return cfg.qa.targets.clone();
    }
    if crate::readiness::is_expo_eas(root) {
        vec![QaTarget {
            name: "eas-mobile".to_owned(),
            platform: Some("ios,android".to_owned()),
            distro: None,
            adapter: QaTargetAdapter::Eas,
            remote: None,
            tags: Vec::new(),
        }]
    } else {
        Vec::new()
    }
}

// ----------------------------------------------------------------------
// The repo onboarding scan (specs/repo-onboarding-scan.md, GH-100): turn
// the deterministic scan into path-scoped proposed `[[qa.checks]]`, a
// recommended profile, the proposed `fabricate.toml` text and the
// Onboarding Report markdown. Pure: it reads the repo and writes
// nothing; the dry-run probe and the Day-0 baseline are L18b (below),
// and the `fabricated onboard` CLI and the Onboarding PR are L18c.

/// The onboarding proposal: the scan, the proposed checks, the
/// recommended profile, the proposed `fabricate.toml` text and the
/// Onboarding Report markdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnboardingProposal {
    /// The scan of the repo.
    pub scan: crate::readiness::OnboardingScan,
    /// The proposed `[[qa.checks]]`, path-scoped. When
    /// `cfg.qa.checks` was non-empty, exactly those checks (same names,
    /// commands, paths, order).
    pub checks: Vec<QaCheck>,
    /// The recommended profile: `qa-only`, `gradual` or `full-factory`.
    pub profile: String,
    /// The proposed `fabricate.toml` text; it parses with the config
    /// loader.
    pub toml_text: String,
    /// The Onboarding Report markdown.
    pub report: String,
}

/// The proposed-check order within a project directory: the spec's stack
/// order, with `make` only when no earlier stack proposed a test check.
const CHECK_STACK_ORDER: &[&str] = &["cargo", "go", "node", "python", "php", "make", "expo"];

/// Turn the scan into the proposed `[[qa.checks]]`: per project
/// directory, in path order, the checks of each stack in
/// [`CHECK_STACK_ORDER`], each scoped to the project directory, with the
/// names prefixed by the project path when it is not the root, so the
/// names stay unique. A Cargo workspace root's `cargo test` covers its
/// member directories, so a member's cargo checks are not proposed (its
/// other stacks are). `make` proposes `make-test` and `make-lint` only
/// when no other stack in the directory proposed a test check.
fn propose_onboarding_checks(
    scan: &crate::readiness::OnboardingScan,
    root: &Path,
    cfg: &crate::config::Config,
) -> Vec<QaCheck> {
    // The project directories that are Cargo workspace roots: their
    // `cargo test` covers the member directories below them.
    let workspace_roots: Vec<&str> = scan
        .projects
        .iter()
        .filter(|p| p.stacks.iter().any(|s| s == "cargo"))
        .filter(|p| {
            let dir = if p.path == "." {
                root.to_path_buf()
            } else {
                root.join(&p.path)
            };
            crate::readiness::is_cargo_workspace(&dir)
        })
        .map(|p| p.path.as_str())
        .collect();
    let mut out = Vec::new();
    for project in &scan.projects {
        let dir = if project.path == "." {
            root.to_path_buf()
        } else {
            root.join(&project.path)
        };
        let path = (project.path != ".").then(|| project.path.clone());
        let name = |n: &str| {
            if project.path == "." {
                n.to_owned()
            } else {
                format!("{}:{n}", project.path)
            }
        };
        let mut test_check_proposed = false;
        for stack in CHECK_STACK_ORDER {
            if !project.stacks.iter().any(|s| s == *stack) {
                continue;
            }
            match *stack {
                "cargo" => {
                    // The workspace root's `cargo test` covers the member
                    // directories below it: no cargo checks for them.
                    let covered = workspace_roots.iter().any(|w| {
                        // A workspace root at `.` covers every other
                        // project directory; a sub-path root covers only
                        // the directories under it (directory boundary).
                        *w != project.path
                            && (*w == "." || project.path.starts_with(&format!("{w}/")))
                    });
                    if covered {
                        continue;
                    }
                    let (rustfmt, clippy) = crate::readiness::rust_markers(&dir);
                    if rustfmt {
                        out.push(proposed_at(
                            &name("fmt"),
                            argv(&["cargo", "fmt", "--all", "--check"]),
                            path.clone(),
                        ));
                    }
                    if clippy {
                        out.push(proposed_at(
                            &name("clippy"),
                            argv(crate::readiness::CLIPPY_CMD),
                            path.clone(),
                        ));
                    }
                    let cmds = crate::readiness::commands_for("rust", &dir, &cfg.readiness);
                    if let Some(test) = cmds.test {
                        out.push(proposed_at(&name("test"), test, path.clone()));
                        test_check_proposed = true;
                    }
                }
                "go" | "node" | "python" => {
                    let cmds = crate::readiness::commands_for(stack, &dir, &cfg.readiness);
                    if let Some(test) = cmds.test {
                        out.push(proposed_at(&name("test"), test, path.clone()));
                        test_check_proposed = true;
                    }
                    if let Some(lint) = cmds.lint {
                        out.push(proposed_at(&name("lint"), lint, path.clone()));
                    }
                }
                "php" => {
                    out.push(QaCheck {
                        name: name("phpunit"),
                        command: argv(&["vendor/bin/phpunit", "--log-junit", "phpunit-junit.xml"]),
                        path: path.clone(),
                        results: Some("phpunit-junit.xml".to_owned()),
                        format: Some(QaResultFormat::Junit),
                    });
                    test_check_proposed = true;
                }
                "make" => {
                    // Only when no other stack in the directory proposed
                    // a test check.
                    if !test_check_proposed {
                        if crate::readiness::make_target(&dir, "test") {
                            out.push(proposed_at(
                                &name("make-test"),
                                argv(&["make", "test"]),
                                path.clone(),
                            ));
                            test_check_proposed = true;
                        }
                        if crate::readiness::make_target(&dir, "lint") {
                            out.push(proposed_at(
                                &name("make-lint"),
                                argv(&["make", "lint"]),
                                path.clone(),
                            ));
                        }
                    }
                }
                "expo" => {
                    out.push(proposed_at(
                        &name("expo-doctor"),
                        argv(&["npx", "expo-doctor"]),
                        path.clone(),
                    ));
                }
                _ => {}
            }
        }
    }
    out
}

/// Whether `name` names a test check: `test`, `phpunit` or `make-test`,
/// with or without a `<path>:` prefix.
fn is_test_check(name: &str) -> bool {
    matches!(
        name.rsplit(':').next(),
        Some("test" | "phpunit" | "make-test")
    )
}

/// The recommended profile (deterministic): `qa-only` when no test check
/// is proposed, or when existing CI was found (keep their CI and drop in
/// QA beside it); `gradual` when there is more than one project
/// directory, or a `php` or `make` stack; `full-factory` otherwise (one
/// project directory, a test check, no existing CI, no legacy stack).
fn recommend_profile(scan: &crate::readiness::OnboardingScan, checks: &[QaCheck]) -> &'static str {
    let has_ci = !scan.ci_files.is_empty();
    let has_test = checks.iter().any(|c| is_test_check(&c.name));
    if has_ci || !has_test {
        return "qa-only";
    }
    let many_projects = scan.projects.len() > 1;
    let legacy_stack = scan
        .projects
        .iter()
        .any(|p| p.stacks.iter().any(|s| s == "php" || s == "make"));
    if many_projects || legacy_stack {
        return "gradual";
    }
    "full-factory"
}

/// The one-line reason for the recommended profile.
fn profile_reason(scan: &crate::readiness::OnboardingScan, checks: &[QaCheck]) -> String {
    if !scan.ci_files.is_empty() {
        return format!(
            "existing CI was found ({}); keep it and drop QA in beside it",
            scan.ci_files.join(", ")
        );
    }
    if !checks.iter().any(|c| is_test_check(&c.name)) {
        return "no test check was proposed".to_owned();
    }
    let mut reasons = Vec::new();
    if scan.projects.len() > 1 {
        reasons.push(format!("{} project directories", scan.projects.len()));
    }
    if scan
        .projects
        .iter()
        .any(|p| p.stacks.iter().any(|s| s == "php" || s == "make"))
    {
        reasons.push("a php or make stack".to_owned());
    }
    if !reasons.is_empty() {
        return format!("{}; onboard gradually", reasons.join(" and "));
    }
    "one project directory with a test check, no existing CI and no legacy stack".to_owned()
}

/// `s` as a TOML basic string.
fn toml_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The proposed `fabricate.toml` text: a `[factory]` with placeholder
/// values (so it parses with the config loader), `[qa]` with
/// `enabled = true` and `mode = "qa-only"` for the `qa-only` profile,
/// `mode = "full"` otherwise, and one `[[qa.checks]]` per check with
/// `name`, `command`, `path` (only when not the root) and `results` /
/// `format` when set.
fn propose_onboarding_toml(profile: &str, checks: &[QaCheck]) -> String {
    let mode = if profile == "qa-only" {
        "qa-only"
    } else {
        "full"
    };
    let mut out = String::new();
    out.push_str("[factory]\nname = \"onboarding\"\nstate_root = \"state\"\n\n");
    out.push_str("[qa]\nenabled = true\n");
    out.push_str(&format!("mode = \"{mode}\"\n"));
    for check in checks {
        out.push_str("\n[[qa.checks]]\n");
        out.push_str(&format!("name = {}\n", toml_string(&check.name)));
        out.push_str(&format!(
            "command = [{}]\n",
            check
                .command
                .iter()
                .map(|c| toml_string(c))
                .collect::<Vec<_>>()
                .join(", ")
        ));
        if let Some(p) = check.path.as_deref().filter(|p| *p != ".") {
            out.push_str(&format!("path = {}\n", toml_string(p)));
        }
        if let Some(r) = &check.results {
            out.push_str(&format!("results = {}\n", toml_string(r)));
        }
        if let Some(f) = check.format {
            let fmt = match f {
                QaResultFormat::Junit => "junit",
                QaResultFormat::Tap => "tap",
            };
            out.push_str(&format!("format = \"{fmt}\"\n"));
        }
    }
    out
}

/// The Onboarding Report markdown: the title, the detected stacks by
/// project directory, the existing CI and compose files, the proposed
/// checks (name, path, command, and each check's probe status —
/// `not probed` until the L18b dry-run probe runs it), the Day-0
/// baseline line (only when `baseline_path` is set, directly after the
/// proposed-checks table), and the recommended profile with its
/// one-line reason. Stable output.
fn onboarding_report(
    scan: &crate::readiness::OnboardingScan,
    checks: &[QaCheck],
    profile: &str,
    statuses: &[&str],
    baseline_path: Option<&Path>,
) -> String {
    let mut out = String::new();
    out.push_str("# Onboarding Report\n\n");
    out.push_str("## Projects\n\n");
    if scan.projects.is_empty() {
        out.push_str("No project directories were detected.\n");
    } else {
        for p in &scan.projects {
            out.push_str(&format!("- `{}`: {}\n", p.path, p.stacks.join(", ")));
        }
    }
    out.push_str("\n## Existing CI\n\n");
    if scan.ci_files.is_empty() {
        out.push_str("None found.\n");
    } else {
        for f in &scan.ci_files {
            out.push_str(&format!("- `{f}`\n"));
        }
    }
    out.push_str("\n## Compose files\n\n");
    if scan.compose_files.is_empty() {
        out.push_str("None found.\n");
    } else {
        for f in &scan.compose_files {
            out.push_str(&format!("- `{f}`\n"));
        }
    }
    out.push_str("\n## Proposed checks\n\n");
    if checks.is_empty() {
        out.push_str("No checks were proposed.\n");
    } else {
        out.push_str("| name | path | command | status |\n");
        out.push_str("|---|---|---|---|\n");
        for (c, status) in checks.iter().zip(statuses) {
            out.push_str(&format!(
                "| {} | {} | {} | {status} |\n",
                c.name,
                c.path.as_deref().unwrap_or("."),
                c.command.join(" ")
            ));
        }
    }
    if let Some(baseline) = baseline_path {
        out.push_str(&format!("\nDay-0 baseline: {}\n", baseline.display()));
    }
    out.push_str("\n## Recommended profile\n\n");
    out.push_str(&format!("`{profile}`: {}\n", profile_reason(scan, checks)));
    out
}

/// Propose the onboarding for the repo at `root`: the scan, the
/// proposed path-scoped `[[qa.checks]]` (the operator's checks,
/// unchanged, when `cfg.qa.checks` is non-empty), the recommended
/// profile, the proposed `fabricate.toml` text and the Onboarding Report
/// markdown. Pure: it reads the repo and writes nothing.
pub fn propose_onboarding(root: &Path, cfg: &crate::config::Config) -> OnboardingProposal {
    let scan = crate::readiness::scan_onboarding(root);
    let checks = if cfg.qa.checks.is_empty() {
        propose_onboarding_checks(&scan, root, cfg)
    } else {
        cfg.qa.checks.clone()
    };
    let profile = recommend_profile(&scan, &checks);
    let toml_text = propose_onboarding_toml(profile, &checks);
    let report = onboarding_report(
        &scan,
        &checks,
        profile,
        &vec!["not probed"; checks.len()],
        None,
    );
    OnboardingProposal {
        scan,
        checks,
        profile: profile.to_owned(),
        toml_text,
        report,
    }
}

/// The minimal drop-in `fabricate.toml` for the repo at `root`
/// (specs/qa-init-config.md, GH-119): the `[factory]` placeholders, a
/// `[qa]` section with `enabled = true` and `mode = "qa-only"`, and one
/// `[[qa.checks]]` per [`propose_checks`] proposal, rendered by
/// [`propose_onboarding_toml`] with the `qa-only` profile. Pure: it
/// reads the repo and writes nothing. The returned text loads with
/// [`crate::config::Config::load_resolved`] as a `qa-only` config whose
/// checks are exactly the proposed ones.
pub fn init_config(root: &Path) -> String {
    // The minimal config `propose_checks` needs: a `[factory]` with a
    // name and state root and no operator checks, so the proposed
    // checks are the detected ones.
    let cfg = crate::config::Config::from_toml_str(
        "[factory]\nname = \"onboarding\"\nstate_root = \"state\"\n",
    )
    .expect("the minimal config is always valid");
    let checks = propose_checks(root, &cfg);
    propose_onboarding_toml("qa-only", &checks)
}

// ----------------------------------------------------------------------
// The repo onboarding probe (specs/repo-onboarding-probe.md, GH-102,
// L18b): the live dry-run probe. Take the L18a onboarding proposal for
// the git repo at `root`, check its HEAD out into a detached scratch
// worktree, run every proposed check there (honouring each check's
// `path`, running all of them rather than stopping at the first
// failure), mark each check `verified`, `unverified` or `failed`, write
// the Day-0 baseline snapshot atomically to
// `<state_root>/onboarding/baseline.json`, render the Onboarding Report
// with each check's probe status, and remove the scratch worktree,
// leaving the repo's working tree, branch and HEAD unchanged. The
// `fabricated onboard` CLI and the Onboarding PR are L18c. No timers
// (docs/RULES.md §1): the check timeout lives in `run_watched`'s
// separate watchdog process.

/// The probe status of a proposed check that exited 0.
pub const PROBE_VERIFIED: &str = "verified";
/// The probe status of a proposed check that failed and is
/// env/secret-bound.
pub const PROBE_UNVERIFIED: &str = "unverified";
/// The probe status of any other failed proposed check.
pub const PROBE_FAILED: &str = "failed";

/// One proposed check as probed by [`probe_onboarding`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProbeCheck {
    /// The check's name.
    pub name: String,
    /// The check's `path`, when scoped; `None` for the repo root.
    pub path: Option<String>,
    /// The check's command and its arguments.
    pub command: Vec<String>,
    /// `verified`, `unverified` or `failed`.
    pub status: String,
    /// The check's exit code; `None` when it was killed after the
    /// timeout, could not start, or its `path` was missing.
    pub exit_code: Option<i32>,
    /// The check's combined stdout+stderr, scrubbed of every secret, at
    /// most the last 3 KB.
    pub excerpt: String,
    /// The matched env/secret reason, when the status is `unverified`.
    pub reason: Option<String>,
}

/// The onboarding probe result: the probed commit, the probed checks in
/// proposal order, and the Onboarding Report with each check's probe
/// status in place of `not probed` and the Day-0 baseline line after
/// the proposed-checks table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OnboardingProbe {
    /// The full SHA of the commit the probe checked out (the repo's
    /// HEAD).
    pub commit: String,
    /// One entry per proposed check, in proposal order.
    pub checks: Vec<ProbeCheck>,
    /// The Onboarding Report markdown with each check's probe status.
    pub report: String,
}

/// The env/secret markers that mark a failed check as `unverified`
/// rather than `failed`: the lower-cased scrubbed output carrying any of
/// them means the failure is the environment's (a missing variable,
/// secret, credential or network), not the code's.
const ENV_BOUND_MARKERS: &[&str] = &[
    "environment variable",
    "env var",
    "not set",
    "missing env",
    "missing secret",
    "secret",
    "credential",
    "unauthorized",
    "authentication",
    "api key",
    "api_key",
    "token",
    "econnrefused",
    "connection refused",
    "could not resolve host",
    "network is unreachable",
    "command not found",
    "no such file or directory",
    "cannot find module",
    "modulenotfounderror",
    "is not recognized",
];

/// The reason a failed check is env/secret-bound (`unverified`):
/// `Some` when `cannot_start` carries the reason of a command that could
/// not start because the program was not found (the reason text carries
/// `No such file or directory` or `os error 2`, case-insensitive), or
/// the lower-cased `output` contains one of [`ENV_BOUND_MARKERS`] (the
/// first match, in marker order); `None` otherwise (a plain `failed`,
/// including a command that could not start for any other reason).
fn env_bound_reason(output: &str, cannot_start: Option<&str>) -> Option<String> {
    if let Some(reason) = cannot_start {
        let lower = reason.to_lowercase();
        return (lower.contains("no such file or directory") || lower.contains("os error 2"))
            .then(|| "the command could not start: the program was not found".to_owned());
    }
    let lower = output.to_lowercase();
    ENV_BOUND_MARKERS
        .iter()
        .copied()
        .find(|m| lower.contains(*m))
        .map(|m| m.to_owned())
}

/// Run one check in `scratch`, honouring its `path`: a `path` other
/// than `"."` runs in `<scratch>/<path>`, and a path missing from the
/// worktree is reported with `ran = false` and an excerpt naming the
/// missing path. Otherwise the command runs via
/// [`crate::worker::run_watched_env`] (stdin closed, under the deploy
/// hook's watchdog process, with each `(key, value)` of `env` set on
/// the child) with `cfg.deploy.timeout_secs()`. Returns
/// `(ran, exit_code, scrubbed, cannot_start)`: `exit_code` is the
/// command's exit code (`None` when it was killed after the timeout or
/// could not start), `scrubbed` is the combined stdout+stderr scrubbed
/// of every secret (the generated missing-path excerpt when `ran` is
/// false), and `cannot_start` carries the spawn error's reason when the
/// command could not start.
fn run_check(
    cfg: &crate::config::Config,
    scratch: &Path,
    name: &str,
    path: &Option<String>,
    command: &[String],
    env: &[(String, String)],
) -> (bool, Option<i32>, String, Option<String>) {
    // The check's working directory: its `path` under the scratch
    // worktree, or the worktree itself. A path missing from the
    // worktree fails the check, naming the missing path.
    let check_dir = match path.as_deref() {
        Some(p) if !p.is_empty() && p != "." => scratch.join(p),
        _ => scratch.to_path_buf(),
    };
    if !check_dir.is_dir() {
        let excerpt = format!(
            "check `{name}`: path `{}` does not exist in the worktree",
            path.as_deref().unwrap_or(".")
        );
        return (false, None, excerpt, None);
    }
    let (exit_code, text, cannot_start) =
        match crate::worker::run_watched_env(command, &check_dir, cfg.deploy.timeout_secs(), env) {
            crate::worker::WatchedOutcome::Done { exit_code, output }
            | crate::worker::WatchedOutcome::Failed { exit_code, output } => (
                Some(i32::try_from(exit_code).unwrap_or(i32::MAX)),
                output,
                None,
            ),
            crate::worker::WatchedOutcome::TimedOut { output } => {
                (None, format!("{output}killed after the timeout"), None)
            }
            crate::worker::WatchedOutcome::CannotStart { reason } => {
                (None, format!("cannot start: {reason}"), Some(reason))
            }
        };
    (
        true,
        exit_code,
        crate::worker::scrub_secrets(cfg, &text),
        cannot_start,
    )
}

/// The Day-0 baseline snapshot at `<state_root>/onboarding/baseline.json`:
/// the probed commit, the recommended profile and one entry per probed
/// check.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Day0Baseline {
    /// The full SHA of the commit the probe checked out.
    commit: String,
    /// The recommended profile.
    profile: String,
    /// One entry per probed check, in proposal order.
    checks: Vec<BaselineCheck>,
}

/// One probed check in the Day-0 baseline.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct BaselineCheck {
    name: String,
    path: Option<String>,
    command: Vec<String>,
    status: String,
    exit_code: Option<i32>,
    excerpt: String,
}

/// Remove the probe's scratch worktree when dropped: `git worktree
/// remove --force` + `git worktree prune`, so the probe never leaves the
/// scratch worktree behind, on success or on failure.
struct ScratchGuard<'a> {
    cfg: &'a crate::config::Config,
    root: &'a Path,
    scratch: String,
}

impl Drop for ScratchGuard<'_> {
    fn drop(&mut self) {
        crate::worker::git_in(
            self.cfg,
            self.root,
            &["worktree", "remove", "--force", &self.scratch],
        );
        crate::worker::git_in(self.cfg, self.root, &["worktree", "prune"]);
    }
}

/// Probe the onboarding for the git repo at `root`: take the L18a
/// proposal ([`propose_onboarding`]), resolve the repo's HEAD
/// (`git rev-parse --verify HEAD^{commit}`) and check it out detached
/// into the scratch worktree `<worktrees root>/onboard-probe` (a stale
/// worktree of that name is removed first), run every proposed check in
/// proposal order in the scratch worktree — each with its `path`
/// honoured, all of them rather than stopping at the first failure —
/// and classify each: `verified` (exit 0), `unverified` (failed and
/// env/secret-bound, per [`env_bound_reason`], with the matched reason
/// stored), `failed` (any other failure). The Day-0 baseline — the
/// probed commit, the recommended profile and one entry per check with
/// name, path, command, status, exit_code and the scrubbed excerpt — is
/// written atomically to `<state_root>/onboarding/baseline.json`, the
/// Onboarding Report is rendered with each check's probe status in
/// place of `not probed` and the Day-0 baseline line after the
/// proposed-checks table, and the scratch worktree is removed (also on
/// failure), so the repo's working tree, branch and HEAD are unchanged.
///
/// A git-level failure (an unresolvable HEAD, a `worktree add` failure)
/// returns `Err` naming the reason and writes no baseline.
pub fn probe_onboarding(
    cfg: &crate::config::Config,
    root: &Path,
) -> Result<OnboardingProbe, String> {
    let proposal = propose_onboarding(root, cfg);

    // The repo's HEAD, resolved in the repo.
    let (ok, out) = crate::worker::git_in(cfg, root, &["rev-parse", "--verify", "HEAD^{commit}"]);
    if !ok {
        return Err(format!(
            "cannot resolve HEAD in {}: {}",
            root.display(),
            out.trim()
        ));
    }
    let sha = out.trim().to_owned();

    // The detached scratch worktree: create the worktrees root (nothing
    // on this path creates it, and `git worktree add` does not create
    // missing parents), remove a stale worktree of that name first, and
    // add the probe worktree.
    let scratch = cfg.worktrees_root().join("onboard-probe");
    if let Err(e) = std::fs::create_dir_all(cfg.worktrees_root()) {
        return Err(format!(
            "cannot create {}: {e}",
            cfg.worktrees_root().display()
        ));
    }
    if scratch.exists() {
        let stale = scratch.display().to_string();
        crate::worker::git_in(cfg, root, &["worktree", "remove", "--force", &stale]);
        crate::worker::git_in(cfg, root, &["worktree", "prune"]);
        if scratch.exists() {
            // A leftover directory no longer registered as a worktree.
            if let Err(e) = std::fs::remove_dir_all(&scratch) {
                return Err(format!("cannot remove the stale worktree {stale}: {e}"));
            }
        }
    }
    let scratch_path = scratch.display().to_string();
    let add = [
        "worktree",
        "add",
        "--detach",
        scratch_path.as_str(),
        sha.as_str(),
    ];
    let (ok, out) = crate::worker::git_in(cfg, root, &add);
    if !ok {
        return Err(format!("worktree add failed: {}", out.trim()));
    }
    // The scratch worktree is removed when the guard drops, on success
    // or on failure: the repo's working tree, branch and HEAD stay
    // unchanged.
    let _guard = ScratchGuard {
        cfg,
        root,
        scratch: scratch_path,
    };

    // Every proposed check, in proposal order, in the scratch worktree —
    // each with its `path` honoured, all of them rather than stopping at
    // the first failure.
    let mut checks = Vec::new();
    for check in &proposal.checks {
        let (ran, exit_code, scrubbed, cannot_start) =
            run_check(cfg, &scratch, &check.name, &check.path, &check.command, &[]);
        let excerpt = crate::worker::tail_3kb(&scrubbed).to_owned();
        let (status, reason) = if !ran {
            (PROBE_FAILED, None)
        } else if exit_code == Some(0) {
            (PROBE_VERIFIED, None)
        } else {
            match env_bound_reason(&scrubbed, cannot_start.as_deref()) {
                Some(reason) => (PROBE_UNVERIFIED, Some(reason)),
                None => (PROBE_FAILED, None),
            }
        };
        checks.push(ProbeCheck {
            name: check.name.clone(),
            path: check.path.clone(),
            command: check.command.clone(),
            status: status.to_owned(),
            exit_code,
            excerpt,
            reason,
        });
    }

    // The Day-0 baseline, written atomically.
    let baseline_dir = cfg.factory.state_root.join("onboarding");
    std::fs::create_dir_all(&baseline_dir)
        .map_err(|e| format!("cannot create {}: {e}", baseline_dir.display()))?;
    let baseline = Day0Baseline {
        commit: sha.clone(),
        profile: proposal.profile.clone(),
        checks: checks
            .iter()
            .map(|c| BaselineCheck {
                name: c.name.clone(),
                path: c.path.clone(),
                command: c.command.clone(),
                status: c.status.clone(),
                exit_code: c.exit_code,
                excerpt: c.excerpt.clone(),
            })
            .collect(),
    };
    let baseline_path = baseline_dir.join("baseline.json");
    atomic::write_json_atomic(&baseline_path, &baseline).map_err(|e| {
        format!(
            "cannot write the Day-0 baseline {}: {e}",
            baseline_path.display()
        )
    })?;

    // The Onboarding Report with each check's probe status in place of
    // `not probed`, and the Day-0 baseline line after the
    // proposed-checks table.
    let statuses: Vec<&str> = checks.iter().map(|c| c.status.as_str()).collect();
    let report = onboarding_report(
        &proposal.scan,
        &proposal.checks,
        &proposal.profile,
        &statuses,
        Some(&baseline_path),
    );

    Ok(OnboardingProbe {
        commit: sha,
        checks,
        report,
    })
}

// ----------------------------------------------------------------------
// The Onboarding PR (specs/repo-onboarding-cli.md, GH-104, L18c):
// commit the Onboarding Report and the proposed config on a new branch
// built in a scratch worktree, push only that branch, and open (or
// reuse) the Onboarding PR through the forge — never touching the
// repo's working tree, current branch, HEAD or the base branch. No
// timers (docs/RULES.md §1).

/// The Onboarding PR: the branch it lives on, its URL, its number
/// (when the forge gave one) and whether an already open PR was reused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OnboardingPr {
    /// The branch the report and the proposed config were committed on.
    pub branch: String,
    /// The pull request's URL.
    pub url: String,
    /// The pull request's number, when the forge reported one.
    pub number: Option<u64>,
    /// True when an already open PR from `branch` was reused.
    pub reused: bool,
}

/// Open the Onboarding PR for the git repo at `root`:
///
/// 1. `[repo]` must be configured (the forge's owner and name); the
///    base branch is `cfg.merge.base()` and the remote `cfg.merge.remote()`.
/// 2. `branch` must not equal the base branch and must not exist
///    locally (`refs/heads/<branch>`) or on the remote (`git
///    ls-remote --heads <remote> <branch>`): it is never rewritten or
///    force-pushed.
/// 3. A scratch worktree `<worktrees root>/onboard-pr` is added on a
///    new `branch` at `probe.commit` (a stale worktree at that path is
///    removed first); every file write and the commit happen only
///    there.
/// 4. `ONBOARDING.md` carries `probe.report`, and the proposed config
///    is written as `fabricate.toml` — or
///    `fabricate.onboarding.toml` when the commit already has a
///    `fabricate.toml`, which is never overwritten.
/// 5. The commit is made under the configured `[merge]` author (as
///    [`crate::worker::git_in`] applies it) and only `branch` is
///    pushed to the remote, never the base branch.
/// 6. The PR is opened through [`crate::forge::forge_for`]: an open PR
///    from `branch` is reused (`reused = true`), otherwise one is
///    opened with head `branch`, base the base branch, title
///    `Onboard with Fabricate` and body `probe.report`.
/// 7. The scratch worktree is removed (on success and on failure),
///    leaving the repo's working tree, current branch and HEAD and the
///    base branch (locally and on the remote) unchanged.
///
/// Any git or forge failure returns `Err` naming the reason.
pub fn open_onboarding_pr(
    cfg: &crate::config::Config,
    root: &Path,
    probe: &OnboardingProbe,
    proposed_toml: &str,
    branch: &str,
) -> Result<OnboardingPr, String> {
    // The forge's owner and name come from `[repo]`.
    let repo = cfg.repo.as_ref().ok_or_else(|| {
        "no [repo] is configured: the Onboarding PR needs the forge's owner and name".to_owned()
    })?;
    let base = cfg.merge.base();
    let remote = cfg.merge.remote();

    // The branch must not be the base branch and must not exist: it is
    // never rewritten or force-pushed.
    if branch == base {
        return Err(format!(
            "`{branch}` is the base branch; the Onboarding PR needs a different branch"
        ));
    }
    let (ok, _out) = crate::worker::git_in(
        cfg,
        root,
        &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
    );
    if ok {
        return Err(format!(
            "branch `{branch}` already exists locally; it is never rewritten"
        ));
    }
    let (ok, out) = crate::worker::git_in(cfg, root, &["ls-remote", "--heads", remote, branch]);
    if ok && !out.trim().is_empty() {
        return Err(format!(
            "branch `{branch}` already exists on `{remote}`; it is never rewritten"
        ));
    }

    // The scratch worktree on the new branch at the probed commit:
    // create the worktrees root (nothing on this path creates it, and
    // `git worktree add` does not create missing parents), remove a
    // stale worktree at that path first, and add the worktree.
    let scratch = cfg.worktrees_root().join("onboard-pr");
    if let Err(e) = std::fs::create_dir_all(cfg.worktrees_root()) {
        return Err(format!(
            "cannot create {}: {e}",
            cfg.worktrees_root().display()
        ));
    }
    if scratch.exists() {
        let stale = scratch.display().to_string();
        crate::worker::git_in(cfg, root, &["worktree", "remove", "--force", &stale]);
        crate::worker::git_in(cfg, root, &["worktree", "prune"]);
        if scratch.exists() {
            // A leftover directory no longer registered as a worktree.
            if let Err(e) = std::fs::remove_dir_all(&scratch) {
                return Err(format!("cannot remove the stale worktree {stale}: {e}"));
            }
        }
    }
    let scratch_path = scratch.display().to_string();
    let add = [
        "worktree",
        "add",
        "-b",
        branch,
        scratch_path.as_str(),
        probe.commit.as_str(),
    ];
    let (ok, out) = crate::worker::git_in(cfg, root, &add);
    if !ok {
        return Err(format!("worktree add failed: {}", out.trim()));
    }
    // The scratch worktree is removed when the guard drops, on success
    // or on failure: the repo's working tree, current branch and HEAD
    // stay unchanged.
    let _guard = ScratchGuard {
        cfg,
        root,
        scratch: scratch_path,
    };

    // The report and the proposed config, written only in the scratch
    // worktree. An existing fabricate.toml is never overwritten: the
    // proposal goes to fabricate.onboarding.toml instead.
    let toml_name = if scratch.join("fabricate.toml").exists() {
        "fabricate.onboarding.toml"
    } else {
        "fabricate.toml"
    };
    std::fs::write(scratch.join("ONBOARDING.md"), &probe.report)
        .map_err(|e| format!("cannot write ONBOARDING.md in the worktree: {e}"))?;
    std::fs::write(scratch.join(toml_name), proposed_toml)
        .map_err(|e| format!("cannot write {toml_name} in the worktree: {e}"))?;
    let (ok, out) = crate::worker::git_in(cfg, &scratch, &["add", "ONBOARDING.md", toml_name]);
    if !ok {
        return Err(format!("git add failed: {}", out.trim()));
    }
    let (ok, out) = crate::worker::git_in(
        cfg,
        &scratch,
        &[
            "commit",
            "-m",
            "Onboard with Fabricate: Day-0 baseline and proposed QA checks",
        ],
    );
    if !ok {
        return Err(format!("commit failed: {}", out.trim()));
    }

    // Push only the branch, never the base branch.
    let (ok, out) = crate::worker::git_in(
        cfg,
        root,
        &[
            "push",
            remote,
            &format!("refs/heads/{branch}:refs/heads/{branch}"),
        ],
    );
    if !ok {
        return Err(format!("push {branch} failed: {}", out.trim()));
    }

    // The PR through the forge: reuse an open one from `branch`, else
    // open one against the base branch.
    let forge = crate::forge::forge_for(cfg).map_err(|e| e.to_string())?;
    let repo_ref = crate::forge::RepoRef {
        owner: repo.owner.clone(),
        name: repo.name.clone(),
    };
    match forge
        .find_open(&repo_ref, branch)
        .map_err(|e| e.to_string())?
    {
        Some(pr) => Ok(OnboardingPr {
            branch: branch.to_owned(),
            url: pr.url,
            number: pr.number,
            reused: true,
        }),
        None => {
            let pr = forge
                .open(&crate::forge::PullRequestSpec {
                    repo: repo_ref,
                    head: branch.to_owned(),
                    base: base.to_owned(),
                    title: "Onboard with Fabricate".to_owned(),
                    body: probe.report.clone(),
                })
                .map_err(|e| e.to_string())?;
            Ok(OnboardingPr {
                branch: branch.to_owned(),
                url: pr.url,
                number: pr.number,
                reused: false,
            })
        }
    }
}

// ----------------------------------------------------------------------
// The local CI runner (specs/qa-local-ci-runner.md, GH-95): when the
// `[repo] checkout` is a git repository, the qa stage runs every started
// `ci` run to completion. Each run checks the record's `ref` out into a
// detached scratch worktree, applies the record's patch, runs the checks
// under the deploy hook's watchdog process, stores the result on the
// record and its sharers, emits `qa.finished` directly to the inbox, and
// removes the scratch worktree. No timers, no polling (docs/RULES.md
// §1, §5).

/// Run every started `ci`, `impact`, `testgen`, `deps`, `fuzz`, `eval`,
/// `browser` or `grinder` run to completion.
/// No-op when `cfg.repo` has no `checkout` or `<checkout>/.git` is
/// missing (today's behaviour); otherwise a progress-bounded loop (no
/// timers) that finds every record with `state = running`, no
/// `shared_with`, and `"ci"`, `"impact"`, `"testgen"`, `"deps"`,
/// `"fuzz"`, `"eval"`, `"browser"` or `"grinder"` in `jobs` (the
/// remaining background jobs are later slices and are left running),
/// runs each,
/// then re-runs [`schedule_qa`] with
/// the same lane-slot budget the qa stage uses so freed slots start
/// waiting records, repeating until no runnable record is left.
///
/// Per run: the record's `ref` is resolved in the checkout
/// (`git rev-parse --verify "<ref>^{commit}"`; a record with no `ref`,
/// patch-only, uses `HEAD`) and checked out into a detached scratch
/// worktree at `<worktrees root>/qa-<request_id>`; the record's patch is
/// applied with `git apply` when present; the checks run in order — the
/// `[[qa.checks]]` list (else [`propose_checks`] for the scratch
/// worktree), then the `command`-kind checks from `[[gates.checks]]`
/// when that section is configured (the built-in default gate checks
/// need a ticket spec and are not run; other gate kinds are skipped) —
/// each as argv with stdin closed and stdout+stderr captured, under the
/// deploy hook's watchdog process, stopping at the first failing check
/// (a non-zero exit or a command that cannot start fails; exit 0
/// passes; a check killed by a signal fails with an excerpt saying it
/// was killed after the timeout). A check with a `path` runs with its
/// working directory at `<scratch worktree>/<path>`; a path missing
/// from the worktree fails the check with an excerpt naming the missing
/// path. With no checks at all the run fails with an excerpt saying no
/// checks are configured or detected. The result is stored atomically on the record
/// — `state` `passed`/`failed`, `verdict`, `commit`, `checks`,
/// `excerpt` (absent on pass), `slot` cleared — and on every record
/// whose `shared_with` is the run's `request_id`, so duplicates share one
/// result. [`QA_FINISHED`] is emitted directly to the inbox once per
/// finished run (shared records get none) with `request_id`, `verdict`,
/// `commit`, `mode`, and `excerpt` on failure, and — for a run whose
/// record has `request.mode == QaMode::Land` — [`LAND_PASSED`] (a pass
/// verdict) or [`LAND_FAILED`] (a fail verdict, with the repro `excerpt`)
/// is emitted directly to the inbox too, once per finished run (a
/// `mode=check` run emits neither), and the scratch worktree is removed
/// (also on failure), never touching the checkout's own working tree or
/// current branch. A run-level git failure (an
/// unresolvable `ref`, a `worktree add` failure, or a `git apply`
/// failure) is a `failed` run with an excerpt naming the reason, so the
/// loop always makes progress; only an unexpected I/O error writing a
/// record returns `Err`.
pub fn run_started(cfg: &crate::config::Config) -> Result<(), String> {
    let checkout = match cfg.repo.as_ref().and_then(|r| r.checkout.as_deref()) {
        Some(checkout) if checkout.join(".git").exists() => checkout.to_path_buf(),
        _ => return Ok(()),
    };
    let state_root = &cfg.factory.state_root;
    // The same lane-slot budget the qa stage uses, kept DRY.
    let lane_slots = crate::worker::qa_lane_slots(cfg, state_root);
    loop {
        let records = read_all_records(state_root).map_err(|e| e.to_string())?;
        let runnable: Vec<QaRecord> = records
            .iter()
            .filter(|r| {
                r.state == QaState::Running
                    && r.shared_with.is_none()
                    && r.request.jobs.iter().any(|j| {
                        j == "ci"
                            || j == "impact"
                            || j == "testgen"
                            || j == "deps"
                            || j == "fuzz"
                            || j == "eval"
                            || j == "browser"
                            || j == "grinder"
                    })
            })
            .cloned()
            .collect();
        if runnable.is_empty() {
            return Ok(());
        }
        for rec in &runnable {
            run_one(cfg, &checkout, rec)?;
        }
        // The runs freed their slots: re-run the scheduler so waiting
        // records start now.
        schedule_qa(state_root, &cfg.qa, lane_slots).map_err(|e| e.to_string())?;
    }
}

/// The deps job's findings (specs/qa-deps-job.md, GH-108): one
/// `finding` per line of the scrubbed output whose trimmed text
/// contains `advisory` (ASCII case-insensitive) or an advisory id of
/// the form `RUSTSEC-YYYY-NNNN`, in output order, duplicates kept once
/// (the first occurrence); `[]` when no line matches.
fn parse_deps_findings(scrubbed: &str) -> Vec<QaDepsFinding> {
    let mut seen = std::collections::HashSet::new();
    scrubbed
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter(|line| is_advisory_line(line))
        .filter(|line| seen.insert(line.to_owned()))
        .map(|line| QaDepsFinding {
            status: "finding".to_owned(),
            message: Some(line.to_owned()),
            reason: None,
        })
        .collect()
}

/// Whether a trimmed line of the deps output names an advisory: it
/// contains `advisory` (ASCII case-insensitive) or an advisory id of
/// the form `RUSTSEC-YYYY-NNNN`.
fn is_advisory_line(line: &str) -> bool {
    line.to_ascii_lowercase().contains("advisory") || rustsec_id_in(line)
}

/// Whether `line` carries an advisory id of the form `RUSTSEC-YYYY-NNNN`
/// (`RUSTSEC-`, four ASCII digits, a dash, four ASCII digits).
fn rustsec_id_in(line: &str) -> bool {
    const MARKER: &[u8] = b"RUSTSEC-";
    const ID_LEN: usize = MARKER.len() + 9; // four digits, a dash, four digits
    let bytes = line.as_bytes();
    if bytes.len() < ID_LEN {
        return false;
    }
    (0..=bytes.len() - ID_LEN).any(|i| {
        &bytes[i..i + MARKER.len()] == MARKER
            && bytes[i + MARKER.len()..i + MARKER.len() + 4]
                .iter()
                .all(u8::is_ascii_digit)
            && bytes[i + MARKER.len() + 4] == b'-'
            && bytes[i + MARKER.len() + 5..i + ID_LEN]
                .iter()
                .all(u8::is_ascii_digit)
    })
}

/// Run the fuzz job (specs/qa-fuzz-job.md, GH-111): `[qa] fuzz_cmd` in
/// `scratch` with every `{fuzz_runs}` placeholder replaced by the
/// decimal `[qa] fuzz_runs` (and, when no argument contains the
/// placeholder, the decimal run count appended as one extra final
/// argument), through the check runner so the command runs under the
/// deploy hook's watchdog process and its output is scrubbed of every
/// secret. An empty `fuzz_cmd` stores a `skipped` result with reason
/// `no fuzz_cmd configured`; a tool that cannot start stores `skipped`
/// with reason `missing tool: <fuzz_cmd[0]>`; a command that did not
/// run for any other reason stores `skipped` with the runner's reason.
/// Exit 0 stores `{"status": "pass", "runs": <fuzz_runs>}`. Any other
/// outcome (a non-zero exit or a kill) is a crash: the crash input —
/// the contents of the file `crash-input` in the scratch worktree root
/// when that file exists, otherwise the scrubbed combined stdout+stderr
/// of the fuzzer — is saved to
/// `<state_root>/state/qa/<request_id>/crash-input`, and the repro test
/// `repro-test.md` (the request id, the commit SHA, the argv that ran
/// space-joined, the crash input path, and the scrubbed fuzzer output
/// tail) is saved beside it, with the repro test path returned for the
/// record's `repro_tests`. An I/O error writing an artifact stores
/// `skipped` with reason `cannot write artifact: <error>` instead (no
/// repro tests), so the run always finishes.
fn run_fuzz_job(
    cfg: &crate::config::Config,
    scratch: &Path,
    rec: &QaRecord,
    sha: &str,
    env: &[(String, String)],
) -> (QaFuzzResult, Option<Vec<String>>) {
    let runs = cfg.qa.fuzz_runs();
    if cfg.qa.fuzz_cmd.is_empty() {
        return (
            QaFuzzResult {
                status: "skipped".to_owned(),
                runs: None,
                reason: Some("no fuzz_cmd configured".to_owned()),
                crash_input: None,
            },
            None,
        );
    }
    // The command: every `{fuzz_runs}` placeholder replaced by the
    // decimal run count; when no argument carries the placeholder, the
    // decimal run count is appended as one extra final argument.
    let runs_arg = runs.to_string();
    let mut cmd: Vec<String> = cfg
        .qa
        .fuzz_cmd
        .iter()
        .map(|arg| arg.replace("{fuzz_runs}", &runs_arg))
        .collect();
    if !cfg
        .qa
        .fuzz_cmd
        .iter()
        .any(|arg| arg.contains("{fuzz_runs}"))
    {
        cmd.push(runs_arg);
    }
    let (ran, exit_code, scrubbed, cannot_start) =
        run_check(cfg, scratch, "fuzz", &None, &cmd, env);
    if cannot_start.is_some() {
        return (
            QaFuzzResult {
                status: "skipped".to_owned(),
                runs: None,
                reason: Some(format!("missing tool: {}", cfg.qa.fuzz_cmd[0])),
                crash_input: None,
            },
            None,
        );
    }
    if !ran {
        // The command did not run for a reason other than cannot-start:
        // skip with the runner's reason.
        return (
            QaFuzzResult {
                status: "skipped".to_owned(),
                runs: None,
                reason: Some(scrubbed),
                crash_input: None,
            },
            None,
        );
    }
    if exit_code == Some(0) {
        return (
            QaFuzzResult {
                status: "pass".to_owned(),
                runs: Some(runs),
                reason: None,
                crash_input: None,
            },
            None,
        );
    }
    // A crash: a non-zero exit or a kill.
    let artifacts_dir = cfg
        .factory
        .state_root
        .join("state")
        .join("qa")
        .join(&rec.request_id);
    let crash_input_path = artifacts_dir.join("crash-input");
    let repro_test_path = artifacts_dir.join("repro-test.md");
    // The crash input: the contents of the file `crash-input` in the
    // scratch worktree root when that file exists, otherwise the
    // scrubbed combined stdout+stderr of the fuzzer.
    let crash_input = match std::fs::read(scratch.join("crash-input")) {
        Ok(bytes) => bytes,
        Err(_) => scrubbed.as_bytes().to_vec(),
    };
    let repro = format!(
        "# Fuzz repro test\n\n- request: {}\n- commit: {}\n- command: {}\n- crash input: {}\n\n## Fuzzer output\n\n{}\n",
        rec.request_id,
        sha,
        cmd.join(" "),
        crash_input_path.display(),
        crate::worker::tail_3kb(&scrubbed),
    );
    if let Err(e) = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(&artifacts_dir)?;
        std::fs::write(&crash_input_path, crash_input)?;
        std::fs::write(&repro_test_path, repro)?;
        Ok(())
    })() {
        return (
            QaFuzzResult {
                status: "skipped".to_owned(),
                runs: None,
                reason: Some(format!("cannot write artifact: {e}")),
                crash_input: None,
            },
            None,
        );
    }
    (
        QaFuzzResult {
            status: "crash".to_owned(),
            runs: Some(runs),
            reason: None,
            crash_input: Some(crash_input_path.display().to_string()),
        },
        Some(vec![repro_test_path.display().to_string()]),
    )
}

/// Run the testgen job (specs/qa-testgen-job.md, GH-113): `[qa]
/// testgen` in `scratch` with the record's changed files (the
/// impact job's changed-file rule) appended as extra arguments, through
/// the check runner so the command runs under the deploy hook's
/// watchdog process and its output is scrubbed of every secret. On
/// exit 0 the command's scrubbed stdout is saved as the proposed tests
/// at `<state_root>/state/qa/<request_id>/proposed-tests.md` —
/// artifacts only, never written into the checkout or committed — and
/// the result is `{"status": "proposed", "artifact": <that path>,
/// "changed_files": [...]}`. An empty `testgen` stores a `skipped`
/// result with reason `no testgen configured`; a tool that cannot
/// start stores `skipped` with reason `missing tool: <testgen[0]>`; a
/// command that did not run for any other reason stores `skipped` with
/// the runner's reason; a non-zero exit or a kill stores `skipped`
/// with reason `testgen failed` (no proposed tests artifact is
/// written); and an I/O error writing the artifact stores `skipped`
/// with reason `cannot write artifact: <error>`. None of these fails
/// the run, and testgen never changes the verdict.
fn run_testgen_job(
    cfg: &crate::config::Config,
    scratch: &Path,
    rec: &QaRecord,
    changed: &[String],
    env: &[(String, String)],
) -> QaTestgenResult {
    if cfg.qa.testgen.is_empty() {
        return QaTestgenResult {
            status: "skipped".to_owned(),
            artifact: None,
            changed_files: None,
            reason: Some("no testgen configured".to_owned()),
        };
    }
    // The command: `[qa] testgen` with the record's changed files
    // appended as extra arguments.
    let mut cmd = cfg.qa.testgen.clone();
    cmd.extend(changed.iter().cloned());
    let (ran, exit_code, scrubbed, cannot_start) =
        run_check(cfg, scratch, "testgen", &None, &cmd, env);
    if cannot_start.is_some() {
        return QaTestgenResult {
            status: "skipped".to_owned(),
            artifact: None,
            changed_files: None,
            reason: Some(format!("missing tool: {}", cfg.qa.testgen[0])),
        };
    }
    if !ran {
        // The command did not run for a reason other than cannot-start:
        // skip with the runner's reason.
        return QaTestgenResult {
            status: "skipped".to_owned(),
            artifact: None,
            changed_files: None,
            reason: Some(scrubbed),
        };
    }
    if exit_code != Some(0) {
        // A non-zero exit or a kill: skip with reason `testgen failed`;
        // no proposed tests artifact is written.
        return QaTestgenResult {
            status: "skipped".to_owned(),
            artifact: None,
            changed_files: None,
            reason: Some("testgen failed".to_owned()),
        };
    }
    // Exit 0: save the command's scrubbed stdout as the proposed tests
    // at the artifact path. Artifacts only: the checkout is never
    // written and nothing is committed.
    let artifacts_dir = cfg
        .factory
        .state_root
        .join("state")
        .join("qa")
        .join(&rec.request_id);
    let artifact_path = artifacts_dir.join("proposed-tests.md");
    if let Err(e) = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(&artifacts_dir)?;
        std::fs::write(&artifact_path, &scrubbed)?;
        Ok(())
    })() {
        return QaTestgenResult {
            status: "skipped".to_owned(),
            artifact: None,
            changed_files: None,
            reason: Some(format!("cannot write artifact: {e}")),
        };
    }
    QaTestgenResult {
        status: "proposed".to_owned(),
        artifact: Some(artifact_path.display().to_string()),
        changed_files: Some(changed.to_vec()),
        reason: None,
    }
}

/// [`crate::calibration::run_reviewer_in`] with each `(key, value)` of
/// `env` set on the spawned child (the eval job's slot environment,
/// specs/qa-init-config.md, GH-119): the prompt on its stdin (fed from
/// a thread, as `calibration::run_reviewer_in` does), its stdout back.
/// A missing or failing reviewer is an error that names the command
/// (the same error texts).
fn run_reviewer_in_env(
    reviewer: &[String],
    prompt: &str,
    dir: &Path,
    env: &[(String, String)],
) -> Result<String, String> {
    use std::io::Write;
    let (cmd, args) = reviewer
        .split_first()
        .ok_or("no `[grill] reviewer` is configured")?;
    let mut spawn = std::process::Command::new(cmd);
    spawn.args(args).current_dir(dir);
    for (key, value) in env {
        spawn.env(key, value);
    }
    let mut child = spawn
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run reviewer `{cmd}`: {e}"))?;
    // Feed stdin from a thread, so a reviewer that writes before it has
    // read everything cannot deadlock us.
    let mut stdin = child.stdin.take().expect("piped");
    let body = prompt.to_owned();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(body.as_bytes());
    });
    let out = child
        .wait_with_output()
        .map_err(|e| format!("reviewer `{cmd}` failed: {e}"))?;
    let _ = writer.join();
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!(
            "reviewer `{cmd}` exited with {}: {err}",
            out.status
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Run the eval job (specs/qa-eval-job.md, GH-115): load the sealed
/// calibration set at `[qa] eval_set` (a path relative to the scratch
/// worktree; default
/// `recipes/sbak-assurance/calibration.json`) with
/// `calibration::check_set`, run the configured `[grill] reviewer`
/// once, blind, in the scratch worktree with `calibration::blind_prompt`
/// on its stdin and each `(key, value)` of `env` set on the spawned
/// child ([`run_reviewer_in_env`] feeds stdin, unlike the check
/// runner), keep the verdict lines with
/// `calibration::verdict_lines`, and score them with
/// `calibration::score`. Success stores `{"status": "scored", "set":
/// <eval_set path>, ...}` with the score's fields; a set file that does
/// not exist stores `skipped` with reason `no eval set: <eval_set
/// path>`; an empty `[grill] reviewer` stores `skipped` with reason
/// `no [grill] reviewer configured`; a set that fails `check_set`, a
/// reviewer that cannot start or exits non-zero, or verdicts `score`
/// rejects store `skipped` with the error text as the reason. No skip
/// fails the run, and eval never changes the verdict.
fn run_eval_job(
    cfg: &crate::config::Config,
    scratch: &Path,
    env: &[(String, String)],
) -> QaEvalResult {
    let eval_set = cfg.qa.eval_set();
    let skipped = |reason: String| QaEvalResult {
        status: "skipped".to_owned(),
        set: None,
        seeds: None,
        caught: None,
        missed: None,
        clean: None,
        false_alarms: None,
        fnr: None,
        reason: Some(reason),
    };
    // The set path, relative to the scratch worktree.
    let set_path = scratch.join(eval_set);
    if !set_path.is_file() {
        return skipped(format!("no eval set: {eval_set}"));
    }
    if cfg.grill.reviewer.is_empty() {
        return skipped("no [grill] reviewer configured".to_owned());
    }
    let set = match crate::calibration::check_set(&set_path) {
        Ok(set) => set,
        Err(errors) => return skipped(errors.join("; ")),
    };
    let prompt = crate::calibration::blind_prompt(&set);
    let reply = match run_reviewer_in_env(&cfg.grill.reviewer, &prompt, scratch, env) {
        Ok(reply) => reply,
        Err(e) => return skipped(e),
    };
    let lines = crate::calibration::verdict_lines(&reply);
    let score = match crate::calibration::score(&set, &lines) {
        Ok(score) => score,
        Err(errors) => return skipped(errors.join("; ")),
    };
    QaEvalResult {
        status: "scored".to_owned(),
        set: Some(eval_set.to_owned()),
        seeds: Some(score.seeds),
        caught: Some(score.caught),
        missed: Some(score.missed),
        clean: Some(score.clean),
        false_alarms: Some(score.false_alarms),
        fnr: Some(score.fnr),
        reason: None,
    }
}

/// Run the browser job (specs/qa-browser-job.md, GH-117): every
/// `[[qa.browser]]` suite once, headless, in the scratch worktree, with
/// the suite's settings in its environment (`FABRICATE_QA_BROWSER_SUITE`,
/// `FABRICATE_QA_BROWSERS`, `FABRICATE_QA_VIEWPORTS`,
/// `FABRICATE_QA_VISUAL_DIFF_BASELINE`, `FABRICATE_QA_ARTIFACT_DIR`),
/// the artifact directory
/// `<state_root>/state/qa/<request_id>/browser/<suite name>/` created
/// first so the suite stores its screenshots and traces there, through
/// the watchdog process with `cfg.deploy.timeout_secs()` and the output
/// scrubbed of every secret. After the suite exits, the runner reads
/// `visual-diffs.json` in that directory (a JSON array of
/// `{ "viewport", "browser", "diff_pct", "artifact_url" }`) and lists
/// the other files in it as artifacts. No `[[qa.browser]]` entry
/// returns `{"status": "skipped", "reason": "no [[qa.browser]]
/// configured"}`; a suite whose command cannot start records that suite
/// `skipped` with reason `missing tool: <command[0]>`; a suite that
/// exits non-zero or is killed records that suite `failed`; a
/// `visual-diffs.json` that is not valid records that suite `failed`
/// with reason `invalid visual-diffs.json: <error>`; a missing
/// `visual-diffs.json` means no visual diffs. Every suite that ran lists
/// the other files in its artifact directory (sorted, full paths) as
/// `artifacts`. The job's `status` is `failed` when any suite failed,
/// `skipped` when every suite was skipped, else `ran`; the job's
/// `visual_diffs` is the suites' diffs concatenated in suite order; the
/// job's `reason` is `Some("no [[qa.browser]] configured")` when
/// unconfigured, `Some("missing tool: <command[0]>")` (the first skipped
/// suite's `command[0]`) when every suite was skipped, else `None`.
fn run_browser_job(
    cfg: &crate::config::Config,
    scratch: &Path,
    rec: &QaRecord,
    env: &[(String, String)],
) -> QaBrowserResult {
    if cfg.qa.browser.is_empty() {
        return QaBrowserResult {
            status: "skipped".to_owned(),
            suites: None,
            visual_diffs: None,
            reason: Some("no [[qa.browser]] configured".to_owned()),
        };
    }
    let mut suites: Vec<QaBrowserSuiteResult> = Vec::new();
    for suite in &cfg.qa.browser {
        // The artifact directory, created first so the suite stores its
        // screenshots and traces there.
        let artifact_dir = cfg
            .factory
            .state_root
            .join("state")
            .join("qa")
            .join(&rec.request_id)
            .join("browser")
            .join(&suite.name);
        // The suite's settings, passed in its environment, with the
        // run's slot environment merged in.
        let mut suite_env: Vec<(String, String)> = env.to_vec();
        suite_env.extend([
            ("FABRICATE_QA_BROWSER_SUITE".to_owned(), suite.name.clone()),
            ("FABRICATE_QA_BROWSERS".to_owned(), suite.browsers.join(",")),
            (
                "FABRICATE_QA_VIEWPORTS".to_owned(),
                suite.viewports.join(","),
            ),
            (
                "FABRICATE_QA_VISUAL_DIFF_BASELINE".to_owned(),
                suite.visual_diff_baseline.clone().unwrap_or_default(),
            ),
            (
                "FABRICATE_QA_ARTIFACT_DIR".to_owned(),
                artifact_dir.display().to_string(),
            ),
        ]);
        let mut result = QaBrowserSuiteResult {
            name: suite.name.clone(),
            status: String::new(),
            exit_code: None,
            visual_diffs: Vec::new(),
            artifacts: Vec::new(),
            reason: None,
        };
        // The suite runs headless in the scratch worktree under the
        // watchdog process; a missing artifact directory is a
        // cannot-start (the state root is already writable, so this is
        // not expected).
        let outcome = match std::fs::create_dir_all(&artifact_dir) {
            Ok(()) => crate::worker::run_watched_env(
                &suite.command,
                scratch,
                cfg.deploy.timeout_secs(),
                &suite_env,
            ),
            Err(e) => crate::worker::WatchedOutcome::CannotStart {
                reason: format!("cannot create the artifact dir: {e}"),
            },
        };
        // The other files in the artifact directory (sorted, full
        // paths), listed as artifacts for every suite that ran.
        let mut artifacts: Vec<String> = Vec::new();
        let list_artifacts = |dir: &Path| -> Vec<String> {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return Vec::new();
            };
            let mut files: Vec<String> = entries
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| {
                    p.is_file()
                        && p.file_name().and_then(|n| n.to_str()) != Some("visual-diffs.json")
                })
                .map(|p| p.display().to_string())
                .collect();
            files.sort();
            files
        };
        match outcome {
            crate::worker::WatchedOutcome::CannotStart { .. } => {
                result.status = "skipped".to_owned();
                result.reason = Some(format!("missing tool: {}", suite.command[0]));
            }
            crate::worker::WatchedOutcome::Failed { exit_code, .. } => {
                result.status = "failed".to_owned();
                result.exit_code = Some(i32::try_from(exit_code).unwrap_or(i32::MAX));
                artifacts = list_artifacts(&artifact_dir);
            }
            crate::worker::WatchedOutcome::TimedOut { .. } => {
                result.status = "failed".to_owned();
                artifacts = list_artifacts(&artifact_dir);
            }
            crate::worker::WatchedOutcome::Done { exit_code, .. } => {
                result.status = "passed".to_owned();
                result.exit_code = Some(i32::try_from(exit_code).unwrap_or(i32::MAX));
                // The viewport visual diffs the suite wrote; a missing
                // file means no visual diffs, and a file that is not a
                // valid JSON array of diff entries fails the suite.
                if let Ok(text) = std::fs::read_to_string(artifact_dir.join("visual-diffs.json")) {
                    match serde_json::from_str::<Vec<VisualDiffEntry>>(&text) {
                        Ok(entries) => {
                            result.visual_diffs = entries
                                .into_iter()
                                .map(|e| QaVisualDiff {
                                    viewport: e.viewport,
                                    browser: e.browser,
                                    diff_pct: e.diff_pct,
                                    artifact_url: e.artifact_url,
                                })
                                .collect();
                        }
                        Err(e) => {
                            result.status = "failed".to_owned();
                            result.reason = Some(format!("invalid visual-diffs.json: {e}"));
                        }
                    }
                }
                artifacts = list_artifacts(&artifact_dir);
            }
        }
        result.artifacts = artifacts;
        suites.push(result);
    }
    let any_failed = suites.iter().any(|s| s.status == "failed");
    let all_skipped = suites.iter().all(|s| s.status == "skipped");
    let status = if any_failed {
        "failed"
    } else if all_skipped {
        "skipped"
    } else {
        "ran"
    }
    .to_owned();
    // The job's reason: the unconfigured reason, or the first skipped
    // suite's `missing tool` reason when every suite was skipped.
    let reason = if all_skipped {
        let first = suites
            .iter()
            .position(|s| s.status == "skipped")
            .map(|i| cfg.qa.browser[i].command[0].clone());
        first.map(|cmd| format!("missing tool: {cmd}"))
    } else {
        None
    };
    let visual_diffs: Vec<QaVisualDiff> =
        suites.iter().flat_map(|s| s.visual_diffs.clone()).collect();
    QaBrowserResult {
        status,
        suites: Some(suites),
        visual_diffs: Some(visual_diffs),
        reason,
    }
}

/// Run every `[qa.env] teardown` entry in order in `scratch` under
/// `env` — all of them, even after one fails (specs/qa-init-config.md,
/// GH-119) — and return the first failed entry's argv (space-joined),
/// when any failed.
fn run_teardown_entries(
    cfg: &crate::config::Config,
    scratch: &Path,
    env: &[(String, String)],
) -> Option<String> {
    let mut failed: Option<String> = None;
    for entry in &cfg.qa.env.teardown {
        let (ran, exit_code, _scrubbed, _cannot_start) =
            run_check(cfg, scratch, "qa.env teardown", &None, entry, env);
        if !(ran && exit_code == Some(0)) && failed.is_none() {
            failed = Some(entry.join(" "));
        }
    }
    failed
}

/// Fold a teardown failure into the run's result (specs/qa-init-config.md,
/// GH-119): a failing teardown entry fails an otherwise passing run with
/// an excerpt `qa.env teardown failed: <entry>` (the entry's argv,
/// space-joined), and keeps the earlier excerpt of a run that already
/// failed.
fn fold_teardown(
    state: QaState,
    excerpt: Option<String>,
    teardown_failed: Option<String>,
) -> (QaState, Option<String>) {
    if excerpt.is_none() {
        if let Some(entry) = teardown_failed {
            return (
                QaState::Failed,
                Some(format!("qa.env teardown failed: {entry}")),
            );
        }
    }
    (state, excerpt)
}

/// One check to run in a `ci` run: its name, its `path` (when
/// configured), its command argv, and its `results` file and format
/// (when configured).
type CheckSpec = (
    String,
    Option<String>,
    Vec<String>,
    Option<String>,
    Option<QaResultFormat>,
);

/// The verdict of a `ci` run as it accumulates: its state, the
/// excerpt of the first failure, and the check results and failure
/// packets stored so far (the checks, then the Jenkins targets).
struct RunVerdict {
    state: QaState,
    excerpt: Option<String>,
    results: Vec<QaCheckResult>,
    failures: Vec<QaFailure>,
}

/// The Jenkins target step (specs/qa-legacy-custom-stacks.md, GH-135):
/// for each `[[qa.targets]]` entry with `adapter = "jenkins"` that the
/// record selects (the request's `targets` empty or naming the
/// target), trigger the target's `remote` script as `sh <remote>` in
/// the scratch worktree under the slot environment when `remote` is a
/// relative path without `..` naming an existing file in the worktree
/// (else import only), read the results file the job left —
/// `<name>.xml` (JUnit), else `<name>.tap` (TAP), else `qa-junit.xml`
/// (JUnit), else `qa.tap` (TAP) — and append to the run's verdict one
/// `QaCheckResult` named after the target (`status = "pass"` when the
/// trigger ran and exited 0 or no trigger ran, and no failures were
/// parsed; `"fail"` otherwise) plus the parsed failures as `QaFailure`
/// packets (`kind = "test"`, `repro_cmd` via the existing [`repro_cmd`]
/// on the trigger argv, tagged against the baseline like check
/// packets). A failed target fails the run, keeping an earlier
/// excerpt; a missing results file with a successful or absent trigger
/// is a pass with no packets. No polling, no timers.
fn run_jenkins_targets(
    cfg: &crate::config::Config,
    scratch: &Path,
    rec: &QaRecord,
    slot_env: &[(String, String)],
    baseline: Option<&Day0Baseline>,
    verdict: &mut RunVerdict,
) {
    for target in &cfg.qa.targets {
        if target.adapter != QaTargetAdapter::Jenkins {
            continue;
        }
        // The record selects the target: the request's `targets` is
        // empty or names it.
        let selected =
            rec.request.targets.is_empty() || rec.request.targets.iter().any(|t| t == &target.name);
        if !selected {
            continue;
        }
        // The trigger: the target's `remote` script, when it is a
        // relative path without `..` naming an existing file in the
        // scratch worktree; else import only.
        let remote = target.remote.as_deref().filter(|r| {
            let p = Path::new(r);
            !p.is_absolute() && !p.components().any(|c| c == std::path::Component::ParentDir)
        });
        let (ran, exit_code, scrubbed, _cannot_start) = match remote {
            Some(r) if scratch.join(r).is_file() => {
                let cmd = vec!["sh".to_owned(), r.to_owned()];
                run_check(cfg, scratch, &target.name, &None, &cmd, slot_env)
            }
            _ => (false, None, String::new(), None),
        };
        // The results the job left, in order: `<name>.xml` (JUnit),
        // `<name>.tap` (TAP), `qa-junit.xml` (JUnit), `qa.tap` (TAP);
        // the first existing file, parsed with the matching parser.
        let mut parsed: Vec<(Option<String>, Option<String>, Option<u32>)> = Vec::new();
        for (file, fmt) in [
            (format!("{}.xml", target.name), QaResultFormat::Junit),
            (format!("{}.tap", target.name), QaResultFormat::Tap),
            ("qa-junit.xml".to_owned(), QaResultFormat::Junit),
            ("qa.tap".to_owned(), QaResultFormat::Tap),
        ] {
            let path = scratch.join(&file);
            if !path.is_file() {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(path) {
                parsed = match fmt {
                    QaResultFormat::Junit => parse_junit_failures(&text),
                    QaResultFormat::Tap => parse_tap_failures(&text),
                };
            }
            break;
        }
        let trigger_ok = !ran || exit_code == Some(0);
        let failed = !trigger_ok || !parsed.is_empty();
        let check_excerpt = if ran {
            crate::worker::tail_3kb(&scrubbed).to_owned()
        } else {
            format!("jenkins target `{}`: import only", target.name)
        };
        verdict.results.push(QaCheckResult {
            name: target.name.clone(),
            status: if failed { "fail" } else { "pass" }.to_owned(),
            exit_code,
            excerpt: check_excerpt.clone(),
        });
        // The parsed failures as packets, tagged against the baseline
        // like check packets.
        let trigger_cmd = remote
            .map(|r| vec!["sh".to_owned(), r.to_owned()])
            .unwrap_or_default();
        for (test, file, line) in parsed {
            verdict.failures.push(QaFailure {
                file,
                line,
                test: test.clone(),
                kind: "test".to_owned(),
                repro_cmd: repro_cmd(&trigger_cmd, test.as_deref()),
                new_vs_main: !pre_existing_on_main(baseline, &target.name, &test),
                flaky: false,
            });
        }
        if failed {
            verdict.state = QaState::Failed;
            if verdict.excerpt.is_none() {
                verdict.excerpt = Some(check_excerpt);
            }
        }
    }
}

/// Run one started `ci`, `impact`, `testgen`, `deps`, `fuzz`, `eval`,
/// `browser` or `grinder` record to completion and store the result. The
/// record always ends `passed` or `failed` with its `slot` cleared and
/// one `qa.finished` emitted, so [`run_started`] always makes progress;
/// only an unexpected I/O error writing a record returns `Err`.
fn run_one(cfg: &crate::config::Config, checkout: &Path, rec: &QaRecord) -> Result<(), String> {
    let scratch = cfg.worktrees_root().join(format!("qa-{}", rec.request_id));

    // The record's ref resolved in the checkout; a patch-only record
    // uses HEAD.
    let ref_name = rec.request.r#ref.as_deref().unwrap_or("HEAD").to_owned();
    let refspec = match rec.request.r#ref.as_deref() {
        Some(r) => format!("{r}^{{commit}}"),
        None => "HEAD".to_owned(),
    };
    let (ok, out) = crate::worker::git_in(cfg, checkout, &["rev-parse", "--verify", &refspec]);
    if !ok {
        return fail_run(
            cfg,
            checkout,
            rec,
            &scratch,
            None,
            format!(
                "cannot resolve ref `{ref_name}` in the checkout: {}",
                out.trim()
            ),
        );
    }
    let sha = out.trim().to_owned();

    // Create the worktrees root: nothing on the qa path creates it, and
    // `git worktree add` does not create missing parents.
    if let Err(e) = std::fs::create_dir_all(cfg.worktrees_root()) {
        return fail_run(
            cfg,
            checkout,
            rec,
            &scratch,
            Some(sha),
            format!("cannot create {}: {e}", cfg.worktrees_root().display()),
        );
    }

    // The detached scratch worktree.
    let scratch_path = scratch.display().to_string();
    let add = [
        "worktree",
        "add",
        "--detach",
        scratch_path.as_str(),
        sha.as_str(),
    ];
    let (ok, out) = crate::worker::git_in(cfg, checkout, &add);
    if !ok {
        return fail_run(
            cfg,
            checkout,
            rec,
            &scratch,
            Some(sha),
            format!("worktree add failed: {}", out.trim()),
        );
    }

    // The record's patch, when present: `git apply` with the patch text
    // on stdin.
    if let Some(patch) = rec
        .request
        .patch
        .as_deref()
        .filter(|p| !p.trim().is_empty())
    {
        let (ok, out) = git_apply(cfg, &scratch, patch);
        if !ok {
            return fail_run(
                cfg,
                checkout,
                rec,
                &scratch,
                Some(sha),
                format!("git apply failed: {}", out.trim()),
            );
        }
    }

    // The slot environment (specs/qa-init-config.md, GH-119): every
    // command the run spawns — the `[qa.env] setup` and `teardown`
    // entries, the checks and the jobs — sees the run's slot port
    // (`20000 + <the record's 0-based slot>`, 0 when absent) and its
    // own scratch worktree.
    let slot_env: Vec<(String, String)> = vec![
        (
            "FABRICATE_SLOT_PORT".to_owned(),
            (20000 + rec.slot.unwrap_or(0)).to_string(),
        ),
        (
            "FABRICATE_WORKTREE".to_owned(),
            scratch.display().to_string(),
        ),
    ];

    // The `[qa.env] setup` entries, in order, in the scratch worktree
    // under the slot environment, stopping at the first failure.
    let setup_failed: Option<String> = cfg.qa.env.setup.iter().find_map(|entry| {
        let (ran, exit_code, _scrubbed, _cannot_start) =
            run_check(cfg, &scratch, "qa.env setup", &None, entry, &slot_env);
        if ran && exit_code == Some(0) {
            None
        } else {
            Some(entry.join(" "))
        }
    });

    let has_ci = rec.request.jobs.iter().any(|j| j == "ci");
    let has_testgen = rec.request.jobs.iter().any(|j| j == "testgen");

    // A setup failure skips the checks and jobs and fails the run with
    // an excerpt naming the failed entry (its argv, space-joined). The
    // teardown entries still run (all of them) before the worktree is
    // removed; the setup excerpt is kept, even when a teardown entry
    // fails too.
    if let Some(entry) = setup_failed {
        run_teardown_entries(cfg, &scratch, &slot_env);
        return finish_run(
            cfg,
            checkout,
            rec,
            &scratch,
            &RunOutcome {
                state: QaState::Failed,
                commit: Some(sha),
                checks: has_ci.then(Vec::new),
                excerpt: Some(format!("qa.env setup failed: {entry}")),
                failures: None,
                impact: None,
                deps: None,
                fuzz: None,
                repro_tests: None,
                testgen: None,
                eval: None,
                browser: None,
                grinder: None,
            },
        );
    }

    // The impact job (specs/qa-impact-job.md, GH-106): the blast radius
    // of the files the record changes, from the module graph of the
    // checked-out commit. Impact never fails a run.
    // The record's changed files (the impact job's changed-file rule),
    // computed when the impact or the testgen job runs.
    let changed = (rec.request.jobs.iter().any(|j| j == "impact") || has_testgen)
        .then(|| changed_files(cfg, checkout, &scratch, rec, &sha));
    let impact = rec
        .request
        .jobs
        .iter()
        .any(|j| j == "impact")
        .then(|| crate::code_graph::impact(&scratch, changed.as_deref().unwrap_or(&[])));

    // The deps job (specs/qa-deps-job.md, GH-108): `[qa] deps_cmd` in
    // the scratch worktree, reusing the check runner so the command
    // runs under the deploy hook's watchdog process and its output is
    // scrubbed of every secret. Each line of the scrubbed output whose
    // trimmed text contains `advisory` (case-insensitive) or a
    // `RUSTSEC-YYYY-NNNN` id is one `finding`, in output order,
    // duplicates kept once; an empty `deps_cmd`, a tool that cannot
    // start, or a command that did not run for any other reason stores
    // one `skipped` finding. The exit code does not matter; deps never
    // fails a run.
    let deps = rec.request.jobs.iter().any(|j| j == "deps").then(|| {
        if cfg.qa.deps_cmd.is_empty() {
            return vec![QaDepsFinding {
                status: "skipped".to_owned(),
                message: None,
                reason: Some("no deps_cmd configured".to_owned()),
            }];
        }
        let (ran, _exit_code, scrubbed, cannot_start) =
            run_check(cfg, &scratch, "deps", &None, &cfg.qa.deps_cmd, &slot_env);
        if cannot_start.is_some() {
            return vec![QaDepsFinding {
                status: "skipped".to_owned(),
                message: None,
                reason: Some(format!("missing tool: {}", cfg.qa.deps_cmd[0])),
            }];
        }
        if !ran {
            // The command did not run for a reason other than
            // cannot-start: skip with the runner's reason.
            return vec![QaDepsFinding {
                status: "skipped".to_owned(),
                message: None,
                reason: Some(scrubbed),
            }];
        }
        parse_deps_findings(&scrubbed)
    });

    // The fuzz job (specs/qa-fuzz-job.md, GH-111): `[qa] fuzz_cmd` in
    // the scratch worktree with every `{fuzz_runs}` placeholder replaced
    // by `[qa] fuzz_runs` (and, when no argument contains the
    // placeholder, the decimal run count appended as one extra final
    // argument), reusing the check runner so the command runs under the
    // deploy hook's watchdog process and its output is scrubbed of
    // every secret. A crash (a non-zero exit or a kill) saves the
    // crash input and a repro test under
    // `<state_root>/state/qa/<request_id>/`; an empty `fuzz_cmd`, a
    // tool that cannot start, or a command that did not run for any
    // other reason stores a `skipped` result. A fuzz crash fails a
    // record without a `ci` job and never changes the verdict of a
    // record with `ci`.
    let (fuzz, repro_tests) = if rec.request.jobs.iter().any(|j| j == "fuzz") {
        let (fuzz, repro_tests) = run_fuzz_job(cfg, &scratch, rec, &sha, &slot_env);
        (Some(fuzz), repro_tests)
    } else {
        (None, None)
    };

    // The testgen job (specs/qa-testgen-job.md, GH-113): `[qa]
    // testgen` in the scratch worktree with the record's changed
    // files (the impact job's changed-file rule) appended as extra
    // arguments, reusing the check runner so the command runs under the
    // deploy hook's watchdog process and its output is scrubbed of
    // every secret. On exit 0 the scrubbed stdout is saved as the
    // proposed tests at
    // `<state_root>/state/qa/<request_id>/proposed-tests.md` (artifacts
    // only, never written into the checkout or committed); an empty
    // `testgen`, a tool that cannot start, a command that did not
    // run, a non-zero exit or a kill, or an I/O error writing the
    // artifact stores a `skipped` result. Testgen never fails a run and
    // never changes the verdict.
    let testgen = has_testgen.then(|| {
        run_testgen_job(
            cfg,
            &scratch,
            rec,
            changed.as_deref().unwrap_or(&[]),
            &slot_env,
        )
    });

    // The eval job (specs/qa-eval-job.md, GH-115): the sealed
    // calibration set at `[qa] eval_set` (relative to the scratch
    // worktree), the `[grill] reviewer` run once, blind, in the
    // scratch worktree with `calibration::blind_prompt` on its stdin,
    // and the verdict lines scored with `calibration::score`. A
    // missing set file, an empty `[grill] reviewer`, a set that fails
    // `check_set`, a reviewer that cannot start or exits non-zero, or
    // verdicts `score` rejects store a `skipped` result. Eval never
    // fails a run and never changes the verdict.
    let has_eval = rec.request.jobs.iter().any(|j| j == "eval");
    let eval = has_eval.then(|| run_eval_job(cfg, &scratch, &slot_env));

    // The browser job (specs/qa-browser-job.md, GH-117): every
    // `[[qa.browser]]` suite once, headless, in the scratch worktree,
    // with the suite's settings in its environment and the artifact
    // directory
    // `<state_root>/state/qa/<request_id>/browser/<suite name>/` created
    // first, through the watchdog process with the output scrubbed of
    // every secret; after the suite exits, the runner reads
    // `visual-diffs.json` in that directory and lists the other files
    // in it as artifacts. A failed browser job (any suite failed) fails
    // a record without a `ci` job and never changes the verdict of a
    // record with `ci`; skipped suites never fail the run.
    let has_browser = rec.request.jobs.iter().any(|j| j == "browser");
    let browser = has_browser.then(|| run_browser_job(cfg, &scratch, rec, &slot_env));

    // The grinder job (specs/qa-grinder-job.md, GH-131, L17): the static
    // call-tree/DRY scan of the scratch worktree, plus the coverage,
    // bench, and defensive security audit. The scratch worktree still
    // exists (it is removed in `finish_run`). Grinder findings never
    // fail a run and never change the verdict.
    let has_grinder = rec.request.jobs.iter().any(|j| j == "grinder");
    let grinder = has_grinder.then(|| grinder::run(cfg, &scratch));

    // Without a `ci` job the run stores no checks: a fuzz crash ends it
    // `failed` with verdict `fail` and an excerpt naming the crash
    // input; a failed browser job (any suite failed) ends it `failed`
    // with verdict `fail` and an excerpt naming the first failed suite;
    // a fuzz pass or skip and a non-failed browser job keep it `passed`
    // with verdict `pass` and the impact, when computed. A testgen or
    // eval result never changes the verdict.
    if !has_ci {
        let (state, excerpt) = match fuzz.as_ref().and_then(|f| f.crash_input.clone()) {
            Some(path) => (QaState::Failed, Some(format!("fuzz crash: {path}"))),
            None => match browser
                .as_ref()
                .and_then(|b| b.suites.as_deref())
                .and_then(|suites| {
                    suites
                        .iter()
                        .find(|s| s.status == "failed")
                        .map(|s| s.name.clone())
                }) {
                Some(name) => (
                    QaState::Failed,
                    Some(format!("browser suite failed: {name}")),
                ),
                None => (QaState::Passed, None),
            },
        };
        let teardown_failed = run_teardown_entries(cfg, &scratch, &slot_env);
        let (state, excerpt) = fold_teardown(state, excerpt, teardown_failed);
        return finish_run(
            cfg,
            checkout,
            rec,
            &scratch,
            &RunOutcome {
                state,
                commit: Some(sha),
                checks: None,
                excerpt,
                failures: None,
                impact,
                deps,
                fuzz,
                repro_tests,
                testgen,
                eval,
                browser,
                grinder,
            },
        );
    }

    // The checks, in order: the `[[qa.checks]]` list (else the proposed
    // checks for the scratch worktree), then the `command`-kind gate
    // checks when `[[gates.checks]]` is configured (the built-in default
    // gate checks need a ticket spec and are not run; other gate kinds
    // are skipped). Each check carries its `path`, when configured, and
    // its `results` file and format, when configured.
    let mut checks: Vec<CheckSpec> = if cfg.qa.checks.is_empty() {
        propose_checks(&scratch, cfg)
            .into_iter()
            .map(|c| (c.name, c.path, c.command, c.results, c.format))
            .collect()
    } else {
        cfg.qa
            .checks
            .iter()
            .map(|c| {
                (
                    c.name.clone(),
                    c.path.clone(),
                    c.command.clone(),
                    c.results.clone(),
                    c.format,
                )
            })
            .collect()
    };
    if !cfg.gates.checks.is_empty() {
        for g in &cfg.gates.checks {
            if g.kind == crate::config::GateKind::Command {
                checks.push((g.name(), None, g.command.clone(), None, None));
            }
        }
    }

    // The main baseline, read once per run (specs/qa-baseline-flake.md,
    // GH-123): `<state_root>/state/qa/baseline.json` when that file
    // exists, else the Day-0 snapshot at
    // `<state_root>/onboarding/baseline.json`; a missing, unreadable or
    // malformed file means no baseline.
    let baseline = load_baseline(&cfg.factory.state_root);

    // Each check as argv in the scratch worktree — a check with a `path`
    // runs with its working directory at `<scratch worktree>/<path>` —
    // stopping at the first failing check that does not turn out flaky;
    // with no checks at all the run fails with an excerpt saying no
    // checks are configured or detected. A failing check's failure
    // packets (specs/qa-baseline-flake.md, GH-123) are parsed from its
    // full scrubbed output (before the 3 KB tail cut) and tagged
    // against the main baseline; a suspicious failure (at least one
    // packet new versus main) is rerun right away, in the same scratch
    // worktree, with the same path and slot environment, up to
    // `[qa] flake_retries` times, stopping at the first rerun that
    // passes: a passing rerun replaces the check's stored entry with
    // the rerun's passing result, tags the packets `flaky`, and the run
    // continues with the next check as if the check had passed (the
    // flaky packets stay in `failures`); every rerun failing (or no
    // rerun, when the failure is not suspicious or `flake_retries` is
    // 0) tags the packets `flaky = false` and the check fails the run
    // as before.
    let mut results: Vec<QaCheckResult> = Vec::new();
    let mut failures: Vec<QaFailure> = Vec::new();
    let mut failing: Option<String> = None;
    if checks.is_empty() {
        failing = Some("no checks are configured or detected".to_owned());
    }
    for (name, path, command, results_file, format) in checks {
        let (ran, exit_code, scrubbed, _cannot_start) =
            run_check(cfg, &scratch, &name, &path, &command, &slot_env);
        let passed = ran && exit_code == Some(0);
        if passed {
            // The check's excerpt: the combined stdout+stderr scrubbed
            // of every secret, cut to at most the last 3 KB on a char
            // boundary.
            let excerpt = crate::worker::tail_3kb(&scrubbed).to_owned();
            results.push(QaCheckResult {
                name,
                status: "pass".to_owned(),
                exit_code,
                excerpt,
            });
            continue;
        }
        // The failing check's packets, from its full scrubbed output,
        // tagged against the main baseline.
        let mut packets = build_failure_packets(
            &scrubbed,
            &command,
            results_file.as_deref(),
            format,
            &scratch,
            &path,
        );
        for p in &mut packets {
            p.new_vs_main = !pre_existing_on_main(baseline.as_ref(), &name, &p.test);
        }
        let mut flaky_pass: Option<QaCheckResult> = None;
        if packets.iter().any(|p| p.new_vs_main) {
            for _ in 0..cfg.qa.flake_retries() {
                let (r, e, s, _) = run_check(cfg, &scratch, &name, &path, &command, &slot_env);
                if r && e == Some(0) {
                    flaky_pass = Some(QaCheckResult {
                        name: name.clone(),
                        status: "pass".to_owned(),
                        exit_code: e,
                        excerpt: crate::worker::tail_3kb(&s).to_owned(),
                    });
                    break;
                }
            }
        }
        let flaky = flaky_pass.is_some();
        for p in &mut packets {
            p.flaky = flaky;
        }
        failures.extend(packets);
        if let Some(entry) = flaky_pass {
            results.push(entry);
            continue;
        }
        // The check fails the run as before: the original failing entry
        // and excerpt.
        let excerpt = crate::worker::tail_3kb(&scrubbed).to_owned();
        results.push(QaCheckResult {
            name,
            status: "fail".to_owned(),
            exit_code,
            excerpt: excerpt.clone(),
        });
        failing = Some(excerpt);
        break;
    }

    let state = match &failing {
        None => QaState::Passed,
        Some(_) => QaState::Failed,
    };
    // The `[qa.env] teardown` entries, in order, in the scratch worktree
    // under the slot environment — all of them, even after one fails —
    // before the scratch worktree is removed. A teardown failure fails
    // an otherwise passing run with an excerpt naming the failed entry
    // and keeps the earlier excerpt of a run that already failed.
    let teardown_failed = run_teardown_entries(cfg, &scratch, &slot_env);
    let (state, excerpt) = fold_teardown(state, failing, teardown_failed);
    // The Jenkins targets (specs/qa-legacy-custom-stacks.md, GH-135):
    // after the checks and their teardown, while the scratch worktree
    // still exists.
    let mut verdict = RunVerdict {
        state,
        excerpt,
        results,
        failures,
    };
    run_jenkins_targets(
        cfg,
        &scratch,
        rec,
        &slot_env,
        baseline.as_ref(),
        &mut verdict,
    );
    let RunVerdict {
        state,
        excerpt,
        results,
        failures,
    } = verdict;
    finish_run(
        cfg,
        checkout,
        rec,
        &scratch,
        &RunOutcome {
            state,
            commit: Some(sha),
            checks: Some(results),
            excerpt,
            failures: Some(failures),
            impact,
            deps,
            fuzz,
            repro_tests,
            testgen,
            eval,
            browser,
            grinder,
        },
    )
}

// ----------------------------------------------------------------------
// The L14 baseline and flake tracker (specs/qa-baseline-flake.md,
// GH-123): the failing check's structured failure packets, the main
// baseline comparison, and the flake rerun's packet tagging.

/// The run's main baseline, read once (specs/qa-baseline-flake.md,
/// GH-123): `<state_root>/state/qa/baseline.json` when that file
/// exists, else the Day-0 snapshot at
/// `<state_root>/onboarding/baseline.json`, parsed with the
/// [`Day0Baseline`] shape; a missing, unreadable or malformed file
/// means no baseline.
fn load_baseline(state_root: &Path) -> Option<Day0Baseline> {
    let qa_baseline = state_root.join("state").join("qa").join("baseline.json");
    let path = if qa_baseline.is_file() {
        qa_baseline
    } else {
        state_root.join("onboarding").join("baseline.json")
    };
    let text = std::fs::read_to_string(&path).ok()?;
    serde_json::from_str(&text).ok()
}

/// Whether the main baseline already carries the failure (specs/qa-
/// baseline-flake.md, GH-123): the baseline has a check with the same
/// name as the failing check whose `status` is `"failed"`, and the
/// packet's `test` is `None` or that baseline check's `excerpt`
/// contains the test string.
fn pre_existing_on_main(
    baseline: Option<&Day0Baseline>,
    check_name: &str,
    test: &Option<String>,
) -> bool {
    let Some(baseline) = baseline else {
        return false;
    };
    baseline.checks.iter().any(|c| {
        c.name == check_name
            && c.status == "failed"
            && (test.is_none() || c.excerpt.contains(test.as_deref().unwrap_or_default()))
    })
}

/// The failure packet's repro command (specs/qa-baseline-flake.md,
/// GH-123): the failing check's configured argv, plus the test name as
/// one extra final argument when `test` is not `None` and the argv's
/// first element is not `cargo` (cargo test selection needs `--`, so
/// cargo commands stay as configured).
fn repro_cmd(command: &[String], test: Option<&str>) -> Vec<String> {
    let mut cmd = command.to_vec();
    if let Some(test) = test {
        if command.first().is_some_and(|c| c != "cargo") {
            cmd.push(test.to_owned());
        }
    }
    cmd
}

/// The failing check's failure packets (specs/qa-baseline-flake.md,
/// GH-123), parsed from its full scrubbed output (before the 3 KB tail
/// cut): the libtest failed tests, else the check's `results` file
/// (when it has `format = "junit"` or `"tap"` and exists in the
/// check's working directory after the failure) parsed as JUnit or
/// TAP, else exactly one packet for the check itself. `new_vs_main`
/// and `flaky` start `false`; the runner tags them.
fn build_failure_packets(
    scrubbed: &str,
    command: &[String],
    results_file: Option<&str>,
    format: Option<QaResultFormat>,
    scratch: &Path,
    path: &Option<String>,
) -> Vec<QaFailure> {
    let mut parsed: Vec<(Option<String>, Option<String>, Option<u32>)> =
        parse_libtest_failures(scrubbed);
    if parsed.is_empty() {
        if let (Some(file), Some(fmt)) = (results_file, format) {
            // The check's working directory, as `run_check` honours
            // its `path`.
            let check_dir = match path {
                Some(p) if !p.is_empty() && p != "." => scratch.join(p),
                _ => scratch.to_path_buf(),
            };
            if let Ok(text) = std::fs::read_to_string(check_dir.join(file)) {
                parsed = match fmt {
                    QaResultFormat::Junit => parse_junit_failures(&text),
                    QaResultFormat::Tap => parse_tap_failures(&text),
                };
            }
        }
    }
    if parsed.is_empty() {
        return vec![QaFailure {
            file: None,
            line: None,
            test: None,
            kind: "check".to_owned(),
            repro_cmd: repro_cmd(command, None),
            new_vs_main: false,
            flaky: false,
        }];
    }
    parsed
        .into_iter()
        .map(|(test, file, line)| QaFailure {
            file,
            line,
            kind: "test".to_owned(),
            repro_cmd: repro_cmd(command, test.as_deref()),
            test,
            new_vs_main: false,
            flaky: false,
        })
        .collect()
}

/// The failed tests parsed from a failing check's scrubbed output in
/// the cargo/libtest form: one entry per line matching
/// `test <name> ... FAILED`, with the location from the matching
/// `thread '<name>' panicked at ...` line — the current libtest form
/// `<file>:<line>:<col>:` or the older two-line form
/// `'<message>', <file>:<line>:<col>` — and `file` and `line` `None`
/// when no location is found.
fn parse_libtest_failures(scrubbed: &str) -> Vec<(Option<String>, Option<String>, Option<u32>)> {
    let mut out = Vec::new();
    for line in scrubbed.lines() {
        let Some(after) = line.strip_prefix("test ") else {
            continue;
        };
        let Some((name, _)) = after.split_once(" ... FAILED") else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let prefix = format!("thread '{name}' panicked at ");
        let (file, line) = scrubbed
            .lines()
            .find(|l| l.starts_with(prefix.as_str()))
            .and_then(|l| panic_location(&l[prefix.len()..]))
            .map(|(file, line)| (Some(file), Some(line)))
            .unwrap_or((None, None));
        out.push((Some(name.to_owned()), file, line));
    }
    out
}

/// The location at the end of the remainder of a
/// `thread '<name>' panicked at ...` line: the current libtest form
/// `<file>:<line>:<col>:` or the older form
/// `'<message>', <file>:<line>:<col>`; `None` when the remainder
/// carries no such trailing location.
fn panic_location(remainder: &str) -> Option<(String, u32)> {
    let rest = remainder.strip_suffix(':').unwrap_or(remainder);
    let (before_col, col) = rest.rsplit_once(':')?;
    let (file_raw, line_no) = before_col.rsplit_once(':')?;
    if col.is_empty()
        || line_no.is_empty()
        || !col.bytes().all(|b| b.is_ascii_digit())
        || !line_no.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    // The older form carries `'<message>', ` before the location: the
    // file is the part after the last `', ` of a quoted remainder.
    let file = if file_raw.starts_with('\'') {
        match file_raw.rsplit_once("', ") {
            Some((_, f)) => f,
            None => return None,
        }
    } else {
        file_raw
    };
    if file.is_empty() {
        return None;
    }
    Some((file.to_owned(), line_no.parse::<u32>().ok()?))
}

/// The failed tests parsed from a JUnit XML report: one entry per
/// `<testcase>` element that carries a `<failure` or `<error` child
/// (the element's attributes in any order; `file` and `line`
/// optional), with the element's `name`, `file` and `line`
/// attributes.
fn parse_junit_failures(xml: &str) -> Vec<(Option<String>, Option<String>, Option<u32>)> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = xml[pos..].find("<testcase") {
        let start = pos + rel;
        let after = &xml[start + "<testcase".len()..];
        let Some(gt) = after.find('>') else {
            break;
        };
        let tag_end = start + "<testcase".len() + gt;
        let tag = &xml[start + "<testcase".len()..tag_end];
        let self_closed = tag.ends_with('/');
        let name = attr_value(tag, "name");
        let file = attr_value(tag, "file");
        let line = attr_value(tag, "line").and_then(|l| l.parse::<u32>().ok());
        if !self_closed {
            let body = match xml[tag_end..].find("</testcase>") {
                Some(c) => &xml[tag_end..tag_end + c],
                None => &xml[tag_end..],
            };
            if body.contains("<failure") || body.contains("<error") {
                out.push((name, file, line));
            }
        }
        pos = tag_end + 1;
    }
    out
}

/// The value of the `key` attribute of an XML opening tag, with the
/// attributes in any order and the value in single or double quotes;
/// the key must start at the tag's beginning or after whitespace, so
/// `name` never matches inside `classname`.
fn attr_value(tag: &str, key: &str) -> Option<String> {
    let needle = format!("{key}=");
    let mut from = 0usize;
    while let Some(rel) = tag[from..].find(needle.as_str()) {
        let at = from + rel;
        let preceded = if at == 0 {
            true
        } else {
            tag[..at]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace)
        };
        if !preceded {
            from = at + 1;
            continue;
        }
        let after = &tag[at + needle.len()..];
        let Some(quote) = after.chars().next() else {
            break;
        };
        if quote != '"' && quote != '\'' {
            from = at + 1;
            continue;
        }
        let body = &after[1..];
        let Some(end) = body.find(quote) else {
            break;
        };
        return Some(body[..end].to_owned());
    }
    None
}

/// The failed tests parsed from a TAP report: one entry per line
/// `not ok <n> <description>` not marked `# SKIP` or `# TODO`
/// (case-insensitive), with the test the description or `test <n>`
/// when there is none, and the location from the indented YAML
/// diagnostic block between the `---` and `...` that follows it (the
/// `file:` / `line:` keys, including when nested under `at:`,
/// surrounding quotes stripped; `None` when absent).
fn parse_tap_failures(tap: &str) -> Vec<(Option<String>, Option<String>, Option<u32>)> {
    let lines: Vec<&str> = tap.lines().collect();
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let Some(after) = line.strip_prefix("not ok") else {
            continue;
        };
        if !after.starts_with(char::is_whitespace) {
            continue;
        }
        let rest = after.trim_start();
        let (num, desc) = match rest.split_once(char::is_whitespace) {
            Some((n, d)) => (n, d.trim()),
            None => (rest, ""),
        };
        if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if tap_skipped(line) {
            continue;
        }
        let test = if desc.is_empty() {
            format!("test {num}")
        } else {
            desc.to_owned()
        };
        let (file, line_no) = tap_yaml_location(&lines[i + 1..]);
        out.push((Some(test), file, line_no));
    }
    out
}

/// The `file` and `line` of the indented YAML diagnostic block that
/// follows a TAP test line: the block between the `---` and `...`
/// lines (the first non-blank line after the test must be `---`), the
/// `file:` / `line:` keys (including when nested under `at:`),
/// surrounding quotes stripped; `(None, None)` when the block is
/// absent or carries no such keys.
fn tap_yaml_location(lines: &[&str]) -> (Option<String>, Option<u32>) {
    let mut i = 0;
    while i < lines.len() && lines[i].trim().is_empty() {
        i += 1;
    }
    if i >= lines.len() || lines[i].trim() != "---" {
        return (None, None);
    }
    let mut file: Option<String> = None;
    let mut line_no: Option<u32> = None;
    for l in &lines[i + 1..] {
        let t = l.trim();
        if t == "..." {
            break;
        }
        if file.is_none() {
            if let Some(v) = t.strip_prefix("file:") {
                file = Some(tap_yaml_value(v));
            }
        }
        if line_no.is_none() {
            if let Some(v) = t.strip_prefix("line:") {
                line_no = tap_yaml_value(v).parse::<u32>().ok();
            }
        }
    }
    (file, line_no)
}

/// The value of a TAP YAML `key: value` remainder, trimmed and with
/// surrounding single or double quotes stripped.
fn tap_yaml_value(v: &str) -> String {
    let t = v.trim();
    let b = t.as_bytes();
    if b.len() >= 2
        && ((b[0] == b'"' && b[b.len() - 1] == b'"') || (b[0] == b'\'' && b[b.len() - 1] == b'\''))
    {
        t[1..b.len() - 1].to_owned()
    } else {
        t.to_owned()
    }
}

/// Whether a TAP line carries a `# SKIP` or `# TODO` directive
/// (case-insensitive).
fn tap_skipped(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("# skip") || lower.contains("# todo")
}

/// The files the record changes in the scratch worktree (the impact
/// job's changed-file rule, specs/qa-impact-job.md, GH-106): when the
/// record carries a non-blank `patch`, the files the patch touches —
/// `git diff --name-only HEAD` after `git apply`, plus the untracked
/// files the patch added (`git ls-files --others --exclude-standard`) —
/// else the branch's files against the merge-base of `<sha>` and
/// `[merge] base` (resolved in the checkout, falling back to
/// `origin/<base>`); when no merge-base exists or `<sha>` is the base
/// itself, the files `<sha>` changed against its first parent (a root
/// commit lists all its files).
fn changed_files(
    cfg: &crate::config::Config,
    checkout: &Path,
    scratch: &Path,
    rec: &QaRecord,
    sha: &str,
) -> Vec<String> {
    if rec
        .request
        .patch
        .as_deref()
        .is_some_and(|p| !p.trim().is_empty())
    {
        let (ok, out) = crate::worker::git_in(cfg, scratch, &["diff", "--name-only", "HEAD"]);
        let mut files = if ok { git_out_lines(&out) } else { Vec::new() };
        let (ok, out) = crate::worker::git_in(
            cfg,
            scratch,
            &["ls-files", "--others", "--exclude-standard"],
        );
        if ok {
            files.extend(git_out_lines(&out));
        }
        files.sort();
        files.dedup();
        return files;
    }
    let base = cfg.merge.base();
    let (ok, _) = crate::worker::git_in(
        cfg,
        checkout,
        &["rev-parse", "--verify", &format!("{base}^{{commit}}")],
    );
    let base_ref = if ok {
        base.to_owned()
    } else {
        format!("origin/{base}")
    };
    let (ok, out) = crate::worker::git_in(cfg, checkout, &["merge-base", sha, &base_ref]);
    if ok {
        let mb = out.trim();
        if !mb.is_empty() && mb != sha {
            let (ok, out) = crate::worker::git_in(cfg, checkout, &["diff", "--name-only", mb, sha]);
            if ok {
                return git_out_lines(&out);
            }
        }
    }
    // No merge-base, or `<sha>` is the base itself: the files `<sha>`
    // changed against its first parent; a root commit lists all its
    // files.
    git_out_lines(
        &crate::worker::git_in(
            cfg,
            scratch,
            &[
                "diff-tree",
                "--root",
                "--no-commit-id",
                "--name-only",
                "-r",
                sha,
            ],
        )
        .1,
    )
}

/// The non-blank trimmed lines of a git output.
fn git_out_lines(out: &str) -> Vec<String> {
    out.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

/// A run-level git failure (an unresolvable `ref`, a `worktree add`
/// failure, or a `git apply` failure): the run ends `failed` with verdict
/// `"fail"` and an excerpt naming the reason, the slot is cleared,
/// `qa.finished` is emitted, and any scratch worktree is removed — so
/// [`run_started`] always makes progress.
fn fail_run(
    cfg: &crate::config::Config,
    checkout: &Path,
    rec: &QaRecord,
    scratch: &Path,
    sha: Option<String>,
    reason: String,
) -> Result<(), String> {
    finish_run(
        cfg,
        checkout,
        rec,
        scratch,
        &RunOutcome {
            state: QaState::Failed,
            commit: sha,
            checks: Some(Vec::new()),
            excerpt: Some(reason),
            failures: None,
            impact: None,
            deps: None,
            fuzz: None,
            repro_tests: None,
            testgen: None,
            eval: None,
            browser: None,
            grinder: None,
        },
    )
}

/// The finished run's result: what [`finish_run`] stores on the record
/// and its sharers and carries in the `qa.finished` payload.
struct RunOutcome {
    /// The record's final state: `passed` or `failed`.
    state: QaState,
    /// The full SHA of the commit the run checked out; absent when the
    /// run failed before a ref could be resolved.
    commit: Option<String>,
    /// One entry per check that ran, in run order; absent when the run
    /// had no `ci` job.
    checks: Option<Vec<QaCheckResult>>,
    /// The failing check's scrubbed excerpt; absent on pass.
    excerpt: Option<String>,
    /// The failing checks' failure packets (specs/qa-baseline-flake.md,
    /// GH-123); `[]` on a finished `ci` run with no failures, absent
    /// without a `ci` job or when the run fails before any check runs.
    failures: Option<Vec<QaFailure>>,
    /// The impact job's result; absent when the `impact` job did not
    /// run.
    impact: Option<crate::code_graph::Impact>,
    /// The deps job's findings; absent when the `deps` job did not run.
    deps: Option<Vec<QaDepsFinding>>,
    /// The fuzz job's result; absent when the `fuzz` job did not run.
    fuzz: Option<QaFuzzResult>,
    /// The repro test paths saved for a fuzz crash; absent when the
    /// `fuzz` job did not run or did not crash.
    repro_tests: Option<Vec<String>>,
    /// The testgen job's result; absent when the `testgen` job did not
    /// run.
    testgen: Option<QaTestgenResult>,
    /// The eval job's result; absent when the `eval` job did not run.
    eval: Option<QaEvalResult>,
    /// The browser job's result; absent when the `browser` job did not
    /// run.
    browser: Option<QaBrowserResult>,
    /// The grinder job's result; absent when the `grinder` job did not
    /// run.
    grinder: Option<QaGrinderResult>,
}

/// Store the finished run's result on `rec` and on every record whose
/// `shared_with` is `rec`'s `request_id` (the same fields, so duplicates
/// share one result), emit [`QA_FINISHED`] directly to the inbox once
/// (shared records get none), and — for a run whose record has
/// `request.mode == QaMode::Land` — emit one more event directly to the
/// inbox, once per finished run (sharers emit none): [`LAND_PASSED`] for a
/// pass verdict, [`LAND_FAILED`] for a fail verdict. A `mode=check` run
/// emits neither. [`QA_FINISHED`] and the qa stage announcement are
/// unchanged. The `[[qa.reporters]]` entries then fire once (L16a,
/// [`dispatch_reporters`]): a reporter failure is logged, scrubbed, and
/// never changes the verdict or fails the run. The scratch worktree is
/// removed (also on failure), never touching the checkout's own working
/// tree or current branch.
fn finish_run(
    cfg: &crate::config::Config,
    checkout: &Path,
    rec: &QaRecord,
    scratch: &Path,
    outcome: &RunOutcome,
) -> Result<(), String> {
    let state_root = &cfg.factory.state_root;
    // The result, stored atomically: `state`, `verdict`, `commit`,
    // `checks` (absent without a `ci` job), `impact` (absent without the
    // `impact` job), `deps` (absent without the `deps` job), `fuzz`
    // and `repro_tests` (absent without the `fuzz` job, and `repro_tests`
    // only on a crash), `testgen` (absent without the `testgen` job),
    // `eval` (absent without the `eval` job), `excerpt` (absent on
    // pass), and the slot cleared, so a finished record no longer
    // occupies its slot.
    let done = finished_record(rec, outcome);
    write_record(state_root, &done).map_err(|e| e.to_string())?;
    // Every record that shares this run gets the same result.
    let records = read_all_records(state_root).map_err(|e| e.to_string())?;
    for record in &records {
        if record.shared_with.as_deref() == Some(rec.request_id.as_str()) {
            let shared = finished_record(record, outcome);
            write_record(state_root, &shared).map_err(|e| e.to_string())?;
        }
    }
    // `qa.finished`, once per finished run, written to the inbox
    // directly.
    let payload = qa_finished_payload(rec, outcome);
    let inbox = Inbox::open(state_root).map_err(|e| e.to_string())?;
    let ev = Event::new(QA_FINISHED, "worker", payload).map_err(|e| e.to_string())?;
    inbox.emit(&ev).map_err(|e| e.to_string())?;
    // A finished `mode=land` run hands its verdict to the merge train:
    // `land.passed` or `land.failed`, once per finished run (sharers emit
    // none), written to the inbox directly. A `mode=check` run emits
    // neither.
    if rec.request.mode == QaMode::Land {
        let kind = if outcome.state == QaState::Passed {
            LAND_PASSED
        } else {
            LAND_FAILED
        };
        let mut land_payload = json!({
            "request_id": rec.request_id,
            "commit": outcome.commit.as_ref(),
            "ref": rec.request.r#ref.as_ref(),
        });
        if let Some(excerpt) = &outcome.excerpt {
            land_payload["excerpt"] = json!(excerpt);
        }
        let ev = Event::new(kind, "worker", land_payload).map_err(|e| e.to_string())?;
        inbox.emit(&ev).map_err(|e| e.to_string())?;
    }
    // The reporters (L16a), once per finished run, after the events above
    // (sharers report nothing), with the finished record; a reporter
    // failure is logged, scrubbed, and never changes the verdict or
    // fails the run.
    dispatch_reporters(cfg, &done, outcome);
    // Remove the scratch worktree (also on failure); the checkout's own
    // working tree and current branch are never touched.
    let scratch_path = scratch.display().to_string();
    let remove = ["worktree", "remove", "--force", scratch_path.as_str()];
    crate::worker::git_in(cfg, checkout, &remove);
    crate::worker::git_in(cfg, checkout, &["worktree", "prune"]);
    Ok(())
}

/// `rec` with the finished run's result stored on it: `state`,
/// `verdict`, `commit`, `checks`, `impact`, `deps`, `fuzz`,
/// `repro_tests`, `testgen`, `eval`, `browser`, `excerpt`, `failures`,
/// and the slot cleared, so a finished record no longer occupies its
/// slot.
fn finished_record(rec: &QaRecord, outcome: &RunOutcome) -> QaRecord {
    let verdict = if outcome.state == QaState::Passed {
        "pass"
    } else {
        "fail"
    };
    let mut done = rec.clone();
    done.state = outcome.state;
    done.verdict = Some(verdict.to_owned());
    done.commit = outcome.commit.clone();
    done.checks = outcome.checks.clone();
    done.impact = outcome.impact.clone();
    done.deps = outcome.deps.clone();
    done.fuzz = outcome.fuzz.clone();
    done.repro_tests = outcome.repro_tests.clone();
    done.testgen = outcome.testgen.clone();
    done.eval = outcome.eval.clone();
    done.browser = outcome.browser.clone();
    done.grinder = outcome.grinder.clone();
    done.excerpt = outcome.excerpt.clone();
    done.failures = outcome.failures.clone();
    done.slot = None;
    done
}

/// The payload of the [`QA_FINISHED`] event and of the reporters'
/// `data`: the finished run's identity and verdict, with the failing
/// check's scrubbed excerpt on a fail.
fn qa_finished_payload(rec: &QaRecord, outcome: &RunOutcome) -> serde_json::Value {
    let verdict = if outcome.state == QaState::Passed {
        "pass"
    } else {
        "fail"
    };
    let mut payload = json!({
        "request_id": rec.request_id,
        "verdict": verdict,
        "commit": outcome.commit.as_ref(),
        "mode": rec.request.mode,
    });
    if let Some(excerpt) = &outcome.excerpt {
        payload["excerpt"] = json!(excerpt);
    }
    payload
}

/// Fire each `[[qa.reporters]]` entry once per finished run, in config
/// order (sharers report nothing: `finish_run` runs once per run). A
/// reporter fires when its `on` list is empty or names an emitted event
/// ([`QA_FINISHED`], plus [`LAND_PASSED`]/[`LAND_FAILED`] for a
/// `mode=land` run). A reporter failure is logged, scrubbed of secrets,
/// and never changes the verdict or fails the run.
fn dispatch_reporters(cfg: &crate::config::Config, rec: &QaRecord, outcome: &RunOutcome) {
    // The verdict event of a finished `mode=land` run, the only other
    // event a reporter may fire on.
    let land_event = (rec.request.mode == QaMode::Land).then(|| {
        if outcome.state == QaState::Passed {
            LAND_PASSED
        } else {
            LAND_FAILED
        }
    });
    for reporter in &cfg.qa.reporters {
        let fires = reporter.on.is_empty()
            || reporter
                .on
                .iter()
                .any(|e| e.as_str() == QA_FINISHED || land_event.is_some_and(|le| e == le));
        if !fires {
            continue;
        }
        let err = match reporter.kind {
            QaReporterKind::GithubPr => report_github_pr(cfg, rec, outcome),
            QaReporterKind::Email => report_email(cfg, rec),
            QaReporterKind::Webhook => report_webhook(cfg, reporter, rec, outcome),
        };
        if let Err(e) = err {
            eprintln!(
                "qa reporter {:?} failed for {}: {}",
                reporter.kind,
                rec.request_id,
                crate::worker::scrub_secrets(cfg, &e)
            );
        }
    }
}

/// The `github_pr` reporter: keep exactly one comment per pull request,
/// found by [`QA_REPORT_MARKER`] and updated in place, and set the commit
/// status of the checked commit.
fn report_github_pr(
    cfg: &crate::config::Config,
    rec: &QaRecord,
    outcome: &RunOutcome,
) -> Result<(), String> {
    let repo = crate::forge::RepoRef::from_config(cfg)
        .ok_or_else(|| "no [repo] is configured".to_owned())?;
    let head = rec
        .request
        .r#ref
        .as_deref()
        .filter(|r| !r.trim().is_empty())
        .ok_or_else(|| "the request has no ref to find a pull request on".to_owned())?;
    let forge = crate::forge::forge_for(cfg).map_err(|e| e.to_string())?;
    let pr = forge
        .find_open(&repo, head)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("no open pull request from head `{head}`"))?;
    let number = pr
        .number
        .ok_or_else(|| "the open pull request has no number".to_owned())?;
    let body = github_pr_body(cfg, rec, outcome);
    let existing = forge
        .list_comments(&repo, number)
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|c| c.body.contains(QA_REPORT_MARKER));
    match existing {
        Some(c) => forge
            .edit_comment(&repo, c.id, &body)
            .map_err(|e| e.to_string())?,
        None => forge
            .comment(&repo, number, &body)
            .map_err(|e| e.to_string())?,
    }
    if let Some(sha) = &outcome.commit {
        let state = if outcome.state == QaState::Passed {
            "success"
        } else {
            "failure"
        };
        forge
            .set_commit_status(
                &repo,
                sha,
                state,
                &github_pr_status_description(cfg, outcome),
                "fabricate/qa",
            )
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The body of the `github_pr` reporter's comment: the marker, the
/// verdict, the run's identity, and — on a fail — the scrubbed excerpt.
fn github_pr_body(cfg: &crate::config::Config, rec: &QaRecord, outcome: &RunOutcome) -> String {
    let verdict = if outcome.state == QaState::Passed {
        "pass"
    } else {
        "fail"
    };
    let mut body = String::new();
    body.push_str(QA_REPORT_MARKER);
    body.push_str("\n\n");
    body.push_str(&format!("**QA verdict:** {verdict}\n"));
    body.push_str(&format!("- request: `{}`\n", rec.request_id));
    if let Some(sha) = &outcome.commit {
        body.push_str(&format!("- commit: `{sha}`\n"));
    }
    body.push_str(&format!("- mode: {}\n", mode_name(rec.request.mode)));
    if let Some(r) = rec
        .request
        .r#ref
        .as_deref()
        .filter(|r| !r.trim().is_empty())
    {
        body.push_str(&format!("- ref: `{r}`\n"));
    }
    if let Some(excerpt) = &outcome.excerpt {
        body.push_str("\n```\n");
        body.push_str(&crate::worker::scrub_secrets(cfg, excerpt));
        if !excerpt.ends_with('\n') {
            body.push('\n');
        }
        body.push_str("```\n");
    }
    body
}

/// The commit status description: the verdict, and on a fail the
/// scrubbed excerpt trimmed to 140 chars.
fn github_pr_status_description(cfg: &crate::config::Config, outcome: &RunOutcome) -> String {
    let verdict = if outcome.state == QaState::Passed {
        "pass"
    } else {
        "fail"
    };
    match &outcome.excerpt {
        Some(excerpt) => {
            let scrubbed = crate::worker::scrub_secrets(cfg, excerpt);
            format!("{verdict}: {}", trim_to_chars(&scrubbed, 140))
        }
        None => verdict.to_owned(),
    }
}

/// `s` truncated to at most `max` chars.
fn trim_to_chars(s: &str, max: usize) -> &str {
    match s.char_indices().nth(max) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// The `email` reporter's plain-text summary of a finished record: the
/// request's identity, its verdict, and — on a fail — the scrubbed
/// excerpt. Never the request's patch, never a secret.
pub fn format_email_summary(cfg: &crate::config::Config, rec: &QaRecord) -> String {
    let verdict = rec.verdict.clone().unwrap_or_else(|| "unknown".to_owned());
    let mut s = String::new();
    s.push_str(&format!("Fabricate QA: {} ({verdict})\n", rec.request_id));
    if let Some(sha) = &rec.commit {
        s.push_str(&format!("commit: {sha}\n"));
    }
    s.push_str(&format!("mode: {}\n", mode_name(rec.request.mode)));
    if let Some(r) = rec
        .request
        .r#ref
        .as_deref()
        .filter(|r| !r.trim().is_empty())
    {
        s.push_str(&format!("ref: {r}\n"));
    }
    if let Some(excerpt) = &rec.excerpt {
        s.push('\n');
        s.push_str(excerpt);
        if !excerpt.ends_with('\n') {
            s.push('\n');
        }
    }
    crate::worker::scrub_secrets(cfg, &s)
}

/// The `email` reporter: the scrubbed summary to `FABRICATE_QA_EMAIL_TO`,
/// via localhost sendmail, or via SMTP with `curl` when
/// `FABRICATE_QA_SMTP_URL` is set (`smtp://` or `smtps://`).
fn report_email(cfg: &crate::config::Config, rec: &QaRecord) -> Result<(), String> {
    let to = std::env::var("FABRICATE_QA_EMAIL_TO")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| "FABRICATE_QA_EMAIL_TO is not set".to_owned())?;
    let summary = format_email_summary(cfg, rec);
    match std::env::var("FABRICATE_QA_SMTP_URL") {
        Ok(url) if !url.trim().is_empty() => send_smtp(&url, &to, &summary),
        _ => send_sendmail(&to, &summary),
    }
}

/// `sendmail <to>` with the summary on stdin.
fn send_sendmail(to: &str, summary: &str) -> Result<(), String> {
    run_with_stdin("sendmail", &[to.to_owned()], summary)?;
    Ok(())
}

/// `curl --mail-from <to> --mail-rcpt <to> <smtp-url>` with the summary
/// on stdin; `--ssl-reqd` for a plain `smtp://` URL.
fn send_smtp(url: &str, to: &str, summary: &str) -> Result<(), String> {
    let (scheme, _) = url
        .split_once("://")
        .ok_or_else(|| format!("invalid SMTP URL `{url}`"))?;
    let mut args: Vec<String> = vec![
        "--silent".to_owned(),
        "--show-error".to_owned(),
        "--mail-from".to_owned(),
        to.to_owned(),
        "--mail-rcpt".to_owned(),
        to.to_owned(),
    ];
    match scheme {
        "smtp" => args.push("--ssl-reqd".to_owned()),
        "smtps" => {}
        other => {
            return Err(format!(
                "unsupported SMTP URL scheme `{other}` (want smtp or smtps)"
            ))
        }
    }
    args.push(url.to_owned());
    run_with_stdin("curl", &args, summary)?;
    Ok(())
}

/// The `webhook` reporter: a CloudEvents 1.0 JSON POST of the finished
/// run to the URL in the env var named by the reporter's `url_env`, via
/// `curl`. The payload is scrubbed of secrets; it never carries the
/// request's patch.
fn report_webhook(
    cfg: &crate::config::Config,
    reporter: &QaReporter,
    rec: &QaRecord,
    outcome: &RunOutcome,
) -> Result<(), String> {
    let url_env = reporter
        .url_env
        .as_deref()
        .filter(|e| !e.trim().is_empty())
        .ok_or_else(|| "the webhook reporter has no `url_env`".to_owned())?;
    let url = std::env::var(url_env)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| format!("`{url_env}` is not set"))?;
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(format!("`{url_env}` must be an http(s) URL"));
    }
    let event = json!({
        "specversion": "1.0",
        "id": rec.request_id,
        "source": "/fabricate/qa",
        "type": QA_FINISHED,
        "time": iso8601_utc(now_ms()),
        "datacontenttype": "application/json",
        "data": qa_finished_payload(rec, outcome),
    });
    let payload = crate::worker::scrub_secrets(cfg, &event.to_string());
    let args = vec![
        "-sS".to_owned(),
        "--fail".to_owned(),
        "--connect-timeout".to_owned(),
        "5".to_owned(),
        "--max-time".to_owned(),
        "30".to_owned(),
        "-X".to_owned(),
        "POST".to_owned(),
        "-H".to_owned(),
        "Content-Type: application/json".to_owned(),
        "--data-raw".to_owned(),
        payload,
        url,
    ];
    run_with_stdin("curl", &args, "")?;
    Ok(())
}

/// Run `program` with `args` and `input` on stdin; the combined output
/// on success, an error message otherwise.
fn run_with_stdin(program: &str, args: &[String], input: &str) -> Result<String, String> {
    use std::io::Write;
    let mut child = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run {program}: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(input.as_bytes())
            .map_err(|e| format!("cannot write to {program}: {e}"))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("cannot wait on {program}: {e}"))?;
    let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
    s.push_str(&String::from_utf8_lossy(&out.stderr));
    if !out.status.success() {
        return Err(format!("{program} failed ({})", out.status));
    }
    Ok(s)
}

/// Now, in milliseconds since the Unix epoch (the `Event` convention).
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// `ms` since the Unix epoch as `YYYY-MM-DDTHH:MM:SS.mmmZ` (UTC).
fn iso8601_utc(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let millis = (ms % 1000) as u32;
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let (y, mo, d) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        y, mo, d, h, m, s, millis
    )
}

/// Howard Hinnant's `civil_from_days`: days since 1970-01-01 to
/// (year, month, day).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// The text of a feed entry: the record's identity and verdict, and — on
/// a fail — the scrubbed excerpt. Never the request's patch.
fn feed_summary(cfg: &crate::config::Config, rec: &QaRecord) -> String {
    let verdict = rec.verdict.clone().unwrap_or_else(|| "unknown".to_owned());
    let mut s = format!("{}: {verdict}", rec.request_id);
    if let Some(sha) = &rec.commit {
        s.push_str(&format!(", commit {sha}"));
    }
    s.push_str(&format!(", mode {}", mode_name(rec.request.mode)));
    if let Some(r) = rec
        .request
        .r#ref
        .as_deref()
        .filter(|r| !r.trim().is_empty())
    {
        s.push_str(&format!(", ref {r}"));
    }
    if let Some(excerpt) = &rec.excerpt {
        s.push_str(&format!("\n{}", crate::worker::scrub_secrets(cfg, excerpt)));
    }
    s
}

/// The selected project's config and every QA record on its state root,
/// re-read per request: `projects::load` the registry,
/// `projects::resolve` the selected project, `Config::load_resolved` its
/// config, and `read_all_records` over its state root. Any failure at any
/// step — no registry, no selected project, an unreadable config, an
/// unreadable qa directory — is `None`, so the L16b feeds answer 200 with
/// an empty feed rather than failing.
pub fn feed_source(registry: &Path) -> Option<(crate::config::Config, Vec<QaRecord>)> {
    let reg = crate::projects::load(registry).ok()?;
    let config_path = crate::projects::resolve(&reg, None).ok()?;
    let cfg = crate::config::Config::load_resolved(&config_path).ok()?;
    let records = read_all_records(&cfg.factory.state_root).ok()?;
    Some((cfg, records))
}

/// The Atom feed of the finished records (L16b serves it over HTTP): one
/// `<entry>` per record with a verdict, in input order. Verdicts and
/// scrubbed excerpts only — never the request's patch, never a secret.
pub fn format_atom_feed(cfg: &crate::config::Config, records: &[QaRecord], now_ms: u64) -> String {
    let updated = iso8601_utc(now_ms);
    let mut s = String::new();
    s.push_str("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n");
    s.push_str("<feed xmlns=\"http://www.w3.org/2005/Atom\">\n");
    s.push_str("<id>urn:fabricate:qa</id>\n");
    s.push_str("<title>Fabricate QA results</title>\n");
    s.push_str(&format!("<updated>{updated}</updated>\n"));
    for rec in records.iter().filter(|r| r.verdict.is_some()) {
        let verdict = rec.verdict.clone().unwrap_or_else(|| "unknown".to_owned());
        s.push_str("<entry>\n");
        s.push_str(&format!(
            "<id>urn:fabricate:qa:{}</id>\n",
            xml_escape(&rec.request_id)
        ));
        s.push_str(&format!(
            "<title>{}</title>\n",
            xml_escape(&format!("{}: {verdict}", rec.request_id))
        ));
        s.push_str(&format!("<updated>{updated}</updated>\n"));
        s.push_str(&format!(
            "<summary>{}</summary>\n",
            xml_escape(&feed_summary(cfg, rec))
        ));
        s.push_str("</entry>\n");
    }
    s.push_str("</feed>\n");
    s
}

/// The CloudEvents feed of the finished records (L16b serves it over
/// HTTP): a JSON array with one CloudEvents 1.0 event per record with a
/// verdict, in input order. Verdicts and scrubbed excerpts only — never
/// the request's patch, never a secret.
pub fn format_cloudevents_feed(
    cfg: &crate::config::Config,
    records: &[QaRecord],
    now_ms: u64,
) -> String {
    let events: Vec<serde_json::Value> = records
        .iter()
        .filter(|r| r.verdict.is_some())
        .map(|rec| {
            let verdict = rec.verdict.clone().unwrap_or_else(|| "unknown".to_owned());
            let mut data = json!({
                "request_id": rec.request_id,
                "verdict": verdict,
                "commit": rec.commit.as_ref(),
                "mode": rec.request.mode,
            });
            if let Some(excerpt) = &rec.excerpt {
                data["excerpt"] = json!(crate::worker::scrub_secrets(cfg, excerpt));
            }
            json!({
                "specversion": "1.0",
                "id": rec.request_id,
                "source": "/fabricate/qa",
                "type": QA_FINISHED,
                "time": iso8601_utc(now_ms),
                "datacontenttype": "application/json",
                "data": data,
            })
        })
        .collect();
    crate::worker::scrub_secrets(cfg, &serde_json::to_string(&events).unwrap_or_default())
}

/// Escape `&`, `<` and `>` for an XML text node.
fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    out
}

/// `land` or `check`, the wire form of [`QaMode`].
fn mode_name(mode: QaMode) -> &'static str {
    if mode == QaMode::Land {
        "land"
    } else {
        "check"
    }
}

/// `git apply` in `dir` with `patch` on stdin; (ok, combined output).
fn git_apply(cfg: &crate::config::Config, dir: &Path, patch: &str) -> (bool, String) {
    use std::io::Write;
    let mut child = match std::process::Command::new(cfg.tools.git())
        .arg("-C")
        .arg(dir)
        .arg("apply")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(e) => return (false, format!("cannot run git: {e}")),
    };
    if let Some(mut stdin) = child.stdin.take() {
        if let Err(e) = stdin.write_all(patch.as_bytes()) {
            return (false, format!("cannot write the patch to git apply: {e}"));
        }
    }
    match child.wait_with_output() {
        Ok(out) => {
            let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
            s.push_str(&String::from_utf8_lossy(&out.stderr));
            (out.status.success(), s)
        }
        Err(e) => (false, format!("cannot run git: {e}")),
    }
}
