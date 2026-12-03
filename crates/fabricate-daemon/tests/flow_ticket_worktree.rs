#![cfg(unix)]
//! Flow scenario F4: opening a ticket lane creates a worktree with the
//! backend this machine can use, and records which one is active.
//!
//! Real processes, real git. See docs/flow/F4-ticket-worktree.md.

mod common;

use std::path::Path;

use common::*;

/// A factory whose `[tools]` point at `tools` (or the real ones if `None`),
/// with a git repo checkout beside the config. Paths in the config are
/// relative to the config file, as a user would write them.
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
name = "flow-f4"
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

fn state(cfg: &Path) -> serde_json::Value {
    json(&run(cfg, &["state"]))
}

#[test]
fn f4_a_capable_machine_opens_the_ticket_with_git_coworktree() {
    let tools = fake_tools("2.47.3", true);
    let (dir, cfg) = rig(Some(&tools));
    let out = open_and_drain(&cfg, "T-1");
    assert_eq!(out["backend"], "coworktree");
    assert_eq!(out["created"], true);
    assert_eq!(out["branch"], "fabricate/T-1");
    assert!(out["reason"].as_str().unwrap().contains("copy-on-write"));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("wt/T-1/README")).unwrap(),
        "hello\n"
    );
    assert_eq!(
        git(
            &dir.path().join("wt/T-1"),
            &["rev-parse", "--abbrev-ref", "HEAD"]
        ),
        "fabricate/T-1"
    );
    // The worktree really was made by git-coworktree, run from the checkout.
    let calls = coworktree_calls(&tools);
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls[0].contains("|add -b fabricate/T-1 "), "{calls:?}");

    // The active backend is on the ticket and in machine state.
    let st = state(&cfg);
    assert_eq!(st["tickets"][0]["ticket"], "T-1");
    assert_eq!(st["tickets"][0]["backend"], "coworktree");
    assert_eq!(st["machine"]["backend"], "coworktree");
    assert_eq!(st["machine"]["git_version"], "2.47.3");
    assert_eq!(st["machine"]["reflink"], true);
}

#[test]
fn f4_a_disk_without_reflinks_falls_back_to_plain_git_worktree() {
    let tools = fake_tools("2.47.3", false);
    let (dir, cfg) = rig(Some(&tools));
    let out = open_and_drain(&cfg, "T-2");
    assert_eq!(out["backend"], "plain");
    let reason = out["reason"].as_str().unwrap();
    assert!(
        reason.contains("reflink") && reason.contains("Operation not supported"),
        "{reason}"
    );
    assert!(dir.path().join("wt/T-2/README").is_file());
    assert!(
        coworktree_calls(&tools).is_empty(),
        "git-coworktree must not run"
    );
    let st = state(&cfg);
    assert_eq!(st["tickets"][0]["backend"], "plain");
    assert_eq!(st["machine"]["backend"], "plain");
    assert_eq!(st["machine"]["reflink"], false);
}

#[test]
fn f4_an_old_git_falls_back_to_plain_git_worktree() {
    let tools = fake_tools("2.34.1", true);
    let (dir, cfg) = rig(Some(&tools));
    let out = open_and_drain(&cfg, "T-3");
    assert_eq!(out["backend"], "plain");
    let reason = out["reason"].as_str().unwrap();
    assert!(
        reason.contains("2.34.1") && reason.contains("2.36"),
        "{reason}"
    );
    assert!(dir.path().join("wt/T-3/README").is_file());
    assert!(coworktree_calls(&tools).is_empty());
    assert_eq!(state(&cfg)["machine"]["git_version"], "2.34.1");
}

