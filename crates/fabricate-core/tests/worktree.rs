#![cfg(unix)]

mod common;
use common::script;

use std::path::{Path, PathBuf};
use std::process::Command;

use fabricate_core::probe::Backend;
use fabricate_core::worktree::{
    add_worktree, remove_worktree, ticket_branch, WorktreeError, WorktreeRequest, WorktreeTools,
};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// A repo with two commits; returns (dir guard, checkout path, first commit).
fn repo() -> (tempfile::TempDir, PathBuf, String) {
    let dir = tempfile::tempdir().unwrap();
    let co = dir.path().join("checkout");
    std::fs::create_dir(&co).unwrap();
    git(&co, &["init", "-q", "-b", "main"]);
    std::fs::write(co.join("README"), "one\n").unwrap();
    git(&co, &["add", "."]);
    git(&co, &["commit", "-q", "-m", "one"]);
    let first = git(&co, &["rev-parse", "HEAD"]);
    std::fs::write(co.join("README"), "two\n").unwrap();
    git(&co, &["commit", "-q", "-am", "two"]);
    (dir, co, first)
}

fn plain_tools() -> WorktreeTools {
    WorktreeTools {
        git: "git".into(),
        coworktree: None,
    }
}

#[test]
fn plain_backend_creates_a_worktree_on_a_new_branch() {
    let (dir, co, _) = repo();
    let path = dir.path().join("wt/T-1");
    std::fs::create_dir(dir.path().join("wt")).unwrap();
    add_worktree(
        Backend::Plain,
        &plain_tools(),
        &WorktreeRequest {
            checkout: &co,
            path: &path,
            branch: "fabricate/T-1",
            base: None,
        },
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(path.join("README")).unwrap(),
        "two\n"
    );
    assert_eq!(
        git(&path, &["rev-parse", "--abbrev-ref", "HEAD"]),
        "fabricate/T-1"
    );
    assert!(git(&co, &["worktree", "list"]).contains("T-1"));
}

#[test]
fn a_base_ref_starts_the_branch_there() {
    let (dir, co, first) = repo();
    let path = dir.path().join("T-2");
    add_worktree(
        Backend::Plain,
        &plain_tools(),
        &WorktreeRequest {
            checkout: &co,
            path: &path,
            branch: "fabricate/T-2",
            base: Some(&first),
        },
    )
    .unwrap();
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), first);
    assert_eq!(
        std::fs::read_to_string(path.join("README")).unwrap(),
        "one\n"
    );
}

#[test]
fn git_failures_come_back_with_git_s_own_message() {
    let (dir, co, _) = repo();
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    let mk = |p| WorktreeRequest {
        checkout: &co,
        path: p,
        branch: "fabricate/T-3",
        base: None,
    };
    add_worktree(Backend::Plain, &plain_tools(), &mk(&a)).unwrap();
    // The branch now exists: a second worktree on it must fail loudly.
    match add_worktree(Backend::Plain, &plain_tools(), &mk(&b)) {
        Err(WorktreeError::Failed {
            backend, stderr, ..
        }) => {
            assert_eq!(backend, Backend::Plain);
            assert!(
                stderr.contains("already exists") || stderr.contains("already used"),
                "{stderr}"
            );
        }
        other => panic!("expected Failed, got {other:?}"),
    }
    assert!(!dir.path().join("b").exists());
}

#[test]
fn a_relative_worktree_path_is_refused() {
    let (_dir, co, _) = repo();
    let r = add_worktree(
        Backend::Plain,
        &plain_tools(),
        &WorktreeRequest {
            checkout: &co,
            path: Path::new("rel/T-4"),
            branch: "fabricate/T-4",
            base: None,
        },
    );
    assert!(matches!(r, Err(WorktreeError::BadRequest(_))), "{r:?}");
}

#[test]
fn unsafe_branch_or_base_names_are_refused() {
    let (dir, co, _) = repo();
    for (branch, base) in [("-evil", None), ("fabricate/ok", Some("--upload-pack=x"))] {
        let r = add_worktree(
            Backend::Plain,
            &plain_tools(),
            &WorktreeRequest {
                checkout: &co,
                path: &dir.path().join("x"),
                branch,
                base,
            },
        );
        assert!(
            matches!(r, Err(WorktreeError::BadRequest(_))),
            "{branch} {base:?}: {r:?}"
        );
    }
}

#[test]
fn coworktree_backend_runs_git_coworktree_add_in_the_checkout() {
    let (dir, co, _) = repo();
    let tools_dir = tempfile::tempdir().unwrap();
    let rec = dir.path().join("recorded");
    // A stand-in for git-coworktree: records how it was called, then does
    // what the real one does without copy-on-write, `git worktree add`.
    let fake = script(
        tools_dir.path(),
        "git-coworktree",
        &format!(
            "[ \"$#\" -eq 0 ] && exit 0\necho \"$PWD|$*\" > '{}'\nshift\nexec git worktree add \"$@\"",
            rec.display()
        ),
    );
    let path = dir.path().join("cow/T-5");
    std::fs::create_dir(dir.path().join("cow")).unwrap();
    add_worktree(
        Backend::Coworktree,
        &WorktreeTools {
            git: "git".into(),
            coworktree: Some(fake),
        },
        &WorktreeRequest {
            checkout: &co,
            path: &path,
            branch: "fabricate/T-5",
            base: None,
        },
    )
    .unwrap();
    let rec = std::fs::read_to_string(&rec).unwrap();
    let (cwd, args) = rec.trim().split_once('|').unwrap();
    assert_eq!(
        Path::new(cwd).canonicalize().unwrap(),
        co.canonicalize().unwrap()
    );
    assert_eq!(args, format!("add -b fabricate/T-5 {}", path.display()));
    assert_eq!(
        git(&path, &["rev-parse", "--abbrev-ref", "HEAD"]),
        "fabricate/T-5"
    );
}

