//! The forge adapter: how Fabricate opens a pull request.
//!
//! [`Forge`] is the interface; other forges plug in by implementing it and
//! being named in [`forge_for`]. GitHub is first, through the `gh` CLI. The
//! token is never in the config or in any output: `[merge] token` names a
//! `[secrets.*]` reference, it is handed to `gh` in its environment only,
//! and anything `gh` says is scrubbed of it before it is reported.
//! A token that cannot do the job is reported as [`ForgeError::Refused`];
//! nothing here tries another way round.

use std::path::PathBuf;
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::config::{Config, MergeMethod};
use crate::secrets::Secret;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoRef {
    pub owner: String,
    pub name: String,
}

impl RepoRef {
    /// The factory's configured `[repo]`, if there is one.
    pub fn from_config(cfg: &Config) -> Option<Self> {
        cfg.repo.as_ref().map(|r| RepoRef {
            owner: r.owner.clone(),
            name: r.name.clone(),
        })
    }
}

/// What to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestSpec {
    pub repo: RepoRef,
    /// The branch with the work.
    pub head: String,
    /// The branch it should merge into.
    pub base: String,
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    pub number: Option<u64>,
    pub url: String,
}

/// A comment on an issue or pull request, as read from the forge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrComment {
    pub id: u64,
    /// The comment's body; empty when the forge reports `null`.
    pub body: String,
}

/// An issue, as read from the forge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Issue {
    pub number: u64,
    pub title: String,
    pub body: String,
    /// Label names; `gh` prints labels as `[{"name":...}]`.
    pub labels: Vec<String>,
}

/// An open issue as listed from the forge, for the backlog feed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListedIssue {
    pub number: u64,
    pub title: String,
    /// Label names; `gh` prints labels as `[{"name":...}]`.
    pub labels: Vec<String>,
    /// GitHub's `createdAt` (ISO 8601, so string order is time order).
    pub created_at: String,
    /// The milestone's title; `None` when the issue has no milestone.
    pub milestone: Option<String>,
    /// The milestone's `dueOn`; `None` when the issue has no milestone or
    /// the milestone has no due date.
    pub milestone_due: Option<String>,
}

/// A failing CI check, with where to look at it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiCheck {
    pub name: String,
    pub url: String,
}

/// The outcome of one commit status or check run of a pull request head.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CiCheckOutcome {
    /// A check run is queued or in progress, or a commit status is pending.
    Pending,
    /// Nothing pending or failing: a check run that concluded anything but
    /// a failing conclusion, or a commit status that is not pending,
    /// `error` or `failure`.
    Passed,
    /// A check run concluded `failure`, `cancelled`, `action_required` or
    /// `startup_failure`, or a commit status is `error` or `failure`.
    Failed,
    /// A check run concluded `timed_out`. A commit status is never
    /// `timed_out`.
    TimedOut,
}

/// One commit status or check run of a pull request head, with its
/// outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiCheckEntry {
    pub name: String,
    pub url: String,
    pub outcome: CiCheckOutcome,
}

/// The check runs and the commit statuses of a pull request head, folded
/// into one result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CiStatus {
    /// No check runs and no commit statuses.
    None,
    /// A check run is queued or in progress, or a commit status is pending.
    Pending,
    /// A check run or a commit status failed, with the failing checks.
    Failed { failing: Vec<CiCheck> },
    /// There are check runs or commit statuses, and none is pending or
    /// failing.
    Passed,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ForgeError {
    /// The forge said no: the credential is missing, expired or lacks the
    /// permission. Fix the token; Fabricate does not work around it.
    #[error("the forge refused: {0}")]
    Refused(String),
    #[error("{0}")]
    Failed(String),
    #[error("{0}")]
    Unsupported(String),
}

