#![cfg(unix)]

mod common;
use common::*;

use fabricate_core::config::Config;
use fabricate_core::dispatcher::{Dispatcher, Outcome};
use fabricate_core::event::Event;
use fabricate_core::probe::{Backend, MachineProfile};
use fabricate_core::tickets::TicketReader;
use serde_json::json;

struct Rig {
    dir: tempfile::TempDir,
    checkout: std::path::PathBuf,
    first: String,
    tools: FakeTools,
    disp: Dispatcher,
    cfg: Config,
}

fn rig(git_version: &str, cp_ok: bool, extra: &str) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let (checkout, first) = init_repo(dir.path());
    let tools = fake_tools(git_version, cp_ok);
    let toml = format!(
        r#"
[factory]
name = "t"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[worktrees]
root = "{root}/worktrees"
{extra}

[tools]
git = "{git}"
cp = "{cp}"
coworktree = "{cow}"
"#,
        root = dir.path().display(),
        co = checkout.display(),
        git = tools.git.display(),
        cp = tools.cp.display(),
        cow = tools.coworktree.display(),
    );
    let cfg = Config::from_toml_str(&toml).unwrap();
    let disp = Dispatcher::open(&cfg).unwrap();
    Rig {
        dir,
        checkout,
        first,
        tools,
        disp,
        cfg,
    }
}

fn open_ticket(r: &Rig, ticket: &str) -> Vec<Outcome> {
    r.disp
        .inbox()
        .emit(&Event::ticket_opened(ticket, None))
        .unwrap();
    r.disp.drain().unwrap()
}

fn opened(outs: &[Outcome]) -> &Outcome {
    outs.iter()
        .find(|o| matches!(o, Outcome::TicketOpened { .. }))
        .unwrap_or_else(|| panic!("no TicketOpened in {outs:?}"))
}

fn processed_kinds(r: &Rig) -> Vec<String> {
    let mut files: Vec<_> = std::fs::read_dir(r.disp.inbox().processed_dir())
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    files
        .iter()
        .map(|p| r.disp.inbox().read(p).unwrap().kind)
        .collect()
}

#[test]
fn a_capable_machine_opens_the_ticket_with_git_coworktree() {
    let r = rig("2.47.3", true, "");
    let outs = open_ticket(&r, "T-1");
    let Outcome::TicketOpened {
        ticket,
        path,
        branch,
        backend,
        created,
        reason,
    } = opened(&outs)
    else {
        unreachable!()
    };
    assert_eq!(
        (ticket.as_str(), branch.as_str(), *backend, *created),
        ("T-1", "fabricate/T-1", Backend::Coworktree, true)
    );
    assert!(reason.contains("copy-on-write"), "{reason}");
    assert_eq!(path, &r.dir.path().join("worktrees/T-1"));
    assert_eq!(
        std::fs::read_to_string(path.join("README")).unwrap(),
        "two\n"
    );
    assert_eq!(
        git(path, &["rev-parse", "--abbrev-ref", "HEAD"]),
        "fabricate/T-1"
    );
    // Made by git-coworktree, from inside the checkout.
    let calls = coworktree_calls(&r.tools);
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(
        std::path::Path::new(&calls[0].0).canonicalize().unwrap(),
        r.checkout.canonicalize().unwrap()
    );
    assert!(
        calls[0].1.starts_with("add -b fabricate/T-1 "),
        "{}",
        calls[0].1
    );
}

#[test]
fn the_active_backend_is_recorded_on_the_ticket_and_in_machine_state() {
    let r = rig("2.47.3", true, "");
    open_ticket(&r, "T-1");
    let tickets = TicketReader::new(&r.cfg.factory.state_root).list().unwrap();
    assert_eq!(tickets.len(), 1);
    assert_eq!(tickets[0].ticket, "T-1");
    assert_eq!(tickets[0].backend, Backend::Coworktree);
    assert_eq!(tickets[0].branch, "fabricate/T-1");
    assert!(tickets[0].reason.contains("copy-on-write"));
    let m = MachineProfile::read(&r.cfg.factory.state_root)
        .unwrap()
        .expect("machine.json written");
    assert_eq!(m.backend, Backend::Coworktree);
    assert_eq!(m.git_version.as_deref(), Some("2.47.3"));
    assert!(m.reflink);
}

