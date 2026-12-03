//! Merge hooks (docs/merge.md).
//!
//! A `code.done` job ends a ticket in a pull request:
//!
//! 1. The end-of-task hooks and the acceptance test run again, in the
//!    ticket's worktree, before anything is committed.
//! 2. Only the files the spec lists, plus the acceptance test's file, are
//!    committed on the ticket's branch. A change anywhere else goes back
//!    to the coder instead of being committed or dropped.
//! 3. The branch is pushed (never forced) and the forge adapter opens the
//!    pull request, or finds the one already open.
//!
//! The result is `pr.opened` or `pr.updated`. Work that fails the hooks,
//! the test or the scope check is `code.rejected`, which routes back to the
//! coder and is revised in place. A push or forge problem is not the
//! coder's fault: it is `merge.failed`, with the stage and reason, and the
//! same job can simply be run again: nothing is committed twice. Every
//! outcome is kept in `state/merge/<ticket>.json`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::atomic::write_json_atomic;
use crate::coder::{changed_paths, run, tail_of, test_command};
use crate::config::Config;
use crate::event::Event;
use crate::forge::{Forge, ForgeError, PullRequest, PullRequestSpec, RepoRef};
use crate::grill::{header, plan_history, repo_path};
use crate::spec::Spec;
use crate::tickets::TicketReader;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub event_id: String,
    /// `pr.opened`, `pr.updated`, `code.rejected` or `merge.failed`.
    pub result: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// `state/merge/<ticket>.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MergeRecord {
    pub ticket: String,
    pub branch: String,
    pub base: String,
    /// Every commit made on the branch, oldest first.
    pub commits: Vec<String>,
    pub pr: Option<PullRequest>,
    pub history: Vec<Step>,
}

fn merge_dir(state_root: &Path) -> PathBuf {
    state_root.join("state").join("merge")
}

/// Lock-free reads of the merge records.
pub struct MergeReader {
    dir: PathBuf,
}

impl MergeReader {
    pub fn new(state_root: &Path) -> Self {
        MergeReader {
            dir: merge_dir(state_root),
        }
    }
    pub fn get(&self, ticket: &str) -> std::io::Result<Option<MergeRecord>> {
        match fs::read_to_string(self.dir.join(format!("{ticket}.json"))) {
            Ok(t) => serde_json::from_str(&t)
                .map(Some)
                .map_err(std::io::Error::other),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
    pub fn list(&self) -> std::io::Result<Vec<MergeRecord>> {
        let mut out = Vec::new();
        let entries = match fs::read_dir(&self.dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
            Err(e) => return Err(e),
        };
        for e in entries.filter_map(Result::ok) {
            let name = e.file_name().to_string_lossy().into_owned();
            if let Some(t) = name.strip_suffix(".json") {
                if !t.starts_with('.') {
                    out.extend(self.get(t)?);
                }
            }
        }
        out.sort_by(|a, b| a.ticket.cmp(&b.ticket));
        Ok(out)
    }
}

/// Run git in `wt` with the configured identity; returns (ok, output).
fn git(cfg: &Config, wt: &Path, args: &[&str]) -> (bool, String) {
    let mut c = Command::new(cfg.tools.git());
    c.arg("-C").arg(wt);
    if let Some(n) = &cfg.merge.author_name {
        c.arg("-c").arg(format!("user.name={n}"));
    }
    if let Some(e) = &cfg.merge.author_email {
        c.arg("-c").arg(format!("user.email={e}"));
    }
    // Never block on a prompt: a push that needs a login should fail.
    c.env("GIT_TERMINAL_PROMPT", "0");
    match c.args(args).output() {
        Ok(o) => {
            let mut s = String::from_utf8_lossy(&o.stdout).into_owned();
            s.push_str(&String::from_utf8_lossy(&o.stderr));
            (o.status.success(), s)
        }
        Err(e) => (false, format!("cannot run git: {e}")),
    }
}

/// Merge one `code.done` job. `Err` is a request that cannot be worked (no
/// ticket, no spec); the worker finishes the job failed with the reason.
pub fn merge(
    cfg: &Config,
    job: &Event,
    forge: &dyn Forge,
) -> Result<(&'static str, Value), String> {
    let checkout = cfg
        .repo
        .as_ref()
        .and_then(|r| r.checkout.as_deref())
        .ok_or("no `repo.checkout` is configured")?;
    let repo = cfg.repo.as_ref().expect("checked above");
    let plan_rel = job
        .payload
        .get("plan")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("`{}` payload needs `plan`", job.kind))?
        .to_owned();
    let plan_text = fs::read_to_string(repo_path(checkout, &plan_rel)?)
        .map_err(|e| format!("cannot read plan {plan_rel}: {e}"))?;
    let (plan_body, _) = plan_history(&plan_text);
    let from_job = |k: &str| {
        job.payload
            .get(k)
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let ticket = from_job("ticket")
        .or_else(|| header(plan_body, "Ticket").map(str::to_owned))
        .filter(|t| !t.is_empty())
        .ok_or_else(|| format!("plan {plan_rel} names no `Ticket:`"))?;
    let spec_rel = from_job("spec")
        .or_else(|| header(plan_body, "Spec").map(str::to_owned))
        .ok_or_else(|| format!("plan {plan_rel} names no `Spec:`"))?;
    let spec = Spec::parse(
        &fs::read_to_string(repo_path(checkout, &spec_rel)?)
            .map_err(|e| format!("cannot read spec {spec_rel}: {e}"))?,
    );
    let acc = spec
        .acceptance
        .clone()
        .ok_or_else(|| format!("spec {spec_rel} has no `Acceptance: file::test`"))?;
    let tk = TicketReader::new(&cfg.factory.state_root)
        .get(&ticket)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("ticket {ticket} has no open worktree (emit ticket.opened)"))?;
    let wt = tk.path.clone();
    let branch = tk.branch.clone();
    let base = cfg.merge.base().to_owned();

    // Two merges of one ticket take turns; the OS drops the lock if one dies.
    let dir = merge_dir(&cfg.factory.state_root);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(format!(".{ticket}.lock")))
        .map_err(|e| e.to_string())?;
    lock.lock().map_err(|e| e.to_string())?;