pub trait Forge {
    /// `github`, ...
    fn name(&self) -> &str;
    /// The open pull request from `head`, if there is one.
    fn find_open(&self, repo: &RepoRef, head: &str) -> Result<Option<PullRequest>, ForgeError>;
    fn open(&self, req: &PullRequestSpec) -> Result<PullRequest, ForgeError>;
    /// Issue `number` in `repo`. Forges that cannot read issues keep the
    /// default, which reports it.
    fn issue(&self, _repo: &RepoRef, _number: u64) -> Result<Issue, ForgeError> {
        Err(ForgeError::Unsupported(
            "this forge cannot read issues".into(),
        ))
    }
    /// The open issues of `repo`, only those carrying `label` when one is
    /// given. Forges that cannot list issues keep the default, which
    /// reports it.
    fn list_issues(
        &self,
        _repo: &RepoRef,
        _label: Option<&str>,
    ) -> Result<Vec<ListedIssue>, ForgeError> {
        Err(ForgeError::Unsupported(
            "this forge cannot list issues".into(),
        ))
    }
    /// Comment `body` on issue or pull request `number` in `repo`. Forges
    /// that cannot post comments keep the default, which reports it.
    fn comment(&self, _repo: &RepoRef, _number: u64, _body: &str) -> Result<(), ForgeError> {
        Err(ForgeError::Unsupported(
            "this forge cannot post comments".into(),
        ))
    }
    /// The comments of issue or pull request `number` in `repo`, in the
    /// forge's order. Forges that cannot list comments keep the default,
    /// which reports it.
    fn list_comments(&self, _repo: &RepoRef, _number: u64) -> Result<Vec<PrComment>, ForgeError> {
        Err(ForgeError::Unsupported(
            "this forge cannot list comments".into(),
        ))
    }
    /// Replace the body of comment `comment_id` in `repo` with `body`.
    /// Forges that cannot edit comments keep the default, which reports
    /// it.
    fn edit_comment(
        &self,
        _repo: &RepoRef,
        _comment_id: u64,
        _body: &str,
    ) -> Result<(), ForgeError> {
        Err(ForgeError::Unsupported(
            "this forge cannot edit comments".into(),
        ))
    }
    /// Set the commit status of commit `sha` in `repo`: `state`
    /// (`success`, `failure` or `pending`), its `description` and its
    /// `context`. Forges that cannot write commit statuses keep the
    /// default, which reports it.
    fn set_commit_status(
        &self,
        _repo: &RepoRef,
        _sha: &str,
        _state: &str,
        _description: &str,
        _context: &str,
    ) -> Result<(), ForgeError> {
        Err(ForgeError::Unsupported(
            "this forge cannot write commit statuses".into(),
        ))
    }
    /// Close issue `number` in `repo`. Forges that cannot close issues keep
    /// the default, which reports it.
    fn close_issue(&self, _repo: &RepoRef, _number: u64) -> Result<(), ForgeError> {
        Err(ForgeError::Unsupported(
            "this forge cannot close issues".into(),
        ))
    }
    /// The CI status of commit `sha` in `repo`, folded from the check runs
    /// and the commit statuses. Forges that cannot read it keep the
    /// default, which reports it.
    fn ci_status(&self, _repo: &RepoRef, _sha: &str) -> Result<CiStatus, ForgeError> {
        Err(ForgeError::Unsupported(
            "this forge cannot read CI status".into(),
        ))
    }
    /// The commit statuses and the check runs of commit `sha` in `repo`,
    /// one entry each with its outcome, statuses first. Forges that cannot
    /// read them keep the default, which reports it.
    fn ci_checks(&self, _repo: &RepoRef, _sha: &str) -> Result<Vec<CiCheckEntry>, ForgeError> {
        Err(ForgeError::Unsupported(
            "this forge cannot read CI checks".into(),
        ))
    }
    /// Merge pull request `number` in `repo` with `method` (`rebase` or
    /// `merge`). Forges that cannot merge keep the default, which reports
    /// it.
    fn merge_pr(
        &self,
        _repo: &RepoRef,
        _number: u64,
        _method: MergeMethod,
    ) -> Result<(), ForgeError> {
        Err(ForgeError::Unsupported(
            "this forge cannot merge pull requests".into(),
        ))
    }
}

