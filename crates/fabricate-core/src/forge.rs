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

use crate::config::Config;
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

/// An issue, as read from the forge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Issue {
    pub number: u64,
    pub title: String,
    pub body: String,
    /// Label names; `gh` prints labels as `[{"name":...}]`.
    pub labels: Vec<String>,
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
    /// Comment `body` on issue or pull request `number` in `repo`. Forges
    /// that cannot post comments keep the default, which reports it.
    fn comment(&self, _repo: &RepoRef, _number: u64, _body: &str) -> Result<(), ForgeError> {
        Err(ForgeError::Unsupported(
            "this forge cannot post comments".into(),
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
