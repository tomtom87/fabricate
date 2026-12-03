#![cfg(unix)]
//! Merge hooks: on `code.done`, re-run the end-of-task hooks, commit the
//! spec's files on the ticket's branch, push it, and open a pull request
//! through the forge adapter.

mod common;
use common::*;

use fabricate_core::config::Config;
use fabricate_core::dispatcher::Dispatcher;
use fabricate_core::event::Event;
use fabricate_core::forge::{Forge, ForgeError, PullRequest, PullRequestSpec, RepoRef};
use fabricate_core::merge::{self, MergeReader};
use fabricate_core::tickets::TicketReader;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const SPEC: &str = "\
# add: Add two numbers
Behaviour: `add 2 3` prints 5.
Wiring: none
Files:
- src/add.sh
- tests/add.sh

## Tests
Acceptance: tests/add.sh::adds
New: tests/add.sh::adds
Update: none
";

const PLAN: &str = "\
# Plan: add
Spec: specs/add.md
Ticket: T-1
Author: planner

## Steps
1. Write tests/add.sh.
2. Fix add in src/add.sh.
";

#[derive(Default)]
struct FakeForge {
    existing: Mutex<Option<PullRequest>>,
    refuse: Mutex<bool>,
    opened: Mutex<Vec<PullRequestSpec>>,
}

impl Forge for FakeForge {
    fn name(&self) -> &str {
        "fake"
    }
    fn find_open(&self, _: &RepoRef, _: &str) -> Result<Option<PullRequest>, ForgeError> {
        Ok(self.existing.lock().unwrap().clone())
    }
    fn open(&self, spec: &PullRequestSpec) -> Result<PullRequest, ForgeError> {
        if *self.refuse.lock().unwrap() {
            return Err(ForgeError::Refused(
                "HTTP 403: the token cannot open pull requests".into(),
            ));
        }
        let mut o = self.opened.lock().unwrap();
        o.push(spec.clone());
        let pr = PullRequest {
            number: Some(o.len() as u64),
            url: format!("https://forge.example/o/n/pull/{}", o.len()),
        };
        *self.existing.lock().unwrap() = Some(pr.clone());
        Ok(pr)
    }
}

struct Rig {
    dir: tempfile::TempDir,
    remote: PathBuf,
    hooklog: PathBuf,
    cfg: Config,
    forge: FakeForge,
}

fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let (co, _) = init_repo(dir.path());
    for d in ["specs", "plans", "src"] {
        std::fs::create_dir_all(co.join(d)).unwrap();
    }
    std::fs::write(co.join("specs/add.md"), SPEC).unwrap();
    std::fs::write(co.join("plans/add.md"), PLAN).unwrap();
    std::fs::write(co.join("src/add.sh"), "add() { echo 0; }\n").unwrap();
    git(&co, &["add", "."]);
    git(&co, &["commit", "-q", "-m", "add spec"]);
    let remote = dir.path().join("remote.git");
    git(
        dir.path(),
        &[
            "init",
            "--bare",
            "-q",
            "-b",
            "main",
            remote.to_str().unwrap(),
        ],
    );
    git(&co, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&co, &["push", "-q", "origin", "main"]);
    let hooklog = dir.path().join("hooks.log");
    let toml = format!(
        r#"
[factory]
name = "merge"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[worktrees]
root = "{root}/worktrees"
backend = "plain"

[coder]
command = ["true"]
test = ["sh", "{{file}}", "{{test}}"]

[hooks]
end_of_task = [["sh", "-c", "echo lint >> {log}; test ! -e BAD"]]

[merge]
remote = "origin"
base = "main"
author_name = "Fabricate Bot"
author_email = "bot@example.com"

[[lanes]]
name = "merge"
slots = 1
stage = "merge"
"#,
        root = dir.path().display(),
        co = co.display(),
        log = hooklog.display(),
    );
    let cfg = Config::from_toml_str(&toml).unwrap();
    let disp = Dispatcher::open(&cfg).unwrap();
    disp.inbox()
        .emit(&Event::ticket_opened("T-1", None))
        .unwrap();
    disp.drain().unwrap();
    Rig {
        dir,
        remote,
        hooklog,
        cfg,
        forge: FakeForge::default(),
    }
}

