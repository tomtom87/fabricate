//! The plan grill (docs/specs.md, docs/RULES.md §5 and §6).
//!
//! A plan is grilled before any coding: first deterministic checks against
//! the real checkout (fail fast, no reviewer), then an estimate of the
//! prompt size (an oversized plan is reported, never sent to time out),
//! then a **fresh reviewer**: a new process per round that sees only the
//! spec and the plan, never the earlier objections.
//!
//! A failed plan is revised in place, never discarded: every round and its
//! objections are appended to the plan file's `## Grill history` and kept
//! in `state/plans/<name>.json`. After `max_rounds` failed rounds the plan
//! escalates, and further grills are refused until the spec changes (a
//! re-spec). Nothing here waits on a clock: a round runs when a
//! `plan.saved` job is claimed.

use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::atomic::{write_bytes_atomic, write_json_atomic};
use crate::config::GrillConfig;
use crate::spec::{is_code_path, lint, timer_findings, Limits, Spec};

#[derive(Debug, thiserror::Error)]
pub enum GrillError {
    /// The request itself is wrong (bad path, missing file, no `Spec:`).
    #[error("bad grill request: {0}")]
    BadRequest(String),
    #[error("grill state I/O on {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("corrupt plan record {path}: {reason}")]
    Corrupt { path: PathBuf, reason: String },
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> GrillError + '_ {
    move |source| GrillError::Io {
        path: path.to_path_buf(),
        source,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlanStatus {
    Approved,
    Revise,
    Escalated,
    Oversized,
    ReviewerFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RoundOutcome {
    Passed,
    Failed,
    /// Not reviewed: the prompt would be too big. Not counted.
    Oversized,
    /// The reviewer crashed or gave no verdict. Not counted.
    ReviewerFailed,
    /// Escalated and the spec has not changed. Not counted.
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Round {
    /// 1-based among counted rounds since the last re-spec; `None` for
    /// entries that were not counted.
    pub round: Option<u32>,
    pub event_id: String,
    pub outcome: RoundOutcome,
    /// `static checks`, `reviewer` or `size estimate`.
    pub by: String,
    pub objections: Vec<String>,
    pub estimated_tokens: u64,
    pub plan_hash: String,
    pub spec_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanRecord {
    pub name: String,
    pub plan: String,
    pub spec: String,
    pub status: PlanStatus,
    /// Failed rounds since the last pass or re-spec.
    pub failed_rounds: u32,
    pub rounds: Vec<Round>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Approved {
        round: u32,
    },
    Revise {
        round: u32,
        objections: Vec<String>,
    },
    Escalated {
        rounds: u32,
        objections: Vec<String>,
    },
    Oversized {
        tokens: u64,
        limit: u64,
    },
    ReviewerFailed {
        reason: String,
    },
    Blocked {
        reason: String,
    },
}

impl Verdict {
    /// The event kind this verdict announces.
    pub fn kind(&self) -> &'static str {
        match self {
            Verdict::Approved { .. } => "plan.approved",
            Verdict::Revise { .. } => "plan.revise",
            Verdict::Escalated { .. } => "plan.escalated",
            Verdict::Oversized { .. } => "plan.oversized",
            Verdict::ReviewerFailed { .. } => "plan.reviewer.failed",
            Verdict::Blocked { .. } => "plan.blocked",
        }
    }
}

#[derive(Debug, Clone)]
pub struct GrillReport {
    pub record: PlanRecord,
    pub verdict: Verdict,
}

pub struct GrillInput<'a> {
    pub checkout: &'a Path,
    pub state_root: &'a Path,
    /// Specs directory, relative to the checkout.
    pub specs_dir: &'a Path,
    /// The plan file, relative to the checkout.
    pub plan: &'a str,
    pub event_id: &'a str,
    pub limits: Limits,
    pub grill: &'a GrillConfig,
}

const HISTORY: &str = "## Grill history";

/// Split a plan into the part a reviewer sees and the history Fabricate
/// keeps after it.
pub fn plan_history(text: &str) -> (&str, Option<&str>) {
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        if line.trim_end() == HISTORY {
            return (&text[..at], Some(&text[at..]));
        }
        at += line.len();
    }
    (text, None)
}

/// A path inside the checkout: relative, with no `..`.
pub fn repo_path(checkout: &Path, rel: &str) -> Result<PathBuf, String> {
    let p = Path::new(rel);
    if rel.is_empty()
        || !p
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(format!("`{rel}` must be a relative path inside the repo"));
    }
    Ok(checkout.join(p))
}

pub(crate) fn header<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case(key)
            .then(|| v.trim().trim_matches('`'))
    })
}

