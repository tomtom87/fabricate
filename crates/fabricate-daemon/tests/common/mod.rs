//! Shared helpers for flow scenarios that drive the real `fabricated`.
#![allow(dead_code)]

use std::io::{BufRead, BufReader};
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

/// Run `fabricated` to completion, whatever the exit status. A command that
/// has not finished after 30s is killed and the test fails: that bound is a
/// harness watchdog (it catches a command that blocks when it must not).
pub fn run_raw(cfg: &Path, args: &[&str]) -> Output {
    let child = Command::new(BIN)
        .arg("--config")
        .arg(cfg)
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
        let mut child = Command::new(BIN)
            .arg("--config")
            .arg(cfg)
            .arg("run")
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
}
