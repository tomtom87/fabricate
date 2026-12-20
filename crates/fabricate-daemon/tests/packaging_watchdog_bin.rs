//! Spec s49b: the real `fabricate-watchdog` binary.
//!
//! Verifies that the `fabricate-watchdog` binary (a thin wrapper over the
//! daemon's shared watchdog command) behaves like `fabricated watchdog`:
//! `--help` names the binary, its report and exit code match
//! `fabricated ... watchdog` for the same config, and foreign subcommands
//! and unknown flags are rejected. It also checks that the release tooling
//! packages the binary into the tarball and installs it.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const FABRICATED: &str = env!("CARGO_BIN_EXE_fabricated");
const WATCHDOG: &str = env!("CARGO_BIN_EXE_fabricate-watchdog");

/// A minimal, valid factory config: just enough for the watchdog to run. An
/// empty factory has no active or pending orders, so the report carries no
/// time-dependent fields and the two entry points print byte-identical
/// output.
const MINIMAL_CONFIG: &str = "\
[factory]
name = \"wd-bin-test\"
state_root = \"root\"
";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn is_linux() -> bool {
    std::env::consts::OS == "linux"
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Run a program with the given args, capturing stdout and stderr, whatever
/// the exit status.
fn run_prog(bin: &str, args: &[&str]) -> Output {
    Command::new(bin)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap_or_else(|e| panic!("failed to spawn {bin}: {e}"))
}

/// Run `sh <args>` from the repo root and wait for it, whatever the exit
/// status.
fn run_sh<I, S>(args: I) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    let mut cmd = Command::new("sh");
    cmd.args(args);
    cmd.current_dir(repo_root());
    cmd.output().expect("failed to run sh")
}

/// A temp dir holding a `fabricate.toml` with [`MINIMAL_CONFIG`]; returns the
/// dir (kept alive) and the config path.
fn temp_config() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let cfg = dir.path().join("fabricate.toml");
    std::fs::write(&cfg, MINIMAL_CONFIG).expect("write config");
    (dir, cfg)
}

#[test]
fn watchdog_help_exits_zero_and_names_the_binary() {
    let out = run_prog(WATCHDOG, &["--help"]);
    assert!(out.status.success(), "--help failed: {}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains("fabricate-watchdog"),
        "--help stdout does not name the binary: {text}"
    );
}

#[test]
fn watchdog_binary_matches_fabricated_watchdog() {
    let (_dir, cfg) = temp_config();
    let cfg_s = cfg.to_str().unwrap();

    // Run sequentially: the watchdog takes a single-instance lock, and the
    // first run's report is the second run's "previous" (both see an empty
    // factory, so neither announces and the output is identical).
    let a = run_prog(FABRICATED, &["--config", cfg_s, "watchdog"]);
    let b = run_prog(WATCHDOG, &["--config", cfg_s]);

    assert_eq!(
        a.status.code(),
        b.status.code(),
        "exit codes differ: fabricated={:?} ({}), fabricate-watchdog={:?} ({})\n\
         fabricated stdout: {}\nfabricate-watchdog stdout: {}",
        a.status.code(),
        stderr(&a),
        b.status.code(),
        stderr(&b),
        stdout(&a),
        stdout(&b)
    );
    assert!(
        a.status.success(),
        "fabricated watchdog failed on an empty factory: {}",
        stderr(&a)
    );
    assert_eq!(
        stdout(&a),
        stdout(&b),
        "stdout differs between `fabricated watchdog` and `fabricate-watchdog`"
    );
}

#[test]
fn watchdog_binary_rejects_foreign_subcommands_and_unknown_flags() {
    let (_dir, cfg) = temp_config();
    let cfg_s = cfg.to_str().unwrap();

    // `emit` is a `fabricated` subcommand, not a watchdog flag.
    let out = run_prog(WATCHDOG, &["--config", cfg_s, "emit", "foo"]);
    assert!(
        !out.status.success(),
        "fabricate-watchdog accepted a foreign subcommand: {}",
        stdout(&out)
    );

    // An unknown flag is an error too.
    let out = run_prog(WATCHDOG, &["--config", cfg_s, "--bogus"]);
    assert!(
        !out.status.success(),
        "fabricate-watchdog accepted an unknown flag: {}",
        stdout(&out)
    );
}