/// FNV-1a, enough to tell "did this file change" without a dependency.
pub(crate) fn hash(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

pub(crate) fn plan_name(rel: &str) -> Result<String, String> {
    let stem = Path::new(rel)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ok = !stem.is_empty()
        && stem
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    ok.then_some(stem)
        .ok_or_else(|| format!("plan file `{rel}` must be named `<spec-name>.md`"))
}

fn read_in_repo(checkout: &Path, rel: &str, what: &str) -> Result<String, GrillError> {
    let p = repo_path(checkout, rel).map_err(GrillError::BadRequest)?;
    fs::read_to_string(&p)
        .map_err(|e| GrillError::BadRequest(format!("cannot read {what} {rel}: {e}")))
}

/// Punctuation that may wrap a token in the plan.
fn wrap(c: char) -> bool {
    "`'\"()[]{}<>,;:".contains(c)
}

/// The file-modifying verbs (docs/specs.md), in base, -s/-es and -ing form.
const TOUCH_VERBS: &[&str] = &[
    "add",
    "adds",
    "adding",
    "change",
    "changes",
    "changing",
    "create",
    "creates",
    "creating",
    "delete",
    "deletes",
    "deleting",
    "edit",
    "edits",
    "editing",
    "extend",
    "extends",
    "extending",
    "fix",
    "fixes",
    "fixing",
    "modify",
    "modifies",
    "modifying",
    "move",
    "moves",
    "moving",
    "refactor",
    "refactors",
    "refactoring",
    "rename",
    "renames",
    "renaming",
    "remove",
    "removes",
    "removing",
    "replace",
    "replaces",
    "replacing",
    "rewrite",
    "rewrites",
    "rewriting",
    "touch",
    "touches",
    "touching",
    "update",
    "updates",
    "updating",
    "write",
    "writes",
    "writing",
];

/// A file-modifying verb, after the punctuation that may wrap it.
fn touch_verb(tok: &str) -> bool {
    let t = tok
        .trim_start_matches(wrap)
        .trim_end_matches(|c: char| wrap(c) || c == '.' || c == '!' || c == '?');
    TOUCH_VERBS.iter().any(|v| v.eq_ignore_ascii_case(t))
}

/// Checks against the real checkout. Empty means the reviewer may run.
pub fn static_objections(
    checkout: &Path,
    specs_dir: &Path,
    spec: &Spec,
    plan_body: &str,
    limits: &Limits,
    grill: &GrillConfig,
) -> Vec<String> {
    let mut out: Vec<String> = lint(spec, limits)
        .into_iter()
        .map(|f| format!("spec: {}", f.message))
        .collect();
    for f in &spec.files {
        let path = match repo_path(checkout, f.path.trim_end_matches('/')) {
            Ok(p) => p,
            Err(e) => {
                out.push(format!("Files: {e}"));
                continue;
            }
        };
        let exists = path.exists();
        if f.new && exists {
            out.push(format!(
                "Files: {} is marked (new) but already exists",
                f.path
            ));
        } else if !f.new && !exists {
            out.push(format!(
                "Files: {} is not in the repo and not marked (new)",
                f.path
            ));
        }
    }
    if let Some(acc) = &spec.acceptance {
        if let Ok(text) = repo_path(checkout, &acc.file)
            .and_then(|p| fs::read_to_string(p).map_err(|e| e.to_string()))
        {
            let is_update = spec
                .update_tests
                .iter()
                .any(|t| t.starts_with(&format!("{}::{}", acc.file, acc.test)));
            if !is_update && contains_word(&text, &acc.test) {
                out.push(format!(
                    "acceptance test {} already exists in {}: a new acceptance test must fail \
                     first, so name a new one or mark it an `Update:` that fails first",
                    acc.test, acc.file
                ));
            }
        }
    }
    for d in &spec.depends {
        if !checkout.join(specs_dir).join(format!("{d}.md")).is_file() {
            out.push(format!(
                "Depends: spec {d} is not in {}; write it first",
                specs_dir.display()
            ));
        }
    }
    let listed: Vec<&str> = spec.files.iter().map(|f| f.path.as_str()).collect();
    let mut named = Vec::new();
    for line in plan_body.lines() {
        let toks: Vec<&str> = line.split_whitespace().collect();
        let mut last_path: Option<usize> = None;
        for (i, tok) in toks.iter().enumerate() {
            let t = tok
                .trim_start_matches(wrap)
                .trim_end_matches(|c: char| wrap(c) || c == '.' || c == '!' || c == '?');
            let t = t.split("::").next().unwrap_or(t);
            let path = t.contains('/') && (is_code_path(t) || crate::spec::is_test_path(t));
            if !path {
                continue;
            }
            // A path is a touched file only when a file-modifying verb acts
            // on it: earlier on the line, with no other path-like token
            // between the verb and the path. A path quoted as content is
            // not touched.
            let touched = match last_path {
                None => toks[..i].iter().any(|v| touch_verb(v)),
                Some(p) => toks[p + 1..i].iter().any(|v| touch_verb(v)),
            };
            last_path = Some(i);
            if touched && !listed.contains(&t) && !named.contains(&t) {
                named.push(t);
                out.push(format!(
                    "the plan touches {t} but the spec's `Files:` does not list it: add it to \
                     the spec (and split if that is too big) or drop it from the plan"
                ));
            }
        }
    }
    out.extend(
        timer_findings(plan_body)
            .into_iter()
            .map(|f| format!("plan: {}", f.message)),
    );
    if let (Some(author), Some(reviewer)) = (header(plan_body, "Author"), &grill.reviewer_name) {
        if author.eq_ignore_ascii_case(reviewer) {
            out.push(format!(
                "the plan's author `{author}` cannot grill it: a fresh reviewer is required \
                 (RULES.md §6)"
            ));
        }
    }
    out
}

fn contains_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + word.len()..].chars().next();
        let edge = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        edge(before) && edge(after)
    })
}

