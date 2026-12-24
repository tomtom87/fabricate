//! Gates (docs/gates.md): a first-class stage that decides whether a change
//! goes on.
//!
//! A gate job (`code.done`, `pr.opened`, `pr.updated` or `gate.requested`)
//! runs the configured checks in the ticket's worktree, in order: commands
//! (tests, lint), the acceptance test, spec conformance, blast radius,
//! fail-closed coverage, and System 1 ([`crate::system1`]). Each check
//! passes, fails or holds, with a reason. The stage announces:
//!
//! - `gate.passed` when every check passed;
//! - `gate.failed` when any failed (route it back to the coder, which
//!   revises in place with the reasons in its brief);
//! - `gate.escalated` instead, once a ticket has failed the gate
//!   `max_failures` times on the same spec: back for re-spec, not round
//!   again (anti-spiral). It stays `gate.blocked` until the spec changes;
//! - `gate.held` when nothing failed but a check held it for a person.
//!   A `gate.resolve` event (`fabricated resolve`) releases it
//!   (`gate.passed`) or fails it (`gate.failed`).
//!
//! The ticket, plan and spec travel on in every payload, so routes can send
//! `gate.passed` straight to the merge stage. The gate reads; it does not
//! commit or change the worktree. Records are in `state/gates/`.
//!
//! A command check that fails keeps an excerpt of its output in `tail`
//! ([`crate::coder::failure_excerpt`]): the whole output if it is short,
//! otherwise the context around the first failure line and the end.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::atomic::write_json_atomic;
use crate::bench::measure;
use crate::coder;
use crate::config::{Config, GateCheck, GateKind};
use crate::event::Event;
use crate::grill::{hash, header, plan_history, repo_path};
use crate::spec::{is_code_path, is_test_path, Spec};
use crate::system1::{self, ChangeStats, CheckSummary, Question, S1Verdict};
use crate::tickets::TicketReader;

/// Reports kept per ticket.
const KEEP: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GateStatus {
    /// Not gated yet (or reset by a re-spec).
    #[default]
    Pending,
    Passed,
    Failed,
    Held,
    Escalated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Pass,
    Fail,
    Hold,
}

