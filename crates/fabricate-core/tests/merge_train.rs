#![cfg(unix)]
//! The `merge-train` stage: a lane keeps a serialised queue of approved pull
//! requests in `state/merge-train/queue.json` and merges them one at a time,
//! in queue order. A fake `gh` stands in for GitHub, so no real forge is ever
//! contacted.

mod common;
use common::{git, script};

use fabricate_core::config::{Config, Stage};
use fabricate_core::dispatcher::Dispatcher;
use fabricate_core::event::Event;
use fabricate_core::worker;
use serde_json::json;
use std::path::{Path, PathBuf};

struct Rig {
    dir: tempfile::TempDir,
    cfg: Config,
    /// The real checkout the ticket worktrees are made from.
    checkout: PathBuf,
    /// The bare `origin` remote the branches are pushed to.
    remote: PathBuf,
    /// Where the ticket worktrees live (the `[worktrees]` root).
    worktrees: PathBuf,
    /// The token the rig named (a test checks it is nowhere).
    token: Option<String>,
}

/// A fake `gh` (logging its args to `gh.log`), a config with a
/// `merge-train` lane (`stage = "merge-train"`), `pm.approved`, `ci.passed`
/// and `ci.failed` routes to it, and the default `[merge]` (`auto_merge` on,
/// `method` rebase). The `[repo]` names the forge and a real checkout (with a
/// bare `origin` remote), and the `[worktrees]` root holds the ticket
/// worktrees.
fn rig() -> Rig {
    rig_with(
        r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
"#,
        "",
        None,
    )
}

/// The rig, with a custom fake `gh` body, an `extra_toml` inserted before
/// the lanes (a `[merge]` section, a `[secrets.*]` entry, ...), and a named
/// `token` (written to a file and referenced by `[secrets.forge_token]`).
fn rig_with(gh_body: &str, extra_toml: &str, token: Option<&str>) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let gh = script(dir.path(), "gh", gh_body);
    let (tok_toml, token) = match token {
        Some(t) => {
            let f = dir.path().join("token");
            std::fs::write(&f, format!("{t}\n")).unwrap();
            (
                format!("[secrets.forge_token]\nfile = \"{f}\"\n", f = f.display()),
                Some(t.to_owned()),
            )
        }
        None => (String::new(), None),
    };
    // A real checkout with a bare `origin` remote and a worktrees root, so
    // the merge train can prepare a head in the ticket's worktree.
    let checkout = dir.path().join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    git(&checkout, &["init", "-q", "-b", "main"]);
    std::fs::write(checkout.join("README"), "base\n").unwrap();
    git(&checkout, &["add", "."]);
    git(&checkout, &["commit", "-q", "-m", "base"]);
    let remote = dir.path().join("origin.git");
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
    git(
        &checkout,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    git(&checkout, &["push", "-q", "origin", "main"]);
    let worktrees = dir.path().join("worktrees");
    std::fs::create_dir_all(&worktrees).unwrap();
    let toml = format!(
        r#"
[factory]
name = "merge-train"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[worktrees]
root = "{wt}"
backend = "plain"

{extra}
{tok}
[tools]
gh = "{gh}"

[[lanes]]
name = "merge-train"
slots = 1
stage = "merge-train"

[[routes]]
kind = "pm.approved"
lane = "merge-train"
[[routes]]
kind = "ci.passed"
lane = "merge-train"
[[routes]]
kind = "ci.failed"
lane = "merge-train"
"#,
        root = dir.path().display(),
        co = checkout.display(),
        wt = worktrees.display(),
        gh = gh.display(),
        extra = extra_toml,
        tok = tok_toml,
    );
    Rig {
        cfg: Config::from_toml_str(&toml).unwrap(),
        dir,
        checkout,
        remote,
        worktrees,
        token,
    }
}

impl Rig {
    /// Emit an event of `kind` with the given payload, let the dispatcher
    /// route it to the `merge-train` lane, and run the lane's workers.
    /// Returns the worker reports.
    fn emit_and_run(&self, kind: &str, payload: serde_json::Value) -> Vec<worker::WorkReport> {
        let disp = Dispatcher::open(&self.cfg).unwrap();
        disp.inbox()
            .emit(&Event::new(kind, "test", payload).unwrap())
            .unwrap();
        disp.drain().unwrap();
        // The workers spawn subprocesses; release the writer lock first so
        // a duplicate fd in a forked child cannot hold it across `execve`.
        drop(disp);
        worker::drain(&self.cfg, "merge-train").unwrap()
    }

