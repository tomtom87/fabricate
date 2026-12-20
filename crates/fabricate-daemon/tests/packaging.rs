//! Spec s49: packaging and distribution config.
//!
//! Verifies that the release tooling under `packaging/` is syntactically
//! valid POSIX sh, that `install.sh --dry-run` is side-effect free, that
//! `build-release-tarball.sh` and `install.sh` round-trip a tarball with
//! sha256 verification (and reject a wrong checksum), and that the tauri
//! bundle config, the Homebrew template, and the binstall metadata carry
//! the expected values. Nothing is published: these tests only exercise
//! local files and temp dirs.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn is_linux() -> bool {
    std::env::consts::OS == "linux"
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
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

/// True when the program can be spawned (used to detect an optional dash).
fn has_program(name: &str) -> bool {
    Command::new(name).arg("--version").output().is_ok()
}

/// First whitespace-separated field of a sha256 sidecar file.
fn first_field(content: &str) -> String {
    content
        .split_whitespace()
        .next()
        .expect("empty checksum file")
        .to_owned()
}

/// Write an executable dummy shell script named after `name`.
#[cfg(unix)]
fn write_dummy_bin(path: &Path, name: &str) {
    std::fs::write(path, format!("#!/bin/sh\necho {name}\n")).expect("write dummy bin");
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
        .expect("chmod dummy bin");
}