/// Rough prompt size: the reviewer (and later the coder) reads the spec,
/// the plan and every listed file. Four bytes per token is the usual rule
/// of thumb for English and code.
pub fn estimate_tokens(checkout: &Path, spec: &Spec, spec_text: &str, plan_body: &str) -> u64 {
    let mut bytes = (REVIEW_PROMPT.len() + spec_text.len() + plan_body.len()) as u64;
    for f in &spec.files {
        if let Ok(p) = repo_path(checkout, &f.path) {
            if let Ok(m) = fs::metadata(&p) {
                if m.is_file() {
                    bytes += m.len();
                }
            }
        }
    }
    bytes.div_ceil(4)
}

pub const REVIEW_PROMPT: &str = "\
You are the grill: a fresh reviewer who has not seen this plan before. Find why it will fail \
before any code is written. Your working directory is the repository the plan will be built in; \
read it, do not change it. Check the spec and the plan against the real code: a file or function \
that does not exist or is named wrong, a test that must change but is not listed, an acceptance \
test that cannot fail first, wiring nobody owns, a step that needs a timer instead of an event. \
Report only defects you verified in the repository; no style notes. Reply with one JSON object \
and nothing else: {\"pass\": true, \"objections\": []}, where pass is true only when you found no \
defect and each objection is one line the planner can act on.";

/// Run one fresh reviewer process. `Ok((pass, objections))`, or
/// `Err(reason)` when it gave no usable verdict.
fn review(
    grill: &GrillConfig,
    checkout: &Path,
    prompt: &str,
    round: u32,
    plan: &str,
    spec: &str,
) -> Result<(bool, Vec<String>), String> {
    let (cmd, args) = grill
        .reviewer
        .split_first()
        .ok_or("no `[grill] reviewer` is configured")?;
    let mut child = Command::new(cmd)
        .args(args)
        .current_dir(checkout)
        .env("FABRICATE_GRILL_ROUND", round.to_string())
        .env("FABRICATE_GRILL_PLAN", plan)
        .env("FABRICATE_GRILL_SPEC", spec)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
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
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: String = err
            .trim()
            .chars()
            .rev()
            .take(300)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        return Err(format!("reviewer exited with {}: {tail}", out.status));
    }
    parse_verdict(&String::from_utf8_lossy(&out.stdout)).ok_or_else(|| {
        "the reviewer's reply had no `{\"pass\": .., \"objections\": [..]}` object".into()
    })
}

fn parse_verdict(text: &str) -> Option<(bool, Vec<String>)> {
    #[derive(Deserialize)]
    struct V {
        pass: bool,
        #[serde(default, alias = "amendments")]
        objections: Vec<String>,
    }
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    let v: V = serde_json::from_str(text.get(start..=end)?).ok()?;
    Some((v.pass, v.objections))
}