#[test]
fn a_machine_without_reflinks_opens_the_ticket_with_plain_git_worktree() {
    let r = rig("2.47.3", false, "");
    let outs = open_ticket(&r, "T-2");
    let Outcome::TicketOpened {
        path,
        backend,
        reason,
        ..
    } = opened(&outs)
    else {
        unreachable!()
    };
    assert_eq!(*backend, Backend::Plain);
    assert!(
        reason.contains("reflink") && reason.contains("Operation not supported"),
        "{reason}"
    );
    assert_eq!(
        std::fs::read_to_string(path.join("README")).unwrap(),
        "two\n"
    );
    assert!(
        coworktree_calls(&r.tools).is_empty(),
        "coworktree must not run"
    );
    let m = MachineProfile::read(&r.cfg.factory.state_root)
        .unwrap()
        .unwrap();
    assert_eq!((m.backend, m.reflink), (Backend::Plain, false));
}

#[test]
fn an_old_git_opens_the_ticket_with_plain_git_worktree() {
    let r = rig("2.34.1", true, ""); // gcmail's git
    let outs = open_ticket(&r, "T-3");
    let Outcome::TicketOpened {
        backend, reason, ..
    } = opened(&outs)
    else {
        unreachable!()
    };
    assert_eq!(*backend, Backend::Plain);
    assert!(
        reason.contains("2.34.1") && reason.contains("2.36"),
        "{reason}"
    );
    assert!(coworktree_calls(&r.tools).is_empty());
    assert!(r.dir.path().join("worktrees/T-3/README").is_file());
}

#[test]
fn a_configured_plain_backend_is_honoured_on_a_capable_machine() {
    let r = rig("2.47.3", true, "backend = \"plain\"");
    let outs = open_ticket(&r, "T-4");
    let Outcome::TicketOpened {
        backend, reason, ..
    } = opened(&outs)
    else {
        unreachable!()
    };
    assert_eq!(*backend, Backend::Plain);
    assert!(reason.contains("configured"), "{reason}");
    assert!(coworktree_calls(&r.tools).is_empty());
}

#[test]
fn opening_announces_the_worktree_and_archives_the_chain() {
    let r = rig("2.47.3", true, "");
    open_ticket(&r, "T-1");
    assert_eq!(
        processed_kinds(&r),
        vec!["ticket.opened", "ticket.worktree.ready"]
    );
    let ready = std::fs::read_dir(r.disp.inbox().processed_dir())
        .unwrap()
        .map(|e| r.disp.inbox().read(&e.unwrap().path()).unwrap())
        .find(|e| e.kind == "ticket.worktree.ready")
        .unwrap();
    assert_eq!(ready.payload["ticket"], "T-1");
    assert_eq!(ready.payload["backend"], "coworktree");
    assert!(ready.payload["path"]
        .as_str()
        .unwrap()
        .ends_with("worktrees/T-1"));
}

