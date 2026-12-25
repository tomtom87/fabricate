//! The Plant Manager (docs/plant-manager.md): review and check-in through
//! the operator's own subscription CLI (Claude, Grok Build, Codex, Gemini),
//! with a person in the loop.
//!
//! Fabricate never runs those CLIs, in a loop or otherwise, and never
//! needs an API key for them. It does the two ends:
//!
//! - **The packet.** When a ticket reaches review or escalates (by default
//!   `pr.opened`, `pr.updated`, `gate.held`, `gate.escalated`,
//!   `plan.escalated`, `code.escalated`, or a hand-made `pm.review.request`),
//!   the `plant-manager` stage gathers what the factory knows into
//!   `state/plant-manager/<ticket>/packet.json` (spec, plan, grill history,
//!   coder attempts, gate results, diff summary, test output) and renders
//!   `briefing.md` from a template for the operator to hand to their CLI.
//!   It announces `pm.review.requested`.
//! - **The decision.** [`decide`] (`fabricated pm decide`) records the
//!   operator's `approve`, `revise` or `respec` once per review and emits
//!   `pm.approved`, `pm.revise` or `pm.respec`, routed by config.
//!
//! The stage runs in a worker; [`decide`] only adds an inbox file and
//! updates this ticket's record. Both take a per-ticket OS file lock. No
//! timers.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::atomic::{write_bytes_atomic, write_json_atomic};
use crate::coder::CodeReader;
use crate::config::Config;
use crate::event::Event;
use crate::forge::{Forge, RepoRef};
use crate::gate::GateReader;
use crate::grill::{header, repo_path, PlanReader};
use crate::inbox::Inbox;
use crate::merge::MergeReader;
use crate::sha256::sha256_hex;
use crate::tickets::TicketReader;

/// The packet format.
pub const PACKET_SCHEMA: &str = "fabricate.pm-packet.v1";
/// The built-in briefing template (`fabricated pm template` prints it).
pub const DEFAULT_TEMPLATE: &str = include_str!("briefing.md");
/// The events the stage turns into a review request.
pub const TRIGGERS: &[&str] = &[
    "pr.opened",
    "pr.updated",
    "gate.held",
    "gate.escalated",
    "plan.escalated",
    "code.escalated",
    "pm.review.request",
];
/// Output kept per test entry and for the diff stat.
const OUTPUT_BYTES: usize = 4000;
/// Reviews and decisions kept per ticket.
const KEEP: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Approve,
    Revise,
    Respec,
}