/// The adapter for the configured `[repo] forge`.
pub fn forge_for(cfg: &Config) -> Result<Box<dyn Forge>, ForgeError> {
    let repo = cfg
        .repo
        .as_ref()
        .ok_or_else(|| ForgeError::Failed("no [repo] is configured".into()))?;
    match repo.forge.as_str() {
        "github" => {
            let token = match &cfg.merge.token {
                None => None,
                Some(name) => {
                    let r = cfg.secrets.get(name).ok_or_else(|| {
                        ForgeError::Failed(format!("secret `{name}` is not declared"))
                    })?;
                    Some(r.resolve().map_err(|e| {
                        ForgeError::Failed(format!("cannot resolve secret `{name}`: {e}"))
                    })?)
                }
            };
            Ok(Box::new(GithubCli {
                gh: cfg.tools.gh().to_owned(),
                token,
                dir: repo.checkout.clone(),
            }))
        }
        other => Err(ForgeError::Unsupported(format!(
            "no forge adapter for `{other}` yet (only `github`); implement `Forge` to add one"
        ))),
    }
}

/// GitHub through the `gh` CLI.
pub struct GithubCli {
    gh: String,
    token: Option<Secret>,
    dir: Option<PathBuf>,
}

impl GithubCli {
    fn run(&self, args: &[&str]) -> Result<String, ForgeError> {
        let mut c = Command::new(&self.gh);
        c.args(args)
            .env("GH_PROMPT_DISABLED", "1")
            .env("NO_COLOR", "1");
        if let Some(d) = &self.dir {
            c.current_dir(d);
        }
        if let Some(t) = &self.token {
            c.env("GH_TOKEN", t.expose());
        }
        let out = c
            .output()
            .map_err(|e| ForgeError::Failed(format!("cannot run `{}`: {e}", self.gh)))?;
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
        }
        let mut msg = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        );
        if let Some(t) = &self.token {
            msg = msg.replace(t.expose(), "[redacted]");
        }
        let msg = msg.trim().to_owned();
        let low = msg.to_ascii_lowercase();
        let refused = [
            "401",
            "403",
            "resource not accessible",
            "bad credentials",
            "forbidden",
            "permission",
            "gh auth login",
            "authentication",
        ]
        .iter()
        .any(|k| low.contains(k));
        Err(if refused {
            ForgeError::Refused(msg)
        } else {
            ForgeError::Failed(msg)
        })
    }

    /// The two read-only `gh api` reads of a SHA's CI: its commit statuses
    /// and its check runs, parsed. A 401/403 is `Refused`, as for every
    /// `gh` call.
    fn ci_reads(
        &self,
        repo: &RepoRef,
        sha: &str,
    ) -> Result<(Vec<CommitStatus>, Vec<CheckRun>), ForgeError> {
        let out = self.run(&[
            "api",
            &format!("repos/{}/commits/{}/statuses", slug(repo), sha),
        ])?;
        let statuses: Vec<CommitStatus> = serde_json::from_str(out.trim())
            .map_err(|e| ForgeError::Failed(format!("unreadable `gh api` statuses: {e}")))?;
        let out = self.run(&[
            "api",
            &format!("repos/{}/commits/{}/check-runs", slug(repo), sha),
        ])?;
        let runs: CheckRuns = serde_json::from_str(out.trim())
            .map_err(|e| ForgeError::Failed(format!("unreadable `gh api` check-runs: {e}")))?;
        Ok((statuses, runs.check_runs))
    }
}

fn slug(r: &RepoRef) -> String {
    format!("{}/{}", r.owner, r.name)
}

fn number_of(url: &str) -> Option<u64> {
    url.trim_end_matches('/').rsplit('/').next()?.parse().ok()
}