/// Grill one plan once. See the module docs for the order of checks.
pub fn grill_plan(input: &GrillInput) -> Result<GrillReport, GrillError> {
    let name = plan_name(input.plan).map_err(GrillError::BadRequest)?;
    let plan_path = repo_path(input.checkout, input.plan).map_err(GrillError::BadRequest)?;
    let pre_text = read_in_repo(input.checkout, input.plan, "plan")?;
    let (pre_body, _) = plan_history(&pre_text);
    let spec_rel = header(pre_body, "Spec")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| GrillError::BadRequest(format!("plan {} has no `Spec:` line", input.plan)))?
        .to_owned();
    let spec_text = read_in_repo(input.checkout, &spec_rel, "spec")?;
    let spec = Spec::parse(&spec_text);

    // Workers run outside the single writer. Two grills of the same plan
    // (a two-slot grill lane, or two workers) take turns on its record and
    // its file; the OS lock is released if a worker dies.
    let lock_dir = plans_dir(input.state_root);
    fs::create_dir_all(&lock_dir).map_err(io(&lock_dir))?;
    let lock_path = lock_dir.join(format!(".{name}.lock"));
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(io(&lock_path))?;
    lock.lock().map_err(io(&lock_path))?;
    let plan_text = read_in_repo(input.checkout, input.plan, "plan")?;
    let (body, _) = plan_history(&plan_text);

    let reader = PlanReader::new(input.state_root);
    let mut rec = reader.get(&name)?.unwrap_or(PlanRecord {
        name: name.clone(),
        plan: input.plan.to_owned(),
        spec: spec_rel.clone(),
        status: PlanStatus::Revise,
        failed_rounds: 0,
        rounds: Vec::new(),
    });
    rec.plan = input.plan.to_owned();
    rec.spec = spec_rel.clone();
    let spec_hash = hash(&spec_text);
    let plan_hash = hash(body);
    let last_spec = rec.rounds.last().map(|r| r.spec_hash.clone());
    let respec = last_spec.as_deref().is_some_and(|h| h != spec_hash);
    if respec {
        rec.failed_rounds = 0;
    }
    let max = input.grill.max_rounds();
    let tokens = estimate_tokens(input.checkout, &spec, &spec_text, body);
    let mut entry = Round {
        round: None,
        event_id: input.event_id.to_owned(),
        outcome: RoundOutcome::Blocked,
        by: String::new(),
        objections: Vec::new(),
        estimated_tokens: tokens,
        plan_hash,
        spec_hash,
    };

    let verdict = if rec.status == PlanStatus::Escalated && !respec {
        let reason = format!(
            "escalated after {} failed rounds; re-spec it (change {spec_rel}) before grilling again",
            rec.failed_rounds
        );
        entry.by = "escalation".into();
        entry.objections = vec![reason.clone()];
        Verdict::Blocked { reason }
    } else {
        let statics = static_objections(
            input.checkout,
            input.specs_dir,
            &spec,
            body,
            &input.limits,
            input.grill,
        );
        let limit = input.grill.max_prompt_tokens();
        let round = rec.failed_rounds + 1;
        let reviewed = if !statics.is_empty() {
            entry.by = "static checks".into();
            Some((false, statics))
        } else if tokens > limit {
            entry.by = "size estimate".into();
            entry.outcome = RoundOutcome::Oversized;
            entry.objections = vec![format!(
                "~{tokens} tokens to review, over the {limit} budget: split the spec and plan \
                 rather than let the review time out"
            )];
            rec.status = PlanStatus::Oversized;
            None
        } else {
            entry.by = "reviewer".into();
            let prompt = format!(
                "{REVIEW_PROMPT}\n\n## Spec ({spec_rel})\n{spec_text}\n## Plan ({})\n{body}",
                input.plan
            );
            match review(
                input.grill,
                input.checkout,
                &prompt,
                round,
                input.plan,
                &spec_rel,
            ) {
                Ok(v) => Some(v),
                Err(reason) => {
                    entry.outcome = RoundOutcome::ReviewerFailed;
                    entry.objections = vec![reason];
                    rec.status = PlanStatus::ReviewerFailed;
                    None
                }
            }
        };
        match reviewed {
            None if entry.outcome == RoundOutcome::Oversized => {
                Verdict::Oversized { tokens, limit }
            }
            None => Verdict::ReviewerFailed {
                reason: entry.objections[0].clone(),
            },
            Some((pass, objections)) => {
                entry.round = Some(round);
                entry.objections = objections.clone();
                if pass && objections.is_empty() {
                    entry.outcome = RoundOutcome::Passed;
                    rec.failed_rounds = 0;
                    rec.status = PlanStatus::Approved;
                    Verdict::Approved { round }
                } else {
                    entry.outcome = RoundOutcome::Failed;
                    if entry.objections.is_empty() {
                        entry.objections =
                            vec!["the reviewer failed the plan without saying why".into()];
                    }
                    rec.failed_rounds = round;
                    if round >= max {
                        rec.status = PlanStatus::Escalated;
                        Verdict::Escalated {
                            rounds: round,
                            objections: entry.objections.clone(),
                        }
                    } else {
                        rec.status = PlanStatus::Revise;
                        Verdict::Revise {
                            round,
                            objections: entry.objections.clone(),
                        }
                    }
                }
            }
        }
    };

    append_history(&plan_path, &plan_text, &entry, &verdict)?;
    rec.rounds.push(entry);
    save(input.state_root, &rec)?;
    Ok(GrillReport {
        record: rec,
        verdict,
    })
}