    let mut rec = MergeReader::new(&cfg.factory.state_root)
        .get(&ticket)
        .map_err(|e| e.to_string())?
        .unwrap_or(MergeRecord {
            ticket: ticket.clone(),
            branch: branch.clone(),
            base: base.clone(),
            commits: Vec::new(),
            pr: None,
            history: Vec::new(),
        });
    let save = |r: &MergeRecord| {
        write_json_atomic(&dir.join(format!("{ticket}.json")), r).map_err(|e| e.to_string())
    };
    let common = json!({
        "ticket": ticket, "plan": plan_rel, "spec": spec_rel,
        "branch": branch, "base": base, "forge": forge.name(),
    });
    let with = |extra: Value| {
        let mut p = common.clone();
        if let (Some(p), Some(e)) = (p.as_object_mut(), extra.as_object()) {
            p.extend(e.clone());
        }
        p
    };
    // Every way out records the step, so nothing is lost.
    let mut end = |rec: &mut MergeRecord,
                   result: &'static str,
                   stage: Option<&str>,
                   reason: Option<String>,
                   payload: Value|
     -> Result<(&'static str, Value), String> {
        rec.history.push(Step {
            event_id: job.id.clone(),
            result: result.into(),
            stage: stage.map(str::to_owned),
            reason,
        });
        save(rec)?;
        Ok((result, payload))
    };

    // 1. The hooks and the acceptance test again, before any commit.
    let env = [
        ("FABRICATE_PHASE", "merge".to_owned()),
        ("FABRICATE_TICKET", ticket.clone()),
    ];
    let reject = |end: &mut End, rec: &mut MergeRecord, stage: &str, reason: String| {
        end(
            rec,
            "code.rejected",
            Some(stage),
            Some(reason.clone()),
            with(json!({"stage": stage, "reason": reason})),
        )
    };
    for hook in &cfg.hooks.end_of_task {
        let (ok, out) = run(hook, &wt, "", &env);
        if !ok {
            let reason = format!(
                "end-of-task hook `{}` failed at merge:\n{}",
                hook.join(" "),
                tail_of(&out)
            );
            return reject(&mut end, &mut rec, "merge-hooks", reason);
        }
    }
    let test = test_command(&cfg.coder.test, &acc.file, &acc.test);
    let (ok, out) = run(&test, &wt, "", &[]);
    if !ok {
        let reason = format!(
            "acceptance test {}::{} fails at merge:\n{}",
            acc.file,
            acc.test,
            tail_of(&out)
        );
        return reject(&mut end, &mut rec, "tdd", reason);
    }