#[test]
fn coworktree_backend_without_the_tool_is_an_error_not_a_silent_fallback() {
    let (dir, co, _) = repo();
    let r = add_worktree(
        Backend::Coworktree,
        &plain_tools(),
        &WorktreeRequest {
            checkout: &co,
            path: &dir.path().join("y"),
            branch: "fabricate/T-6",
            base: None,
        },
    );
    assert!(matches!(r, Err(WorktreeError::BadRequest(_))), "{r:?}");
}

#[test]
fn ticket_ids_become_safe_branch_names() {
    for good in ["T-1", "gro-19", "1409-f", "a.b_c", "X"] {
        assert_eq!(ticket_branch(good).unwrap(), format!("fabricate/{good}"));
    }
    for bad in [
        "",
        "../x",
        "a/b",
        "-x",
        "a b",
        ".hidden",
        "x..y",
        "x.lock",
        "x.",
        &"a".repeat(65),
    ] {
        assert!(ticket_branch(bad).is_err(), "{bad:?}");
    }
}

fn add(dir: &Path, co: &Path, ticket: &str) -> PathBuf {
    let path = dir.join(ticket);
    add_worktree(
        Backend::Plain,
        &plain_tools(),
        &WorktreeRequest {
            checkout: co,
            path: &path,
            branch: &format!("fabricate/{ticket}"),
            base: None,
        },
    )
    .unwrap();
    path
}

#[test]
fn plain_backend_removes_a_worktree_and_leaves_the_branch() {
    let (dir, co, _) = repo();
    let path = add(dir.path(), &co, "T-10");
    remove_worktree(Backend::Plain, &plain_tools(), &co, &path).unwrap();
    assert!(!path.exists(), "the worktree directory must be gone");
    assert!(
        !git(&co, &["worktree", "list"]).contains("T-10"),
        "git must forget the worktree"
    );
    assert!(
        git(&co, &["branch", "--list", "fabricate/T-10"]).contains("fabricate/T-10"),
        "the branch stays; closing a ticket does not delete the work"
    );
}

#[test]
fn a_dirty_worktree_is_not_removed() {
    let (dir, co, _) = repo();
    let path = add(dir.path(), &co, "T-11");
    std::fs::write(path.join("scratch"), "keep").unwrap();
    match remove_worktree(Backend::Plain, &plain_tools(), &co, &path) {
        Err(WorktreeError::Failed {
            backend, stderr, ..
        }) => {
            assert_eq!(backend, Backend::Plain);
            assert!(
                stderr.contains("modified")
                    || stderr.contains("untracked")
                    || stderr.contains("--force"),
                "{stderr}"
            );
        }
        other => panic!("expected Failed, got {other:?}"),
    }
    assert!(
        path.join("scratch").is_file(),
        "dirty files must be left alone"
    );
    assert!(git(&co, &["worktree", "list"]).contains("T-11"));
}

#[test]
fn removing_a_vanished_worktree_unregisters_it() {
    let (dir, co, _) = repo();
    let path = add(dir.path(), &co, "T-12");
    std::fs::remove_dir_all(&path).unwrap();
    remove_worktree(Backend::Plain, &plain_tools(), &co, &path).unwrap();
    assert!(!git(&co, &["worktree", "list"]).contains("T-12"));
}

#[test]
fn a_relative_remove_path_is_refused() {
    let (_dir, co, _) = repo();
    let r = remove_worktree(Backend::Plain, &plain_tools(), &co, Path::new("rel/T-13"));
    assert!(matches!(r, Err(WorktreeError::BadRequest(_))), "{r:?}");
}

#[test]
fn coworktree_backend_runs_git_coworktree_remove_in_the_checkout() {
    let (dir, co, _) = repo();
    let tools_dir = tempfile::tempdir().unwrap();
    let rec = dir.path().join("recorded");
    let fake = script(
        tools_dir.path(),
        "git-coworktree",
        &format!(
            "[ \"$#\" -eq 0 ] && exit 0\necho \"$PWD|$*\" >> '{}'\nexec git worktree \"$@\"",
            rec.display()
        ),
    );
    let tools = WorktreeTools {
        git: "git".into(),
        coworktree: Some(fake),
    };
    let path = dir.path().join("cow/T-14");
    std::fs::create_dir(dir.path().join("cow")).unwrap();
    add_worktree(
        Backend::Coworktree,
        &tools,
        &WorktreeRequest {
            checkout: &co,
            path: &path,
            branch: "fabricate/T-14",
            base: None,
        },
    )
    .unwrap();
    remove_worktree(Backend::Coworktree, &tools, &co, &path).unwrap();
    let rec = std::fs::read_to_string(&rec).unwrap();
    let lines: Vec<_> = rec.lines().collect();
    assert_eq!(lines.len(), 2, "{rec}");
    let (cwd, args) = lines[1].split_once('|').unwrap();
    assert_eq!(
        Path::new(cwd).canonicalize().unwrap(),
        co.canonicalize().unwrap()
    );
    assert_eq!(args, format!("remove {}", path.display()));
    assert!(!path.exists());
}

#[test]
fn coworktree_remove_without_the_tool_is_an_error_not_a_silent_fallback() {
    let (dir, co, _) = repo();
    let path = add(dir.path(), &co, "T-15");
    let r = remove_worktree(Backend::Coworktree, &plain_tools(), &co, &path);
    assert!(matches!(r, Err(WorktreeError::BadRequest(_))), "{r:?}");
    assert!(path.exists(), "must not fall back to a plain remove");
}
