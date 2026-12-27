//! QA requests: submit a QA run for a `ref` or `patch`, persist the queued
//! record, and wake the factory with exactly one inbox event.
//!
//! ```text
//! <state_root>/state/qa/<request_id>.json   one QaRecord per request
//! ```
//!
//! `submit` validates the request, allocates a unique `qa-NNNNNN`
//! `request_id` serialized under the shared `atomic::lock_for_edit` lock
//! (one plus the highest `qa-NNNNNN` record already on disk), writes the
//! `Queued` record with the normalized request atomically, and emits one
//! wake event to the factory inbox: `land.requested` for `QaMode::Land`,
//! `qa.requested` for `QaMode::Check`. On validation failure nothing is
//! written and no event is emitted. No timers (docs/RULES.md §1).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::atomic;
use crate::event::Event;
use crate::inbox::Inbox;

/// The wake event for `QaMode::Land`: the QA run gates a land.
pub const LAND_REQUESTED: &str = "land.requested";
/// The wake event for `QaMode::Check`: the QA run only checks.
pub const QA_REQUESTED: &str = "qa.requested";

/// The jobs a QA run may request.
pub const KNOWN_JOBS: &[&str] = &[
    "ci", "impact", "testgen", "fuzz", "deps", "eval", "browser", "grinder",
];

/// The jobs a request gets when it names none.
pub const DEFAULT_JOBS: &[&str] = &["ci"];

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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaRecord {
    /// `qa-NNNNNN`, unique per state root.
    pub request_id: String,
    pub state: QaState,
    /// The normalized request: `jobs` defaulted to `["ci"]` when empty.
    pub request: QaRequest,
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
/// write the `Queued` record with the normalized request to
/// `<state_root>/state/qa/<request_id>.json` atomically, and emit exactly
/// one wake event to the factory inbox — [`LAND_REQUESTED`] for
/// `QaMode::Land`, [`QA_REQUESTED`] for `QaMode::Check` — with a payload
/// carrying `request_id`, `mode`, `ref`, `jobs`, `targets`, and `project`.
/// Returns the `request_id`. On validation failure nothing is written and
/// no event is emitted.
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
    };
    let record_path = qa_dir.join(format!("{}.json", record.request_id));
    atomic::write_json_atomic(&record_path, &record).map_err(|e| QaError::Io {
        path: record_path,
        source: e,
    })?;
    emit_wake(state_root, &record)?;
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
// held for land. The schedule is recorded durably under
// `<state_root>/state/qa/` so it is observable and survives a restart.
// No timers, no polling (docs/RULES.md §1).

/// The priority class of a queued QA record: merge-blocking land requests
/// first, agent checks next, background last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QaClass {
    /// A `Land` mode record: it gates a land, so it is scheduled first and
    /// may take a reserved slot.
    Land,
    /// A `Check` mode record with a job outside `[qa] background`: an agent
    /// check, scheduled next, on a non-reserved slot.
    Agent,
    /// A `Check` mode record whose jobs are all in `[qa] background`:
    /// scheduled last, and held (out of the lane queue) while no
    /// non-reserved slot is free.
    Background,
}

impl QaClass {
    /// The scheduling priority: lower runs first.
    fn priority(self) -> u8 {
        match self {
            QaClass::Land => 0,
            QaClass::Agent => 1,
            QaClass::Background => 2,
        }
    }
}

/// The durable qa-stage schedule at `<state_root>/state/qa/schedule.json`:
/// which run holds which slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct QaSchedule {
    runs: Vec<QaScheduleRun>,
}

/// One scheduled run: its identity `(ref, patch, jobs)` and the slot it
/// holds, if any (`None` when held, out of the lane queue).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct QaScheduleRun {
    #[serde(rename = "ref")]
    r#ref: Option<String>,
    patch: Option<String>,
    jobs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    slot: Option<u32>,
}

impl QaScheduleRun {
    fn matches(&self, key: &(Option<String>, Option<String>, Vec<String>)) -> bool {
        self.r#ref == key.0 && self.patch == key.1 && self.jobs == key.2
    }
}

/// A deduplicated run: its identity `(ref, patch, jobs)`, its priority
/// class, and the slot it holds once scheduled.
struct Run {
    key: (Option<String>, Option<String>, Vec<String>),
    class: QaClass,
    slot: Option<u32>,
}

/// The qa directory under `state_root`.
fn qa_dir(state_root: &Path) -> PathBuf {
    state_root.join("state").join("qa")
}

/// The schedule file: `<state_root>/state/qa/schedule.json`.
fn schedule_path(state_root: &Path) -> PathBuf {
    qa_dir(state_root).join("schedule.json")
}

/// Every queued QA record on disk, in `request_id` order. Files that are
/// not `qa-NNNNNN` records (the schedule, ...) are skipped, and an
/// unreadable or malformed record is skipped rather than fatal: the
/// scheduler schedules what it can read.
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