#[test]
fn f4_replaying_an_open_ticket_and_rejecting_a_bad_id() {
    let tools = fake_tools("2.47.3", false);
    let (dir, cfg) = rig(Some(&tools));
    open_and_drain(&cfg, "T-4");
    std::fs::write(dir.path().join("wt/T-4/scratch"), "keep").unwrap();
    let again = open_and_drain(&cfg, "T-4");
    assert_eq!(again["created"], false);
    assert!(dir.path().join("wt/T-4/scratch").is_file());
    assert_eq!(state(&cfg)["tickets"].as_array().unwrap().len(), 1);

    run(&cfg, &["open", "../escape"]);
    let out = json(run(&cfg, &["drain"]).lines().next().unwrap());
    assert_eq!(out["outcome"], "rejected");
    assert!(!dir.path().join("escape").exists());
    assert_eq!(state(&cfg)["tickets"].as_array().unwrap().len(), 1);
}

#[test]
fn f4_probe_is_read_only_and_agrees_with_what_a_ticket_uses() {
    let tools = fake_tools("2.47.3", true);
    let (dir, cfg) = rig(Some(&tools));
    let p = json(&run(&cfg, &["probe"]));
    assert_eq!(p["backend"], "coworktree");
    assert_eq!(p["git_version"], "2.47.3");
    assert!(
        !dir.path().join("wt").exists(),
        "probe must not create the worktrees root"
    );
    assert!(
        !dir.path().join("root/state").exists(),
        "probe must write no state"
    );
    assert_eq!(open_and_drain(&cfg, "T-5")["backend"], p["backend"]);
}

#[test]
fn f4_a_running_daemon_opens_tickets_and_reports_state_and_probe_alongside() {
    let tools = fake_tools("2.47.3", true);
    let (dir, cfg) = rig(Some(&tools));
    let d = Running::start(&cfg);
    // Starting records the machine profile before it says ready.
    let probed = d.next_where(&|l| l["status"] == "probed");
    assert_eq!(probed["backend"], "coworktree");
    d.next_where(&|l| l["status"] == "ready");

    run(&cfg, &["open", "T-6"]);
    let opened = d.next_where(&|l| l["outcome"] == "ticket_opened");
    assert_eq!(opened["ticket"], "T-6");
    assert_eq!(opened["backend"], "coworktree");
    assert!(dir.path().join("wt/T-6/README").is_file());

    // state and probe are safe next to the daemon (no writer lock).
    let st = state(&cfg);
    assert_eq!(st["tickets"][0]["backend"], "coworktree");
    assert_eq!(st["machine"]["backend"], "coworktree");
    assert_eq!(json(&run(&cfg, &["probe"]))["backend"], "coworktree");
}

#[test]
fn f4_on_this_machine_with_its_real_tools_the_ticket_and_the_probe_agree() {
    // No fakes: whatever this machine really supports. On ext4, or with no
    // git-coworktree installed, that is plain; on btrfs/XFS/APFS with the
    // tool and git >= 2.36 it is coworktree. Either way they must agree.
    let (dir, cfg) = rig(None);
    let p = json(&run(&cfg, &["probe"]));
    println!(
        "real probe: backend={} reason={}",
        p["backend"], p["reason"]
    );
    let out = open_and_drain(&cfg, "T-7");
    assert_eq!(out["backend"], p["backend"]);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("wt/T-7/README")).unwrap(),
        "hello\n"
    );
    assert!(git(&dir.path().join("checkout"), &["worktree", "list"]).contains("T-7"));
    assert_eq!(state(&cfg)["machine"]["backend"], p["backend"]);
}

#[test]
fn f4_the_default_config_in_the_current_directory_works() {
    // `fabricated open T-1` with no --config reads ./fabricate.toml: its
    // relative paths must still come out absolute (the quickstart's way in).
    let (dir, _cfg) = rig(None);
    let go = |args: &[&str]| {
        let out = std::process::Command::new(BIN)
            .current_dir(dir.path())
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    go(&["open", "T-1"]);
    let out = go(&["drain"]);
    assert!(out.contains("ticket_opened"), "{out}");
    assert!(dir.path().join("wt/T-1/README").is_file());
    // And an explicit relative --config does the same.
    go(&["--config", "fabricate.toml", "open", "T-2"]);
    let out = go(&["--config", "./fabricate.toml", "drain"]);
    assert!(out.contains("ticket_opened"), "{out}");
    assert!(dir.path().join("wt/T-2/README").is_file());
}
