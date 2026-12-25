#![cfg(unix)]
//! GH-74 acceptance: `fabricated calibrate` runs the configured `[grill]`
//! reviewer once, blind, over the sealed calibration set (the default
//! `recipes/sbak-assurance/calibration.json`, relative to the working
//! directory, which is the checkout) and prints one JSON object with the
//! verdict lines and the score.

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use common::*;

/// The repo root; this crate lives in `crates/fabricate-daemon`.
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A reviewer that ignores the prompt on stdin and answers one verdict
/// line per fixture of the shipped set, in set order: three seeds called
/// back with their class, the fourth seed called clean, and the clean
/// fixture called clean.
fn reviewer(dir: &Path) -> PathBuf {
    script(
        dir,
        "reviewer.sh",
        "cat > /dev/null\necho 'fixture-001: assert-a-constant'\necho 'fixture-002: non-covering-test'\necho 'fixture-003: stub-passes-assembled'\necho 'fixture-004: clean'\necho 'fixture-005: clean'",
    )
}

#[test]
fn calibrate_prints_verdicts_and_score() {
    let dir = tempfile::TempDir::new().unwrap();
    let rev = reviewer(dir.path());
    let cfg = dir.path().join("fabricate.toml");
    std::fs::write(
        &cfg,
        format!(
            "[factory]\nname = \"calibrate\"\nstate_root = \"root\"\n\n[grill]\nreviewer = [\"{}\"]\n",
            rev.display()
        ),
    )
    .unwrap();

    // The default set is relative to the checkout, which is the working
    // directory: run from the repo root, no --set. The 30s bound is a
    // harness watchdog, like common::spawn_wait's.
    let mut cmd = Command::new(BIN);
    cmd.current_dir(repo_root())
        .arg("--config")
        .arg(&cfg)
        .arg("calibrate")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = cmd.spawn().expect("spawn fabricated calibrate");
    let pid = child.id();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    let out = match rx.recv_timeout(Duration::from_secs(30)) {
        Ok(out) => out.expect("wait for fabricated calibrate"),
        Err(_) => {
            let _ = Command::new("kill").arg("-9").arg(pid.to_string()).status();
            panic!("fabricated calibrate blocked for 30s");
        }
    };
    assert!(
        out.status.success(),
        "fabricated calibrate failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // One JSON object and nothing else on stdout.
    let stdout = String::from_utf8(out.stdout).expect("stdout is utf-8");
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 1, "one JSON object on stdout, got:\n{stdout}");
    let v = json(&stdout);

    // The verdict lines the reviewer gave, kept in set order.
    let got: Vec<&str> = v["verdicts"]
        .as_array()
        .expect("verdicts is an array")
        .iter()
        .map(|x| x.as_str().expect("a verdict line is a string"))
        .collect();
    assert_eq!(
        got,
        vec![
            "fixture-001: assert-a-constant",
            "fixture-002: non-covering-test",
            "fixture-003: stub-passes-assembled",
            "fixture-004: clean",
            "fixture-005: clean",
        ]
    );

    // The score of those verdicts against the shipped set: four seeds,
    // three caught, the seed called clean in missed, the clean fixture
    // clean, no false alarms, fnr 1/4.
    let s = &v["score"];
    assert_eq!(s["seeds"].as_u64(), Some(4));
    assert_eq!(s["caught"].as_u64(), Some(3));
    assert_eq!(
        s["missed"].as_array().map(|a| {
            a.iter()
                .map(|x| x.as_str().expect("a missed name is a string"))
                .collect::<Vec<_>>()
        }),
        Some(vec!["fixture-004"])
    );
    assert_eq!(s["clean"].as_u64(), Some(1));
    assert_eq!(s["false_alarms"].as_array().map(|a| a.len()), Some(0));
    assert!(
        (s["fnr"].as_f64().expect("fnr is a number") - 0.25).abs() < 1e-9,
        "fnr should be 1/4, got {}",
        s["fnr"]
    );
}

/// No `[grill] reviewer` in the config: non-zero exit, the error on stderr.
#[test]
fn calibrate_without_reviewer_fails() {
    let dir = tempfile::TempDir::new().unwrap();
    let cfg = dir.path().join("fabricate.toml");
    std::fs::write(
        &cfg,
        "[factory]\nname = \"calibrate\"\nstate_root = \"root\"\n",
    )
    .unwrap();

    let mut cmd = Command::new(BIN);
    cmd.current_dir(repo_root())
        .arg("--config")
        .arg(&cfg)
        .arg("calibrate")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = cmd.spawn().expect("spawn fabricated calibrate");
    let pid = child.id();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    let out = match rx.recv_timeout(Duration::from_secs(30)) {
        Ok(out) => out.expect("wait for fabricated calibrate"),
        Err(_) => {
            let _ = Command::new("kill").arg("-9").arg(pid.to_string()).status();
            panic!("fabricated calibrate blocked for 30s");
        }
    };
    assert!(
        !out.status.success(),
        "fabricated calibrate should fail without a `[grill] reviewer`: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stdout.is_empty(), "nothing on stdout");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("reviewer"),
        "the error names the missing reviewer: {stderr}"
    );
}
