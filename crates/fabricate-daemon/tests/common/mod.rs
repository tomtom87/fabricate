//! Shared helpers for flow scenarios that drive the real `fabricated`.
#![allow(dead_code)]

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::time::Duration;

pub const BIN: &str = env!("CARGO_BIN_EXE_fabricated");

pub fn factory(config: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("fabricate.toml");
    std::fs::write(&cfg, config).unwrap();
    (dir, cfg)
}

pub fn json(s: &str) -> serde_json::Value {
    serde_json::from_str(s.trim()).unwrap_or_else(|e| panic!("bad json {s:?}: {e}"))
}

/// Run `fabricated` to completion and require success.
pub fn run(cfg: &Path, args: &[&str]) -> String {
    let out = run_raw(cfg, args);
    assert!(
        out.status.success(),
        "fabricated {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// Spawn `fabricated` with the given args, working directory and extra
/// environment, and wait for it, whatever the exit status. A command that
/// has not finished after 30s is killed and the test fails: that bound is a
/// harness watchdog (it catches a command that blocks when it must not).
fn spawn_wait(cwd: Option<&Path>, env: &[(&str, &OsStr)], args: &[&str]) -> Output {
    let mut cmd = Command::new(BIN);
    if let Some(c) = cwd {
        cmd.current_dir(c);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    let child = cmd
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn fabricated");
    let (tx, rx) = mpsc::channel();
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(Duration::from_secs(30)) {
        Ok(out) => out.unwrap(),
        Err(_) => {
            let _ = Command::new("kill").arg("-9").arg(pid.to_string()).status();
            panic!("fabricated {args:?} blocked for 30s");
        }
    }
}

/// Run `fabricated` to completion, whatever the exit status.
pub fn run_raw(cfg: &Path, args: &[&str]) -> Output {
    let mut all: Vec<&str> = vec!["--config", cfg.to_str().unwrap()];
    all.extend_from_slice(args);
    spawn_wait(None, &[], &all)
}

/// Run `fabricated` from `cwd` with `FABRICATE_PROJECTS` set to `registry`,
/// whatever the exit status (the s31b project-registry scenarios).
pub fn run_projects(cwd: &Path, registry: &Path, args: &[&str]) -> Output {
    spawn_wait(
        Some(cwd),
        &[("FABRICATE_PROJECTS", registry.as_os_str())],
        args,
    )
}

/// Run `fabricated` from `cwd` with `FABRICATE_PROJECTS` set to `registry`
/// and `token_env` set to `token`, whatever the exit status (the s48a
/// remote scenarios, where the token value must reach the child).
pub fn run_remote(
    cwd: &Path,
    registry: &Path,
    token_env: &str,
    token: &str,
    args: &[&str],
) -> Output {
    spawn_wait(
        Some(cwd),
        &[
            ("FABRICATE_PROJECTS", registry.as_os_str()),
            (token_env, OsStr::new(token)),
        ],
        args,
    )
}

/// Run `fabricated mcp` with the given stdin lines and extra environment
/// and return the parsed stdout lines. Dropping stdin closes it: the
/// server must exit 0 at EOF. A server that has not finished after 30s is
/// killed, the way `run_raw` bounds a command that must not block.
pub fn mcp(cfg: &Path, env: &[(&str, &Path)], input: &[&str]) -> Vec<serde_json::Value> {
    let mut cmd = Command::new(BIN);
    cmd.arg("--config");
    cmd.arg(cfg);
    cmd.arg("mcp");
    cmd.stdin(Stdio::piped());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().expect("spawn fabricated mcp");
    {
        let mut stdin = child.stdin.take().expect("piped stdin");
        for line in input {
            stdin.write_all(line.as_bytes()).expect("write to stdin");
            stdin.write_all(b"\n").expect("write to stdin");
        }
        stdin.flush().expect("flush stdin");
    }
    let (tx, rx) = mpsc::channel();
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    let out = match rx.recv_timeout(Duration::from_secs(30)) {
        Ok(out) => out.expect("wait for the server"),
        Err(_) => {
            let _ = Command::new("kill").arg("-9").arg(pid.to_string()).status();
            panic!("fabricated mcp blocked for 30s");
        }
    };
    assert!(
        out.status.success(),
        "fabricated mcp failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .expect("stdout is utf-8")
        .lines()
        .map(json)
        .collect()
}

/// A Rust workspace at `dir/checkout`: crate alpha depends on crate beta,
/// and alpha has one file module, so the module graph has work to do.
pub fn rust_workspace(dir: &Path) {
    let co = dir.join("checkout");
    std::fs::create_dir_all(co.join("alpha/src")).unwrap();
    std::fs::create_dir_all(co.join("beta/src")).unwrap();
    std::fs::write(
        co.join("Cargo.toml"),
        "[workspace]\nmembers = [\"alpha\", \"beta\"]\nresolver = \"2\"\n",
    )
    .unwrap();
    std::fs::write(
        co.join("alpha/Cargo.toml"),
        "[package]\nname = \"alpha\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [dependencies]\nbeta = { path = \"../beta\" }\n",
    )
    .unwrap();
    std::fs::write(
        co.join("alpha/src/lib.rs"),
        "pub mod beta;\n\npub fn f() -> u32 {\n    beta::g() + 1\n}\n",
    )
    .unwrap();
    std::fs::write(
        co.join("alpha/src/beta.rs"),
        "pub fn g() -> u32 {\n    1\n}\n",
    )
    .unwrap();
    std::fs::write(
        co.join("beta/Cargo.toml"),
        "[package]\nname = \"beta\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(
        co.join("beta/src/lib.rs"),
        "pub fn h() -> u32 {\n    2\n}\n",
    )
    .unwrap();
}

pub fn emit(cfg: &Path, kind: &str) -> String {
    json(&run(cfg, &["emit", kind]))["event_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// Kills the daemon even if an assertion fails.
pub struct Daemon(pub Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A running daemon whose output lines can be waited on.
pub struct Running {
    pub daemon: Daemon,
    rx: mpsc::Receiver<String>,
}

impl Running {
    pub fn start(cfg: &Path) -> Self {
        Self::start_with(cfg, &["run"])
    }

    /// Start `fabricated` with any long-running command (`run`, `work L`).
    pub fn start_with(cfg: &Path, args: &[&str]) -> Self {
        let mut child = Command::new(BIN)
            .arg("--config")
            .arg(cfg)
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let daemon = Daemon(child);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if tx.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Running { daemon, rx }
    }

    pub fn pid(&self) -> u32 {
        self.daemon.0.id()
    }

    /// Wait for the next output line matching `pred`. The 20s bound is a
    /// harness watchdog, not part of the factory.
    pub fn next_where(&self, pred: &dyn Fn(&serde_json::Value) -> bool) -> serde_json::Value {
        loop {
            let line = json(
                &self
                    .rx
                    .recv_timeout(Duration::from_secs(20))
                    .expect("daemon went quiet"),
            );
            if pred(&line) {
                return line;
            }
        }
    }

    /// The next output line, blocking until the daemon prints it. No
    /// timeout: a daemon that stops printing while a line is expected is
    /// a bug the test must not paper over.
    pub fn next_line(&self) -> serde_json::Value {
        json(&self.rx.recv().expect("the daemon's stdout closed"))
    }
}

// ---- git and fake tools (unix) ----

#[cfg(unix)]
#[allow(unused_imports)]
pub use unix_tools::*;

#[cfg(unix)]
mod unix_tools {
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// Write an executable shell script and run it once, retrying while exec
    /// reports "text file busy" (another thread's fork can briefly hold the
    /// write handle). Scripts must be harmless with no arguments.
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

    /// A repo at `dir/checkout` with a README on `main`.
    pub fn init_repo(dir: &Path) -> PathBuf {
        let co = dir.join("checkout");
        std::fs::create_dir(&co).unwrap();
        git(&co, &["init", "-q", "-b", "main"]);
        std::fs::write(co.join("README"), "hello\n").unwrap();
        git(&co, &["add", "."]);
        git(&co, &["commit", "-q", "-m", "init"]);
        co
    }

    pub fn real_git() -> PathBuf {
        let path = std::env::var_os("PATH").unwrap_or_default();
        std::env::split_paths(&path)
            .map(|d| d.join("git"))
            .find(|p| p.is_file())
            .expect("git on PATH")
    }

    pub struct FakeTools {
        pub dir: tempfile::TempDir,
        pub git: PathBuf,
        pub cp: PathBuf,
        pub coworktree: PathBuf,
        pub record: PathBuf,
    }

    /// `git_version` is what the fake git reports; everything else runs the
    /// real git. `cp_ok` is whether the fake cp "can reflink". The fake
    /// git-coworktree records `cwd|args` per call, then runs `git worktree add`.
    pub fn fake_tools(git_version: &str, cp_ok: bool) -> FakeTools {
        let dir = tempfile::tempdir().unwrap();
        let record = dir.path().join("coworktree.calls");
        let real = real_git();
        let git = script(
            dir.path(),
            "git",
            &format!(
                "[ \"$#\" -eq 0 ] && exit 0\n[ \"$1\" = \"--version\" ] && {{ echo 'git version {git_version}'; exit 0; }}\nexec {} \"$@\"",
                real.display()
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
                "[ \"$#\" -eq 0 ] && exit 0\necho \"$PWD|$*\" >> '{}'\nexec {} worktree \"$@\"",
                record.display(),
                real.display()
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

    pub fn coworktree_calls(f: &FakeTools) -> Vec<String> {
        std::fs::read_to_string(&f.record)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}
