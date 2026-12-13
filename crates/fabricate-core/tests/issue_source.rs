#![cfg(unix)]
//! The shared issue fetch: `fetch_issue_file` reads one issue of the
//! configured `[repo]` through the forge and writes
//! `<state_root>/issues/<number>.md`, so `fabricated issue` and a
//! webhook-started fetch write the identical file. A fake `gh` stands in
//! for GitHub; no real forge is ever contacted.

mod common;
use common::script;

use std::path::PathBuf;

use fabricate_core::config::Config;
use fabricate_core::inbox::Inbox;
use fabricate_core::issue_source::{fetch_issue_file, open_and_announce};

/// The fake GitHub: answers `issue view` with one issue.
const GH: &str = r#"
case "$1 $2" in
  'issue view') echo '{"number":1,"title":"Add two numbers","body":"`add 2 3` prints 5.","labels":[{"name":"demo"}]}' ;;
esac
"#;

/// A forge that says no to everything.
const GH_REFUSE: &str = r#"
echo 'HTTP 404: Not Found' >&2
exit 1
"#;

struct Rig {
    _dir: tempfile::TempDir,
    _tools: tempfile::TempDir,
    state_root: PathBuf,
    cfg: Config,
}

/// A state root, a checkout, a fake `gh`, and a config naming them.
fn rig(gh: &str) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    let checkout = dir.path().join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    let state_root = dir.path().join("state");
    let gh = script(tools.path(), "gh", gh);
    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "issue-source"
state_root = "{root}"

[repo]
forge = "github"
owner = "demo"
name = "demo"
checkout = "{co}"

[tools]
gh = "{gh}"
"#,
        root = state_root.display(),
        co = checkout.display(),
        gh = gh.display(),
    ))
    .unwrap();
    Rig {
        _dir: dir,
        _tools: tools,
        state_root,
        cfg,
    }
}

/// The same rig with no `[repo]` table.
fn rig_no_repo() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    let state_root = dir.path().join("state");
    let gh = script(tools.path(), "gh", GH);
    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "issue-source"
state_root = "{root}"

[tools]
gh = "{gh}"
"#,
        root = state_root.display(),
        gh = gh.display(),
    ))
    .unwrap();
    Rig {
        _dir: dir,
        _tools: tools,
        state_root,
        cfg,
    }
}

#[test]
fn fetch_issue_file_writes_the_issue_file() {
    let r = rig(GH);
    let (file, title) = fetch_issue_file(&r.cfg, 1, "GH-1").unwrap();
    assert_eq!(title, "Add two numbers");
    assert_eq!(file, r.state_root.join("issues/1.md"));
    let text = std::fs::read_to_string(&file).unwrap();
    assert_eq!(
        text,
        "# Add two numbers\n\nIssue: 1\nTicket: GH-1\nLabels: demo\n\n`add 2 3` prints 5.\n"
    );
}

#[test]
fn fetch_issue_file_reports_a_forge_refusal_and_writes_nothing() {
    let r = rig(GH_REFUSE);
    let err = fetch_issue_file(&r.cfg, 1, "GH-1").unwrap_err();
    assert_eq!(err, "HTTP 404: Not Found");
    assert!(!r.state_root.join("issues").exists(), "nothing is written");
}

#[test]
fn fetch_issue_file_needs_a_repo() {
    let r = rig_no_repo();
    let err = fetch_issue_file(&r.cfg, 1, "GH-1").unwrap_err();
    assert_eq!(err, "no [repo] is configured");
    assert!(!r.state_root.join("issues").exists(), "nothing is written");
}

#[test]
fn open_and_announce_emits_ticket_opened_and_returns_issue_fetched() {
    let r = rig(GH);
    let file = r.state_root.join("issues/1.md");
    let inbox = Inbox::open(&r.state_root).unwrap();
    let ev = open_and_announce(&inbox, "GH-1", 1, "Add two numbers", &file, true).unwrap();
    // The announce ends with the issue.fetched: it is returned, not emitted.
    assert_eq!(ev.kind, "issue.fetched");
    assert_eq!(ev.payload["ticket"], "GH-1");
    assert_eq!(ev.payload["issue"], 1);
    assert_eq!(ev.payload["title"], "Add two numbers");
    assert_eq!(ev.payload["file"], file.to_str().unwrap());
    // The inbox holds the ticket.opened, emitted first.
    let pending = inbox.pending().unwrap();
    assert_eq!(pending.len(), 1);
    let opened = inbox.read(&pending[0]).unwrap();
    assert_eq!(opened.kind, "ticket.opened");
    assert_eq!(opened.payload["ticket"], "GH-1");
    // The caller emits the issue.fetched last.
    inbox.emit(&ev).unwrap();
    let pending = inbox.pending().unwrap();
    assert_eq!(pending.len(), 2);
    assert_eq!(inbox.read(&pending[0]).unwrap().kind, "ticket.opened");
    assert_eq!(inbox.read(&pending[1]).unwrap().kind, "issue.fetched");
}

#[test]
fn open_and_announce_without_open_emits_nothing() {
    let r = rig(GH);
    let file = r.state_root.join("issues/1.md");
    let inbox = Inbox::open(&r.state_root).unwrap();
    let ev = open_and_announce(&inbox, "GH-1", 1, "Add two numbers", &file, false).unwrap();
    assert_eq!(ev.kind, "issue.fetched");
    assert!(inbox.pending().unwrap().is_empty(), "nothing is emitted");
}
