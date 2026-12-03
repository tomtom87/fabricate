#![cfg(unix)]
//! Greenfield: `repo.scaffold` lays out a clean new repo (layout, tests,
//! hooks, CI stub, rules) in an empty directory, commits it, and announces
//! `repo.scaffolded`, which goes through the same readiness audit. It
//! refuses anything that is not an empty directory. Temp dirs only.

mod common;
use common::*;

use fabricate_core::config::{Config, Stage};
use fabricate_core::event::Event;
use fabricate_core::readiness::{self, Autonomy};
use fabricate_core::scaffold;
use fabricate_core::worker;
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn cfg(dir: &Path, checkout: &Path) -> Config {
    Config::from_toml_str(&format!(
        r#"
[factory]
name = "scaffold"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[merge]
author_name = "Fabricate Bot"
author_email = "bot@example.com"

[[lanes]]
name = "readiness"
slots = 1
stage = "readiness"
"#,
        root = dir.display(),
        co = checkout.display()
    ))
    .unwrap()
}

fn job(kind: &str, payload: Value) -> Event {
    Event::new(kind, "test", payload).unwrap()
}

fn files(dir: &Path) -> Vec<String> {
    git(dir, &["ls-files"]).lines().map(str::to_owned).collect()
}

fn rig() -> (tempfile::TempDir, PathBuf, Config) {
    let d = tempfile::tempdir().unwrap();
    let co = d.path().join("new-repo");
    let c = cfg(d.path(), &co);
    (d, co, c)
}

