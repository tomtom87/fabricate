//! Fixtures shared by core tests. Unix only (fake tools are shell scripts).
#![cfg(unix)]
#![allow(dead_code)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Write an executable shell script `name` in `dir`.
///
/// Tests run on several threads, and any `fork` while this file is open for
/// writing leaves a child holding the write handle until it execs; executing
/// the script in that window fails with "text file busy". So the script is
/// run once before it is returned, retrying while that is the error. Once
/// one run succeeds nothing has the file open for writing any more. Scripts
/// passed here must be harmless to run with no arguments.
pub fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    for _ in 0..10_000 {
        match Command::new(&p).output() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::yield_now();
            }
            _ => return p,
        }
    }
    panic!("{} stayed busy", p.display());
}

/// Run git in `dir` with a throwaway identity; return trimmed stdout.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false"])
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

/// Make a repo at `dir/checkout` with two commits. Returns (path, first commit).
pub fn init_repo(dir: &Path) -> (PathBuf, String) {
    let co = dir.join("checkout");
    std::fs::create_dir(&co).unwrap();
    git(&co, &["init", "-q", "-b", "main"]);
    std::fs::write(co.join("README"), "one\n").unwrap();
    git(&co, &["add", "."]);
    git(&co, &["commit", "-q", "-m", "one"]);
    let first = git(&co, &["rev-parse", "HEAD"]);
    std::fs::write(co.join("README"), "two\n").unwrap();
    git(&co, &["commit", "-q", "-am", "two"]);
    (co, first)
}

/// Stand-ins for the tools a machine profile looks at.
pub struct FakeTools {
    pub dir: tempfile::TempDir,
    pub git: PathBuf,
    pub cp: PathBuf,
    pub coworktree: PathBuf,
    /// Where the fake git-coworktree records `cwd|args` for each call.
    pub record: PathBuf,
}

/// `git_version` is what the fake git reports for `--version` (everything
/// else runs the real git). `cp_ok` is whether the fake cp "can reflink".
pub fn fake_tools(git_version: &str, cp_ok: bool) -> FakeTools {
    let dir = tempfile::tempdir().unwrap();
    let record = dir.path().join("coworktree.calls");
    let git = script(
        dir.path(),
        "git",
        &format!(
            "[ \"$#\" -eq 0 ] && exit 0\n[ \"$1\" = \"--version\" ] && {{ echo 'git version {git_version}'; exit 0; }}\nexec {} \"$@\"",
            real_git().display()
        ),
    );
    let cp = script(
        dir.path(),
        "cp",
        if cp_ok {
            "exit 0"
        } else {
            "echo 'cp: failed to clone: Operation not supported' >&2; exit 1"
        },
    );
    let coworktree = script(
        dir.path(),
        "git-coworktree",
        &format!(
            "[ \"$#\" -eq 0 ] && exit 0\necho \"$PWD|$*\" >> '{}'\nshift\nexec {} worktree add \"$@\"",
            record.display(),
            real_git().display()
        ),
    );
    FakeTools {
        dir,
        git,
        cp,
        coworktree,
        record,
    }
}

/// Absolute path of the real git, so fakes can delegate without recursing.
pub fn real_git() -> PathBuf {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|d| d.join("git"))
        .find(|p| p.is_file())
        .expect("git on PATH")
}

/// Calls the fake git-coworktree recorded, as (cwd, args).
pub fn coworktree_calls(f: &FakeTools) -> Vec<(String, String)> {
    std::fs::read_to_string(&f.record)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once('|'))
        .map(|(a, b)| (a.to_owned(), b.to_owned()))
        .collect()
}