impl Decision {
    pub fn parse(s: &str) -> Option<Decision> {
        match s {
            "approve" => Some(Decision::Approve),
            "revise" => Some(Decision::Revise),
            "respec" => Some(Decision::Respec),
            _ => None,
        }
    }
    /// The event the decision announces.
    pub fn kind(self) -> &'static str {
        match self {
            Decision::Approve => "pm.approved",
            Decision::Revise => "pm.revise",
            Decision::Respec => "pm.respec",
        }
    }
    fn word(self) -> &'static str {
        match self {
            Decision::Approve => "approve",
            Decision::Revise => "revise",
            Decision::Respec => "respec",
        }
    }
    fn status(self) -> PmStatus {
        match self {
            Decision::Approve => PmStatus::Approved,
            Decision::Revise => PmStatus::Revise,
            Decision::Respec => PmStatus::Respec,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PmStatus {
    /// A packet is waiting for the operator's decision.
    Awaiting,
    Approved,
    Revise,
    Respec,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Review {
    pub revision: u32,
    pub event_id: String,
    pub trigger: String,
    pub reason: String,
    pub packet_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionRecord {
    pub revision: u32,
    pub decision: Decision,
    pub note: Option<String>,
    pub by: String,
    /// The `pm.*` event that announced it.
    pub event_id: String,
}

/// `state/plant-manager/<ticket>/record.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PmRecord {
    pub ticket: String,
    pub status: PmStatus,
    pub revision: u32,
    /// The ticket, plan, spec, branch and pull request of the last review.
    pub refs: Value,
    pub reviews: Vec<Review>,
    pub decisions: Vec<DecisionRecord>,
}

fn base_dir(state_root: &Path) -> PathBuf {
    state_root.join("state").join("plant-manager")
}

/// `<state_root>/state/plant-manager/<ticket>/`
pub fn ticket_dir(state_root: &Path, ticket: &str) -> PathBuf {
    base_dir(state_root).join(ticket)
}

fn lock(state_root: &Path, ticket: &str) -> Result<fs::File, String> {
    let d = base_dir(state_root);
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

fn save(state_root: &Path, rec: &mut PmRecord) -> Result<(), String> {
    if rec.reviews.len() > KEEP {
        rec.reviews.drain(..rec.reviews.len() - KEEP);
    }
    if rec.decisions.len() > KEEP {
        rec.decisions.drain(..rec.decisions.len() - KEEP);
    }
    let d = ticket_dir(state_root, &rec.ticket);
    fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    write_json_atomic(&d.join("record.json"), rec).map_err(|e| e.to_string())
}

/// Read-only view of the Plant Manager records. Takes no lock.
#[derive(Debug, Clone)]
pub struct PmReader {
    state_root: PathBuf,
}

impl PmReader {
    pub fn new(state_root: &Path) -> Self {
        PmReader {
            state_root: state_root.to_path_buf(),
        }
    }
    pub fn get(&self, ticket: &str) -> std::io::Result<Option<PmRecord>> {
        match fs::read_to_string(ticket_dir(&self.state_root, ticket).join("record.json")) {
            Ok(t) => serde_json::from_str(&t)
                .map(Some)
                .map_err(std::io::Error::other),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
    pub fn list(&self) -> std::io::Result<Vec<PmRecord>> {
        let rd = match fs::read_dir(base_dir(&self.state_root)) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut out = Vec::new();
        for e in rd.filter_map(Result::ok) {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.starts_with('.') && e.path().is_dir() {
                out.extend(self.get(&name)?);
            }
        }
        out.sort_by(|a, b| a.ticket.cmp(&b.ticket));
        Ok(out)
    }
}

fn cap(s: &str, n: usize) -> String {
    if s.len() <= n {
        return s.to_owned();
    }
    let mut i = s.len() - n;
    while !s.is_char_boundary(i) {
        i += 1;
    }
    format!("[... {} bytes cut]\n{}", i, &s[i..])
}

fn str_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn read_repo(checkout: Option<&Path>, rel: &str) -> Result<String, String> {
    let co = checkout.ok_or("no `repo.checkout` is configured")?;
    let p = repo_path(co, rel)?;
    fs::read_to_string(&p).map_err(|e| format!("cannot read {rel}: {e}"))
}

fn git_text(cfg: &Config, wt: &Path, args: &[&str]) -> Result<String, String> {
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

/// The commit the receipt is bound to: the ticket worktree's `HEAD`
/// (`git rev-parse HEAD` in the worktree, through the configured git tool),
/// falling back to the packet's `refs.commit` when it is a string, and, when
/// the ticket has no open worktree and no such commit, to a `missing: ...`
/// line, like the packet's other missing sections. Reading the commit never
/// fails the review.
fn resolve_commit(cfg: &Config, wt: Option<&Path>, refs: &Value) -> String {
    if let Some(wt) = wt {
        if let Ok(head) = git_text(cfg, wt, &["rev-parse", "HEAD"]) {
            let head = head.trim().to_owned();
            if !head.is_empty() {
                return head;
            }
        }
    }
    if let Some(c) = refs.get("commit").and_then(Value::as_str) {
        if !c.is_empty() {
            return c.to_owned();
        }
    }
    "missing: no open worktree and no commit in the review request".to_owned()
}

/// The merge-train section of the packet: the ticket's 1-based position in
/// `state/merge-train/queue.json` (`null` when the ticket is not queued),
/// the number of queued entries, and the ticket's latest record in
/// `state/merge-train/deploy/<number>.json` without its `output` (`null`
/// when the ticket has none). It reads the files the merge train writes
/// under `<state_root>/state/merge-train/` and never changes them; a
/// missing, unreadable or malformed queue or deploy file gives the
/// empty/null values, never an error, so the review is still requested.
fn merge_train(root: &Path, ticket: &str) -> Value {
    let train = root.join("state").join("merge-train");
    let queue: Vec<Value> = match fs::read_to_string(train.join("queue.json")) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    let position = queue
        .iter()
        .position(|e| e.get("ticket").and_then(Value::as_str) == Some(ticket))
        .map(|i| (i + 1) as u64);
    json!({
        "position": position,
        "queued": queue.len() as u64,
        "deploy": latest_deploy(&train, ticket),
    })
}

/// The ticket's most recently written record in `deploy/`, as
/// `{ticket, number, commit, ok, exit_code, timed_out}` — without its
/// `output` — or null when the ticket has none. Only the ticket's own
/// records are considered; the latest modification time decides, a tie
/// going to the higher pull request number (mirroring the project
/// status). An unreadable or malformed directory or record is null.
fn latest_deploy(train: &Path, ticket: &str) -> Value {
    let Ok(entries) = fs::read_dir(train.join("deploy")) else {
        return Value::Null;
    };
    let mut latest: Option<(SystemTime, u64, Value)> = None;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(number) = name
            .strip_suffix(".json")
            .and_then(|n| n.parse::<u64>().ok())
        else {
            continue;
        };
        let Ok(mtime) = meta.modified() else {
            continue;
        };
        let Ok(text) = fs::read_to_string(entry.path()) else {
            continue;
        };
        let Ok(record) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if !record.is_object() || record.get("ticket").and_then(Value::as_str) != Some(ticket) {
            continue;
        }
        let takes_the_place = match &latest {
            None => true,
            Some((t, n, _)) => mtime > *t || (mtime == *t && number > *n),
        };
        if takes_the_place {
            latest = Some((mtime, number, record));
        }
    }
    let Some((_, _, record)) = latest else {
        return Value::Null;
    };
    json!({
        "ticket": record["ticket"],
        "number": record["number"],
        "commit": record["commit"],
        "ok": record["ok"],
        "exit_code": record["exit_code"],
        "timed_out": record["timed_out"],
    })
}

/// The packet's top-level `ci` key: the ticket's latest `ci.*` event in
/// the inbox history, as exactly the CI result object the project status
/// `ci` section shows (ci-status), so the packet and the status never
/// disagree. The history is read, never changed; a missing or unreadable
/// history, or a ticket with no `ci.*` event, gives null, never an
/// error, so `pm.review.requested` is still announced.
fn ticket_ci(root: &Path, ticket: &str) -> Value {
    let Ok(history) = Inbox::attach(root).history() else {
        return Value::Null;
    };
    history
        .iter()
        .rev()
        .find(|e| {
            crate::project_view::is_ci_result(&e.kind) && e.payload["ticket"] == json!(ticket)
        })
        .map(crate::project_view::ci_result)
        .unwrap_or(Value::Null)
}

/// The plant-manager stage: build the packet and briefing, announce
/// `pm.review.requested`.
pub fn run(cfg: &Config, job: &Event) -> Result<(&'static str, Value), String> {
    if !TRIGGERS.contains(&job.kind.as_str()) {
        return Err(format!(
            "the plant-manager stage reviews {}, not `{}`",
            TRIGGERS.join(", "),
            job.kind
        ));
    }
    let root = &cfg.factory.state_root;
    let checkout = cfg.repo.as_ref().and_then(|r| r.checkout.as_deref());
    let p = &job.payload;

    // Which ticket, plan and spec. A plan escalates before coding starts,
    // so its ticket may come from the plan's `Ticket:` line.
    let code_rec = |t: &str| CodeReader::new(root).get(t).ok().flatten();
    let mut plan_rel = str_of(p, "plan").map(str::to_owned);
    let mut plan_text = plan_rel.as_deref().map(|r| read_repo(checkout, r));
    let ticket = match str_of(p, "ticket") {
        Some(t) => t.to_owned(),
        None => match &plan_text {
            Some(Ok(t)) => header(t, "Ticket")
                .filter(|t| !t.is_empty())
                .map(str::to_owned)
                .ok_or("the plan has no `Ticket:` line, so there is no ticket to review")?,
            _ => {
                return Err(format!(
                    "`{}` payload needs `ticket` (or a readable `plan` with a `Ticket:` line)",
                    job.kind
                ))
            }
        },
    };
    crate::worktree::ticket_branch(&ticket).map_err(|e| e.to_string())?;
    let code = code_rec(&ticket);
    if plan_rel.is_none() {
        plan_rel = code.as_ref().map(|c| c.plan.clone());
        plan_text = plan_rel.as_deref().map(|r| read_repo(checkout, r));
    }
    let spec_rel = str_of(p, "spec")
        .map(str::to_owned)
        .or_else(|| match &plan_text {
            Some(Ok(t)) => header(t, "Spec").map(str::to_owned),
            _ => None,
        })
        .or_else(|| code.as_ref().map(|c| c.spec.clone()));

    let _lock = lock(root, &ticket)?;
    let mut rec = PmReader::new(root)
        .get(&ticket)
        .map_err(|e| e.to_string())?
        .unwrap_or(PmRecord {
            ticket: ticket.clone(),
            status: PmStatus::Awaiting,
            revision: 0,
            refs: Value::Null,
            reviews: Vec::new(),
            decisions: Vec::new(),
        });
    if rec.reviews.iter().any(|r| r.event_id == job.id) {
        return Err(format!("job {} was already reviewed (a replay)", job.id));
    }
    let revision = rec.revision + 1;

    let tk = TicketReader::new(root).get(&ticket).ok().flatten();
    let merge = MergeReader::new(root).get(&ticket).ok().flatten();
    let mut refs = json!({
        "ticket": ticket, "plan": plan_rel, "spec": spec_rel,
        "branch": tk.as_ref().map(|t| t.branch.clone()).or_else(|| merge.as_ref().map(|m| m.branch.clone())),
        "worktree": tk.as_ref().map(|t| t.path.clone()),
    });
    for k in ["number", "url", "commit"] {
        if let Some(v) = p.get(k) {
            refs[k] = v.clone();
        }
    }
    if let Some(pr) = merge.as_ref().and_then(|m| m.pr.as_ref()) {
        let pr = serde_json::to_value(pr).unwrap_or(Value::Null);
        for k in ["number", "url"] {
            if refs.get(k).is_none_or(Value::is_null) {
                if let Some(v) = pr.get(k) {
                    refs[k] = v.clone();
                }
            }
        }
    }

    let text_section =
        |rel: &Option<String>, text: Option<Result<String, String>>| match (rel, text) {
            (Some(r), Some(Ok(t))) => json!({ "path": r, "text": t }),
            (Some(r), Some(Err(e))) => json!({ "path": r, "missing": e }),
            (Some(r), None) => match read_repo(checkout, r) {
                Ok(t) => json!({ "path": r, "text": t }),
                Err(e) => json!({ "path": r, "missing": e }),
            },
            (None, _) => {
                json!({ "missing": "not named by the event, the plan or the code record" })
            }
        };
    let spec = text_section(&spec_rel, None);
    let plan = text_section(&plan_rel, plan_text);

    let grill = plan_rel
        .as_deref()
        .and_then(|r| {
            Path::new(r)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
        })
        .and_then(|name| PlanReader::new(root).get(&name).ok().flatten());
    let grill = match grill {
        Some(g) => json!({
            "status": g.status, "failed_rounds": g.failed_rounds,
            "rounds": g.rounds.iter().map(|r| json!({
                "round": r.round, "outcome": r.outcome, "by": r.by, "objections": r.objections,
            })).collect::<Vec<_>>(),
        }),
        None => json!({ "missing": "no grill record for this plan" }),
    };

    let mut tests = Vec::new();
    let code_v = match &code {
        Some(c) => {
            for a in &c.attempts {
                if let Some(t) = &a.tail {
                    tests.push(json!({
                        "source": "code",
                        "name": format!("attempt {} ({})", a.attempt, a.stage.as_deref().unwrap_or(&a.result)),
                        "ok": a.result == "code.done",
                        "output": cap(t, OUTPUT_BYTES),
                    }));
                }
            }
            json!({
                "status": c.status, "red_proven": c.red_proven,
                "attempts": c.attempts.iter().map(|a| json!({
                    "attempt": a.attempt, "result": a.result, "stage": a.stage, "reason": a.reason,
                })).collect::<Vec<_>>(),
            })
        }
        None => json!({ "missing": "no coder record for this ticket" }),
    };
    let gate = match GateReader::new(root).get(&ticket).ok().flatten() {
        Some(g) => {
            if let Some(l) = g.latest() {
                for c in &l.checks {
                    tests.push(json!({
                        "source": "gate",
                        "name": c.name,
                        "ok": c.status == crate::gate::CheckStatus::Pass,
                        "output": cap(c.tail.as_deref().unwrap_or(&c.reason), OUTPUT_BYTES),
                    }));
                }
            }
            json!({
                "status": g.status, "failures": g.failures,
                "latest": g.latest(),
                "runs": g.history.len(),
            })
        }
        None => json!({ "missing": "the ticket has not been gated" }),
    };

    let diff = match &tk {
        None => json!({ "missing": format!("ticket {ticket} has no open worktree") }),
        Some(t) => {
            let base = cfg
                .gates
                .base
                .clone()
                .unwrap_or_else(|| cfg.merge.base().to_owned());
            match crate::gate::changed(cfg, &t.path, &base) {
                Ok(ch) => {
                    let stat = git_text(cfg, &t.path, &["merge-base", "HEAD", &base])
                        .and_then(|mb| git_text(cfg, &t.path, &["diff", "--stat", mb.trim()]))
                        .unwrap_or_default();
                    json!({
                        "base": base, "files": ch.files, "stats": ch.stats,
                        "stat": cap(stat.trim_end(), OUTPUT_BYTES),
                    })
                }
                Err(e) => json!({ "missing": e }),
            }
        }
    };

    let reason = str_of(p, "reason").unwrap_or("").to_owned();
    let objections = p.get("objections").cloned().unwrap_or(json!([]));
    let packet = json!({
        "schema": PACKET_SCHEMA,
        "ticket": ticket,
        "revision": revision,
        "trigger": {
            "kind": job.kind, "event_id": job.id, "reason": reason, "objections": objections,
        },
        "refs": refs,
        "spec": spec,
        "plan": plan,
        "grill": grill,
        "code": code_v,
        "gate": gate,
        "diff": diff,
        "tests": tests,
        "merge": merge.as_ref().map(|m| json!({ "pr": m.pr, "commits": m.commits })),
        "merge_train": merge_train(root, &ticket),
        "ci": ticket_ci(root, &ticket),
    });

    let dir = ticket_dir(root, &ticket);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let packet_path = dir.join("packet.json");
    let briefing_path = dir.join("briefing.md");
    let template = match &cfg.plant_manager.template {
        Some(t) => fs::read_to_string(t)
            .map_err(|e| format!("cannot read the briefing template {}: {e}", t.display()))?,
        None => DEFAULT_TEMPLATE.to_owned(),
    };
    let briefing = render(&template, &packet, &packet_path);
    write_json_atomic(&packet_path, &packet).map_err(|e| e.to_string())?;
    write_text_atomic(&briefing_path, &briefing)?;

    // The receipt: bound to the commit under review and to the packet's
    // SHA-256, rendered from the packet alone, and written beside it on
    // every review revision. Reading the commit never fails the review.
    let wt = tk.as_ref().map(|t| t.path.clone());
    let commit = resolve_commit(cfg, wt.as_deref(), &refs);
    let receipt = render_receipt(&packet, &commit);
    write_bytes_atomic(&dir.join("receipt.html"), receipt.as_bytes()).map_err(|e| e.to_string())?;

    let summary = if reason.is_empty() {
        objections
            .as_array()
            .map(|o| {
                o.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("; ")
            })
            .unwrap_or_default()
    } else {
        reason.clone()
    };
    rec.revision = revision;
    rec.status = PmStatus::Awaiting;
    rec.refs = refs.clone();
    rec.reviews.push(Review {
        revision,
        event_id: job.id.clone(),
        trigger: job.kind.clone(),
        reason: summary.clone(),
        packet_sha256: sha256_hex(packet.to_string().as_bytes()),
    });
    save(root, &mut rec)?;

    let mut out = refs;
    out["trigger"] = json!(job.kind);
    out["reason"] = json!(summary);
    out["revision"] = json!(revision);
    out["packet"] = json!(packet_path);
    out["briefing"] = json!(briefing_path);
    Ok(("pm.review.requested", out))
}

fn write_text_atomic(path: &Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension("md.tmp");
    fs::write(&tmp, text).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn fenced(text: &str) -> String {
    format!("~~~~markdown\n{}\n~~~~", text.trim_end())
}

fn or_missing(v: &Value, f: impl FnOnce(&Value) -> String) -> String {
    match str_of(v, "missing") {
        Some(m) => format!("_Not available: {m}._"),
        None => f(v),
    }
}

/// Fill a briefing template's `{{placeholders}}` from a packet.
pub fn render(template: &str, k: &Value, packet_path: &Path) -> String {
    let ticket = k["ticket"].as_str().unwrap_or("");
    let t = &k["trigger"];
    let mut reason = String::new();
    if let Some(r) = str_of(t, "reason") {
        reason.push_str(r);
    }
    let objections: Vec<&str> = t["objections"]
        .as_array()
        .map(|o| o.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if !objections.is_empty() {
        reason.push_str("\n\nObjections:\n");
        for o in &objections {
            let _ = writeln!(reason, "- {o}");
        }
    }
    if reason.is_empty() {
        reason.push_str("No reason was given.");
    }
    let r = &k["refs"];
    let mut refs = String::new();
    for (label, key) in [
        ("Ticket", "ticket"),
        ("Plan", "plan"),
        ("Spec", "spec"),
        ("Branch", "branch"),
        ("Worktree", "worktree"),
        ("Pull request", "url"),
    ] {
        if let Some(v) = str_of(r, key) {
            let _ = writeln!(refs, "- {label}: `{v}`");
        }
    }
    if let Some(n) = r.get("number").and_then(Value::as_u64) {
        let _ = writeln!(refs, "- Pull request number: {n}");
    }
    let text = |v: &Value| or_missing(v, |v| fenced(v["text"].as_str().unwrap_or("")));
    let grill = or_missing(&k["grill"], |g| {
        let mut s = format!("Status: {}.\n", g["status"].as_str().unwrap_or("?"));
        for rd in g["rounds"].as_array().into_iter().flatten() {
            let n = rd["round"]
                .as_u64()
                .map_or("-".to_owned(), |n| n.to_string());
            let _ = writeln!(
                s,
                "- round {n}: {} (by {})",
                rd["outcome"].as_str().unwrap_or("?"),
                rd["by"].as_str().unwrap_or("?")
            );
            for o in rd["objections"].as_array().into_iter().flatten() {
                let _ = writeln!(s, "  - {}", o.as_str().unwrap_or(""));
            }
        }
        s
    });
    let code = or_missing(&k["code"], |c| {
        let mut s = format!("Status: {}.\n", c["status"].as_str().unwrap_or("?"));
        for a in c["attempts"].as_array().into_iter().flatten() {
            let _ = write!(
                s,
                "- attempt {}: {}",
                a["attempt"].as_u64().unwrap_or(0),
                a["result"].as_str().unwrap_or("?")
            );
            if let Some(st) = a["stage"].as_str() {
                let _ = write!(s, " at {st}");
            }
            if let Some(re) = a["reason"].as_str() {
                let _ = write!(s, ": {re}");
            }
            s.push('\n');
        }
        s
    });
    let gate = or_missing(&k["gate"], |g| {
        let mut s = format!(
            "Status: {} ({} failed run(s) on this spec).\n",
            g["status"].as_str().unwrap_or("?"),
            g["failures"].as_u64().unwrap_or(0)
        );
        for c in g["latest"]["checks"].as_array().into_iter().flatten() {
            let _ = writeln!(
                s,
                "- {}: {} ({})",
                c["name"].as_str().unwrap_or("?"),
                c["status"].as_str().unwrap_or("?"),
                c["reason"].as_str().unwrap_or("")
            );
        }
        s
    });
    let diff = or_missing(&k["diff"], |d| {
        let st = &d["stats"];
        let mut s = format!(
            "Against `{}`: {} file(s), +{} -{} lines.\n",
            d["base"].as_str().unwrap_or("?"),
            st["files"].as_u64().unwrap_or(0),
            st["lines_added"].as_u64().unwrap_or(0),
            st["lines_removed"].as_u64().unwrap_or(0)
        );
        for f in d["files"].as_array().into_iter().flatten() {
            let _ = writeln!(s, "- `{}`", f.as_str().unwrap_or(""));
        }
        if let Some(stat) = str_of(d, "stat") {
            let _ = write!(s, "\n~~~~\n{stat}\n~~~~\n");
        }
        s
    });
    let mut tests = String::new();
    for t in k["tests"].as_array().into_iter().flatten() {
        let _ = write!(
            tests,
            "{} `{}` ({}):\n\n~~~~\n{}\n~~~~\n\n",
            t["source"].as_str().unwrap_or("?"),
            t["name"].as_str().unwrap_or("?"),
            if t["ok"] == true { "ok" } else { "failed" },
            t["output"].as_str().unwrap_or("").trim_end()
        );
    }
    if tests.is_empty() {
        tests.push_str("_No test output was recorded._");
    }
    let merge_train = {
        let mt = &k["merge_train"];
        let mut s = String::new();
        match mt["position"].as_u64() {
            Some(n) => {
                let _ = writeln!(
                    s,
                    "Position {n} of {} in the merge-train queue.",
                    mt["queued"].as_u64().unwrap_or(0)
                );
            }
            None => s.push_str("Not queued in the merge train.\n"),
        }
        let deploy = &mt["deploy"];
        if deploy.is_null() {
            s.push_str("No deploy yet.");
        } else {
            let status = if deploy["ok"] == true { "ok" } else { "failed" };
            let exit = match deploy["exit_code"].as_u64() {
                Some(c) => format!("exit code {c}"),
                None => "no exit code".to_owned(),
            };
            let timed = if deploy["timed_out"] == true {
                "timed out"
            } else {
                "not timed out"
            };
            let _ = write!(s, "Last deploy: {status} ({exit}, {timed}).");
        }
        s
    };
    let ci = {
        let c = &k["ci"];
        if c.is_null() {
            "No CI result recorded.".to_owned()
        } else {
            // `missing` entries are the check names; `failing` and
            // `timed_out` entries contribute their `name`.
            let names = |key: &str| {
                c[key]
                    .as_array()
                    .map(|checks| {
                        checks
                            .iter()
                            .filter_map(|check| {
                                check
                                    .as_str()
                                    .or_else(|| check.get("name").and_then(Value::as_str))
                            })
                            .map(str::to_owned)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
            };
            let mut s = format!(
                "CI {} for PR #{} at {}.\n",
                c["status"].as_str().unwrap_or("?"),
                c["number"]
                    .as_u64()
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "?".to_owned()),
                c["commit"].as_str().unwrap_or("?"),
            );
            let missing = names("missing");
            if !missing.is_empty() {
                let _ = writeln!(s, "Missing required checks: {}.", missing.join(", "));
            }
            let failing = names("failing");
            if !failing.is_empty() {
                let _ = writeln!(s, "Failing checks: {}.", failing.join(", "));
            }
            let timed_out = names("timed_out");
            if !timed_out.is_empty() {
                let _ = writeln!(s, "Timed-out checks: {}.", timed_out.join(", "));
            }
            if c["refused"] == json!(true) {
                let _ = writeln!(
                    s,
                    "The forge refused the read: {}.",
                    c["reason"].as_str().unwrap_or("?")
                );
            }
            s
        }
    };
    let decide = format!(
        "```sh\nfabricated pm decide {ticket} approve --note \"...\"\nfabricated pm decide {ticket} revise --note \"...\"\nfabricated pm decide {ticket} respec --note \"...\"\n```"
    );
    let revision = k["revision"].as_u64().unwrap_or(0).to_string();
    let worktree = str_of(r, "worktree").unwrap_or("(none)").to_owned();
    let pairs: [(&str, String); 17] = [
        ("ticket", ticket.to_owned()),
        ("trigger", t["kind"].as_str().unwrap_or("").to_owned()),
        ("reason", reason),
        ("revision", revision),
        ("packet", packet_path.display().to_string()),
        ("worktree", worktree),
        ("refs", refs),
        ("spec", text(&k["spec"])),
        ("plan", text(&k["plan"])),
        ("grill", grill),
        ("code", code),
        ("gate", gate),
        ("diff", diff),
        ("tests", tests),
        ("merge_train", merge_train),
        ("ci", ci),
        ("decide", decide),
    ];
    // One pass, so text inside a section is never re-expanded.
    let mut out = String::with_capacity(template.len() * 2);
    let mut rest = template;
    while let Some(i) = rest.find("{{") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        match after.find("}}") {
            Some(j) => {
                let key = after[..j].trim();
                match pairs.iter().find(|(k, _)| *k == key) {
                    Some((_, v)) => out.push_str(v),
                    None => out.push_str(&rest[i..i + 2 + j + 2]),
                }
                rest = &after[j + 2..];
            }
            None => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// HTML-escape the five characters that matter in text content: `&`, `<`,
/// `>` and `"`.
fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// A `<td>` holding a value the packet marks `missing`, or `html` otherwise.
fn missing_or(v: &Value, html: String) -> String {
    match v.get("missing").and_then(Value::as_str) {
        Some(m) => format!("<span class=\"missing\">missing: {}</span>", esc(m)),
        None => html,
    }
}

/// One row of the binding table: a `<th>` label and an already-rendered
/// (and escaped, where it holds text) value.
fn row(h: &mut String, label: &str, value: &str) {
    let _ = writeln!(h, "<tr><th>{label}</th><td>{value}</td></tr>");
}

/// One row of the sections table: a section name and its rendered details.
fn section_row(h: &mut String, label: &str, details: &str) {
    let _ = writeln!(h, "<tr><td>{label}</td><td>{details}</td></tr>");
}

/// The spec and plan rows: the file's path, or its `missing` reason.
fn text_ref_detail(v: &Value) -> String {
    missing_or(v, format!("`{}`", esc(v["path"].as_str().unwrap_or(""))))
}

/// The grill row: the status and every round with its objections.
fn grill_detail(v: &Value) -> String {
    let html = || {
        let mut s = format!("status: {}", esc(v["status"].as_str().unwrap_or("?")));
        for rd in v["rounds"].as_array().into_iter().flatten() {
            let n = rd["round"].as_u64().unwrap_or(0);
            let _ = writeln!(
                s,
                "<br>round {n}: {} (by {})",
                esc(rd["outcome"].as_str().unwrap_or("?")),
                esc(rd["by"].as_str().unwrap_or(""))
            );
            for o in rd["objections"].as_array().into_iter().flatten() {
                if let Some(o) = o.as_str() {
                    let _ = writeln!(s, "<br>&nbsp;&nbsp;objection: {}", esc(o));
                }
            }
        }
        s
    };
    missing_or(v, html())
}

/// The code row: the status, `red_proven` and the number of attempts.
fn code_detail(v: &Value) -> String {
    let html = || {
        let attempts = v["attempts"].as_array().map(|a| a.len()).unwrap_or(0);
        format!(
            "status: {}, red_proven: {}, attempts: {}",
            esc(v["status"].as_str().unwrap_or("?")),
            v["red_proven"].as_bool().unwrap_or(false),
            attempts
        )
    };
    missing_or(v, html())
}

/// The gate row: the status, the failure count and each latest check's name
/// and status.
fn gate_detail(v: &Value) -> String {
    let html = || {
        let mut s = format!(
            "status: {}, failures: {}",
            esc(v["status"].as_str().unwrap_or("?")),
            v["failures"].as_u64().unwrap_or(0)
        );
        for c in v["latest"]["checks"].as_array().into_iter().flatten() {
            let _ = writeln!(
                s,
                "<br>{}: {}",
                esc(c["name"].as_str().unwrap_or("?")),
                esc(c["status"].as_str().unwrap_or("?"))
            );
        }
        s
    };
    missing_or(v, html())
}

/// The diff row: the files changed against the base.
fn diff_detail(v: &Value) -> String {
    let html = || {
        let files: Vec<String> = v["files"]
            .as_array()
            .map(|f| {
                f.iter()
                    .filter_map(Value::as_str)
                    .map(|f| format!("`{}`", esc(f)))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        format!("files: {}", files.join(", "))
    };
    missing_or(v, html())
}

/// The tests row: each entry's source, name and ok.
fn tests_detail(v: &Value) -> String {
    let entries = v.as_array().cloned().unwrap_or_default();
    if entries.is_empty() {
        return "none recorded".to_owned();
    }
    let mut s = String::new();
    for t in &entries {
        if !s.is_empty() {
            s.push_str("<br>");
        }
        let _ = write!(
            s,
            "{}: {} ({})",
            esc(t["source"].as_str().unwrap_or("?")),
            esc(t["name"].as_str().unwrap_or("?")),
            if t["ok"] == true { "ok" } else { "failed" }
        );
    }
    s
}

/// The merge row: the commits and whether a pull request is open.
fn merge_detail(v: &Value) -> String {
    if v.is_null() {
        return "(none)".to_owned();
    }
    let commits = v["commits"].as_array().map(|c| c.len()).unwrap_or(0);
    let mut s = format!("{commits} commit(s)");
    if !v["pr"].is_null() {
        s.push_str(", pull request open");
    }
    s
}

/// The merge-train row: the position and queue size, and the last deploy.
fn merge_train_detail(v: &Value) -> String {
    let queued = v["queued"].as_u64().unwrap_or(0);
    let mut s = match v["position"].as_u64() {
        Some(p) => format!("position {p} of {queued}"),
        None => format!("not queued ({queued} in the queue)"),
    };
    if !v["deploy"].is_null() {
        let ok = v["deploy"]["ok"] == true;
        s.push_str(&format!(
            ", last deploy {}",
            if ok { "ok" } else { "failed" }
        ));
    }
    s
}

/// The CI row: the status and the commit, or that no result is recorded.
fn ci_detail(v: &Value) -> String {
    if v.is_null() {
        return "no CI result recorded".to_owned();
    }
    format!(
        "status: {}, commit: {}",
        esc(v["status"].as_str().unwrap_or("?")),
        esc(v["commit"].as_str().unwrap_or(""))
    )
}

/// The verdict line, from the packet's gate status: `gate passed`,
/// `gate failed` or `no gate result`.
fn verdict_of(gate: &Value) -> &'static str {
    match gate["status"].as_str() {
        Some("passed") => "gate passed",
        Some("failed") => "gate failed",
        _ => "no gate result",
    }
}

/// Render the receipt HTML for a `packet`, bound to `commit`. Pure: it reads
/// only its two arguments, touches no file, clock or environment, and
/// computes the packet's SHA-256 exactly as `record.json` records it
/// (`sha256_hex(packet.to_string().as_bytes())`), so the receipt and the
/// record name the same packet. Every value copied from the packet or the
/// repository is HTML-escaped; the output is self-contained (inline CSS
/// only, no scripts, no external links or assets) and names no local
/// absolute path, the worktree path or the state root.
pub fn render_receipt(packet: &Value, commit: &str) -> String {
    let sha = sha256_hex(packet.to_string().as_bytes());
    let ticket = packet["ticket"].as_str().unwrap_or("");
    let revision = packet["revision"].as_u64().unwrap_or(0);
    let t = &packet["trigger"];
    let kind = t["kind"].as_str().unwrap_or("");
    let reason = t["reason"].as_str().unwrap_or("");
    let objections: Vec<String> = t["objections"]
        .as_array()
        .map(|o| {
            o.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let r = &packet["refs"];
    let branch = r["branch"].as_str().unwrap_or("");

    let mut h = String::new();
    h.push_str("<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n");
    let _ = writeln!(
        h,
        "<title>Plant Manager receipt: {} (revision {})</title>",
        esc(ticket),
        revision
    );
    h.push_str("<style>\n");
    h.push_str("body { font-family: ui-monospace, monospace; margin: 2rem; color: #111; }\n");
    h.push_str("table { border-collapse: collapse; margin: 1rem 0; }\n");
    h.push_str("th, td { border: 1px solid #bbb; padding: .25rem .5rem; text-align: left; vertical-align: top; }\n");
    h.push_str("th { background: #f0f0f0; white-space: nowrap; }\n");
    h.push_str(".missing { color: #a33; font-style: italic; }\n");
    h.push_str(".verdict { font-weight: bold; margin-top: 1.5rem; }\n");
    h.push_str("</style>\n</head>\n<body>\n");
    h.push_str("<h1>Plant Manager receipt</h1>\n");

    // The binding: what the receipt is an assurance about.
    h.push_str("<table>\n");
    row(&mut h, "Ticket", &esc(ticket));
    row(&mut h, "Revision", &revision.to_string());
    row(&mut h, "Trigger", &esc(kind));
    row(
        &mut h,
        "Reason",
        &esc(if reason.is_empty() {
            "No reason was given."
        } else {
            reason
        }),
    );
    if !objections.is_empty() {
        let list = objections
            .iter()
            .map(|o| format!("<li>{}</li>", esc(o)))
            .collect::<Vec<_>>()
            .join("");
        row(&mut h, "Objections", &format!("<ul>{list}</ul>"));
    }
    row(
        &mut h,
        "Branch",
        &esc(if branch.is_empty() { "(none)" } else { branch }),
    );
    row(
        &mut h,
        "Pull request",
        &match r["number"].as_u64() {
            Some(n) => n.to_string(),
            None => "(none)".to_owned(),
        },
    );
    row(&mut h, "Commit", &esc(commit));
    row(&mut h, "Packet SHA-256", &sha);
    h.push_str("</table>\n");

    // One row per section, every figure read from the packet.
    h.push_str("<table>\n<tr><th>Section</th><th>Details</th></tr>\n");
    section_row(&mut h, "Spec", &text_ref_detail(&packet["spec"]));
    section_row(&mut h, "Plan", &text_ref_detail(&packet["plan"]));
    section_row(&mut h, "Grill", &grill_detail(&packet["grill"]));
    section_row(&mut h, "Code", &code_detail(&packet["code"]));
    section_row(&mut h, "Gate", &gate_detail(&packet["gate"]));
    section_row(&mut h, "Diff", &diff_detail(&packet["diff"]));
    section_row(&mut h, "Tests", &tests_detail(&packet["tests"]));
    section_row(&mut h, "Merge", &merge_detail(&packet["merge"]));
    section_row(
        &mut h,
        "Merge train",
        &merge_train_detail(&packet["merge_train"]),
    );
    section_row(&mut h, "CI", &ci_detail(&packet["ci"]));
    h.push_str("</table>\n");

    // The derived verdict, from the packet's gate status.
    h.push_str(&format!(
        "<p class=\"verdict\">{}</p>\n",
        esc(verdict_of(&packet["gate"]))
    ));
    h.push_str("</body>\n</html>\n");
    h
}

/// A copy of a briefing (or any text from a packet) with the local absolute
/// paths taken out, to paste into a hosted CLI, a chat or an issue.
///
/// The factory's own roots keep a label (`<state>`, `<worktrees>`,
/// `<checkout>`); the worktree line is dropped; any other absolute path
/// (the home directory, build directories in test output, ...) becomes
/// `<path>`. A path is a word that starts with `/` and has at least two
/// slashes, so prose (`and/or`), URLs, relative paths and a lone `/tmp` are
/// left alone. Windows paths are not recognised. This is a convenience, not a
/// guarantee: read what you share.
pub fn shareable(cfg: &Config, text: &str) -> String {
    let mut s: String = text
        .lines()
        .filter(|l| !l.trim_start().starts_with("- Worktree:"))
        .collect::<Vec<_>>()
        .join("\n");
    if text.ends_with('\n') {
        s.push('\n');
    }
    let mut roots: Vec<(String, &str)> = vec![
        (cfg.worktrees_root().display().to_string(), "<worktrees>"),
        (cfg.factory.state_root.display().to_string(), "<state>"),
    ];
    if let Some(c) = cfg.repo.as_ref().and_then(|r| r.checkout.as_ref()) {
        roots.push((c.display().to_string(), "<checkout>"));
    }
    roots.retain(|(r, _)| r.len() > 1);
    roots.sort_by_key(|(r, _)| std::cmp::Reverse(r.len()));
    for (root, label) in &roots {
        s = s.replace(root.as_str(), label);
    }
    redact_paths(&s)
}

/// The briefing for `ticket` (`pm brief`): the text of
/// `state/plant-manager/<ticket>/briefing.md`, with the local paths
/// taken out when `shareable`.
pub fn briefing(cfg: &Config, ticket: &str, shareable: bool) -> Result<String, String> {
    crate::worktree::ticket_branch(ticket).map_err(|e| e.to_string())?;
    let p = ticket_dir(&cfg.factory.state_root, ticket).join("briefing.md");
    let text = std::fs::read_to_string(&p).map_err(|_| {
        format!("no briefing for {ticket}: no review has been requested for it yet")
    })?;
    Ok(if shareable {
        crate::pm::shareable(cfg, &text)
    } else {
        text
    })
}

fn redact_paths(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let is_path = |c: char| {
        c.is_alphanumeric() || matches!(c, '.' | '_' | '~' | '+' | '@' | '%' | ':' | '/' | '-')
    };
    let starts = |i: usize| {
        chars[i] == '/'
            && (i == 0 || {
                let p = chars[i - 1];
                p.is_whitespace()
                    || matches!(p, '"' | '\'' | '`' | '(' | '[' | '{' | '=' | ',' | ';')
            })
    };
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        if starts(i) {
            let mut j = i;
            while j < chars.len() && is_path(chars[j]) {
                j += 1;
            }
            // Sentence punctuation after a path is not part of it.
            let mut end = j;
            while end > i && matches!(chars[end - 1], '.' | ':') {
                end -= 1;
            }
            let word: String = chars[i..end].iter().collect();
            if word.matches('/').count() >= 2 {
                out.push_str("<path>");
                out.extend(&chars[end..j]);
            } else {
                out.extend(&chars[i..j]);
            }
            i = j;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// Record the operator's decision on the latest review of `ticket` and
/// announce it (`pm.approved`, `pm.revise` or `pm.respec`). One decision per
/// review; a new review request reopens the ticket. Takes no writer lock.
pub fn decide(
    cfg: &Config,
    ticket: &str,
    decision: Decision,
    note: Option<&str>,
    by: &str,
) -> Result<Event, String> {
    crate::worktree::ticket_branch(ticket).map_err(|e| e.to_string())?;
    let root = &cfg.factory.state_root;
    let _lock = lock(root, ticket)?;
    let mut rec = PmReader::new(root)
        .get(ticket)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| {
            format!("no review was requested for {ticket}; there is nothing to decide")
        })?;
    if rec.status != PmStatus::Awaiting {
        let last = rec.decisions.last();
        return Err(format!(
            "{ticket} is already decided ({}) on review revision {}; a new review request reopens it",
            last.map_or("?", |d| d.decision.word()),
            rec.revision
        ));
    }
    let note = note.map(str::trim).filter(|n| !n.is_empty());
    let mut payload = rec.refs.clone();
    if !payload.is_object() {
        payload = json!({ "ticket": ticket });
    }
    payload["decision"] = json!(decision.word());
    payload["note"] = json!(note);
    payload["reason"] = json!(note.unwrap_or(match decision {
        Decision::Approve => "approved by the plant manager",
        Decision::Revise => "sent back by the plant manager",
        Decision::Respec => "back for re-spec, from the plant manager",
    }));
    payload["by"] = json!(by);
    payload["revision"] = json!(rec.revision);
    let ev = Event::new(decision.kind(), "plant-manager", payload).map_err(|e| e.to_string())?;
    Inbox::open(root)
        .map_err(|e| e.to_string())?
        .emit(&ev)
        .map_err(|e| e.to_string())?;
    rec.status = decision.status();
    rec.decisions.push(DecisionRecord {
        revision: rec.revision,
        decision,
        note: note.map(str::to_owned),
        by: by.to_owned(),
        event_id: ev.id.clone(),
    });
    save(root, &mut rec)?;
    Ok(ev)
}

/// [`decide`], then post it as a comment when `[plant_manager]
/// post_decisions` is on (exactly what the CLI does). Returns the event and
/// the post result; a comment failure never undoes the decision, so it comes
/// back as the `Err` half for the caller to report while the decision stands.
pub fn decide_and_post(
    cfg: &Config,
    ticket: &str,
    decision: Decision,
    note: Option<&str>,
    by: &str,
) -> Result<(Event, Result<Option<u64>, String>), String> {
    let ev = decide(cfg, ticket, decision, note, by)?;
    let posted = if cfg.plant_manager.post_decisions {
        match crate::forge::forge_for(cfg) {
            Ok(forge) => post_decision(cfg, &ev, forge.as_ref()),
            // The decision is already recorded and announced; a forge that
            // cannot be built is a post failure, not a decision failure.
            Err(e) => Err(e.to_string()),
        }
    } else {
        Ok(None)
    };
    Ok((ev, posted))
}

/// [`decide_and_post`] as one JSON result: the event id, kind, ticket,
/// revision and decision, the posted number as `"posted"` (null when
/// nothing was posted or the comment failed), and `"post_error"` — null
/// on success, the comment failure's message otherwise.
pub fn decide_record(
    cfg: &Config,
    ticket: &str,
    decision: Decision,
    note: Option<&str>,
    by: &str,
) -> Result<Value, String> {
    let (ev, posted) = decide_and_post(cfg, ticket, decision, note, by)?;
    let (posted, post_error) = match posted {
        Ok(n) => (json!(n), Value::Null),
        Err(e) => (Value::Null, json!(e)),
    };
    Ok(json!({
        "event_id": ev.id,
        "kind": ev.kind,
        "ticket": ticket,
        "revision": ev.payload["revision"],
        "decision": ev.payload["decision"],
        "posted": posted,
        "post_error": post_error,
    }))
}

/// Post the decision `ev` announces as a comment on the ticket's pull
/// request (or, with no pull request, its issue), when
/// `[plant_manager] post_decisions` is on. Returns the number commented on.
/// A comment that cannot be posted never undoes the decision: it is already
/// recorded and announced, so the error is for the caller to report.
pub fn post_decision(cfg: &Config, ev: &Event, forge: &dyn Forge) -> Result<Option<u64>, String> {
    if !cfg.plant_manager.post_decisions {
        return Ok(None);
    }
    let p = &ev.payload;
    let number = p.get("number").and_then(Value::as_u64).or_else(|| {
        p.get("ticket")
            .and_then(Value::as_str)
            .and_then(|t| t.strip_prefix("GH-"))
            .and_then(|n| n.parse::<u64>().ok())
    });
    let Some(number) = number else {
        return Ok(None);
    };
    let repo = RepoRef::from_config(cfg).ok_or_else(|| "no [repo] is configured".to_owned())?;
    forge
        .comment(&repo, number, &comment_body(p))
        .map_err(|e| e.to_string())?;
    Ok(Some(number))
}

/// The comment the Plant Manager posts: the decision in one line, then the
/// reason (the note, or the default sentence for the decision).
fn comment_body(p: &Value) -> String {
    let decision = p.get("decision").and_then(Value::as_str).unwrap_or("?");
    let ticket = p.get("ticket").and_then(Value::as_str).unwrap_or("?");
    let revision = p.get("revision").and_then(Value::as_u64).unwrap_or(0);
    let by = p.get("by").and_then(Value::as_str).unwrap_or("?");
    let reason = p.get("reason").and_then(Value::as_str).unwrap_or("");
    format!(
        "**Plant Manager decision: {decision}** on {ticket} \
         (review revision {revision}, by {by})\n\n{reason}"
    )
}
