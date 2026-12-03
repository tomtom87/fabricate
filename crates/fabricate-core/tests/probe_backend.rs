#![cfg(unix)]

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use fabricate_core::probe::{
    choose_backend, probe_reflink, resolve_program, same_filesystem, Backend, BackendPreference,
    CowSupport, GitVersion, MachineProfile, ProbeInput,
};

fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

fn ver(s: &str) -> Option<GitVersion> {
    GitVersion::parse(&format!("git version {s}"))
}

// ---- reflink probe ----

#[test]
fn reflink_probe_says_yes_when_cp_can_clone_and_cleans_up() {
    let tools = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let cp = script(tools.path(), "cp", "exit 0");
    assert_eq!(
        probe_reflink(work.path(), cp.to_str().unwrap()),
        CowSupport::Yes
    );
    assert!(names(work.path()).is_empty(), "probe files left behind");
}

#[test]
fn reflink_probe_says_no_with_the_reason_when_cp_cannot_clone() {
    let tools = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let cp = script(
        tools.path(),
        "cp",
        "echo 'cp: failed to clone: Operation not supported' >&2; exit 1",
    );
    match probe_reflink(work.path(), cp.to_str().unwrap()) {
        CowSupport::No(why) => assert!(why.contains("Operation not supported"), "{why}"),
        other => panic!("expected No, got {other:?}"),
    }
    assert!(names(work.path()).is_empty());
}

#[test]
fn reflink_probe_says_no_when_cp_is_missing() {
    let work = tempfile::tempdir().unwrap();
    assert!(matches!(
        probe_reflink(work.path(), "/nonexistent/fabricate/cp"),
        CowSupport::No(_)
    ));
}

#[test]
fn the_real_cp_gives_an_answer_and_leaves_nothing_behind() {
    let work = tempfile::tempdir().unwrap();
    let got = probe_reflink(work.path(), "cp");
    println!("real cp reflink probe: {got:?}");
    assert!(names(work.path()).is_empty());
}

// ---- finding programs ----

#[test]
fn resolve_program_finds_executables_on_a_path_list() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let tool = script(b.path(), "git-coworktree", "exit 0");
    std::fs::write(a.path().join("not-exec"), "x").unwrap(); // no exec bit
    let path: OsString = std::env::join_paths([a.path(), b.path()]).unwrap();
    assert_eq!(resolve_program("git-coworktree", &path), Some(tool));
    assert_eq!(resolve_program("not-exec", &path), None);
    assert_eq!(resolve_program("absent", &path), None);
}

#[test]
fn resolve_program_accepts_an_explicit_path() {
    let d = tempfile::tempdir().unwrap();
    let tool = script(d.path(), "gcw", "exit 0");
    assert_eq!(
        resolve_program(tool.to_str().unwrap(), OsString::new().as_os_str()),
        Some(tool)
    );
    assert_eq!(
        resolve_program("/nonexistent/gcw", OsString::new().as_os_str()),
        None
    );
}

#[test]
fn same_filesystem_is_true_for_a_directory_and_itself() {
    let d = tempfile::tempdir().unwrap();
    assert!(same_filesystem(d.path(), d.path()));
    let sub = d.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    assert!(same_filesystem(d.path(), &sub));
}

#[test]
fn same_filesystem_is_false_across_filesystems() {
    // /dev/shm is a separate tmpfs on Linux; skip where it is not.
    let shm = Path::new("/dev/shm");
    let tmp = tempfile::tempdir().unwrap();
    if !shm.is_dir() || same_filesystem(shm, tmp.path()) {
        eprintln!("skipped: no separate filesystem to compare with");
        return;
    }
    assert!(!same_filesystem(shm, tmp.path()));
}

// ---- the decision ----

#[test]
fn coworktree_is_chosen_only_when_every_condition_holds() {
    let tool = Path::new("/usr/local/bin/git-coworktree");
    let c = choose_backend(ver("2.47.3"), &CowSupport::Yes, true, Some(tool));
    assert_eq!(c.backend, Backend::Coworktree);
    assert!(c.reason.contains("copy-on-write"), "{}", c.reason);
}

#[test]
fn an_old_git_falls_back_to_plain_worktrees() {
    let tool = Path::new("/x/git-coworktree");
    let c = choose_backend(ver("2.34.1"), &CowSupport::Yes, true, Some(tool));
    assert_eq!(c.backend, Backend::Plain);
    assert!(
        c.reason.contains("2.34.1") && c.reason.contains("2.36"),
        "{}",
        c.reason
    );
}

#[test]
fn no_reflink_support_falls_back_to_plain_worktrees() {
    let tool = Path::new("/x/git-coworktree");
    let c = choose_backend(
        ver("2.47.3"),
        &CowSupport::No("Operation not supported".into()),
        true,
        Some(tool),
    );
    assert_eq!(c.backend, Backend::Plain);
    assert!(
        c.reason.contains("reflink") && c.reason.contains("Operation not supported"),
        "{}",
        c.reason
    );
}

#[test]
fn a_missing_coworktree_falls_back_to_plain_worktrees() {
    let c = choose_backend(ver("2.47.3"), &CowSupport::Yes, true, None);
    assert_eq!(c.backend, Backend::Plain);
    assert!(
        c.reason.contains("git-coworktree") && c.reason.contains("not installed"),
        "{}",
        c.reason
    );
}