#[test]
fn a_replayed_ticket_opened_changes_nothing() {
    let r = rig("2.47.3", true, "");
    open_ticket(&r, "T-1");
    std::fs::write(r.dir.path().join("worktrees/T-1/scratch"), "keep me").unwrap();
    let outs = open_ticket(&r, "T-1");
    let Outcome::TicketOpened { created, .. } = opened(&outs) else {
        unreachable!()
    };
    assert!(!created);
    assert!(r.dir.path().join("worktrees/T-1/scratch").is_file());
    assert_eq!(
        coworktree_calls(&r.tools).len(),
        1,
        "no second worktree add"
    );
    assert_eq!(
        processed_kinds(&r)
            .iter()
            .filter(|k| *k == "ticket.worktree.ready")
            .count(),
        1
    );
    assert_eq!(
        TicketReader::new(&r.cfg.factory.state_root)
            .list()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn a_base_ref_in_the_event_starts_the_branch_there() {
    let r = rig("2.47.3", false, "");
    r.disp
        .inbox()
        .emit(&Event::ticket_opened("T-5", Some(&r.first)))
        .unwrap();
    r.disp.drain().unwrap();
    let wt = r.dir.path().join("worktrees/T-5");
    assert_eq!(git(&wt, &["rev-parse", "HEAD"]), r.first);
    let t = TicketReader::new(&r.cfg.factory.state_root)
        .get("T-5")
        .unwrap()
        .unwrap();
    assert_eq!(t.base.as_deref(), Some(r.first.as_str()));
}

#[test]
fn bad_requests_are_rejected_with_a_reason_and_create_nothing() {
    let r = rig("2.47.3", true, "");
    for ev in [
        Event::new("ticket.opened", "t", json!({})).unwrap(),
        Event::new("ticket.opened", "t", json!({"ticket": "../escape"})).unwrap(),
        Event::new("ticket.opened", "t", json!({"ticket": "a/b"})).unwrap(),
        Event::new(
            "ticket.opened",
            "t",
            json!({"ticket": "ok", "base": "--upload-pack=x"}),
        )
        .unwrap(),
    ] {
        let p = r.disp.inbox().emit(&ev).unwrap();
        assert!(
            matches!(r.disp.handle(&p).unwrap(), Outcome::Rejected { .. }),
            "{:?}",
            ev.payload
        );
    }
    assert!(
        !r.dir.path().join("worktrees").exists(),
        "nothing may be created"
    );
    assert!(!r.dir.path().join("escape").exists());
    assert!(TicketReader::new(&r.cfg.factory.state_root)
        .list()
        .unwrap()
        .is_empty());
}

#[test]
fn a_git_failure_rejects_the_event_with_gits_message_and_records_no_ticket() {
    let r = rig("2.47.3", false, "");
    git(&r.checkout, &["branch", "fabricate/T-9"]); // the branch is taken
    let ev = Event::ticket_opened("T-9", None);
    let p = r.disp.inbox().emit(&ev).unwrap();
    let out = r.disp.handle(&p).unwrap();
    assert!(
        matches!(&out, Outcome::Rejected { reason, .. } if reason.contains("already exists")),
        "{out:?}"
    );
    assert!(r.disp.inbox().rejected_dir().join(ev.file_name()).exists());
    assert!(TicketReader::new(&r.cfg.factory.state_root)
        .get("T-9")
        .unwrap()
        .is_none());
}

#[test]
fn an_existing_directory_without_a_record_is_not_overwritten() {
    let r = rig("2.47.3", false, "");
    let squatter = r.dir.path().join("worktrees/T-8");
    std::fs::create_dir_all(&squatter).unwrap();
    std::fs::write(squatter.join("mine"), "x").unwrap();
    let ev = Event::ticket_opened("T-8", None);
    let p = r.disp.inbox().emit(&ev).unwrap();
    let out = r.disp.handle(&p).unwrap();
    assert!(
        matches!(&out, Outcome::Rejected { reason, .. } if reason.contains("exists")),
        "{out:?}"
    );
    assert!(squatter.join("mine").is_file());
}

#[test]
fn without_a_configured_checkout_the_ticket_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = Config::from_toml_str(&format!(
        "[factory]\nname = \"t\"\nstate_root = \"{}\"\n",
        dir.path().display()
    ))
    .unwrap();
    let disp = Dispatcher::open(&cfg).unwrap();
    let p = disp
        .inbox()
        .emit(&Event::ticket_opened("T-1", None))
        .unwrap();
    let out = disp.handle(&p).unwrap();
    assert!(
        matches!(&out, Outcome::Rejected { reason, .. } if reason.contains("checkout")),
        "{out:?}"
    );
}

#[test]
fn tickets_are_listed_in_the_order_they_were_opened() {
    let r = rig("2.47.3", false, "");
    for t in ["T-b", "T-a", "T-c"] {
        open_ticket(&r, t);
    }
    let names: Vec<_> = TicketReader::new(&r.cfg.factory.state_root)
        .list()
        .unwrap()
        .into_iter()
        .map(|t| t.ticket)
        .collect();
    assert_eq!(names, vec!["T-b", "T-a", "T-c"]);
}

#[test]
fn recording_the_machine_profile_writes_machine_json() {
    let r = rig("2.34.1", true, "");
    assert!(MachineProfile::read(&r.cfg.factory.state_root)
        .unwrap()
        .is_none());
    let p = r.disp.record_machine_profile().unwrap();
    assert_eq!(p.backend, Backend::Plain);
    let read = MachineProfile::read(&r.cfg.factory.state_root)
        .unwrap()
        .unwrap();
    assert_eq!(read, p);
}

fn close_ticket(r: &Rig, ticket: &str) -> Vec<Outcome> {
    r.disp.inbox().emit(&Event::ticket_closed(ticket)).unwrap();
    r.disp.drain().unwrap()
}

fn closed(outs: &[Outcome]) -> &Outcome {
    outs.iter()
        .find(|o| matches!(o, Outcome::TicketClosed { .. }))
        .unwrap_or_else(|| panic!("no TicketClosed in {outs:?}"))
}

#[test]
fn closing_an_open_ticket_removes_the_worktree_and_keeps_the_branch() {
    let r = rig("2.47.3", false, "");
    open_ticket(&r, "T-20");
    let path = r.dir.path().join("worktrees/T-20");
    assert!(path.join("README").is_file());
    let outs = close_ticket(&r, "T-20");
    let Outcome::TicketClosed {
        ticket,
        path: closed_path,
        branch,
        backend,
        removed,
    } = closed(&outs)
    else {
        unreachable!()
    };
    assert_eq!(
        (ticket.as_str(), branch.as_str(), *backend, *removed),
        ("T-20", "fabricate/T-20", Some(Backend::Plain), true)
    );
    assert_eq!(closed_path, &path);
    assert!(!path.exists(), "the worktree directory must be gone");
    assert!(!git(&r.checkout, &["worktree", "list"]).contains("T-20"));
    assert!(
        git(&r.checkout, &["branch", "--list", "fabricate/T-20"]).contains("fabricate/T-20"),
        "closing does not delete the branch"
    );
    assert!(TicketReader::new(&r.cfg.factory.state_root)
        .get("T-20")
        .unwrap()
        .is_none());
    let kinds = processed_kinds(&r);
    assert!(
        kinds.contains(&"ticket.closed".into())
            && kinds.contains(&"ticket.worktree.removed".into()),
        "{kinds:?}"
    );
}

#[test]
fn a_capable_machine_closes_the_ticket_with_git_coworktree_remove() {
    let r = rig("2.47.3", true, "");
    open_ticket(&r, "T-21");
    let path = r.dir.path().join("worktrees/T-21");
    let outs = close_ticket(&r, "T-21");
    let Outcome::TicketClosed {
        backend, removed, ..
    } = closed(&outs)
    else {
        unreachable!()
    };
    assert_eq!((*backend, *removed), (Some(Backend::Coworktree), true));
    let calls = coworktree_calls(&r.tools);
    assert_eq!(calls.len(), 2, "{calls:?}");
    let (cwd, args) = &calls[1];
    assert_eq!(
        std::path::Path::new(cwd).canonicalize().unwrap(),
        r.checkout.canonicalize().unwrap()
    );
    assert_eq!(args, &format!("remove {}", path.display()));
    assert!(!path.exists());
}

#[test]
fn a_replayed_ticket_closed_changes_nothing() {
    let r = rig("2.47.3", false, "");
    open_ticket(&r, "T-22");
    close_ticket(&r, "T-22");
    let removed_before = processed_kinds(&r)
        .into_iter()
        .filter(|k| k == "ticket.worktree.removed")
        .count();
    let outs = close_ticket(&r, "T-22");
    let Outcome::TicketClosed {
        removed, backend, ..
    } = closed(&outs)
    else {
        unreachable!()
    };
    assert_eq!((*removed, *backend), (false, None));
    assert_eq!(
        processed_kinds(&r)
            .into_iter()
            .filter(|k| k == "ticket.worktree.removed")
            .count(),
        removed_before,
        "a replay must not announce a second removal"
    );
}

#[test]
fn closing_a_ticket_that_was_never_opened_is_already_done() {
    let r = rig("2.47.3", false, "");
    let outs = close_ticket(&r, "T-never");
    let Outcome::TicketClosed { removed, .. } = closed(&outs) else {
        unreachable!()
    };
    assert!(!*removed);
    assert!(
        !r.dir.path().join("worktrees").exists()
            || !r.dir.path().join("worktrees/T-never").exists()
    );
}

#[test]
fn bad_close_requests_are_rejected_and_touch_nothing() {
    let r = rig("2.47.3", false, "");
    open_ticket(&r, "T-23");
    let ev = Event::new("ticket.closed", "cli", json!({})).unwrap();
    let p = r.disp.inbox().emit(&ev).unwrap();
    assert!(matches!(
        r.disp.handle(&p).unwrap(),
        Outcome::Rejected { .. }
    ));
    let ev = Event::ticket_closed("../escape");
    let p = r.disp.inbox().emit(&ev).unwrap();
    assert!(matches!(
        r.disp.handle(&p).unwrap(),
        Outcome::Rejected { .. }
    ));
    assert!(r.dir.path().join("worktrees/T-23/README").is_file());
    assert!(TicketReader::new(&r.cfg.factory.state_root)
        .get("T-23")
        .unwrap()
        .is_some());
    assert!(!r.dir.path().join("escape").exists());
}

#[test]
fn a_dirty_worktree_is_rejected_and_kept() {
    let r = rig("2.47.3", false, "");
    open_ticket(&r, "T-24");
    let path = r.dir.path().join("worktrees/T-24");
    std::fs::write(path.join("scratch"), "keep").unwrap();
    let outs = close_ticket(&r, "T-24");
    assert!(
        outs.iter().any(|o| matches!(o, Outcome::Rejected { reason, .. } if reason.contains("force") || reason.contains("modified") || reason.contains("untracked"))),
        "{outs:?}"
    );
    assert!(path.join("scratch").is_file());
    assert!(TicketReader::new(&r.cfg.factory.state_root)
        .get("T-24")
        .unwrap()
        .is_some());
}

#[test]
fn an_unrecorded_directory_is_not_removed() {
    let r = rig("2.47.3", false, "");
    let stray = r.dir.path().join("worktrees/T-stray");
    std::fs::create_dir_all(&stray).unwrap();
    std::fs::write(stray.join("keep"), "x").unwrap();
    let outs = close_ticket(&r, "T-stray");
    assert!(
        outs.iter().any(|o| matches!(o, Outcome::Rejected { .. })),
        "{outs:?}"
    );
    assert!(stray.join("keep").is_file());
}

#[test]
fn a_vanished_worktree_still_drops_the_ticket_record() {
    let r = rig("2.47.3", false, "");
    open_ticket(&r, "T-25");
    let path = r.dir.path().join("worktrees/T-25");
    std::fs::remove_dir_all(&path).unwrap();
    let outs = close_ticket(&r, "T-25");
    let Outcome::TicketClosed { removed, .. } = closed(&outs) else {
        unreachable!()
    };
    assert!(*removed);
    assert!(TicketReader::new(&r.cfg.factory.state_root)
        .get("T-25")
        .unwrap()
        .is_none());
    assert!(!git(&r.checkout, &["worktree", "list"]).contains("T-25"));
}

#[test]
fn closing_one_ticket_leaves_the_others() {
    let r = rig("2.47.3", false, "");
    open_ticket(&r, "T-a");
    open_ticket(&r, "T-b");
    close_ticket(&r, "T-a");
    let names: Vec<_> = TicketReader::new(&r.cfg.factory.state_root)
        .list()
        .unwrap()
        .into_iter()
        .map(|t| t.ticket)
        .collect();
    assert_eq!(names, vec!["T-b"]);
    assert!(r.dir.path().join("worktrees/T-b/README").is_file());
    assert!(!r.dir.path().join("worktrees/T-a").exists());
}
