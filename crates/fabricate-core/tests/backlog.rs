#![cfg(unix)]
//! The `backlog` feeder stage: on a `backlog.check` it lists the repo's
//! open issues, orders them by `[backlog] order`, skips the issues already
//! taken, picks the first left, emits `forge.issue.opened` for it to the
//! inbox and announces `backlog.picked` with its `number` and `title`. A
//! fake `gh` stands in for GitHub, so no real forge is ever contacted.

mod common;
use common::{git, script};

use fabricate_core::config::Config;
use fabricate_core::dispatcher::Dispatcher;
use fabricate_core::event::Event;
use fabricate_core::inbox::Inbox;
use fabricate_core::worker;
use serde_json::json;

/// The fake `gh`'s default body: log its args to `gh.log` and answer
/// `issue list` with three open issues, listed newest first — so a feeder
/// that merely took the first listed issue would pick the wrong one.
const GH: &str = r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
case "$1 $2" in
  'issue list') echo '[{"number":3,"title":"Update the README","labels":[],"createdAt":"2026-12-05T09:00:00Z","milestone":null},{"number":2,"title":"Add a settings page","labels":[],"createdAt":"2026-12-03T09:00:00Z","milestone":null},{"number":1,"title":"Fix the login bug","labels":[],"createdAt":"2026-12-01T09:00:00Z","milestone":null}]' ;;
esac
"#;

struct Rig {
    dir: tempfile::TempDir,
    cfg: Config,
}

/// A fake `gh` (logging its args to `gh.log`, answering `issue list` with
/// three open issues), a real checkout with a bare `origin` remote and a
/// `[worktrees]` root (so the dispatcher can make a ticket's worktree once
/// a pick is routed on), `[backlog] enabled = true`, a `backlog` lane
/// (`stage = "backlog"`) with a `backlog.check` route to it, and an
/// `issue-source` lane (`stage = "issue-source"`) with a
/// `forge.issue.opened` route to it (the `issue-source` worker is not run
/// unless a test says so).
fn rig() -> Rig {
    rig_with(GH, "[backlog]\nenabled = true\n")
}

/// The rig, with a custom fake `gh` body and an `extra_toml` inserted
/// before the `[tools]` section (a `[backlog]` section, ...).
fn rig_with(gh_body: &str, extra_toml: &str) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let gh = script(dir.path(), "gh", gh_body);
    // A real checkout with a bare `origin` remote and a worktrees root, so
    // the dispatcher can make a ticket's worktree once a pick is routed on.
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
name = "backlog"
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
[tools]
gh = "{gh}"

[[lanes]]
name = "backlog"
slots = 1
stage = "backlog"

[[lanes]]
name = "issue-source"
slots = 1
stage = "issue-source"

[[routes]]
kind = "backlog.check"
lane = "backlog"
[[routes]]
kind = "forge.issue.opened"
lane = "issue-source"
"#,
        root = dir.path().display(),
        co = checkout.display(),
        wt = worktrees.display(),
        gh = gh.display(),
        extra = extra_toml,
    );
    Rig {
        cfg: Config::from_toml_str(&toml).unwrap(),
        dir,
    }
}

impl Rig {
    /// Emit an event of `kind` with the given payload, let the dispatcher
    /// route it to the `backlog` lane, and run the lane's workers. Returns
    /// the worker reports.
    fn emit_and_run(&self, kind: &str, payload: serde_json::Value) -> Vec<worker::WorkReport> {
        let disp = Dispatcher::open(&self.cfg).unwrap();
        disp.inbox()
            .emit(&Event::new(kind, "test", payload).unwrap())
            .unwrap();
        disp.drain().unwrap();
        // The workers spawn subprocesses; release the writer lock first so
        // a duplicate fd in a forked child cannot hold it across `execve`.
        drop(disp);
        worker::drain(&self.cfg, "backlog").unwrap()
    }

    /// The fake `gh`'s argument log.
    fn gh_log(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("gh.log")).unwrap_or_default()
    }

    /// The `forge.issue.opened` events in the inbox, in emit order.
    fn forge_issue_opened_events(&self) -> Vec<Event> {
        let inbox = Inbox::attach(self.dir.path().join("state").as_path());
        inbox
            .history()
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == "forge.issue.opened")
            .collect()
    }
}