    /// Emit a `pm.approved` naming `ticket` and its pull request (`number`,
    /// head `commit`), let the dispatcher route it to the `merge-train` lane,
    /// and run the lane's workers. Returns the worker reports.
    fn pm_approved(&self, ticket: &str, number: u64, commit: &str) -> Vec<worker::WorkReport> {
        self.emit_and_run(
            "pm.approved",
            json!({ "ticket": ticket, "number": number, "commit": commit }),
        )
    }

    /// Emit a `ci.passed` naming `ticket`, its pull request (`number`) and
    /// the head `commit`, let the dispatcher route it to the `merge-train`
    /// lane, and run the lane's workers. Returns the worker reports.
    fn ci_passed(&self, ticket: &str, number: u64, commit: &str) -> Vec<worker::WorkReport> {
        self.emit_and_run(
            "ci.passed",
            json!({ "ticket": ticket, "number": number, "commit": commit }),
        )
    }

    /// Emit a `ci.failed` naming `ticket`, its pull request (`number`) and
    /// the head `commit`, let the dispatcher route it to the `merge-train`
    /// lane, and run the lane's workers. Returns the worker reports.
    fn ci_failed(&self, ticket: &str, number: u64, commit: &str) -> Vec<worker::WorkReport> {
        self.emit_and_run(
            "ci.failed",
            json!({ "ticket": ticket, "number": number, "commit": commit }),
        )
    }

    /// The fake `gh`'s argument log.
    fn gh_log(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("gh.log")).unwrap_or_default()
    }

    /// The merge-train queue parsed from `state/merge-train/queue.json`
    /// (under the state root), or `None` when the file is absent.
    fn queue(&self) -> Option<Vec<serde_json::Value>> {
        let path = self.dir.path().join("state/state/merge-train/queue.json");
        std::fs::read_to_string(path)
            .ok()
            .map(|t| serde_json::from_str(&t).unwrap())
    }

    /// The dropped heads parsed from `state/merge-train/failed.json` (under
    /// the state root), or `None` when the file is absent.
    fn failed(&self) -> Option<Vec<serde_json::Value>> {
        let path = self.dir.path().join("state/state/merge-train/failed.json");
        std::fs::read_to_string(path)
            .ok()
            .map(|t| serde_json::from_str(&t).unwrap())
    }

    /// The rig's token (when named) is in no file under the state root.
    fn assert_token_not_in_state(&self) {
        let Some(token) = &self.token else {
            return;
        };
        let state_root = self.dir.path().join("state");
        fn walk(d: &std::path::Path, token: &str, hits: &mut Vec<std::path::PathBuf>) {
            let Ok(rd) = std::fs::read_dir(d) else {
                return;
            };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, token, hits);
                } else if let Ok(b) = std::fs::read(&p) {
                    if b.windows(token.len()).any(|w| w == token.as_bytes()) {
                        hits.push(p);
                    }
                }
            }
        }
        let mut hits = Vec::new();
        walk(&state_root, token, &mut hits);
        assert!(hits.is_empty(), "token written to {hits:?}");
    }

    /// The ticket's worktree path (`<worktrees root>/<ticket>`).
    fn worktree_path(&self, ticket: &str) -> PathBuf {
        self.worktrees.join(ticket)
    }

    /// Create the ticket's worktree on branch `fabricate/<ticket>` (from
    /// `main`), with one commit on it, and push the branch to `origin`.
    /// Returns the branch's head SHA.
    fn ticket_worktree(&self, ticket: &str) -> String {
        let branch = format!("fabricate/{ticket}");
        let path = self.worktree_path(ticket);
        git(
            &self.checkout,
            &[
                "worktree",
                "add",
                "-b",
                branch.as_str(),
                path.to_str().unwrap(),
                "main",
            ],
        );
        std::fs::write(path.join("ticket.txt"), format!("{ticket}\n")).unwrap();
        git(&path, &["add", "."]);
        let msg = format!("{ticket}: work");
        git(&path, &["commit", "-q", "-m", msg.as_str()]);
        let head = git(&path, &["rev-parse", "HEAD"]);
        git(&path, &["push", "-q", "origin", branch.as_str()]);
        head
    }

    /// Advance the base branch on `origin` by one commit, so a ticket's
    /// branch that forked from the old base is now behind it. Returns the
    /// new base head SHA.
    fn advance_base(&self) -> String {
        let readme = self.checkout.join("README");
        let text = std::fs::read_to_string(&readme).unwrap();
        std::fs::write(&readme, format!("{text}advanced\n")).unwrap();
        git(&self.checkout, &["commit", "-q", "-am", "base advance"]);
        let head = git(&self.checkout, &["rev-parse", "HEAD"]);
        git(&self.checkout, &["push", "-q", "origin", "main"]);
        head
    }

    /// The SHA of `origin/<branch>`, empty when the branch is not on the
    /// remote.
    fn origin_head(&self, branch: &str) -> String {
        let full = format!("refs/heads/{branch}");
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&self.remote)
            .args(["rev-parse", "--verify", "-q", full.as_str()])
            .output()
            .unwrap();
        if out.status.success() {
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        } else {
            String::new()
        }
    }
}