impl Forge for GithubCli {
    fn name(&self) -> &str {
        "github"
    }

    fn find_open(&self, repo: &RepoRef, head: &str) -> Result<Option<PullRequest>, ForgeError> {
        let out = self.run(&[
            "pr",
            "list",
            "--repo",
            &slug(repo),
            "--head",
            head,
            "--state",
            "open",
            "--json",
            "number,url",
        ])?;
        let v: Vec<PullRequest> = serde_json::from_str(out.trim())
            .map_err(|e| ForgeError::Failed(format!("unreadable `gh pr list` output: {e}")))?;
        Ok(v.into_iter().next())
    }

    fn open(&self, req: &PullRequestSpec) -> Result<PullRequest, ForgeError> {
        let out = self.run(&[
            "pr",
            "create",
            "--repo",
            &slug(&req.repo),
            "--head",
            &req.head,
            "--base",
            &req.base,
            "--title",
            &req.title,
            "--body",
            &req.body,
        ])?;
        let url = out
            .lines()
            .rev()
            .map(str::trim)
            .find(|l| l.starts_with("http"))
            .ok_or_else(|| ForgeError::Failed("`gh pr create` printed no URL".into()))?
            .to_owned();
        Ok(PullRequest {
            number: number_of(&url),
            url,
        })
    }

    fn issue(&self, repo: &RepoRef, number: u64) -> Result<Issue, ForgeError> {
        let out = self.run(&[
            "issue",
            "view",
            &number.to_string(),
            "--repo",
            &slug(repo),
            "--json",
            "number,title,body,labels",
        ])?;
        let v = serde_json::from_str::<IssueView>(out.trim())
            .map_err(|e| ForgeError::Failed(format!("unreadable `gh issue view` output: {e}")))?;
        Ok(Issue {
            number: v.number,
            title: v.title,
            body: v.body.unwrap_or_default(),
            labels: v.labels.into_iter().map(|l| l.name).collect(),
        })
    }

    fn list_issues(
        &self,
        repo: &RepoRef,
        label: Option<&str>,
    ) -> Result<Vec<ListedIssue>, ForgeError> {
        // `gh issue list` lists issues only, never pull requests.
        let s = slug(repo);
        let mut args: Vec<&str> = vec![
            "issue",
            "list",
            "--repo",
            &s,
            "--state",
            "open",
            "--limit",
            "1000",
            "--json",
            "number,title,labels,createdAt,milestone",
        ];
        if let Some(l) = label {
            args.push("--label");
            args.push(l);
        }
        let out = self.run(&args)?;
        let v: Vec<ListedIssueView> = serde_json::from_str(out.trim())
            .map_err(|e| ForgeError::Failed(format!("unreadable `gh issue list` output: {e}")))?;
        Ok(v.into_iter()
            .map(|v| ListedIssue {
                number: v.number,
                title: v.title,
                labels: v.labels.into_iter().map(|l| l.name).collect(),
                created_at: v.created_at,
                milestone: v.milestone.as_ref().map(|m| m.title.clone()),
                milestone_due: v.milestone.as_ref().and_then(|m| m.due_on.clone()),
            })
            .collect())
    }

    fn comment(&self, repo: &RepoRef, number: u64, body: &str) -> Result<(), ForgeError> {
        // `gh issue comment` takes a pull request number as well.
        self.run(&[
            "issue",
            "comment",
            &number.to_string(),
            "--repo",
            &slug(repo),
            "--body",
            body,
        ])?;
        Ok(())
    }

    fn list_comments(&self, repo: &RepoRef, number: u64) -> Result<Vec<PrComment>, ForgeError> {
        let out = self.run(&[
            "api",
            &format!("repos/{}/issues/{}/comments", slug(repo), number),
        ])?;
        let v: Vec<PrCommentView> = serde_json::from_str(out.trim())
            .map_err(|e| ForgeError::Failed(format!("unreadable `gh api` comments: {e}")))?;
        Ok(v.into_iter()
            .map(|v| PrComment {
                id: v.id,
                body: v.body.unwrap_or_default(),
            })
            .collect())
    }