    // 2. Only the spec's files and the test.
    let mut allowed: Vec<String> = spec.files.iter().map(|f| f.path.clone()).collect();
    allowed.push(acc.file.clone());
    allowed.sort();
    allowed.dedup();
    let changes = changed_paths(&wt)?;
    let (listed, stray): (Vec<String>, Vec<String>) =
        changes.into_iter().partition(|p| allowed.contains(p));
    if !stray.is_empty() {
        let reason = format!(
            "changes outside the spec's files: {}; the spec lists {}",
            stray.join(", "),
            allowed.join(", ")
        );
        return reject(&mut end, &mut rec, "scope", reason);
    }
    let mut committed = Vec::new();
    if listed.is_empty() {
        if rec.commits.is_empty() {
            return reject(
                &mut end,
                &mut rec,
                "commit",
                "no changes to commit in the worktree".into(),
            );
        }
    } else {
        let mut add = vec!["add", "--"];
        add.extend(listed.iter().map(String::as_str));
        let (ok, out) = git(cfg, &wt, &add);
        if !ok {
            return failed(&mut end, &mut rec, &with, "commit", out, false);
        }
        let title = spec
            .title
            .clone()
            .or_else(|| spec.name.clone())
            .unwrap_or_default();
        let msg = format!(
            "{ticket}: {title}\n\nBehaviour: {}\nAcceptance: {}::{}\nPlan: {plan_rel}\nSpec: {spec_rel}\n",
            spec.behaviours.first().map(String::as_str).unwrap_or(""),
            acc.file,
            acc.test
        );
        let (ok, out) = git(cfg, &wt, &["commit", "-q", "-m", &msg]);
        if !ok {
            return failed(&mut end, &mut rec, &with, "commit", out, false);
        }
        let (ok, sha) = git(cfg, &wt, &["rev-parse", "HEAD"]);
        if !ok {
            return failed(&mut end, &mut rec, &with, "commit", sha, false);
        }
        rec.commits.push(sha.trim().to_owned());
        // Kept before the push, so a retry never commits twice.
        save(&rec)?;
        committed = listed;
    }
    let commit = rec.commits.last().cloned().unwrap_or_default();

    // 3. Push, never forced; then the pull request.
    let refspec = format!("refs/heads/{branch}:refs/heads/{branch}");
    let (ok, out) = git(cfg, &wt, &["push", cfg.merge.remote(), &refspec]);
    if !ok {
        return failed(&mut end, &mut rec, &with, "push", out, false);
    }
    let r = RepoRef {
        owner: repo.owner.clone(),
        name: repo.name.clone(),
    };
    let found = match forge.find_open(&r, &branch) {
        Ok(f) => f,
        Err(e) => return forge_failed(&mut end, &mut rec, &with, e),
    };
    let (kind, pr) = match found {
        Some(pr) => ("pr.updated", pr),
        None => {
            let title = spec
                .title
                .clone()
                .or_else(|| spec.name.clone())
                .unwrap_or_default();
            let req = PullRequestSpec {
                repo: r,
                head: branch.clone(),
                base: base.clone(),
                title: format!("{ticket}: {title}"),
                body: format!(
                    "Behaviour: {}\n\nAcceptance: `{}::{}`\n\nSpec: `{spec_rel}`  \nPlan: `{plan_rel}`  \nTicket: {ticket}\n\n\
                     Opened by Fabricate after the coder harness passed: briefing, test first, \
                     end-of-task hooks and the acceptance test (re-run at merge).\n",
                    spec.behaviours.first().map(String::as_str).unwrap_or(""),
                    acc.file,
                    acc.test
                ),
            };
            match forge.open(&req) {
                Ok(pr) => ("pr.opened", pr),
                Err(e) => return forge_failed(&mut end, &mut rec, &with, e),
            }
        }
    };
    rec.pr = Some(pr.clone());
    let payload = with(json!({
        "commit": commit, "committed": committed, "changed": !committed.is_empty(),
        "number": pr.number, "url": pr.url,
    }));
    end(&mut rec, kind, None, None, payload)
}

type End<'a> = dyn FnMut(
        &mut MergeRecord,
        &'static str,
        Option<&str>,
        Option<String>,
        Value,
    ) -> Result<(&'static str, Value), String>
    + 'a;

fn failed(
    end: &mut End,
    rec: &mut MergeRecord,
    with: &dyn Fn(Value) -> Value,
    stage: &str,
    out: String,
    refused: bool,
) -> Result<(&'static str, Value), String> {
    let reason = tail_of(out.trim());
    end(
        rec,
        "merge.failed",
        Some(stage),
        Some(reason.clone()),
        with(json!({"stage": stage, "reason": reason, "refused": refused})),
    )
}

fn forge_failed(
    end: &mut End,
    rec: &mut MergeRecord,
    with: &dyn Fn(Value) -> Value,
    e: ForgeError,
) -> Result<(&'static str, Value), String> {
    let refused = matches!(e, ForgeError::Refused(_));
    failed(end, rec, with, "pull-request", e.to_string(), refused)
}