/// The last recorded schedule, or an empty one when none is recorded.
fn load_schedule(state_root: &Path) -> QaSchedule {
    match std::fs::read_to_string(schedule_path(state_root)) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
        Err(_) => QaSchedule::default(),
    }
}

/// Record `schedule` durably under `<state_root>/state/qa/`.
fn save_schedule(state_root: &Path, schedule: &QaSchedule) -> Result<(), QaError> {
    let dir = qa_dir(state_root);
    std::fs::create_dir_all(&dir).map_err(|e| QaError::Io {
        path: dir.clone(),
        source: e,
    })?;
    crate::atomic::write_json_atomic(&schedule_path(state_root), schedule).map_err(|e| {
        QaError::Io {
            path: schedule_path(state_root),
            source: e,
        }
    })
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

/// Run the qa-stage scheduler over every queued record on disk: classify
/// each into a priority class, deduplicate identical `(ref, patch, jobs)`
/// runs (they share one run and one slot), and schedule the runs over the
/// `[qa] slots` budget with `[qa] reserve_land_slots` held for land —
/// land first on the lowest free slot (a non-reserved slot when one is
/// free, otherwise a reserved slot), agent checks next on the
/// non-reserved slots, background last and only while a non-reserved slot
/// is free (held, out of the lane queue, otherwise). A slot a run already
/// holds is kept as long as the run still has records; a run whose records
/// are all gone frees its slot. The resulting schedule is recorded
/// durably under `<state_root>/state/qa/`. Returns the slot `record`'s run
/// holds, if it is running.
pub fn schedule_qa(
    state_root: &Path,
    qa: &QaConfig,
    lane_slots: u32,
    record: &QaRecord,
) -> Result<Option<u32>, QaError> {
    let records = read_all_records(state_root)?;

    // The slot budget: the fixed `[qa] slots`, or the qa lane's slots when
    // `auto` (no machine tier is consulted in this slice).
    let slots = match &qa.slots {
        QaSlots::Fixed(n) => *n,
        QaSlots::Auto => lane_slots.max(1),
    };
    let reserved = qa.reserve_land_slots().min(slots);
    let reserved_start = slots - reserved;

    // Group the records into deduplicated runs by `(ref, patch, jobs)`:
    // identical requests share one run (and one slot).
    let mut runs: Vec<Run> = Vec::new();
    for rec in &records {
        let key = (
            rec.request.r#ref.clone(),
            rec.request.patch.clone(),
            rec.request.jobs.clone(),
        );
        if !runs.iter().any(|r| r.key == key) {
            runs.push(Run {
                class: classify(rec, &qa.background),
                key,
                slot: None,
            });
        }
    }

    // Keep the slots the runs already hold (a run whose records are all
    // gone is not in `runs`, so it frees its slot).
    let existing = load_schedule(state_root);
    for run in &mut runs {
        if let Some(er) = existing.runs.iter().find(|er| er.matches(&run.key)) {
            run.slot = er.slot;
        }
    }

    let mut taken: std::collections::HashSet<u32> = runs.iter().filter_map(|r| r.slot).collect();

    // Schedule in priority order: land, agent checks, background.
    runs.sort_by(|a, b| {
        a.class
            .priority()
            .cmp(&b.class.priority())
            .then_with(|| a.key.cmp(&b.key))
    });
    for run in &mut runs {
        if run.slot.is_some() {
            continue;
        }
        let slot = match run.class {
            QaClass::Land => lowest_free(0, reserved_start, &taken)
                .or_else(|| lowest_free(reserved_start, slots, &taken)),
            QaClass::Agent | QaClass::Background => lowest_free(0, reserved_start, &taken),
        };
        if let Some(slot) = slot {
            taken.insert(slot);
            run.slot = Some(slot);
        }
    }

    let schedule = QaSchedule {
        runs: runs
            .iter()
            .map(|r| QaScheduleRun {
                r#ref: r.key.0.clone(),
                patch: r.key.1.clone(),
                jobs: r.key.2.clone(),
                slot: r.slot,
            })
            .collect(),
    };
    save_schedule(state_root, &schedule)?;

    // The slot the triggering record's run holds, if it is running.
    let key = (
        record.request.r#ref.clone(),
        record.request.patch.clone(),
        record.request.jobs.clone(),
    );
    Ok(schedule
        .runs
        .iter()
        .find(|r| r.matches(&key))
        .and_then(|r| r.slot))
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

/// The `[qa.env]` section: the environment around a QA run.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaEnvConfig {
    /// Commands run before the QA run.
    #[serde(default)]
    pub setup: Vec<String>,
    /// Commands run after the QA run.
    #[serde(default)]
    pub teardown: Vec<String>,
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
    }
    for (i, suite) in qa.browser.iter().enumerate() {
        if suite.command.is_empty() {
            return Err(format!(
                "`[[qa.browser]]` entry {i} (`{}`) has an empty `command`",
                suite.name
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
