#![cfg(unix)]
//! Flow: `fabricated issue <number> [--ticket T]` reads one issue from the
//! configured `[repo]` forge, writes it to `<state_root>/issues/<number>.md`,
//! announces it with `issue.fetched`, and opens the ticket with
//! `ticket.opened` right after, so the next drain gives it a worktree;
//! `--no-open` keeps the old behaviour of only announcing. A fake `gh`
//! stands in for GitHub; a forge failure or a bad ticket name writes and
//! emits nothing. No real forge is ever contacted.

mod common;

use std::path::PathBuf;

use common::*;

/// The fake GitHub: logs every call, answers `issue view` with one issue.
const GH: &str = r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
case "$1 $2" in
  'pr list') echo '[]' ;;
  'pr create') echo 'https://github.example/demo/demo/pull/1' ;;
  'issue view') echo '{"number":1,"title":"Add two numbers","body":"`add 2 3` prints 5.","labels":[{"name":"demo"}]}' ;;
esac
"#;

/// A forge that says no to everything.
const GH_REFUSE: &str = r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
echo 'HTTP 404: Not Found' >&2
exit 1
"#;

struct Rig {
    dir: tempfile::TempDir,
    cfg: PathBuf,
}

fn rig(gh: &str) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    // A real checkout beside the config: the ticket worktrees come from it.
    init_repo(dir.path());
    let tools = dir.path().join("tools");
    std::fs::create_dir(&tools).unwrap();
    script(&tools, "gh", gh);
    // `script()` ran the fake once to be sure it executes.
    let _ = std::fs::remove_file(tools.join("gh.log"));
    let cfg = dir.path().join("fabricate.toml");
    std::fs::write(
        &cfg,
        format!(
            r#"
[factory]
name = "flow-issue"
state_root = "root"

[repo]
forge = "github"
owner = "demo"
name = "demo"
checkout = "checkout"

[worktrees]
root = "wt"

[tools]
gh = "{tools}/gh"
"#,
            tools = tools.display(),
        ),
    )
    .unwrap();
    Rig { dir, cfg }
}

impl Rig {
    fn issue_file(&self, n: &str) -> PathBuf {
        self.dir.path().join(format!("root/issues/{n}.md"))
    }

    fn worktree(&self, ticket: &str) -> PathBuf {
        self.dir.path().join(format!("wt/{ticket}"))
    }

    /// The pending inbox events, in emit order.
    fn events(&self) -> Vec<serde_json::Value> {
        let dir = self.dir.path().join("root/inbox/events");
        let mut files: Vec<PathBuf> = match std::fs::read_dir(&dir) {
            Ok(rd) => rd.filter_map(|e| e.ok()).map(|e| e.path()).collect(),
            Err(_) => Vec::new(),
        };
        files.sort();
        files
            .into_iter()
            .map(|p| common::json(&std::fs::read_to_string(p).unwrap()))
            .collect()
    }

    fn wrote_nothing(&self) {
        assert!(!self.dir.path().join("root/issues").exists());
        assert!(self.events().is_empty());
    }
}

#[test]
fn issue_fetch_writes_the_file_and_emits_the_event() {
    let r = rig(GH);
    let v = json(&run(&r.cfg, &["issue", "1"]));
    assert_eq!(v["kind"], "issue.fetched");
    assert_eq!(v["ticket"], "GH-1");
    assert_eq!(v["opened"], true);
    let file = r.issue_file("1");
    assert_eq!(v["file"], file.to_str().unwrap());
    let text = std::fs::read_to_string(&file).unwrap();
    assert_eq!(
        text,
        "# Add two numbers\n\nIssue: 1\nTicket: GH-1\nLabels: demo\n\n`add 2 3` prints 5.\n"
    );
    let events = r.events();
    assert_eq!(events.len(), 2);
    let ev = &events[0];
    assert_eq!(ev["id"], v["event_id"]);
    assert_eq!(ev["kind"], "issue.fetched");
    assert_eq!(ev["source"], "cli");
    assert_eq!(ev["payload"]["ticket"], "GH-1");
    assert_eq!(ev["payload"]["issue"], 1);
    assert_eq!(ev["payload"]["title"], "Add two numbers");
    assert_eq!(ev["payload"]["file"], file.to_str().unwrap());
    // Right after it, the ticket is opened, the way `open` would do it.
    let opened = &events[1];
    assert_eq!(opened["kind"], "ticket.opened");
    assert_eq!(opened["source"], "cli");
    assert_eq!(opened["payload"]["ticket"], "GH-1");
}