/// A `backlog.check` picks the oldest eligible issue (the lowest
/// `createdAt`) and announces `backlog.picked` with its `number` and
/// `title`, emitting one `forge.issue.opened` for it to the inbox with
/// `number`, `title` and `repo` `o/n` — the forge is asked for the open
/// issues with one read-only `gh issue list`.
#[test]
fn a_backlog_check_picks_the_oldest_eligible_issue_and_announces_backlog_picked() {
    let r = rig();
    // A `backlog.check` with no payload.
    let reports = r.emit_and_run("backlog.check", json!({}));
    assert_eq!(reports.len(), 1, "{reports:?}");
    // It picked the oldest issue (number 1, the lowest `createdAt`), not
    // the first listed (number 3, the newest).
    assert_eq!(reports[0].result, "backlog.picked");
    assert_eq!(reports[0].detail["number"], 1);
    assert_eq!(reports[0].detail["title"], "Fix the login bug");
    // The inbox holds one `forge.issue.opened` for the pick, with
    // `number`, `title` and `repo` `o/n`.
    let evs = r.forge_issue_opened_events();
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(evs[0].payload["number"], 1);
    assert_eq!(evs[0].payload["title"], "Fix the login bug");
    assert_eq!(evs[0].payload["repo"], "o/n");
    // The forge was asked for the open issues with one read-only
    // `gh issue list` (no `[backlog] label`, so no `--label` flag).
    let gh_log = r.gh_log();
    assert!(
        gh_log.contains(
            "issue list --repo o/n --state open --limit 1000 --json number,title,labels,createdAt,milestone"
        ),
        "{gh_log}"
    );
}

/// A second `backlog.check` after the first pick: the dispatcher drains
/// first, which routes the first pick's `forge.issue.opened` to the
/// `issue-source` lane and moves it to `processed/` (the unrouted
/// `backlog.picked` goes to `rejected/`, which the history does not read),
/// so the history still holds `forge.issue.opened` for the first pick and
/// the feeder skips it, picking the next-oldest and announcing its
/// `number` and `title` with one more `forge.issue.opened`.
#[test]
fn a_second_backlog_check_skips_the_picked_issue_and_picks_the_next() {
    let r = rig();
    // The first pick: issue 1 (the oldest).
    let reports = r.emit_and_run("backlog.check", json!({}));
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "backlog.picked");
    assert_eq!(reports[0].detail["number"], 1);
    // The second check: the dispatcher drains first, so the history holds
    // issue 1's `forge.issue.opened`; the feeder skips it and picks the
    // next-oldest (issue 2).
    let reports = r.emit_and_run("backlog.check", json!({}));
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "backlog.picked");
    assert_eq!(reports[0].detail["number"], 2);
    assert_eq!(reports[0].detail["title"], "Add a settings page");
    // The inbox holds two `forge.issue.opened`: issue 1 (processed) and
    // issue 2 (pending), in emit order.
    let evs = r.forge_issue_opened_events();
    assert_eq!(evs.len(), 2, "{evs:?}");
    assert_eq!(evs[0].payload["number"], 1);
    assert_eq!(evs[1].payload["number"], 2);
}

/// An issue whose file already exists (`<state_root>/issues/<n>.md`, as a
/// manual `fabricated issue` writes it) is taken: the feeder skips the
/// oldest listed issue and picks the next, with no second fetch.
#[test]
fn an_issue_that_is_already_taken_is_skipped() {
    let r = rig();
    // Pre-create the issue file for the oldest listed issue (number 1).
    let issues_dir = r.dir.path().join("state/issues");
    std::fs::create_dir_all(&issues_dir).unwrap();
    std::fs::write(
        issues_dir.join("1.md"),
        "# Fix the login bug\n\nIssue: 1\nTicket: GH-1\nLabels: none\n\n",
    )
    .unwrap();
    // The feeder skips issue 1 (the file exists) and picks issue 2.
    let reports = r.emit_and_run("backlog.check", json!({}));
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "backlog.picked");
    assert_eq!(reports[0].detail["number"], 2);
    assert_eq!(reports[0].detail["title"], "Add a settings page");
    // One `forge.issue.opened`, for issue 2 (issue 1 was not re-fetched).
    let evs = r.forge_issue_opened_events();
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(evs[0].payload["number"], 2);
}

/// `[backlog] label` is passed to the forge: the `gh issue list` call
/// carries `--label <label>`.
#[test]
fn a_backlog_label_is_passed_to_gh_issue_list() {
    let r = rig_with(GH, "[backlog]\nenabled = true\nlabel = \"ready\"\n");
    let reports = r.emit_and_run("backlog.check", json!({}));
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "backlog.picked");
    // The `issue list` call carries `--label ready`.
    let gh_log = r.gh_log();
    assert!(
        gh_log.contains(
            "issue list --repo o/n --state open --limit 1000 --json number,title,labels,createdAt,milestone --label ready"
        ),
        "{gh_log}"
    );
}