/// Whether `ancestor` is an ancestor of (or equal to) `descendant` in the
/// repo at `dir`.
fn is_ancestor(dir: &Path, ancestor: &str, descendant: &str) -> bool {
    std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["merge-base", "--is-ancestor", ancestor, descendant])
        .status()
        .unwrap()
        .success()
}

/// A lane with `stage = "merge-train"` is a built-in stage.
#[test]
fn the_merge_train_stage_parses() {
    let r = rig();
    let lane = r
        .cfg
        .lanes
        .iter()
        .find(|l| l.name == "merge-train")
        .unwrap();
    assert_eq!(lane.stage, Some(Stage::MergeTrain));
}

/// With `[merge] auto_merge` off, a `pm.approved` names the pull request and
/// records it in the queue at its 1-based position, announcing
/// `merge.train.queued`.
#[test]
fn a_pm_approved_event_queues_the_pull_request_with_its_position() {
    let r = rig_with(
        r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
"#,
        "[merge]\nauto_merge = false\n",
        None,
    );
    let reports = r.pm_approved("T-1", 7, "deadbeef");
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.queued");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    assert_eq!(d["position"], 1);
    // The entry is in the queue under the state root.
    let q = r.queue().unwrap();
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["ticket"], "T-1");
    assert_eq!(q[0]["number"], 7);
    assert_eq!(q[0]["commit"], "deadbeef");
}