    fn edit_comment(&self, repo: &RepoRef, comment_id: u64, body: &str) -> Result<(), ForgeError> {
        self.run(&[
            "api",
            "-X",
            "PATCH",
            &format!("repos/{}/issues/comments/{}", slug(repo), comment_id),
            "-f",
            &format!("body={body}"),
        ])?;
        Ok(())
    }

    fn set_commit_status(
        &self,
        repo: &RepoRef,
        sha: &str,
        state: &str,
        description: &str,
        context: &str,
    ) -> Result<(), ForgeError> {
        self.run(&[
            "api",
            "-X",
            "POST",
            &format!("repos/{}/statuses/{}", slug(repo), sha),
            "-f",
            &format!("state={state}"),
            "-f",
            &format!("description={description}"),
            "-f",
            &format!("context={context}"),
        ])?;
        Ok(())
    }

    fn close_issue(&self, repo: &RepoRef, number: u64) -> Result<(), ForgeError> {
        self.run(&["issue", "close", &number.to_string(), "--repo", &slug(repo)])?;
        Ok(())
    }

    fn ci_status(&self, repo: &RepoRef, sha: &str) -> Result<CiStatus, ForgeError> {
        let (statuses, runs) = self.ci_reads(repo, sha)?;
        Ok(fold_ci(&statuses, &runs))
    }

    fn ci_checks(&self, repo: &RepoRef, sha: &str) -> Result<Vec<CiCheckEntry>, ForgeError> {
        let (statuses, runs) = self.ci_reads(repo, sha)?;
        let mut out: Vec<CiCheckEntry> = statuses
            .iter()
            .map(|s| CiCheckEntry {
                name: s.context.clone(),
                url: s.target_url.clone().unwrap_or_default(),
                // A commit status is never `timed_out`.
                outcome: match s.state.as_str() {
                    "pending" => CiCheckOutcome::Pending,
                    "error" | "failure" => CiCheckOutcome::Failed,
                    _ => CiCheckOutcome::Passed,
                },
            })
            .collect();
        out.extend(runs.iter().map(|r| CiCheckEntry {
            name: r.name.clone(),
            url: r.html_url.clone(),
            outcome: if r.status == "queued" || r.status == "in_progress" {
                CiCheckOutcome::Pending
            } else {
                match r.conclusion.as_deref() {
                    Some("timed_out") => CiCheckOutcome::TimedOut,
                    Some("failure" | "cancelled" | "action_required" | "startup_failure") => {
                        CiCheckOutcome::Failed
                    }
                    _ => CiCheckOutcome::Passed,
                }
            },
        }));
        Ok(out)
    }

    fn merge_pr(&self, repo: &RepoRef, number: u64, method: MergeMethod) -> Result<(), ForgeError> {
        let flag = match method {
            MergeMethod::Rebase => "--rebase",
            MergeMethod::Merge => "--merge",
        };
        self.run(&[
            "pr",
            "merge",
            &number.to_string(),
            "--repo",
            &slug(repo),
            flag,
        ])?;
        Ok(())
    }
}