#[test]
fn watchdog_binary_rejects_unknown_flag_without_a_config() {
    // In a directory without `fabricate.toml`, an unknown flag must fail
    // with an unknown-option/usage error, not a config load error.
    let dir = tempfile::tempdir().expect("tempdir");
    let out = Command::new(WATCHDOG)
        .arg("--bogus")
        .current_dir(dir.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("spawn fabricate-watchdog");
    assert!(
        !out.status.success(),
        "fabricate-watchdog --bogus succeeded: {}",
        stdout(&out)
    );
    let err = stderr(&out);
    assert!(
        err.contains("unknown option") || err.contains("usage"),
        "stderr does not mention the unknown option or usage: {err}"
    );
    assert!(
        !err.contains("cannot read") && !err.contains("No such file"),
        "stderr is a config load error, not an argument error: {err}"
    );
}

#[cfg(unix)]
#[test]
fn release_tarball_contains_watchdog_and_installs_it() {
    if !is_linux() {
        eprintln!("SKIP: the packaging scripts only support Linux");
        return;
    }
    let tmp = tempfile::tempdir().expect("tempdir");

    // cargo test built both binaries into the same dir; locate it via the
    // CARGO_BIN_EXE paths' parent.
    let bin_dir = Path::new(FABRICATED).parent().expect("bin dir");
    assert!(
        bin_dir.join("fabricate-watchdog").is_file(),
        "fabricate-watchdog was not built in {bin_dir:?}"
    );

    let out_dir = tmp.path().join("dist");
    let out = run_sh([
        "packaging/build-release-tarball.sh",
        "--bin-dir",
        bin_dir.to_str().unwrap(),
        "--out-dir",
        out_dir.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "build-release-tarball.sh failed: {}",
        stderr(&out)
    );

    let tarball = std::fs::read_dir(&out_dir)
        .expect("read out dir")
        .filter_map(Result::ok)
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|x| x == "gz"))
        .unwrap_or_else(|| panic!("no tarball in {out_dir:?}"));
    let top = tarball
        .file_name()
        .expect("tarball name")
        .to_str()
        .unwrap()
        .strip_suffix(".tar.gz")
        .expect("tarball suffix");

    // The tarball carries both binaries under fabricate-<v>-<target>/.
    let out = Command::new("tar")
        .args(["-tzf", tarball.to_str().unwrap()])
        .output()
        .expect("tar -tzf");
    assert!(out.status.success(), "tar -tzf failed: {}", stderr(&out));
    let listing = stdout(&out);
    for bin in ["fabricated", "fabricate-watchdog"] {
        assert!(
            listing.contains(&format!("{top}/{bin}")),
            "tarball missing {top}/{bin}:\n{listing}"
        );
    }

    // Install the tarball and check the watchdog binary runs.
    let prefix = tmp.path().join("p");
    let out = run_sh([
        "packaging/install.sh",
        "--from-archive",
        tarball.to_str().unwrap(),
        "--prefix",
        prefix.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "install.sh failed: {}", stderr(&out));

    for bin in ["fabricated", "fabricate-watchdog"] {
        assert!(
            prefix.join("bin").join(bin).is_file(),
            "{bin} was not installed"
        );
    }
    let wd = prefix.join("bin").join("fabricate-watchdog");
    let out = Command::new(&wd)
        .arg("--help")
        .output()
        .expect("installed fabricate-watchdog --help");
    assert!(
        out.status.success(),
        "installed --help failed: {}",
        stderr(&out)
    );
    assert!(
        stdout(&out).contains("fabricate-watchdog"),
        "installed --help does not name the binary: {}",
        stdout(&out)
    );
}