/// With `[merge] auto_merge` off the stage records each position and makes
/// no git, forge or merge call: two approvals queue at positions 1 and 2,
/// the head's worktree is untouched, and the forge is never asked to merge.
#[test]
fn auto_merge_false_records_the_position_but_makes_no_merge_call() {
    let r = rig_with(
        r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
"#,
        "[merge]\nauto_merge = false\n",
        None,
    );
    // A worktree for the head, so "untouched" can be checked.
    let head_before = r.ticket_worktree("T-1");
    let mut reports = r.pm_approved("T-1", 7, &head_before);
    reports.extend(r.pm_approved("T-2", 8, "cafebabe"));
    assert_eq!(reports.len(), 2, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.queued");
    assert_eq!(reports[0].detail["position"], 1);
    assert_eq!(reports[1].result, "merge.train.queued");
    assert_eq!(reports[1].detail["position"], 2);
    // Both are queued, in order.
    let q = r.queue().unwrap();
    assert_eq!(q.len(), 2, "{q:?}");
    assert_eq!(q[0]["number"], 7);
    assert_eq!(q[1]["number"], 8);
    // No git, forge or merge call: the head's worktree is untouched.
    assert_eq!(
        git(&r.worktree_path("T-1"), &["rev-parse", "HEAD"]),
        head_before
    );
    assert!(
        !r.gh_log().lines().any(|l| l.starts_with("pr merge ")),
        "{}",
        r.gh_log()
    );
}

/// A pull request already in the queue is not queued twice: a second
/// approval of the same pull request adds no second entry.
#[test]
fn the_same_pull_request_is_not_queued_twice() {
    let r = rig_with(
        r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
"#,
        "[merge]\nauto_merge = false\n",
        None,
    );
    let mut reports = r.pm_approved("T-1", 7, "deadbeef");
    reports.extend(r.pm_approved("T-1", 7, "deadbeef"));
    assert_eq!(reports.len(), 2, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.queued");
    assert_eq!(reports[0].detail["position"], 1);
    assert_eq!(reports[1].result, "merge.train.queued");
    assert_eq!(reports[1].detail["position"], 1);
    // One entry, not two.
    let q = r.queue().unwrap();
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["number"], 7);
}

/// With the default `[merge]` (`auto_merge` on, `method` rebase), two queued
/// pull requests merge serially in queue order: approving T-1 prepares it
/// (`ci.requested`), approving T-2 queues it at position 2, a `ci.passed`
/// for T-1's recorded SHA merges T-1 and prepares T-2, and a `ci.passed` for
/// T-2's recorded SHA merges T-2 — the forge merges 7 before 8.
#[test]
fn two_queued_prs_merge_serially_in_order() {
    let r = rig();
    // Two ticket branches, each one commit ahead of the base, pushed to
    // origin.
    let t1 = r.ticket_worktree("T-1");
    let t2 = r.ticket_worktree("T-2");

    // Approving T-1 prepares it (it is the head): `ci.requested` with the
    // new head SHA, no merge call yet.
    let reports = r.pm_approved("T-1", 7, &t1);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    assert_eq!(reports[0].detail["ticket"], "T-1");
    let t1_sha = reports[0].detail["commit"].as_str().unwrap().to_owned();

    // Approving T-2 queues it at position 2.
    let reports = r.pm_approved("T-2", 8, &t2);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.queued");
    assert_eq!(reports[0].detail["position"], 2);

    // A `ci.passed` for T-1's recorded SHA merges T-1 and prepares T-2.
    let reports = r.ci_passed("T-1", 7, &t1_sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    assert_eq!(reports[0].detail["ticket"], "T-2");
    let t2_sha = reports[0].detail["commit"].as_str().unwrap().to_owned();

    // A `ci.passed` for T-2's recorded SHA merges T-2; the queue is now
    // empty, so the outcome of the head that just finished is announced.
    let reports = r.ci_passed("T-2", 8, &t2_sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "pr.merged");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-2");
    assert_eq!(d["number"], 8);
    assert_eq!(d["commit"], t2_sha.as_str());

    // The forge merged them one at a time, in queue order: 7 before 8, by
    // rebase (the default `[merge]`).
    let log = r.gh_log();
    let merges: Vec<&str> = log.lines().filter(|l| l.starts_with("pr merge ")).collect();
    assert_eq!(
        merges,
        vec![
            "pr merge 7 --repo o/n --rebase",
            "pr merge 8 --repo o/n --rebase"
        ]
    );
}

/// A forge refusal (401/403) on the merge is `merge.train.failed` with
/// `refused: true`: the head is dropped from the queue and recorded in
/// `state/merge-train/failed.json`, the merge is not retried with another
/// credential, and the token is out of the reason and of every file under
/// the state root.
#[test]
fn a_refused_merge_announces_merge_train_failed_as_refused_and_is_not_retried() {
    let gh = r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
case "$1 $2" in
  'pr merge') echo 'HTTP 403: Resource not accessible by personal access token (tok-403)' >&2; exit 1 ;;
esac
"#;
    let r = rig_with(gh, "[merge]\ntoken = \"forge_token\"\n", Some("tok-403"));
    // The ticket's branch, pushed to origin, so the head can be prepared.
    let head = r.ticket_worktree("T-1");
    // Approving the head prepares it and asks for CI; no merge call yet.
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // A `ci.passed` for the head's recorded SHA merges it; the forge refuses.
    let reports = r.ci_passed("T-1", 7, &sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.failed");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    assert_eq!(d["refused"], true);
    let reason = d["reason"].as_str().unwrap_or("");
    assert!(reason.contains("403"), "{reason}");
    assert!(!reason.contains("tok-403"), "{reason}");
    // The merge was refused; it was not retried with another credential.
    let log = r.gh_log();
    let merges: Vec<&str> = log.lines().filter(|l| l.starts_with("pr merge ")).collect();
    assert_eq!(
        merges,
        vec!["pr merge 7 --repo o/n --rebase"],
        "{}",
        r.gh_log()
    );
    // The head is dropped from the queue and recorded in failed.json.
    let q = r.queue().unwrap();
    assert!(q.is_empty(), "{q:?}");
    let f = r.failed().unwrap();
    assert_eq!(f.len(), 1, "{f:?}");
    assert_eq!(f[0]["ticket"], "T-1");
    assert_eq!(f[0]["number"], 7);
    assert_eq!(f[0]["refused"], true);
    assert!(f[0]["reason"].as_str().unwrap_or("").contains("403"));
    // The token is out of the reason and of every file under the state root.
    r.assert_token_not_in_state();
}

/// With the default `[merge]` (`auto_merge` on, `method` rebase), approving
/// the head prepares it in the ticket's worktree: it fetches the base,
/// rebases the branch onto the latest base, pushes it with
/// `--force-with-lease`, records the new head SHA on the queue entry and
/// announces `ci.requested` with it — with no merge call yet.
#[test]
fn approving_the_head_updates_it_onto_the_latest_base_pushes_and_announces_ci_requested_with_no_merge_call(
) {
    let r = rig();
    // The ticket's branch, one commit ahead of the base, pushed to origin.
    let head_before = r.ticket_worktree("T-1");
    // The base advances on origin, so the ticket's branch is behind it.
    let base = r.advance_base();
    let reports = r.pm_approved("T-1", 7, &head_before);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    // The branch was rebased onto the latest base: the new head descends
    // from the advanced base and is not the old head.
    let wt = r.worktree_path("T-1");
    let head_after = git(&wt, &["rev-parse", "HEAD"]);
    assert_ne!(head_after, head_before);
    assert!(
        is_ancestor(&wt, &base, &head_after),
        "the new head {head_after} does not descend from the base {base}"
    );
    // The new head SHA is announced, pushed to origin, and recorded on the
    // queue entry.
    assert_eq!(d["commit"], head_after.as_str());
    assert_eq!(r.origin_head("fabricate/T-1"), head_after);
    let q = r.queue().unwrap();
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["ticket"], "T-1");
    assert_eq!(q[0]["number"], 7);
    assert_eq!(q[0]["commit"], head_after.as_str());
    // No merge call yet.
    assert!(
        !r.gh_log().lines().any(|l| l.starts_with("pr merge ")),
        "{}",
        r.gh_log()
    );
}

/// A `ci.passed` for the head's recorded SHA merges the head through the
/// forge, removes it from the queue and announces `pr.merged` with
/// `ticket`, `number` and `commit`.
#[test]
fn a_ci_passed_for_the_head_sha_merges_it_and_announces_pr_merged() {
    let r = rig();
    // The ticket's branch, pushed to origin, so the head can be prepared.
    let head = r.ticket_worktree("T-1");
    // Approving the head prepares it and asks for CI.
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // A `ci.passed` for the head's recorded SHA merges it; the queue is now
    // empty, so the outcome of the head that just finished is announced.
    let reports = r.ci_passed("T-1", 7, &sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "pr.merged");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    assert_eq!(d["commit"], sha.as_str());
    // The head is out of the queue.
    let q = r.queue().unwrap();
    assert!(q.is_empty(), "{q:?}");
    // The forge merged it, by rebase (the default `[merge]`).
    let log = r.gh_log();
    let merges: Vec<&str> = log.lines().filter(|l| l.starts_with("pr merge ")).collect();
    assert_eq!(merges, vec!["pr merge 7 --repo o/n --rebase"]);
}

/// A `ci.passed` for a SHA that is not the head's recorded SHA changes
/// nothing: no merge call, and the head stays in the queue with its recorded
/// SHA, announced as `merge.train.queued`.
#[test]
fn a_ci_passed_for_a_stale_sha_merges_nothing() {
    let r = rig();
    let head = r.ticket_worktree("T-1");
    // Approving the head prepares it and records the new head SHA.
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // A `ci.passed` for a different (stale) SHA changes nothing.
    let reports = r.ci_passed("T-1", 7, "stale-sha");
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.queued");
    assert_eq!(reports[0].detail["ticket"], "T-1");
    assert_eq!(reports[0].detail["position"], 1);
    // No merge call, and the head is still in the queue with its SHA.
    assert!(
        !r.gh_log().lines().any(|l| l.starts_with("pr merge ")),
        "{}",
        r.gh_log()
    );
    let q = r.queue().unwrap();
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["number"], 7);
    assert_eq!(q[0]["commit"], sha.as_str());
}