/// Fold the commit statuses and the check runs of one SHA into one result:
/// `None` when there are none, `Pending` while any is queued or running,
/// `Failed` with the failing checks when any fails, `Passed` otherwise.
fn fold_ci(statuses: &[CommitStatus], runs: &[CheckRun]) -> CiStatus {
    if statuses.is_empty() && runs.is_empty() {
        return CiStatus::None;
    }
    let pending = statuses.iter().any(|s| s.state == "pending")
        || runs
            .iter()
            .any(|r| r.status == "queued" || r.status == "in_progress");
    if pending {
        return CiStatus::Pending;
    }
    let failing: Vec<CiCheck> = statuses
        .iter()
        .filter(|s| s.state == "error" || s.state == "failure")
        .map(|s| CiCheck {
            name: s.context.clone(),
            url: s.target_url.clone().unwrap_or_default(),
        })
        .chain(
            runs.iter()
                .filter(|r| {
                    matches!(
                        r.conclusion.as_deref(),
                        Some(
                            "failure"
                                | "cancelled"
                                | "timed_out"
                                | "action_required"
                                | "startup_failure"
                        )
                    )
                })
                .map(|r| CiCheck {
                    name: r.name.clone(),
                    url: r.html_url.clone(),
                }),
        )
        .collect();
    if failing.is_empty() {
        CiStatus::Passed
    } else {
        CiStatus::Failed { failing }
    }
}

/// The shape of `gh issue view --json number,title,body,labels`.
#[derive(Deserialize)]
struct IssueView {
    #[serde(default)]
    number: u64,
    #[serde(default)]
    title: String,
    /// `null` when the issue has no body.
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    labels: Vec<Label>,
}

#[derive(Deserialize)]
struct Label {
    name: String,
}

/// The shape of `gh api repos/{o}/{n}/issues/{number}/comments`; the body
/// is `null` for a deleted comment, which we read as empty.
#[derive(Deserialize)]
struct PrCommentView {
    #[serde(default)]
    id: u64,
    #[serde(default)]
    body: Option<String>,
}

/// The shape of `gh issue list --json number,title,labels,createdAt,milestone`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListedIssueView {
    #[serde(default)]
    number: u64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    labels: Vec<Label>,
    #[serde(default)]
    created_at: String,
    /// `null` when the issue has no milestone.
    #[serde(default)]
    milestone: Option<MilestoneView>,
}

/// The milestone of a listed issue.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MilestoneView {
    #[serde(default)]
    title: String,
    /// `null` when the milestone has no due date.
    #[serde(default)]
    due_on: Option<String>,
}

/// The shape of `gh api repos/{o}/{n}/commits/{sha}/statuses`.
#[derive(Deserialize)]
struct CommitStatus {
    state: String,
    #[serde(default)]
    context: String,
    /// `null` when the status has no URL.
    #[serde(default)]
    target_url: Option<String>,
}

/// The shape of `gh api repos/{o}/{n}/commits/{sha}/check-runs`.
#[derive(Deserialize)]
struct CheckRuns {
    #[serde(default)]
    check_runs: Vec<CheckRun>,
}

/// One entry of the check-runs list.
#[derive(Deserialize)]
struct CheckRun {
    name: String,
    status: String,
    /// `null` while the check run has not completed.
    #[serde(default)]
    conclusion: Option<String>,
    html_url: String,
}

/// A forge that opens nothing. The hardware wizard's canary uses it to run
/// the merge hooks end to end without touching any real repository: it
/// answers like a forge and keeps the pull requests in memory.
#[derive(Debug, Default)]
pub struct DryRunForge {
    opened: std::sync::Mutex<Vec<(String, PullRequest)>>,
}

impl Forge for DryRunForge {
    fn name(&self) -> &str {
        "dry-run"
    }

    fn find_open(&self, _: &RepoRef, head: &str) -> Result<Option<PullRequest>, ForgeError> {
        let opened = self.opened.lock().unwrap_or_else(|e| e.into_inner());
        Ok(opened
            .iter()
            .find(|(h, _)| h == head)
            .map(|(_, p)| p.clone()))
    }

    fn open(&self, req: &PullRequestSpec) -> Result<PullRequest, ForgeError> {
        let mut opened = self.opened.lock().unwrap_or_else(|e| e.into_inner());
        let number = opened.len() as u64 + 1;
        let pr = PullRequest {
            number: Some(number),
            url: format!("dry-run:{}#{number}", slug(&req.repo)),
        };
        opened.push((req.head.clone(), pr.clone()));
        Ok(pr)
    }
}