impl Rig {
    fn wt(&self) -> PathBuf {
        TicketReader::new(&self.cfg.factory.state_root)
            .get("T-1")
            .unwrap()
            .unwrap()
            .path
    }
    /// What a finished coder leaves behind.
    fn code(&self) {
        let wt = self.wt();
        std::fs::create_dir_all(wt.join("tests")).unwrap();
        std::fs::write(wt.join("src/add.sh"), "add() { echo $(($1 + $2)); }\n").unwrap();
        std::fs::write(
            wt.join("tests/add.sh"),
            ". ./src/add.sh\n[ \"$(add 2 3)\" = 5 ]\n",
        )
        .unwrap();
    }
    fn done(&self) -> Result<(&'static str, Value), String> {
        let job = Event::new(
            "code.done",
            "test",
            json!({"ticket": "T-1", "plan": "plans/add.md", "spec": "specs/add.md"}),
        )
        .unwrap();
        merge::merge(&self.cfg, &job, &self.forge)
    }
    fn remote_has_branch(&self) -> bool {
        std::process::Command::new("git")
            .arg("-C")
            .arg(&self.remote)
            .args(["rev-parse", "--verify", "-q", "refs/heads/fabricate/T-1"])
            .status()
            .unwrap()
            .success()
    }
    fn remote_head(&self) -> String {
        git(&self.remote, &["rev-parse", "refs/heads/fabricate/T-1"])
    }
    fn hook_runs(&self) -> usize {
        std::fs::read_to_string(&self.hooklog)
            .map(|s| s.lines().count())
            .unwrap_or(0)
    }
    fn record(&self) -> fabricate_core::merge::MergeRecord {
        MergeReader::new(&self.cfg.factory.state_root)
            .get("T-1")
            .unwrap()
            .expect("merge record")
    }
}