/// `[backlog] order = "newest"` picks the highest `createdAt` (the newest
/// issue), not the first listed.
#[test]
fn a_backlog_with_newest_order_picks_the_newest_issue() {
    let r = rig_with(GH, "[backlog]\nenabled = true\norder = \"newest\"\n");
    let reports = r.emit_and_run("backlog.check", json!({}));
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "backlog.picked");
    // The newest issue (number 3, the highest `createdAt`).
    assert_eq!(reports[0].detail["number"], 3);
    assert_eq!(reports[0].detail["title"], "Update the README");
    let evs = r.forge_issue_opened_events();
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(evs[0].payload["number"], 3);
}

/// When every listed issue is already taken (issue files pre-created), the
/// job announces `backlog.empty` and emits no `forge.issue.opened`.
#[test]
fn a_backlog_with_nothing_eligible_announces_backlog_empty() {
    let r = rig();
    // Pre-create the issue files for every listed issue (1, 2, 3).
    let issues_dir = r.dir.path().join("state/issues");
    std::fs::create_dir_all(&issues_dir).unwrap();
    for n in [1, 2, 3] {
        std::fs::write(
            issues_dir.join(format!("{n}.md")),
            format!("# Issue {n}\n\nIssue: {n}\n"),
        )
        .unwrap();
    }
    // Nothing is left: `backlog.empty`, and no `forge.issue.opened`.
    let reports = r.emit_and_run("backlog.check", json!({}));
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "backlog.empty");
    assert!(r.forge_issue_opened_events().is_empty());
}

/// Without a `[backlog]` section (the default), the feeder is off: the job
/// announces `backlog.disabled`, makes no forge call (no `issue list` in
/// the `gh` log) and emits nothing.
#[test]
fn a_disabled_backlog_makes_no_forge_call_and_announces_backlog_disabled() {
    let r = rig_with(GH, "");
    let reports = r.emit_and_run("backlog.check", json!({}));
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "backlog.disabled");
    // No forge call: no `issue list` in the `gh` log.
    assert!(
        !r.gh_log().lines().any(|l| l.starts_with("issue list")),
        "{}",
        r.gh_log()
    );
    // Nothing emitted: no `forge.issue.opened` in the inbox.
    assert!(r.forge_issue_opened_events().is_empty());
}

/// A picked issue's `forge.issue.opened` routes to the `issue-source`
/// lane, whose worker fetches the issue: it writes
/// `<state_root>/issues/<n>.md`, emits `ticket.opened` for `GH-<n>` and
/// announces `issue.fetched`.
#[test]
fn a_picked_issue_routed_to_issue_source_is_fetched() {
    // A fake `gh` that also answers `issue view` (the `issue-source`
    // fetch).
    let gh = r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
case "$1 $2" in
  'issue list') echo '[{"number":1,"title":"Fix the login bug","labels":[],"createdAt":"2026-12-01T09:00:00Z","milestone":null}]' ;;
  'issue view') echo '{"number":1,"title":"Fix the login bug","body":"It does not log in.","labels":[]}' ;;
esac
"#;
    let r = rig_with(gh, "[backlog]\nenabled = true\n");
    // A `backlog.check` picks issue 1.
    let reports = r.emit_and_run("backlog.check", json!({}));
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "backlog.picked");
    assert_eq!(reports[0].detail["number"], 1);
    // Route the pick to the `issue-source` lane and run its worker.
    let disp = Dispatcher::open(&r.cfg).unwrap();
    disp.drain().unwrap();
    drop(disp);
    let reports = worker::drain(&r.cfg, "issue-source").unwrap();
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "issue.fetched");
    // The issue file is written.
    assert!(r.dir.path().join("state/issues/1.md").exists());
    // `ticket.opened` for `GH-1` and `issue.fetched` are in the inbox.
    let inbox = Inbox::attach(r.dir.path().join("state").as_path());
    let hist = inbox.history().unwrap();
    assert!(
        hist.iter()
            .any(|e| e.kind == "ticket.opened" && e.payload["ticket"] == "GH-1"),
        "{hist:?}"
    );
    assert!(
        hist.iter()
            .any(|e| e.kind == "issue.fetched" && e.payload["issue"] == 1),
        "{hist:?}"
    );
}