#[test]
fn a_python_repo_is_scaffolded_cleanly_and_committed() {
    let (_d, co, cfg) = rig();
    let (kind, p) = worker::run_stage(
        &cfg,
        Stage::Readiness,
        &job(
            "repo.scaffold",
            json!({"language": "python", "name": "demo-app"}),
        ),
    )
    .unwrap();
    assert_eq!(kind, "repo.scaffolded");
    assert_eq!(p["language"], "python");
    let listed = files(&co);
    for want in [
        "README.md",
        "docs/RULES.md",
        "docs/LESSONS.md",
        "docs/ci/ci.yml",
        "docs/ci/README.md",
        "scripts/check.sh",
        ".githooks/pre-commit",
        ".fabricate/readiness.toml",
        "fabricate.toml.example",
        ".gitignore",
        "demo_app/__init__.py",
        "tests/__init__.py",
        "tests/test_demo_app.py",
        "specs/.gitkeep",
        "plans/.gitkeep",
    ] {
        assert!(
            listed.iter().any(|f| f == want),
            "missing {want} in {listed:?}"
        );
    }
    // One commit by the configured author; nothing left uncommitted.
    assert_eq!(git(&co, &["rev-list", "--count", "HEAD"]), "1");
    assert_eq!(
        git(&co, &["log", "-1", "--format=%an <%ae>"]),
        "Fabricate Bot <bot@example.com>"
    );
    assert_eq!(git(&co, &["status", "--porcelain"]), "");
    assert_eq!(p["commit"], git(&co, &["rev-parse", "HEAD"]).as_str());
    // Hooks are installed and executable; the rules are Fabricate's own.
    assert_eq!(git(&co, &["config", "core.hooksPath"]), ".githooks");
    for f in ["scripts/check.sh", ".githooks/pre-commit"] {
        assert_ne!(
            co.join(f).metadata().unwrap().permissions().mode() & 0o111,
            0,
            "{f}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(co.join("docs/RULES.md")).unwrap(),
        include_str!("../../../docs/RULES.md")
    );
    // The CI stub is a stub: not placed where a forge would run it.
    assert!(!co.join(".github").exists());
    assert!(std::fs::read_to_string(co.join("docs/ci/ci.yml"))
        .unwrap()
        .contains("scripts/check.sh"));
    // The example factory config has the coder test template and hooks.
    let ex = std::fs::read_to_string(co.join("fabricate.toml.example")).unwrap();
    assert!(
        ex.contains("[hooks]") && ex.contains("end_of_task") && ex.contains("[coder]"),
        "{ex}"
    );
}

#[test]
fn it_refuses_a_directory_that_is_not_empty_and_leaves_it_alone() {
    let (_d, co, cfg) = rig();
    std::fs::create_dir_all(&co).unwrap();
    std::fs::write(co.join("precious.txt"), "mine").unwrap();
    let err = scaffold::scaffold(
        &cfg,
        &job("repo.scaffold", json!({"language": "python", "name": "x"})),
    )
    .unwrap_err();
    assert!(err.contains("not empty"), "{err}");
    let names: Vec<_> = std::fs::read_dir(&co)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert_eq!(names, vec!["precious.txt"]);
    // An existing repo is refused the same way.
    let err = scaffold::scaffold(
        &cfg,
        &job("repo.scaffold", json!({"language": "rust", "name": "x"})),
    )
    .unwrap_err();
    assert!(err.contains("not empty"), "{err}");
}

#[test]
fn it_refuses_unknown_languages_bad_names_and_a_missing_checkout_setting() {
    let (_d, co, cfg) = rig();
    let e = scaffold::scaffold(
        &cfg,
        &job("repo.scaffold", json!({"language": "cobol", "name": "x"})),
    )
    .unwrap_err();
    assert!(
        e.contains("cobol") && e.contains("python") && e.contains("rust"),
        "{e}"
    );
    let e = scaffold::scaffold(
        &cfg,
        &job(
            "repo.scaffold",
            json!({"language": "python", "name": "Bad Name!"}),
        ),
    )
    .unwrap_err();
    assert!(e.contains("name"), "{e}");
    let e = scaffold::scaffold(&cfg, &job("repo.scaffold", json!({"name": "x"}))).unwrap_err();
    assert!(e.contains("language"), "{e}");
    assert!(!co.exists(), "nothing is created for a refused request");
    let no_repo = Config::from_toml_str("[factory]\nname=\"x\"\nstate_root=\"s\"\n").unwrap();
    let e = scaffold::scaffold(
        &no_repo,
        &job("repo.scaffold", json!({"language": "python", "name": "x"})),
    )
    .unwrap_err();
    assert!(e.contains("repo.checkout"), "{e}");
}

#[test]
fn a_scaffolded_python_repo_passes_its_own_readiness_audit() {
    let (_d, _co, cfg) = rig();
    assert!(matches!(readiness::autonomy(&cfg), Autonomy::Off { .. }));
    let (kind, _) = worker::run_stage(
        &cfg,
        Stage::Readiness,
        &job(
            "repo.scaffold",
            json!({"language": "python", "name": "demo"}),
        ),
    )
    .unwrap();
    assert_eq!(kind, "repo.scaffolded");
    // repo.scaffolded is the audit's trigger, routed by config.
    let (kind, p) =
        worker::run_stage(&cfg, Stage::Readiness, &job("repo.scaffolded", json!({}))).unwrap();
    assert_eq!(kind, "repo.ready", "{p}");
    assert_eq!(p["origin"], "scaffold");
    assert_eq!(p["language"], "python");
    assert_eq!(readiness::autonomy(&cfg), Autonomy::On);
}

#[test]
fn a_scaffolded_rust_repo_passes_its_own_readiness_audit() {
    let (_d, co, cfg) = rig();
    let (kind, p) = worker::run_stage(
        &cfg,
        Stage::Readiness,
        &job("repo.scaffold", json!({"language": "rust", "name": "demo"})),
    )
    .unwrap();
    assert_eq!(kind, "repo.scaffolded", "{p}");
    assert!(files(&co).iter().any(|f| f == "src/lib.rs"));
    assert!(files(&co).iter().any(|f| f == "tests/smoke.rs"));
    let (kind, p) =
        worker::run_stage(&cfg, Stage::Readiness, &job("repo.scaffolded", json!({}))).unwrap();
    assert_eq!(kind, "repo.ready", "{p}");
    assert_eq!(p["language"], "rust");
}

#[test]
fn the_scaffold_has_an_acceptance_test_that_fails_when_the_code_breaks() {
    // The audit's TDD probe is what proves it; this checks the report says so.
    let (_d, _co, cfg) = rig();
    worker::run_stage(
        &cfg,
        Stage::Readiness,
        &job(
            "repo.scaffold",
            json!({"language": "python", "name": "demo"}),
        ),
    )
    .unwrap();
    let (_, p) =
        worker::run_stage(&cfg, Stage::Readiness, &job("repo.scaffolded", json!({}))).unwrap();
    assert_eq!(p["tdd"]["sampled"], p["tdd"]["caught"]);
    assert!(p["tdd"]["sampled"].as_u64().unwrap() >= 1);
}