impl CheckStatus {
    fn word(self) -> &'static str {
        match self {
            CheckStatus::Pass => "pass",
            CheckStatus::Fail => "fail",
            CheckStatus::Hold => "hold",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckResult {
    pub name: String,
    pub kind: GateKind,
    pub status: CheckStatus,
    pub reason: String,
    pub ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tail: Option<String>,
    #[serde(default)]
    pub detail: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateReport {
    pub event_id: String,
    /// The event gated (`code.done`, `pr.opened`, ...) or `gate.resolve`.
    pub source: String,
    pub verdict: GateStatus,
    pub checks: Vec<CheckResult>,
    pub changed: Vec<String>,
    pub reasons: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateRecord {
    pub ticket: String,
    /// The spec the failure count belongs to; a new spec starts again.
    pub spec_hash: String,
    /// Failed gate runs since the last pass, on this spec.
    pub failures: u32,
    pub status: GateStatus,
    /// The ticket, plan, spec and source of the last gated change.
    pub refs: Value,
    /// Oldest first; the last is the latest.
    pub history: Vec<GateReport>,
}

impl GateRecord {
    pub fn latest(&self) -> Option<&GateReport> {
        self.history.last()
    }
}

fn dir(state_root: &Path) -> PathBuf {
    state_root.join("state").join("gates")
}

/// Read-only view of gate records. Takes no lock.
#[derive(Debug, Clone)]
pub struct GateReader {
    state_root: PathBuf,
}

impl GateReader {
    pub fn new(state_root: &Path) -> Self {
        GateReader {
            state_root: state_root.to_path_buf(),
        }
    }

    pub fn get(&self, ticket: &str) -> std::io::Result<Option<GateRecord>> {
        match fs::read_to_string(dir(&self.state_root).join(format!("{ticket}.json"))) {
            Ok(t) => serde_json::from_str(&t)
                .map(Some)
                .map_err(std::io::Error::other),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn list(&self) -> std::io::Result<Vec<GateRecord>> {
        let d = dir(&self.state_root);
        let rd = match fs::read_dir(&d) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut out = Vec::new();
        for e in rd {
            let p = e?.path();
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned());
            if let Some(t) = name
                .as_deref()
                .filter(|n| !n.starts_with('.'))
                .and_then(|n| n.strip_suffix(".json"))
            {
                if let Some(r) = self.get(t)? {
                    out.push(r);
                }
            }
        }
        out.sort_by(|a, b| a.ticket.cmp(&b.ticket));
        Ok(out)
    }
}

/// Hold the ticket's gate lock: two gate jobs of one ticket take turns. The
/// OS drops it if the worker dies.
fn lock(state_root: &Path, ticket: &str) -> Result<fs::File, String> {
    let d = dir(state_root);
    fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    let f = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(d.join(format!(".{ticket}.lock")))
        .map_err(|e| e.to_string())?;
    f.lock().map_err(|e| e.to_string())?;
    Ok(f)
}

fn save(state_root: &Path, rec: &mut GateRecord) -> Result<(), String> {
    if rec.history.len() > KEEP {
        rec.history.drain(..rec.history.len() - KEEP);
    }
    write_json_atomic(&dir(state_root).join(format!("{}.json", rec.ticket)), rec)
        .map_err(|e| e.to_string())
}

fn merged(base: &Value, extra: Value) -> Value {
    let mut p = base.clone();
    if let (Some(p), Some(e)) = (p.as_object_mut(), extra.as_object()) {
        p.extend(e.clone());
    }
    p
}

/// The gate stage.
pub fn run(cfg: &Config, job: &Event) -> Result<(&'static str, Value), String> {
    if job.kind == "gate.resolve" {
        resolve(cfg, job)
    } else {
        gate(cfg, job)
    }
}

// ---- what changed ----------------------------------------------------

/// The files a change touches against the base branch (committed on the
/// ticket's branch, or still in the worktree), with line counts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Change {
    pub files: Vec<String>,
    pub stats: ChangeStats,
}

fn git_out(cfg: &Config, wt: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new(cfg.tools.git())
        .arg("-C")
        .arg(wt)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn changed(cfg: &Config, wt: &Path, base: &str) -> Result<Change, String> {
    let mb = git_out(cfg, wt, &["merge-base", "HEAD", base])?
        .trim()
        .to_owned();
    let keep = |p: &str| !p.is_empty() && !p.starts_with(".fabricate/");
    let mut files = BTreeSet::new();
    let (mut added, mut removed) = (0u64, 0u64);
    for line in git_out(cfg, wt, &["diff", "--numstat", "--no-renames", &mb])?.lines() {
        let mut f = line.splitn(3, '\t');
        let (a, r, p) = (f.next(), f.next(), f.next());
        let Some(p) = p.filter(|p| keep(p)) else {
            continue;
        };
        added += a.and_then(|n| n.parse::<u64>().ok()).unwrap_or(0);
        removed += r.and_then(|n| n.parse::<u64>().ok()).unwrap_or(0);
        files.insert(p.to_owned());
    }
    for p in git_out(cfg, wt, &["ls-files", "--others", "--exclude-standard"])?.lines() {
        if keep(p) {
            added += fs::read(wt.join(p))
                .map(|b| b.iter().filter(|c| **c == b'\n').count() as u64)
                .unwrap_or(0);
            files.insert(p.to_owned());
        }
    }
    let files: Vec<String> = files.into_iter().collect();
    let stats = ChangeStats {
        files: files.len(),
        code_files: files.iter().filter(|f| is_code_path(f)).count(),
        test_files: files.iter().filter(|f| is_test_path(f)).count(),
        lines_added: added,
        lines_removed: removed,
    };
    Ok(Change { files, stats })
}

// ---- coverage --------------------------------------------------------

/// LCOV to (file, lines found, lines hit), one per record.
pub fn parse_lcov(text: &str) -> Vec<(String, u64, u64)> {
    let mut out = Vec::new();
    let (mut sf, mut lf, mut lh) = (None::<String>, 0u64, 0u64);
    for line in text.lines().map(str::trim) {
        if let Some(p) = line.strip_prefix("SF:") {
            sf = Some(p.to_owned());
            (lf, lh) = (0, 0);
        } else if let Some(n) = line.strip_prefix("LF:") {
            lf = n.parse().unwrap_or(0);
        } else if let Some(n) = line.strip_prefix("LH:") {
            lh = n.parse().unwrap_or(0);
        } else if line == "end_of_record" {
            if let Some(f) = sf.take() {
                out.push((f, lf, lh));
            }
        }
    }
    out
}

// ---- the checks ------------------------------------------------------

struct Ctx<'a> {
    cfg: &'a Config,
    wt: &'a Path,
    spec: &'a Spec,
    spec_rel: &'a str,
    ticket: &'a str,
    change: &'a Change,
}

struct Outcome {
    status: CheckStatus,
    reason: String,
    tail: Option<String>,
    detail: Value,
}

fn out(status: CheckStatus, reason: impl Into<String>) -> Outcome {
    Outcome {
        status,
        reason: reason.into(),
        tail: None,
        detail: Value::Null,
    }
}

fn run_cmd(ctx: &Ctx, cmd: &[String], what: &str) -> Outcome {
    if cmd.is_empty() {
        return out(
            CheckStatus::Fail,
            format!("{what}: no command is configured"),
        );
    }
    let (ok, text) = coder::run_clean(cmd, ctx.wt, "", &[("FABRICATE_PHASE", "gate".into())]);
    Outcome {
        status: if ok {
            CheckStatus::Pass
        } else {
            CheckStatus::Fail
        },
        reason: format!(
            "{what}: `{}` {}",
            cmd.join(" "),
            if ok { "passed" } else { "failed" }
        ),
        tail: Some(coder::failure_excerpt(&text)),
        detail: Value::Null,
    }
}

fn acceptance(ctx: &Ctx) -> Outcome {
    let Some(acc) = &ctx.spec.acceptance else {
        return out(
            CheckStatus::Fail,
            format!(
                "acceptance: spec {} has no `Acceptance: file::test`",
                ctx.spec_rel
            ),
        );
    };
    if ctx.cfg.coder.test.is_empty() {
        return out(
            CheckStatus::Fail,
            "acceptance: `[coder] test` is not configured, so the test cannot be run",
        );
    }
    let cmd = coder::test_command(&ctx.cfg.coder.test, &acc.file, &acc.test);
    let mut o = run_cmd(ctx, &cmd, &format!("acceptance {}::{}", acc.file, acc.test));
    o.detail = json!({ "acceptance": format!("{}::{}", acc.file, acc.test) });
    o
}

fn spec_conformance(ctx: &Ctx) -> Outcome {
    let listed: BTreeSet<&str> = ctx.spec.files.iter().map(|f| f.path.as_str()).collect();
    let unlisted: Vec<&str> = ctx
        .change
        .files
        .iter()
        .map(String::as_str)
        .filter(|f| !listed.contains(f))
        .collect();
    let mut missing: Vec<String> = ctx
        .spec
        .files
        .iter()
        .filter(|f| f.new && !ctx.wt.join(&f.path).exists())
        .map(|f| f.path.clone())
        .collect();
    if let Some(acc) = &ctx.spec.acceptance {
        if !ctx.wt.join(&acc.file).is_file() && !missing.contains(&acc.file) {
            missing.push(acc.file.clone());
        }
    }
    let mut why = Vec::new();
    if !unlisted.is_empty() {
        why.push(format!(
            "changed but not in the spec's Files: {}",
            unlisted.join(", ")
        ));
    }
    if !missing.is_empty() {
        why.push(format!(
            "the spec needs these and they are missing: {}",
            missing.join(", ")
        ));
    }
    let detail = json!({ "unlisted": unlisted, "missing": missing, "listed": listed });
    if why.is_empty() {
        Outcome {
            detail,
            ..out(
                CheckStatus::Pass,
                format!("spec-conformance: every change is in {}", ctx.spec_rel),
            )
        }
    } else {
        Outcome {
            detail,
            ..out(
                CheckStatus::Fail,
                format!("spec-conformance: {}", why.join("; ")),
            )
        }
    }
}

fn blast_radius(ctx: &Ctx, c: &GateCheck) -> Outcome {
    let s = &ctx.change.stats;
    let denied: Vec<&str> = ctx
        .change
        .files
        .iter()
        .map(String::as_str)
        .filter(|f| c.deny.iter().any(|d| f.starts_with(d.as_str())))
        .collect();
    let mut why = Vec::new();
    if s.files > c.max_files() {
        why.push(format!("{} files > {}", s.files, c.max_files()));
    }
    if s.code_files > c.max_code_files() {
        why.push(format!(
            "{} code files > {}",
            s.code_files,
            c.max_code_files()
        ));
    }
    if !denied.is_empty() {
        why.push(format!("touches denied paths: {}", denied.join(", ")));
    }
    let detail = json!({
        "files": s.files, "code_files": s.code_files, "test_files": s.test_files,
        "lines_added": s.lines_added, "lines_removed": s.lines_removed,
        "max_files": c.max_files(), "max_code_files": c.max_code_files(), "denied": denied,
    });
    let shape = format!(
        "{} files ({} code, {} test), +{} -{} lines",
        s.files, s.code_files, s.test_files, s.lines_added, s.lines_removed
    );
    if why.is_empty() {
        Outcome {
            detail,
            ..out(CheckStatus::Pass, format!("blast-radius: {shape}"))
        }
    } else {
        Outcome {
            detail,
            ..out(
                CheckStatus::Fail,
                format!("blast-radius: {} ({shape})", why.join("; ")),
            )
        }
    }
}

fn coverage(ctx: &Ctx, c: &GateCheck) -> Outcome {
    let fail = |r: String| out(CheckStatus::Fail, format!("coverage: {r}"));
    if c.command.is_empty() {
        return fail(
            "cannot be shown: no coverage command is configured, and the gate is fail-closed"
                .into(),
        );
    }
    let report_rel = c.report.clone().unwrap_or_else(|| "lcov.info".into());
    let report = ctx.wt.join(&report_rel);
    let was_there = report.exists();
    let ran = run_cmd(ctx, &c.command, "coverage");
    let text = fs::read_to_string(&report);
    if !was_there {
        let _ = fs::remove_file(&report);
    }
    if ran.status != CheckStatus::Pass {
        return Outcome {
            tail: ran.tail,
            ..fail(format!(
                "cannot be shown: the coverage command failed ({})",
                ran.reason
            ))
        };
    }
    let Ok(text) = text else {
        return fail(format!("cannot be shown: no report at {report_rel}"));
    };
    let entries = parse_lcov(&text);
    let min = c.min_percent();
    let mut per = Vec::new();
    let mut why = Vec::new();
    for f in ctx
        .change
        .files
        .iter()
        .filter(|f| is_code_path(f) && ctx.wt.join(f).exists())
    {
        let hit = entries
            .iter()
            .find(|(sf, _, _)| sf == f || sf.ends_with(&format!("/{f}")));
        match hit {
            None => why.push(format!("no coverage data for {f}")),
            Some((_, 0, _)) => why.push(format!("no line data for {f}")),
            Some((_, lf, lh)) => {
                let pct = (lh * 100 / lf) as u32;
                per.push(json!({ "file": f, "percent": pct, "lines": lf, "hit": lh }));
                if pct < min {
                    why.push(format!("{f} is {pct}% covered, under {min}%"));
                }
            }
        }
    }
    let detail = json!({ "files": per, "min_percent": min, "report": report_rel });
    if why.is_empty() {
        Outcome {
            detail,
            tail: ran.tail,
            ..out(
                CheckStatus::Pass,
                format!("coverage: every changed code file is at least {min}% covered"),
            )
        }
    } else {
        Outcome {
            detail,
            tail: ran.tail,
            ..fail(why.join("; "))
        }
    }
}

fn system1_check(ctx: &Ctx, before: &[CheckResult]) -> Outcome {
    let q = Question {
        task: "gate".into(),
        ticket: Some(ctx.ticket.to_owned()),
        spec: Some(ctx.spec_rel.to_owned()),
        spec_files: ctx.spec.files.iter().map(|f| f.path.clone()).collect(),
        changed: ctx.change.files.clone(),
        stats: ctx.change.stats,
        checks: before
            .iter()
            .map(|c| CheckSummary {
                name: c.name.clone(),
                status: c.status.word().into(),
            })
            .collect(),
    };
    let s1 = &ctx.cfg.system1;
    let decided = system1::engine_for(ctx.cfg).and_then(|e| e.decide(&q));
    match decided {
        Ok(d) => Outcome {
            status: match d.verdict {
                S1Verdict::Pass => CheckStatus::Pass,
                S1Verdict::Fail => CheckStatus::Fail,
                S1Verdict::Hold => CheckStatus::Hold,
            },
            reason: format!("system1 ({}): {}", d.engine, d.reason),
            tail: None,
            detail: json!({ "engine": d.engine, "confidence": d.confidence, "verdict": d.verdict }),
        },
        Err(e) => Outcome {
            status: if s1.on_error_fails() {
                CheckStatus::Fail
            } else {
                CheckStatus::Hold
            },
            reason: format!("system1 unavailable, so the gate does not open: {e}"),
            tail: None,
            detail: json!({ "engine": s1.adapter(), "error": e }),
        },
    }
}

fn run_checks(ctx: &Ctx) -> Vec<CheckResult> {
    let mut results: Vec<CheckResult> = Vec::new();
    for c in ctx.cfg.gates.checks() {
        let (o, ms) = measure(|| match c.kind {
            GateKind::Command => run_cmd(ctx, &c.command, &c.name()),
            GateKind::Acceptance => acceptance(ctx),
            GateKind::SpecConformance => spec_conformance(ctx),
            GateKind::BlastRadius => blast_radius(ctx, &c),
            GateKind::Coverage => coverage(ctx, &c),
            GateKind::System1 => system1_check(ctx, &results),
        });
        results.push(CheckResult {
            name: c.name(),
            kind: c.kind,
            status: o.status,
            reason: o.reason,
            ms,
            tail: o.tail,
            detail: o.detail,
        });
    }
    results
}

// ---- the stage -------------------------------------------------------

/// Count a failure; past the budget the ticket escalates for re-spec.
fn fail_kind(cfg: &Config, rec: &mut GateRecord) -> (&'static str, GateStatus) {
    rec.failures += 1;
    if rec.failures >= cfg.gates.max_failures() {
        ("gate.escalated", GateStatus::Escalated)
    } else {
        ("gate.failed", GateStatus::Failed)
    }
}

fn gate(cfg: &Config, job: &Event) -> Result<(&'static str, Value), String> {
    let repo = cfg.repo.as_ref().ok_or("no [repo] is configured")?;
    let checkout = repo
        .checkout
        .as_deref()
        .ok_or("no `repo.checkout` is configured")?;
    let from_job = |k: &str| {
        job.payload
            .get(k)
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let plan_rel =
        from_job("plan").ok_or_else(|| format!("`{}` payload needs `plan`", job.kind))?;
    let plan_text = fs::read_to_string(repo_path(checkout, &plan_rel)?)
        .map_err(|e| format!("cannot read plan {plan_rel}: {e}"))?;
    let (plan_body, _) = plan_history(&plan_text);
    let ticket = from_job("ticket")
        .or_else(|| header(plan_body, "Ticket").map(str::to_owned))
        .filter(|t| !t.is_empty())
        .ok_or_else(|| format!("plan {plan_rel} names no `Ticket:`"))?;
    let spec_rel = from_job("spec")
        .or_else(|| header(plan_body, "Spec").map(str::to_owned))
        .ok_or_else(|| format!("plan {plan_rel} names no `Spec:`"))?;
    let spec_text = fs::read_to_string(repo_path(checkout, &spec_rel)?)
        .map_err(|e| format!("cannot read spec {spec_rel}: {e}"))?;
    let spec = Spec::parse(&spec_text);
    let spec_hash = hash(&spec_text);
    let tk = TicketReader::new(&cfg.factory.state_root)
        .get(&ticket)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("ticket {ticket} has no open worktree (emit ticket.opened)"))?;

    let root = &cfg.factory.state_root;
    let _lock = lock(root, &ticket)?;
    let mut rec = GateReader::new(root)
        .get(&ticket)
        .map_err(|e| e.to_string())?
        .unwrap_or(GateRecord {
            ticket: ticket.clone(),
            spec_hash: spec_hash.clone(),
            failures: 0,
            status: GateStatus::Pending,
            refs: Value::Null,
            history: Vec::new(),
        });
    if rec.history.iter().any(|h| h.event_id == job.id) {
        return Err(format!("job {} was already gated (a replay)", job.id));
    }
    if rec.spec_hash != spec_hash {
        rec.spec_hash = spec_hash;
        rec.failures = 0;
        rec.status = GateStatus::Pending;
    }
    let mut refs = json!({
        "ticket": ticket, "plan": plan_rel, "spec": spec_rel,
        "branch": tk.branch, "source": job.kind,
    });
    for k in ["number", "url", "commit"] {
        if let Some(v) = job.payload.get(k) {
            refs[k] = v.clone();
        }
    }
    if rec.status == GateStatus::Escalated {
        return Ok((
            "gate.blocked",
            merged(
                &refs,
                json!({ "reason": "escalated for re-spec after repeated gate failures; change the spec to unblock" }),
            ),
        ));
    }

    let base = cfg
        .gates
        .base
        .clone()
        .unwrap_or_else(|| cfg.merge.base().to_owned());
    let change = changed(cfg, &tk.path, &base)?;
    let ctx = Ctx {
        cfg,
        wt: &tk.path,
        spec: &spec,
        spec_rel: &spec_rel,
        ticket: &ticket,
        change: &change,
    };
    let checks = run_checks(&ctx);
    let failed: Vec<String> = checks
        .iter()
        .filter(|c| c.status == CheckStatus::Fail)
        .map(|c| c.reason.clone())
        .collect();
    let held: Vec<String> = checks
        .iter()
        .filter(|c| c.status == CheckStatus::Hold)
        .map(|c| c.reason.clone())
        .collect();
    let (kind, status, mut reasons) = if !failed.is_empty() {
        let (k, s) = fail_kind(cfg, &mut rec);
        (k, s, failed)
    } else if !held.is_empty() {
        ("gate.held", GateStatus::Held, held)
    } else {
        rec.failures = 0;
        ("gate.passed", GateStatus::Passed, Vec::new())
    };
    if status == GateStatus::Escalated {
        reasons.push(format!(
            "{} failed gate runs on this spec; back for re-spec",
            rec.failures
        ));
    }
    rec.status = status;
    rec.refs = refs.clone();
    rec.history.push(GateReport {
        event_id: job.id.clone(),
        source: job.kind.clone(),
        verdict: status,
        checks: checks.clone(),
        changed: change.files.clone(),
        reasons: reasons.clone(),
        resolved_by: None,
    });
    save(root, &mut rec)?;
    Ok((
        kind,
        merged(
            &refs,
            json!({
                "verdict": status, "checks": checks, "changed": change.files,
                "stats": change.stats, "reasons": reasons, "reason": reasons.join("; "),
                "failures": rec.failures,
            }),
        ),
    ))
}

fn resolve(cfg: &Config, job: &Event) -> Result<(&'static str, Value), String> {
    let get = |k: &str| {
        job.payload
            .get(k)
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let ticket = get("ticket").ok_or("`gate.resolve` payload needs `ticket`")?;
    let decision = get("decision").ok_or("`gate.resolve` payload needs `decision`")?;
    if decision != "pass" && decision != "fail" {
        return Err(format!(
            "`gate.resolve` decision must be `pass` or `fail`, not `{decision}`"
        ));
    }
    let by = get("by").unwrap_or_else(|| job.source.clone());
    let reason = get("reason").unwrap_or_default();
    let root = &cfg.factory.state_root;
    let _lock = lock(root, &ticket)?;
    let mut rec = GateReader::new(root)
        .get(&ticket)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("ticket {ticket} has never been gated"))?;
    if rec.history.iter().any(|h| h.event_id == job.id) {
        return Err(format!("job {} was already resolved (a replay)", job.id));
    }
    if rec.status != GateStatus::Held {
        return Err(format!(
            "ticket {ticket} is not held at the gate (it is {:?})",
            rec.status
        ));
    }
    let (kind, status, why) = if decision == "pass" {
        rec.failures = 0;
        (
            "gate.passed",
            GateStatus::Passed,
            format!("released by {by}: {reason}"),
        )
    } else {
        let (k, s) = fail_kind(cfg, &mut rec);
        (k, s, format!("failed by {by} at the gate: {reason}"))
    };
    let mut reasons = vec![why];
    if status == GateStatus::Escalated {
        reasons.push(format!(
            "{} failed gate runs on this spec; back for re-spec",
            rec.failures
        ));
    }
    rec.status = status;
    let changed = rec.latest().map(|l| l.changed.clone()).unwrap_or_default();
    rec.history.push(GateReport {
        event_id: job.id.clone(),
        source: job.kind.clone(),
        verdict: status,
        checks: Vec::new(),
        changed,
        reasons: reasons.clone(),
        resolved_by: Some(by.clone()),
    });
    let refs = rec.refs.clone();
    save(root, &mut rec)?;
    Ok((
        kind,
        merged(
            &refs,
            json!({
                "verdict": status, "resolved_by": by, "reasons": reasons,
                "reason": reasons.join("; "), "failures": rec.failures,
            }),
        ),
    ))
}

/// Emit the `gate.resolve` event for a held gate into the inbox and
/// report where it landed: `{"event_id", "kind", "file"}` (the file
/// path as a string). `decision` must be `pass` or `fail`.
pub fn resolve_record(
    cfg: &Config,
    ticket: &str,
    decision: &str,
    reason: &str,
    by: &str,
    source: &str,
) -> Result<Value, String> {
    if decision != "pass" && decision != "fail" {
        return Err(format!("decision must be pass or fail (got {decision})"));
    }
    let event = Event::gate_resolve(ticket, decision, reason, by, source);
    let path = crate::inbox::Inbox::open(&cfg.factory.state_root)
        .map_err(|e| e.to_string())?
        .emit(&event)
        .map_err(|e| e.to_string())?;
    Ok(json!({ "event_id": event.id, "kind": event.kind, "file": path }))
}