/// A rebase conflict drops the head (aborted, worktree left clean, recorded
/// in `state/merge-train/failed.json` with its reason) and prepares the next
/// head in the same run, announcing its `ci.requested`.
#[test]
fn a_rebase_conflict_drops_the_head_announces_merge_train_failed_and_prepares_the_next() {
    let r = rig();
    // T-1 (the head) and T-3 (the next-next) modify different files: no
    // conflict.
    let t1 = r.ticket_worktree("T-1");
    let t3 = r.ticket_worktree("T-3");
    // T-2 (the next) modifies README, which the base will also advance: a
    // rebase conflict.
    let t2 = r.worktree_path("T-2");
    git(
        &r.checkout,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "fabricate/T-2",
            t2.to_str().unwrap(),
            "main",
        ],
    );
    std::fs::write(t2.join("README"), "base T-2\n").unwrap();
    git(&t2, &["add", "."]);
    git(&t2, &["commit", "-q", "-m", "T-2: work"]);
    let t2_head = git(&t2, &["rev-parse", "HEAD"]);
    git(&t2, &["push", "-q", "origin", "fabricate/T-2"]);

    // The three approvals queue the pull requests in order; T-1 is the
    // head and is prepared (the base has not advanced yet, so no conflict).
    let reports = r.pm_approved("T-1", 7, &t1);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    assert_eq!(reports[0].detail["ticket"], "T-1");
    let t1_sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    let reports = r.pm_approved("T-2", 8, &t2_head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.queued");
    assert_eq!(reports[0].detail["position"], 2);
    let reports = r.pm_approved("T-3", 9, &t3);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.queued");
    assert_eq!(reports[0].detail["position"], 3);

    // The base advances README, so T-2's rebase will conflict.
    let _base = r.advance_base();

    // A `ci.passed` for T-1's recorded SHA merges T-1; preparing T-2 (the
    // new head) conflicts, so T-2 is dropped (recorded in failed.json) and
    // T-3 is prepared and announced in the same run, without another
    // approval.
    let reports = r.ci_passed("T-1", 7, &t1_sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    // The announced head is T-3 (the next), not T-2.
    assert_eq!(reports[0].detail["ticket"], "T-3");
    assert_eq!(reports[0].detail["number"], 9);
    // T-2 is recorded in failed.json with its reason.
    let f = r.failed().unwrap();
    assert_eq!(f.len(), 1, "{f:?}");
    assert_eq!(f[0]["ticket"], "T-2");
    assert_eq!(f[0]["number"], 8);
    assert!(!f[0]["reason"].as_str().unwrap_or("").is_empty(), "{f:?}");
    // T-2's worktree is left clean (the rebase was aborted).
    assert!(git(&t2, &["status", "--porcelain"]).is_empty());
    // The queue is now [T-3]; T-1 is merged, T-2 is dropped.
    let q = r.queue().unwrap();
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["number"], 9);
    // Only T-1 was merged.
    let log = r.gh_log();
    let merges: Vec<&str> = log.lines().filter(|l| l.starts_with("pr merge ")).collect();
    assert_eq!(merges, vec!["pr merge 7 --repo o/n --rebase"], "{log}");
}

