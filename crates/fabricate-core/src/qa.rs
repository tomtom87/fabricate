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