#[test]
fn a_different_filesystem_for_checkout_and_worktrees_falls_back() {
    let tool = Path::new("/x/git-coworktree");
    let c = choose_backend(ver("2.47.3"), &CowSupport::Yes, false, Some(tool));
    assert_eq!(c.backend, Backend::Plain);
    assert!(c.reason.contains("different filesystem"), "{}", c.reason);
}

#[test]
fn no_git_is_reported_and_plain_is_the_answer() {
    let c = choose_backend(None, &CowSupport::Yes, true, None);
    assert_eq!(c.backend, Backend::Plain);
    assert!(c.reason.contains("git"), "{}", c.reason);
}

// ---- the whole profile, with fake tools ----

struct Fakes {
    _tools: tempfile::TempDir,
    git: PathBuf,
    cp: PathBuf,
    coworktree: PathBuf,
}

fn fakes(git_version: &str, cp_ok: bool) -> Fakes {
    let tools = tempfile::tempdir().unwrap();
    let git = script(
        tools.path(),
        "git",
        &format!("echo 'git version {git_version}'"),
    );
    let cp = script(
        tools.path(),
        "cp",
        if cp_ok {
            "exit 0"
        } else {
            "echo 'Operation not supported' >&2; exit 1"
        },
    );
    let coworktree = script(tools.path(), "git-coworktree", "exit 0");
    Fakes {
        _tools: tools,
        git,
        cp,
        coworktree,
    }
}

fn profile(f: &Fakes, root: &Path, pref: BackendPreference, coworktree: &Path) -> MachineProfile {
    MachineProfile::probe(&ProbeInput {
        git_program: f.git.to_str().unwrap(),
        cp_program: f.cp.to_str().unwrap(),
        coworktree_program: coworktree.to_str().unwrap(),
        worktrees_root: root,
        checkout: Some(root),
        preference: pref,
    })
}

#[test]
fn the_profile_picks_coworktree_on_a_capable_machine() {
    let f = fakes("2.47.3", true);
    let root = tempfile::tempdir().unwrap();
    let p = profile(&f, root.path(), BackendPreference::Auto, &f.coworktree);
    assert_eq!(p.backend, Backend::Coworktree);
    assert_eq!(p.git_version.as_deref(), Some("2.47.3"));
    assert!(p.reflink && p.same_filesystem);
    assert_eq!(p.coworktree.as_deref(), Some(f.coworktree.as_path()));
    assert!(p.fs_type.is_some() || !cfg!(any(target_os = "linux", target_os = "macos")));
}

#[test]
fn the_profile_falls_back_for_an_old_git_a_no_reflink_disk_or_a_missing_tool() {
    let root = tempfile::tempdir().unwrap();

    let old = fakes("2.34.1", true);
    let p = profile(&old, root.path(), BackendPreference::Auto, &old.coworktree);
    assert_eq!(
        (p.backend, p.git_version.as_deref()),
        (Backend::Plain, Some("2.34.1"))
    );

    let nocow = fakes("2.47.3", false);
    let p = profile(
        &nocow,
        root.path(),
        BackendPreference::Auto,
        &nocow.coworktree,
    );
    assert_eq!(p.backend, Backend::Plain);
    assert!(
        !p.reflink
            && p.reflink_note
                .as_deref()
                .unwrap()
                .contains("Operation not supported")
    );

    let ok = fakes("2.47.3", true);
    let p = profile(
        &ok,
        root.path(),
        BackendPreference::Auto,
        Path::new("/nonexistent/git-coworktree"),
    );
    assert_eq!(p.backend, Backend::Plain);
    assert!(p.coworktree.is_none());
}

#[test]
fn a_configured_plain_preference_wins_on_a_capable_machine() {
    let f = fakes("2.47.3", true);
    let root = tempfile::tempdir().unwrap();
    let p = profile(&f, root.path(), BackendPreference::Plain, &f.coworktree);
    assert_eq!(p.backend, Backend::Plain);
    assert!(p.reason.contains("configured"), "{}", p.reason);
}

#[test]
fn probing_does_not_create_the_worktrees_root() {
    let f = fakes("2.47.3", true);
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("not/yet/there");
    let p = profile(&f, &root, BackendPreference::Auto, &f.coworktree);
    assert_eq!(
        p.backend,
        Backend::Coworktree,
        "probed the nearest existing directory"
    );
    assert!(!root.exists(), "a probe must not create directories");
    assert!(names(base.path()).is_empty(), "probe files left behind");
}

#[test]
fn a_missing_git_is_reported_in_the_profile() {
    let f = fakes("2.47.3", true);
    let root = tempfile::tempdir().unwrap();
    let p = MachineProfile::probe(&ProbeInput {
        git_program: "/nonexistent/git",
        cp_program: f.cp.to_str().unwrap(),
        coworktree_program: f.coworktree.to_str().unwrap(),
        worktrees_root: root.path(),
        checkout: None,
        preference: BackendPreference::Auto,
    });
    assert_eq!(p.backend, Backend::Plain);
    assert!(p.git_version.is_none());
    assert!(p.reason.contains("git"));
}

#[test]
fn the_profile_serialises_with_a_lowercase_backend() {
    let f = fakes("2.47.3", true);
    let root = tempfile::tempdir().unwrap();
    let p = profile(&f, root.path(), BackendPreference::Auto, &f.coworktree);
    let v = serde_json::to_value(&p).unwrap();
    assert_eq!(v["backend"], "coworktree");
    assert_eq!(v["git_version"], "2.47.3");
    assert_eq!(v["reflink"], true);
}