fn append_history(
    path: &Path,
    text: &str,
    entry: &Round,
    verdict: &Verdict,
) -> Result<(), GrillError> {
    let mut out = text.to_owned();
    if plan_history(text).1.is_none() {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&format!(
            "\n{HISTORY}\n\nKept by Fabricate. A plan that fails the grill is revised in place, \
             never discarded (RULES.md §6). The reviewer does not see this section.\n"
        ));
    }
    let head = match (verdict, entry.round) {
        (Verdict::Approved { .. }, Some(n)) => format!("Round {n}: passed ({})", entry.by),
        (Verdict::Escalated { rounds, .. }, Some(n)) => format!(
            "Round {n}: failed ({}), escalated after {rounds} failed rounds",
            entry.by
        ),
        (_, Some(n)) => format!("Round {n}: failed ({})", entry.by),
        (Verdict::Oversized { .. }, None) => "Not reviewed: oversized".into(),
        (Verdict::ReviewerFailed { .. }, None) => {
            "Not counted: the reviewer gave no verdict".into()
        }
        (_, None) => "Not grilled: escalated".into(),
    };
    out.push_str(&format!("\n### {head}\n\nEvent `{}`.", entry.event_id));
    if entry.estimated_tokens > 0 {
        out.push_str(&format!(" About {} tokens.", entry.estimated_tokens));
    }
    out.push('\n');
    if !entry.objections.is_empty() {
        out.push('\n');
        for o in &entry.objections {
            out.push_str(&format!("- {}\n", o.replace('\n', " ")));
        }
    }
    write_bytes_atomic(path, out.as_bytes()).map_err(io(path))
}

fn plans_dir(state_root: &Path) -> PathBuf {
    state_root.join("state").join("plans")
}

/// Crate-private: only the single writer saves plan records.
pub(crate) fn save(state_root: &Path, rec: &PlanRecord) -> Result<(), GrillError> {
    let d = plans_dir(state_root);
    fs::create_dir_all(&d).map_err(io(&d))?;
    let p = d.join(format!("{}.json", rec.name));
    write_json_atomic(&p, rec).map_err(io(&p))
}

/// Lock-free, read-only view of plan records.
#[derive(Debug, Clone)]
pub struct PlanReader {
    dir: PathBuf,
}

impl PlanReader {
    pub fn new(state_root: &Path) -> Self {
        PlanReader {
            dir: plans_dir(state_root),
        }
    }

    pub fn get(&self, name: &str) -> Result<Option<PlanRecord>, GrillError> {
        let p = self.dir.join(format!("{name}.json"));
        match fs::read_to_string(&p) {
            Ok(t) => serde_json::from_str(&t)
                .map(Some)
                .map_err(|e| GrillError::Corrupt {
                    path: p,
                    reason: e.to_string(),
                }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(source) => Err(GrillError::Io { path: p, source }),
        }
    }

    /// Every plan record, by name.
    pub fn list(&self) -> Result<Vec<PlanRecord>, GrillError> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(source) => {
                return Err(GrillError::Io {
                    path: self.dir.clone(),
                    source,
                })
            }
        };
        let mut names: Vec<String> = entries
            .filter_map(Result::ok)
            .filter_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                (!n.starts_with('.')).then(|| n.strip_suffix(".json").map(str::to_owned))?
            })
            .collect();
        names.sort();
        let mut out = Vec::new();
        for n in names {
            if let Some(r) = self.get(&n)? {
                out.push(r);
            }
        }
        Ok(out)
    }
}