/// Build a release tarball for version 0.1.0 from dummy binaries in `tmp`
/// and return (tarball path, sha256 hex from the .sha256 sidecar file).
#[cfg(unix)]
fn build_test_tarball(tmp: &Path) -> (PathBuf, String) {
    let bindir = tmp.join("bin");
    std::fs::create_dir_all(&bindir).expect("create bin dir");
    write_dummy_bin(&bindir.join("fabricated"), "fabricated");
    write_dummy_bin(&bindir.join("fabricate-watchdog"), "fabricate-watchdog");

    let out_dir = tmp.join("dist");
    let out = run_sh([
        "packaging/build-release-tarball.sh",
        "--bin-dir",
        bindir.to_str().unwrap(),
        "--version",
        "0.1.0",
        "--target",
        "x86_64-unknown-linux-gnu",
        "--out-dir",
        out_dir.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "build-release-tarball.sh failed: {}",
        stderr(&out)
    );

    let tarball = out_dir.join("fabricate-0.1.0-x86_64-unknown-linux-gnu.tar.gz");
    let sha_file = tarball.with_file_name("fabricate-0.1.0-x86_64-unknown-linux-gnu.tar.gz.sha256");
    assert!(tarball.is_file(), "tarball missing: {tarball:?}");
    assert!(sha_file.is_file(), "sha256 file missing: {sha_file:?}");
    let printed = stdout(&out);
    assert!(
        printed.contains(tarball.to_str().unwrap()),
        "tarball path not printed: {printed}"
    );
    let hex = first_field(&std::fs::read_to_string(&sha_file).expect("read .sha256 file"));
    (tarball, hex)
}

#[cfg(unix)]
#[test]
fn packaging_scripts_pass_shell_syntax_checks() {
    for script in ["packaging/install.sh", "packaging/build-release-tarball.sh"] {
        let out = run_sh(["-n", script]);
        assert!(
            out.status.success(),
            "sh -n {script} failed: {}",
            stderr(&out)
        );
        if has_program("dash") {
            let out = Command::new("dash")
                .args(["-n", script])
                .current_dir(repo_root())
                .output()
                .expect("failed to run dash");
            assert!(
                out.status.success(),
                "dash -n {script} failed: {}",
                stderr(&out)
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn install_dry_run_is_side_effect_free() {
    if !is_linux() {
        eprintln!("SKIP: install.sh only supports Linux");
        return;
    }
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    let cwd = tmp.path().join("cwd");
    std::fs::create_dir_all(&home).expect("home dir");
    std::fs::create_dir_all(&cwd).expect("cwd dir");
    let prefix = tmp.path().join("prefix");

    let script = repo_root().join("packaging/install.sh");
    let out = Command::new("sh")
        .args([
            script.to_str().unwrap(),
            "--dry-run",
            "--version",
            "0.1.0",
            "--prefix",
            prefix.to_str().unwrap(),
        ])
        .current_dir(&cwd)
        .env("HOME", &home)
        .output()
        .expect("run install.sh --dry-run");
    assert!(out.status.success(), "dry-run failed: {}", stderr(&out));

    let out_text = stdout(&out);
    for needle in [
        "0.1.0",
        "fabricate-0.1.0-",
        ".tar.gz",
        &format!("{}/bin/fabricated", prefix.display()),
    ] {
        assert!(
            out_text.contains(needle),
            "dry-run stdout missing {needle:?}: {out_text}"
        );
    }
    assert!(!prefix.exists(), "dry-run created the prefix dir");
    let written: Vec<_> = std::fs::read_dir(&cwd).expect("read cwd").collect();
    assert!(written.is_empty(), "dry-run wrote into cwd");
}

#[cfg(unix)]
#[test]
fn install_dry_run_strips_leading_v_from_version() {
    if !is_linux() {
        eprintln!("SKIP: install.sh only supports Linux");
        return;
    }
    let out = run_sh(["packaging/install.sh", "--version", "v0.2.0", "--dry-run"]);
    assert!(
        out.status.success(),
        "install.sh --version v0.2.0 --dry-run failed: {}",
        stderr(&out)
    );
    let text = stdout(&out);
    assert!(
        text.contains("/v0.2.0/fabricate-0.2.0-"),
        "release URL does not use the stripped version: {text}"
    );
    assert!(
        !text.contains("vv0.2.0"),
        "release URL doubled the version prefix: {text}"
    );

    // An empty version ("" or a bare "v") is rejected with exit 2.
    for v in ["", "v"] {
        let out = run_sh(["packaging/install.sh", "--version", v, "--dry-run"]);
        assert_eq!(
            out.status.code(),
            Some(2),
            "install.sh --version {v:?} --dry-run should exit 2: {}",
            stderr(&out)
        );
    }
}

#[cfg(unix)]
#[test]
fn install_rejects_empty_prefix() {
    if !is_linux() {
        eprintln!("SKIP: install.sh only supports Linux");
        return;
    }
    let out = run_sh(["packaging/install.sh", "--prefix", "", "--dry-run"]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "install.sh --prefix \"\" --dry-run should exit 2: {}",
        stderr(&out)
    );
}

#[cfg(unix)]
#[test]
fn install_reinstalls_over_existing_binaries_without_stray_tmp_files() {
    if !is_linux() {
        eprintln!("SKIP: install.sh only supports Linux");
        return;
    }
    let tmp = tempfile::tempdir().expect("tempdir");
    let (tarball, hex) = build_test_tarball(tmp.path());

    let prefix = tmp.path().join("p");
    // Install twice: the second run goes over the existing binaries.
    for run in 1..=2 {
        let out = run_sh([
            "packaging/install.sh",
            "--from-archive",
            tarball.to_str().unwrap(),
            "--sha256",
            hex.as_str(),
            "--prefix",
            prefix.to_str().unwrap(),
        ]);
        assert!(
            out.status.success(),
            "install.sh run {run} failed: {}",
            stderr(&out)
        );
    }

    for name in ["fabricated", "fabricate-watchdog"] {
        assert!(
            prefix.join("bin").join(name).is_file(),
            "{name} missing after reinstall"
        );
    }
    let bin_dir = prefix.join("bin");
    let stray: Vec<String> = std::fs::read_dir(&bin_dir)
        .expect("read bin dir")
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".tmp"))
        .collect();
    assert!(
        stray.is_empty(),
        "stray temp files in {}: {stray:?}",
        bin_dir.display()
    );
}

#[cfg(unix)]
#[test]
fn build_and_install_roundtrip() {
    if !is_linux() {
        eprintln!("SKIP: install.sh only supports Linux");
        return;
    }
    let tmp = tempfile::tempdir().expect("tempdir");
    let (tarball, hex) = build_test_tarball(tmp.path());

    let prefix = tmp.path().join("p");
    let out = run_sh([
        "packaging/install.sh",
        "--from-archive",
        tarball.to_str().unwrap(),
        "--sha256",
        hex.as_str(),
        "--prefix",
        prefix.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "install.sh failed: {}", stderr(&out));

    use std::os::unix::fs::PermissionsExt;
    for name in ["fabricated", "fabricate-watchdog"] {
        let bin = prefix.join("bin").join(name);
        assert!(bin.is_file(), "{name} missing in prefix/bin");
        let mode = std::fs::metadata(&bin)
            .expect("stat installed bin")
            .permissions()
            .mode();
        assert!(mode & 0o111 != 0, "{name} is not executable");
    }
}

#[cfg(unix)]
#[test]
fn install_rejects_wrong_checksum() {
    if !is_linux() {
        eprintln!("SKIP: install.sh only supports Linux");
        return;
    }
    let tmp = tempfile::tempdir().expect("tempdir");
    let (tarball, _) = build_test_tarball(tmp.path());

    let prefix = tmp.path().join("bad");
    let out = run_sh([
        "packaging/install.sh",
        "--from-archive",
        tarball.to_str().unwrap(),
        "--sha256",
        &"0".repeat(64),
        "--prefix",
        prefix.to_str().unwrap(),
    ]);
    assert!(
        !out.status.success(),
        "install.sh accepted a wrong checksum"
    );
    assert!(
        !prefix.join("bin").join("fabricated").exists(),
        "binaries installed despite checksum mismatch"
    );
}

#[cfg(unix)]
#[test]
fn install_rejects_unsupported_arch() {
    if !is_linux() {
        eprintln!("SKIP: install.sh only supports Linux");
        return;
    }
    // A uname shim on PATH reports an architecture install.sh does not map.
    let tmp = tempfile::tempdir().expect("tempdir");
    let shim = tmp.path().join("uname");
    std::fs::write(
        &shim,
        "#!/bin/sh\ncase \"$1\" in\n  -s) printf 'Linux\\n' ;;\n  *) printf 'riscv64\\n' ;;\nesac\n",
    )
    .expect("write uname shim");
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).expect("chmod shim");

    let path = format!(
        "{}:{}",
        tmp.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out = Command::new("sh")
        .args(["packaging/install.sh", "--dry-run"])
        .current_dir(repo_root())
        .env("PATH", path)
        .output()
        .expect("run install.sh with uname shim");
    assert!(
        !out.status.success(),
        "install.sh accepted an unsupported arch"
    );
    assert!(
        stderr(&out).contains("unsupported architecture"),
        "missing arch error: {}",
        stderr(&out)
    );
}

#[test]
fn tauri_bundle_config_is_distribution_ready() {
    let conf = std::fs::read_to_string(repo_root().join("apps/desktop/src-tauri/tauri.conf.json"))
        .expect("read tauri.conf.json");
    let v: serde_json::Value = serde_json::from_str(&conf).expect("tauri.conf.json is valid JSON");
    let bundle = v
        .get("bundle")
        .expect("bundle key")
        .as_object()
        .expect("bundle is an object");
    assert_eq!(
        bundle.get("active").and_then(|a| a.as_bool()),
        Some(true),
        "bundle.active must be true"
    );
    let targets = bundle
        .get("targets")
        .and_then(|t| t.as_array())
        .expect("bundle.targets is an array");
    for t in ["deb", "rpm", "appimage"] {
        assert!(
            targets.iter().any(|x| x.as_str() == Some(t)),
            "bundle.targets missing {t}"
        );
    }
    assert_eq!(bundle.get("license").and_then(|l| l.as_str()), Some("MIT"));
    assert_eq!(
        bundle.get("category").and_then(|c| c.as_str()),
        Some("DeveloperTool")
    );
}

#[test]
fn homebrew_template_has_expected_markers() {
    let tmpl = std::fs::read_to_string(repo_root().join("packaging/homebrew/fabricate.rb.tmpl"))
        .expect("read homebrew template");
    for needle in [
        "class Fabricate < Formula",
        "license \"MIT\"",
        "{{VERSION}}",
        "{{URL_ARM64}}",
        "{{SHA256_ARM64}}",
        "{{URL_X86_64}}",
        "{{SHA256_X86_64}}",
        "bin.install \"fabricated\"",
        "bin.install \"fabricate-watchdog\"",
        "test do",
        "fabricated --help",
    ] {
        assert!(tmpl.contains(needle), "template missing {needle:?}");
    }
}

#[test]
fn daemon_cargo_toml_has_binstall_metadata() {
    let toml = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"))
        .expect("read fabricate-daemon Cargo.toml");
    assert!(toml.contains("[package.metadata.binstall]"));
    assert!(toml.contains("fabricate-{ version }-{ target }.tar.gz"));
}