fn files_in(dir: &Path, rev: &str) -> Vec<String> {
    git(dir, &["show", "--name-only", "--format=", rev])
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn a_done_ticket_is_committed_pushed_and_opened_as_a_pull_request() {
    let r = rig();
    r.code();
    let (kind, p) = r.done().unwrap();
    assert_eq!(kind, "pr.opened");
    assert_eq!(p["ticket"], "T-1");
    assert_eq!(p["branch"], "fabricate/T-1");
    assert_eq!(p["base"], "main");
    assert_eq!(p["number"], 1);
    assert_eq!(p["url"], "https://forge.example/o/n/pull/1");
    assert_eq!(p["forge"], "fake");
    // One commit on the ticket's branch, by the configured author, with
    // exactly the spec's files.
    let wt = r.wt();
    let head = git(&wt, &["rev-parse", "HEAD"]);
    assert_eq!(p["commit"], head.as_str());
    assert_eq!(files_in(&wt, "HEAD"), vec!["src/add.sh", "tests/add.sh"]);
    assert_eq!(
        git(&wt, &["rev-parse", "HEAD~1"]),
        git(&wt, &["rev-parse", "main"])
    );
    assert_eq!(
        git(&wt, &["log", "-1", "--format=%an <%ae>"]),
        "Fabricate Bot <bot@example.com>"
    );
    assert!(git(&wt, &["log", "-1", "--format=%s"]).starts_with("T-1: Add two numbers"));
    assert_eq!(git(&wt, &["status", "--porcelain"]), "");
    // The branch is on the remote at that commit.
    assert!(r.remote_has_branch());
    assert_eq!(r.remote_head(), head);
    // The hooks ran once more at merge time, before the commit.
    assert_eq!(r.hook_runs(), 1);
    // The forge got a pull request from the branch to main.
    let o = r.forge.opened.lock().unwrap();
    assert_eq!(
        (o[0].head.as_str(), o[0].base.as_str()),
        ("fabricate/T-1", "main")
    );
    assert_eq!(
        (o[0].repo.owner.as_str(), o[0].repo.name.as_str()),
        ("o", "n")
    );
    assert!(
        o[0].title.starts_with("T-1: Add two numbers"),
        "{}",
        o[0].title
    );
    assert!(o[0].body.contains("`add 2 3` prints 5."), "{}", o[0].body);
    assert!(o[0].body.contains("tests/add.sh::adds"), "{}", o[0].body);
    let rec = r.record();
    assert_eq!(rec.pr.unwrap().number, Some(1));
    assert_eq!(rec.commits, vec![head]);
}

#[test]
fn a_failing_end_of_task_hook_at_merge_goes_back_to_the_coder_and_commits_nothing() {
    let r = rig();
    r.code();
    std::fs::write(r.wt().join("BAD"), "").unwrap();
    let (kind, p) = r.done().unwrap();
    // BAD is not a listed file either, but the hook is what is reported first.
    assert_eq!(kind, "code.rejected");
    assert_eq!(p["ticket"], "T-1");
    assert_eq!(p["plan"], "plans/add.md");
    assert_eq!(p["stage"], "merge-hooks");
    assert!(
        p["reason"].as_str().unwrap().contains("end-of-task hook"),
        "{p}"
    );
    assert!(!r.remote_has_branch());
    assert_eq!(
        git(&r.wt(), &["rev-parse", "HEAD"]),
        git(&r.wt(), &["rev-parse", "main"])
    );
    assert!(r.forge.opened.lock().unwrap().is_empty());
}

#[test]
fn an_acceptance_test_that_fails_at_merge_goes_back_to_the_coder() {
    let r = rig();
    r.code();
    std::fs::write(r.wt().join("src/add.sh"), "add() { echo 4; }\n").unwrap();
    let (kind, p) = r.done().unwrap();
    assert_eq!((kind, p["stage"].as_str()), ("code.rejected", Some("tdd")));
    assert!(!r.remote_has_branch());
}

#[test]
fn changes_outside_the_spec_are_not_committed_and_go_back_to_the_coder() {
    let r = rig();
    r.code();
    std::fs::write(r.wt().join("notes.txt"), "stray").unwrap();
    let (kind, p) = r.done().unwrap();
    assert_eq!(
        (kind, p["stage"].as_str()),
        ("code.rejected", Some("scope"))
    );
    let reason = p["reason"].as_str().unwrap();
    // Only the stray file is blamed, not the spec's own files.
    let (stray, _) = reason.split_once(';').unwrap();
    assert!(
        stray.contains("notes.txt") && !stray.contains("src/add.sh"),
        "{reason}"
    );
    assert_eq!(
        git(&r.wt(), &["rev-parse", "HEAD"]),
        git(&r.wt(), &["rev-parse", "main"])
    );
    // Remove it and the same job merges.
    std::fs::remove_file(r.wt().join("notes.txt")).unwrap();
    assert_eq!(r.done().unwrap().0, "pr.opened");
}

#[test]
fn nothing_to_commit_and_nothing_committed_before_goes_back_to_the_coder() {
    let r = rig();
    // Committed by hand, not by the merge hooks: nothing left to commit.
    r.code();
    git(&r.wt(), &["add", "."]);
    git(&r.wt(), &["commit", "-q", "-m", "by hand"]);
    let (kind, p) = r.done().unwrap();
    assert_eq!(kind, "code.rejected");
    assert!(p["reason"].as_str().unwrap().contains("no changes"), "{p}");
}

#[test]
fn a_failed_push_is_reported_and_the_retry_pushes_without_committing_twice() {
    let r = rig();
    r.code();
    let co = r.dir.path().join("checkout");
    git(&co, &["remote", "set-url", "origin", "/no/such/remote.git"]);
    let (kind, p) = r.done().unwrap();
    assert_eq!((kind, p["stage"].as_str()), ("merge.failed", Some("push")));
    assert!(r.forge.opened.lock().unwrap().is_empty());
    let first = git(&r.wt(), &["rev-parse", "HEAD"]);
    git(
        &co,
        &["remote", "set-url", "origin", r.remote.to_str().unwrap()],
    );
    let (kind, p) = r.done().unwrap();
    assert_eq!(kind, "pr.opened");
    assert_eq!(p["commit"], first.as_str());
    assert_eq!(r.remote_head(), first);
    assert_eq!(r.record().commits.len(), 1);
}

#[test]
fn a_forge_that_refuses_is_reported_as_is_and_the_retry_opens_the_pull_request() {
    let r = rig();
    r.code();
    *r.forge.refuse.lock().unwrap() = true;
    let (kind, p) = r.done().unwrap();
    assert_eq!(kind, "merge.failed");
    assert_eq!(p["stage"], "pull-request");
    assert_eq!(p["refused"], true);
    assert!(p["reason"].as_str().unwrap().contains("403"), "{p}");
    // The branch is pushed; nothing was worked around.
    assert!(r.remote_has_branch());
    *r.forge.refuse.lock().unwrap() = false;
    let (kind, _) = r.done().unwrap();
    assert_eq!(kind, "pr.opened");
    assert_eq!(r.record().commits.len(), 1);
}

#[test]
fn a_revision_after_review_pushes_a_second_commit_and_updates_the_same_pull_request() {
    let r = rig();
    r.code();
    assert_eq!(r.done().unwrap().0, "pr.opened");
    std::fs::write(
        r.wt().join("src/add.sh"),
        "add() { echo $(($1 + $2)); }\n# handles zero\n",
    )
    .unwrap();
    let (kind, p) = r.done().unwrap();
    assert_eq!(kind, "pr.updated");
    assert_eq!(p["number"], 1);
    assert_eq!(files_in(&r.wt(), "HEAD"), vec!["src/add.sh"]);
    assert_eq!(r.remote_head(), git(&r.wt(), &["rev-parse", "HEAD"]));
    assert_eq!(r.forge.opened.lock().unwrap().len(), 1);
    assert_eq!(r.record().commits.len(), 2);
    // Fast-forward only: the first commit is still the parent.
    assert_eq!(
        git(&r.wt(), &["rev-parse", "HEAD~1"]),
        r.record().commits[0]
    );
}

#[test]
fn a_plan_without_an_open_ticket_cannot_be_merged() {
    let r = rig();
    std::fs::write(
        r.dir.path().join("checkout/plans/add.md"),
        PLAN.replace("T-1", "T-9"),
    )
    .unwrap();
    let job = Event::new("code.done", "t", json!({"plan": "plans/add.md"})).unwrap();
    let err = merge::merge(&r.cfg, &job, &r.forge).unwrap_err();
    assert!(err.contains("T-9"), "{err}");
}