#[test]
fn issue_fetch_default_and_explicit_ticket_names() {
    let r = rig(GH);
    let v = json(&run(&r.cfg, &["issue", "1"]));
    assert_eq!(v["ticket"], "GH-1");
    let text = std::fs::read_to_string(r.issue_file("1")).unwrap();
    assert!(text.contains("Ticket: GH-1\n"), "{text}");

    let v = json(&run(&r.cfg, &["issue", "1", "--ticket", "T-9"]));
    assert_eq!(v["ticket"], "T-9");
    let text = std::fs::read_to_string(r.issue_file("1")).unwrap();
    assert!(text.contains("Ticket: T-9\n"), "{text}");
    let events = r.events();
    assert_eq!(events.len(), 4);
    assert_eq!(events[0]["kind"], "issue.fetched");
    assert_eq!(events[0]["payload"]["ticket"], "GH-1");
    assert_eq!(events[1]["kind"], "ticket.opened");
    assert_eq!(events[1]["payload"]["ticket"], "GH-1");
    assert_eq!(events[2]["kind"], "issue.fetched");
    assert_eq!(events[2]["payload"]["ticket"], "T-9");
    assert_eq!(events[3]["kind"], "ticket.opened");
    assert_eq!(events[3]["payload"]["ticket"], "T-9");
}

#[test]
fn issue_fetch_also_opens_the_ticket() {
    let r = rig(GH);
    let v = json(&run(&r.cfg, &["issue", "1"]));
    assert_eq!(v["kind"], "issue.fetched");
    assert_eq!(v["opened"], true);

    // The next drain gives the ticket its worktree.
    let out = run(&r.cfg, &["drain"]);
    let lines: Vec<serde_json::Value> = out.lines().map(json).collect();
    let opened = lines
        .iter()
        .find(|l| l["outcome"] == "ticket_opened")
        .unwrap_or_else(|| panic!("no ticket_opened in:\n{out}"));
    assert_eq!(opened["ticket"], "GH-1");
    assert_eq!(opened["created"], true);
    let wt = r.worktree("GH-1");
    assert!(wt.is_dir(), "{}", wt.display());
    assert!(
        wt.join("README").is_file(),
        "{}",
        wt.join("README").display()
    );
}

#[test]
fn issue_fetch_no_open_leaves_the_ticket_closed() {
    let r = rig(GH);
    let v = json(&run(&r.cfg, &["issue", "1", "--no-open"]));
    assert_eq!(v["kind"], "issue.fetched");
    assert_eq!(v["opened"], false);
    let events = r.events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["kind"], "issue.fetched");

    // The drain has no ticket.opened to act on.
    let out = run(&r.cfg, &["drain"]);
    assert!(!out.contains("ticket_opened"), "{out}");
    assert!(!r.worktree("GH-1").exists());
}

#[test]
fn issue_fetch_forge_failure_writes_nothing_and_fails() {
    let r = rig(GH_REFUSE);
    let out = run_raw(&r.cfg, &["issue", "1"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("fabricated: HTTP 404: Not Found"), "{err}");
    r.wrote_nothing();
}

#[test]
fn issue_fetch_invalid_ticket_name_is_an_error() {
    let r = rig(GH);
    let out = run_raw(&r.cfg, &["issue", "1", "--ticket", "bad ticket"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("fabricated:"), "{err}");
    assert!(err.contains("bad ticket"), "{err}");
    r.wrote_nothing();
}
