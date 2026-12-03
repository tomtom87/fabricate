#![cfg(unix)]
//! Flow scenario F5: closing a ticket removes its worktree, with the
//! same backend that created it, and leaves the branch in the repo.
//!
//! Real processes, real git. See docs/flow/F5-ticket-closed.md.

mod common;

use std::path::Path;

use common::*;

fn rig(tools: Option<&FakeTools>) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path());
    let tools_section = tools
        .map(|t| {
            format!(
                "[tools]\ngit = \"{}\"\ncp = \"{}\"\ncoworktree = \"{}\"\n",
                t.git.display(),
                t.cp.display(),
                t.coworktree.display()
            )
        })
        .unwrap_or_default();
    let cfg = dir.path().join("fabricate.toml");
    std::fs::write(
        &cfg,
        format!(
            r#"
[factory]
name = "flow-f5"
state_root = "root"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "checkout"

[worktrees]
root = "wt"

{tools_section}
"#
        ),
    )
    .unwrap();
    (dir, cfg)
}

fn open_and_drain(cfg: &Path, ticket: &str) -> serde_json::Value {
    run(cfg, &["open", ticket]);
    let out = run(cfg, &["drain"]);
    out.lines()
        .map(json)
        .find(|l| l["outcome"] == "ticket_opened")
        .unwrap_or_else(|| panic!("no ticket_opened in:\n{out}"))
}

fn close_and_drain(cfg: &Path, ticket: &str) -> serde_json::Value {
    run(cfg, &["close", ticket]);
    let out = run(cfg, &["drain"]);
    out.lines()
        .map(json)
        .find(|l| l["outcome"] == "ticket_closed" || l["outcome"] == "rejected")
        .unwrap_or_else(|| panic!("no ticket_closed or rejected in:\n{out}"))
}

fn state(cfg: &Path) -> serde_json::Value {
    json(&run(cfg, &["state"]))
}

#[test]
fn f5_closing_a_ticket_removes_the_worktree_and_keeps_the_branch() {
    let tools = fake_tools("2.47.3", false);
    let (dir, cfg) = rig(Some(&tools));
    open_and_drain(&cfg, "T-30");
    let path = dir.path().join("wt/T-30");
    assert!(path.join("README").is_file());
    let out = close_and_drain(&cfg, "T-30");
    assert_eq!(out["outcome"], "ticket_closed");
    assert_eq!(out["ticket"], "T-30");
    assert_eq!(out["removed"], true);
    assert_eq!(out["backend"], "plain");
    assert_eq!(out["branch"], "fabricate/T-30");
    assert!(!path.exists(), "the worktree directory must be gone");
    assert!(!git(&dir.path().join("checkout"), &["worktree", "list"]).contains("T-30"));
    assert!(
        git(
            &dir.path().join("checkout"),
            &["branch", "--list", "fabricate/T-30"]
        )
        .contains("fabricate/T-30"),
        "closing does not delete the branch"
    );
    let st = state(&cfg);
    assert!(st["tickets"].as_array().unwrap().is_empty(), "{st}");
}

#[test]
fn f5_a_capable_machine_closes_with_git_coworktree_remove() {
    let tools = fake_tools("2.47.3", true);
    let (dir, cfg) = rig(Some(&tools));
    open_and_drain(&cfg, "T-31");
    let path = dir.path().join("wt/T-31");
    let out = close_and_drain(&cfg, "T-31");
    assert_eq!(out["backend"], "coworktree");
    assert_eq!(out["removed"], true);
    let calls = coworktree_calls(&tools);
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(calls[1].contains("|remove "), "{calls:?}");
    assert!(calls[1].contains(&path.display().to_string()), "{calls:?}");
    assert!(!path.exists());
}

#[test]
fn f5_replaying_a_close_and_rejecting_a_dirty_worktree() {
    let tools = fake_tools("2.47.3", false);
    let (dir, cfg) = rig(Some(&tools));
    open_and_drain(&cfg, "T-32");
    let path = dir.path().join("wt/T-32");
    std::fs::write(path.join("scratch"), "keep").unwrap();
    let dirty = close_and_drain(&cfg, "T-32");
    assert_eq!(dirty["outcome"], "rejected");
    let reason = dirty["reason"].as_str().unwrap();
    assert!(
        reason.contains("force") || reason.contains("modified") || reason.contains("untracked"),
        "{reason}"
    );
    assert!(path.join("scratch").is_file());
    assert_eq!(state(&cfg)["tickets"][0]["ticket"], "T-32");

    std::fs::remove_file(path.join("scratch")).unwrap();
    let out = close_and_drain(&cfg, "T-32");
    assert_eq!(out["removed"], true);
    let again = close_and_drain(&cfg, "T-32");
    assert_eq!(again["removed"], false);
    assert!(again["backend"].is_null());
    assert!(state(&cfg)["tickets"].as_array().unwrap().is_empty());
}

#[test]
fn f5_a_running_daemon_closes_tickets_and_reports_state_alongside() {
    let tools = fake_tools("2.47.3", true);
    let (dir, cfg) = rig(Some(&tools));
    let d = Running::start(&cfg);
    d.next_where(&|l| l["status"] == "ready");
    run(&cfg, &["open", "T-33"]);
    d.next_where(&|l| l["outcome"] == "ticket_opened");
    assert!(dir.path().join("wt/T-33/README").is_file());

    run(&cfg, &["close", "T-33"]);
    let closed = d.next_where(&|l| l["outcome"] == "ticket_closed");
    assert_eq!(closed["ticket"], "T-33");
    assert_eq!(closed["removed"], true);
    assert_eq!(closed["backend"], "coworktree");
    assert!(!dir.path().join("wt/T-33").exists());

    let st = state(&cfg);
    assert!(st["tickets"].as_array().unwrap().is_empty());
    assert_eq!(st["machine"]["backend"], "coworktree");
}

#[test]
fn f5_on_this_machine_with_its_real_tools_open_then_close_agrees() {
    let (dir, cfg) = rig(None);
    let opened = open_and_drain(&cfg, "T-34");
    let closed = close_and_drain(&cfg, "T-34");
    assert_eq!(closed["backend"], opened["backend"]);
    assert_eq!(closed["removed"], true);
    assert!(!dir.path().join("wt/T-34").exists());
    assert!(!git(&dir.path().join("checkout"), &["worktree", "list"]).contains("T-34"));
    assert!(git(
        &dir.path().join("checkout"),
        &["branch", "--list", "fabricate/T-34"]
    )
    .contains("fabricate/T-34"));
}