/// A `ci.failed` for the head's recorded SHA drops the head (recorded in
/// `state/merge-train/failed.json`) and prepares the next head in the same
/// run, announcing its `ci.requested`.
#[test]
fn a_ci_failed_for_the_head_drops_it_and_prepares_the_next() {
    let r = rig();
    // Two ticket branches, pushed to origin.
    let t1 = r.ticket_worktree("T-1");
    let t2 = r.ticket_worktree("T-2");
    // Approving T-1 prepares it (the head) and asks for CI.
    let reports = r.pm_approved("T-1", 7, &t1);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let t1_sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // Approving T-2 queues it at position 2.
    let reports = r.pm_approved("T-2", 8, &t2);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.queued");
    assert_eq!(reports[0].detail["position"], 2);
    // A `ci.failed` for T-1's recorded SHA drops T-1 and prepares T-2.
    let reports = r.ci_failed("T-1", 7, &t1_sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    assert_eq!(reports[0].detail["ticket"], "T-2");
    // T-1 is recorded in failed.json.
    let f = r.failed().unwrap();
    assert_eq!(f.len(), 1, "{f:?}");
    assert_eq!(f[0]["ticket"], "T-1");
    assert_eq!(f[0]["number"], 7);
    // The queue is now [T-2]; T-1 is gone.
    let q = r.queue().unwrap();
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["number"], 8);
}
