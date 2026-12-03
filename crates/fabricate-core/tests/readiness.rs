#![cfg(unix)]
//! The repo readiness gate: detect the language and tools, audit an
//! existing repo (build, tests, lint, smoke, benchmarks, TDD audit), write
//! the report to state, announce `repo.ready` or `repo.not_ready`, and keep
//! autonomy off until it is ready. Fixture repos in temp dirs only.

mod common;
use common::*;

use fabricate_core::config::{Config, ReadinessConfig, Stage};
use fabricate_core::dispatcher::Dispatcher;
use fabricate_core::event::Event;
use fabricate_core::readiness::{self, Autonomy, ReadinessReader, Verdict};
use fabricate_core::worker;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

fn write(root: &Path, files: &[(&str, &str)]) {
    for (rel, text) in files {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
}

/// A git repo at `dir/repo` holding `files`, committed.
fn repo(dir: &Path, files: &[(&str, &str)]) -> PathBuf {
    let co = dir.join("repo");
    std::fs::create_dir_all(&co).unwrap();
    git(&co, &["init", "-q", "-b", "main"]);
    write(&co, files);
    git(&co, &["add", "."]);
    git(&co, &["commit", "-q", "-m", "fixture"]);
    co
}

const LINT: &str = "lint = [\"python3\", \"-m\", \"compileall\", \"-q\", \"app\", \"tests\"]\n";

/// A small, healthy Python project: unittest tests, an orphan module only
/// when asked for.
fn good_py() -> Vec<(&'static str, &'static str)> {
    vec![
        ("app/__init__.py", "def add(a, b):\n    return a + b\n"),
        ("app/util.py", "def double(x):\n    return x * 2\n"),
        ("tests/__init__.py", ""),
        (
            "tests/test_app.py",
            "import unittest\nfrom app import add\nfrom app.util import double\n\n\
             class T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add(2, 3), 5)\n\
             \n    def test_double(self):\n        self.assertEqual(double(4), 8)\n",
        ),
        (".fabricate/readiness.toml", LINT),
    ]
}

fn cfg(dir: &Path, checkout: &Path, readiness: &str) -> Config {
    let toml = format!(
        r#"
[factory]
name = "ready"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[readiness]
{readiness}

[merge]
author_name = "Fabricate Bot"
author_email = "bot@example.com"

[[lanes]]
name = "readiness"
slots = 1
stage = "readiness"

[[lanes]]
name = "coder"
slots = 1
stage = "code"

[[lanes]]
name = "merge"
slots = 1
stage = "merge"

[[lanes]]
name = "operator"
slots = 1

[[routes]]
kind = "repo.audit"
lane = "readiness"

[[routes]]
kind = "repo.scaffold"
lane = "readiness"

[[routes]]
kind = "repo.scaffolded"
lane = "readiness"

[[routes]]
kind = "repo.ready"
lane = "operator"

[[routes]]
kind = "repo.not_ready"
lane = "operator"
"#,
        root = dir.display(),
        co = checkout.display(),
    );
    Config::from_toml_str(&toml).unwrap()
}

fn audit(cfg: &Config) -> fabricate_core::readiness::Report {
    readiness::audit(cfg, "existing", "evt-1").unwrap()
}

fn has(r: &fabricate_core::readiness::Report, text: &str) -> bool {
    r.reasons.iter().any(|x| x.contains(text))
}

fn rc(toml: &str) -> ReadinessConfig {
    let c = Config::from_toml_str(&format!(
        "[factory]\nname=\"x\"\nstate_root=\"s\"\n[readiness]\n{toml}"
    ))
    .unwrap();
    c.readiness
}

// ---- detection -------------------------------------------------------

fn cmd(v: &[&str]) -> Option<Vec<String>> {
    Some(v.iter().map(|s| s.to_string()).collect())
}

#[test]
fn rust_is_detected_with_cargo_defaults_and_clippy_only_when_configured() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), &[("Cargo.toml", "[package]\nname=\"x\"\n")]);
    let det = readiness::detect(d.path(), &rc(""));
    assert_eq!(
        (det.language.as_deref(), det.tool.as_str()),
        (Some("rust"), "cargo")
    );
    assert_eq!(
        det.commands.build,
        cmd(&["cargo", "build", "--all-targets", "-q"])
    );
    assert_eq!(det.commands.test, cmd(&["cargo", "test", "-q"]));
    assert_eq!(det.commands.lint, None);
    write(d.path(), &[("clippy.toml", "")]);
    let det = readiness::detect(d.path(), &rc(""));
    assert_eq!(
        det.commands.lint,
        cmd(&[
            "cargo",
            "clippy",
            "-q",
            "--all-targets",
            "--",
            "-D",
            "warnings"
        ])
    );
}

#[test]
fn node_uses_package_scripts_and_the_lockfile_manager() {
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        &[
            (
                "package.json",
                r#"{"scripts":{"build":"tsc","test":"jest","lint":"eslint ."}}"#,
            ),
            ("pnpm-lock.yaml", ""),
        ],
    );
    let det = readiness::detect(d.path(), &rc(""));
    assert_eq!(
        (det.language.as_deref(), det.tool.as_str()),
        (Some("node"), "pnpm")
    );
    assert_eq!(det.commands.build, cmd(&["pnpm", "run", "build"]));
    assert_eq!(det.commands.test, cmd(&["pnpm", "test"]));
    assert_eq!(det.commands.lint, cmd(&["pnpm", "run", "lint"]));
    // npm's placeholder test script is not a test command.
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        &[(
            "package.json",
            r#"{"scripts":{"test":"echo \"Error: no test specified\" && exit 1"}}"#,
        )],
    );
    let det = readiness::detect(d.path(), &rc(""));
    assert_eq!(det.tool, "npm");
    assert_eq!(det.commands.test, None);
}

#[test]
fn python_picks_pytest_or_unittest_and_finds_ruff_or_flake8() {
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        &[
            ("pyproject.toml", "[project]\nname=\"x\"\n"),
            ("tests/test_a.py", ""),
        ],
    );
    let det = readiness::detect(d.path(), &rc(""));
    assert_eq!(det.language.as_deref(), Some("python"));
    assert_eq!(
        det.commands.test,
        cmd(&["python3", "-m", "unittest", "discover", "-s", "tests", "-t", "."])
    );
    assert_eq!(det.commands.lint, None);
    write(d.path(), &[("pytest.ini", ""), ("ruff.toml", "")]);
    let det = readiness::detect(d.path(), &rc(""));
    assert_eq!(det.commands.test, cmd(&["python3", "-m", "pytest", "-q"]));
    assert_eq!(det.commands.lint, cmd(&["ruff", "check", "."]));
    let d = tempfile::tempdir().unwrap();
    write(d.path(), &[("setup.py", ""), (".flake8", "")]);
    assert_eq!(
        readiness::detect(d.path(), &rc("")).commands.lint,
        cmd(&["flake8"])
    );
}

#[test]
fn go_and_make_are_detected() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), &[("go.mod", "module x\n")]);
    let det = readiness::detect(d.path(), &rc(""));
    assert_eq!(
        (det.language.as_deref(), det.tool.as_str()),
        (Some("go"), "go")
    );
    assert_eq!(det.commands.test, cmd(&["go", "test", "./..."]));
    assert_eq!(det.commands.lint, cmd(&["go", "vet", "./..."]));
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        &[("Makefile", "build:\n\ttrue\ntest:\n\ttrue\nlint:\n\ttrue\n")],
    );
    let det = readiness::detect(d.path(), &rc(""));
    assert_eq!(
        (det.language.as_deref(), det.tool.as_str()),
        (Some("make"), "make")
    );
    assert_eq!(det.commands.test, cmd(&["make", "test"]));
    assert_eq!(det.commands.build, cmd(&["make", "build"]));
    assert_eq!(det.commands.lint, cmd(&["make", "lint"]));
}

#[test]
fn a_repo_with_several_markers_has_one_primary_language_and_lists_the_rest() {
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        &[("Cargo.toml", ""), ("package.json", "{}"), ("go.mod", "")],
    );
    let det = readiness::detect(d.path(), &rc(""));
    assert_eq!(det.language.as_deref(), Some("rust"));
    assert_eq!(det.also, vec!["go", "node"]);
}

#[test]
fn an_unrecognised_repo_has_no_language_and_no_commands() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), &[("README.md", "hi")]);
    let det = readiness::detect(d.path(), &rc(""));
    assert_eq!(det.language, None);
    assert_eq!(det.commands.test, None);
}

#[test]
fn commands_come_from_the_factory_config_then_the_repo_then_detection() {
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        &[
            ("Cargo.toml", ""),
            (
                ".fabricate/readiness.toml",
                "test = [\"repo-test\"]\nlint = [\"repo-lint\"]\n",
            ),
        ],
    );
    let det = readiness::detect(
        d.path(),
        &rc("test = [\"factory-test\"]\nsmoke = [[\"a\", \"b\"]]"),
    );
    assert_eq!(det.commands.test, cmd(&["factory-test"]));
    assert_eq!(det.commands.lint, cmd(&["repo-lint"]));
    assert_eq!(
        det.commands.build,
        cmd(&["cargo", "build", "--all-targets", "-q"])
    );
    assert_eq!(
        det.commands.smoke,
        vec![vec!["a".to_string(), "b".to_string()]]
    );
    // The language can be named too.
    let det = readiness::detect(d.path(), &rc("language = \"go\""));
    assert_eq!(det.language.as_deref(), Some("go"));
}

#[test]
fn tests_are_found_by_convention_and_vendored_dirs_are_ignored() {
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        &[
            (
                "tests/test_a.py",
                "def test_one(): pass\ndef test_two(): pass\n",
            ),
            ("src/lib.rs", "#[test]\nfn a() {}\n#[test]\nfn b() {}\n"),
            ("pkg/x_test.go", "func TestX(t *testing.T) {}\n"),
            ("web/a.test.ts", "it('a', () => {})\ntest('b', () => {})\n"),
            (
                "node_modules/dep/tests/test_dep.py",
                "def test_dep(): pass\n",
            ),
            ("target/debug/x_test.rs", "#[test]\nfn t() {}\n"),
        ],
    );
    let t = readiness::find_tests(d.path());
    assert_eq!(t.files, 3);
    assert_eq!(t.functions, 2 + 2 + 1 + 2);
}

// ---- benchmarks ------------------------------------------------------

#[test]
fn a_run_is_measured_in_milliseconds_without_waiting_for_anything() {
    let (v, ms) = fabricate_core::bench::measure(|| 7);
    assert_eq!(v, 7);
    assert!(ms < 5_000);
}

// ---- the audit -------------------------------------------------------

#[test]
fn a_healthy_repo_is_ready_with_a_full_report() {
    let d = tempfile::tempdir().unwrap();
    let co = repo(d.path(), &good_py());
    let r = audit(&cfg(d.path(), &co, ""));
    assert_eq!(r.verdict, Verdict::Ready, "{:?}", r.reasons);
    assert!(r.reasons.is_empty());
    assert_eq!(r.language.as_deref(), Some("python"));
    assert_eq!(r.origin, "existing");
    assert_eq!(
        r.head.as_deref(),
        Some(git(&co, &["rev-parse", "HEAD"]).as_str())
    );
    assert_eq!((r.tests.files, r.tests.functions), (1, 2));
    // Every step ran and was timed.
    let names: Vec<&str> = r.steps.iter().map(|s| s.name.as_str()).collect();
    assert!(names.starts_with(&["build", "test", "lint"]), "{names:?}");
    assert!(r.steps.iter().all(|s| s.ok), "{:?}", r.steps);
    assert!(r.benchmarks.build_ms.is_some() && r.benchmarks.test_ms.is_some());
    assert!(r.benchmarks.lint_ms.is_some());
    // The TDD audit: tests exist, run green, and break when code breaks.
    assert!(r.tdd.has_tests && r.tdd.runs);
    assert_eq!((r.tdd.sampled, r.tdd.caught), (2, 2));
    assert!(r.tdd.probes.iter().all(|p| p.caught));
}

#[test]
fn code_that_no_test_exercises_is_reported_and_blocks_below_the_required_share() {
    let d = tempfile::tempdir().unwrap();
    let mut files = good_py();
    files.push((
        "app/orphan.py",
        "def never_called():\n    return 'untested'\n# padding padding padding padding padding\n",
    ));
    let co = repo(d.path(), &files);
    let r = audit(&cfg(d.path(), &co, ""));
    // 2 of 3 caught: over the default 50%, ready, but the gap is reported.
    assert_eq!(r.verdict, Verdict::Ready, "{:?}", r.reasons);
    assert_eq!((r.tdd.sampled, r.tdd.caught), (3, 2));
    let orphan = r
        .tdd
        .probes
        .iter()
        .find(|p| p.file == "app/orphan.py")
        .unwrap();
    assert!(!orphan.caught);
    assert!(
        r.notes.iter().any(|n| n.contains("app/orphan.py")),
        "{:?}",
        r.notes
    );
    // Asking for all of them makes it not ready, with the file named.
    let r = audit(&cfg(d.path(), &co, "min_caught_percent = 100"));
    assert_eq!(r.verdict, Verdict::NotReady);
    assert!(has(&r, "tests do not catch"), "{:?}", r.reasons);
    assert!(has(&r, "app/orphan.py"), "{:?}", r.reasons);
}

#[test]
fn a_repo_without_tests_is_not_ready() {
    let d = tempfile::tempdir().unwrap();
    let co = repo(
        d.path(),
        &[
            ("app/__init__.py", "x = 1\n"),
            (".fabricate/readiness.toml", LINT),
        ],
    );
    let r = audit(&cfg(d.path(), &co, ""));
    assert_eq!(r.verdict, Verdict::NotReady);
    assert!(has(&r, "no tests"), "{:?}", r.reasons);
    assert!(!r.tdd.has_tests);
}

#[test]
fn failing_tests_are_not_ready_and_keep_their_output() {
    let d = tempfile::tempdir().unwrap();
    let mut files = good_py();
    files[0] = ("app/__init__.py", "def add(a, b):\n    return a - b\n");
    let co = repo(d.path(), &files);
    let r = audit(&cfg(d.path(), &co, ""));
    assert_eq!(r.verdict, Verdict::NotReady);
    assert!(has(&r, "tests fail"), "{:?}", r.reasons);
    let t = r.steps.iter().find(|s| s.name == "test").unwrap();
    assert!(!t.ok);
    assert!(
        t.tail.as_deref().unwrap().contains("AssertionError"),
        "{t:?}"
    );
    assert!(!r.tdd.runs);
}

#[test]
fn a_build_that_fails_is_not_ready() {
    let d = tempfile::tempdir().unwrap();
    let mut files = good_py();
    files.push(("app/broken.py", "def (:\n"));
    let co = repo(d.path(), &files);
    let r = audit(&cfg(d.path(), &co, ""));
    assert_eq!(r.verdict, Verdict::NotReady);
    assert!(has(&r, "build fails"), "{:?}", r.reasons);
}

#[test]
fn a_missing_lint_blocks_unless_it_is_not_required() {
    let d = tempfile::tempdir().unwrap();
    let mut files = good_py();
    files.pop();
    let co = repo(d.path(), &files);
    let r = audit(&cfg(d.path(), &co, ""));
    assert_eq!(r.verdict, Verdict::NotReady);
    assert!(has(&r, "no lint"), "{:?}", r.reasons);
    let r = audit(&cfg(d.path(), &co, "require_lint = false"));
    assert_eq!(r.verdict, Verdict::Ready, "{:?}", r.reasons);
    assert!(
        r.notes.iter().any(|n| n.contains("no lint")),
        "{:?}",
        r.notes
    );
}

#[test]
fn a_lint_that_fails_is_not_ready() {
    let d = tempfile::tempdir().unwrap();
    let co = repo(d.path(), &good_py());
    let r = audit(&cfg(
        d.path(),
        &co,
        "lint = [\"sh\", \"-c\", \"echo style problem; exit 1\"]",
    ));
    assert_eq!(r.verdict, Verdict::NotReady);
    assert!(has(&r, "lint fails"), "{:?}", r.reasons);
    let l = r.steps.iter().find(|s| s.name == "lint").unwrap();
    assert!(l.tail.as_deref().unwrap().contains("style problem"));
}

#[test]
fn smoke_commands_run_and_a_failing_one_is_not_ready() {
    let d = tempfile::tempdir().unwrap();
    let mut files = good_py();
    files.push((
        "run.sh",
        "#!/bin/sh\npython3 -c 'from app import add; print(add(1, 1))'\n",
    ));
    let co = repo(d.path(), &files);
    let r = audit(&cfg(
        d.path(),
        &co,
        "smoke = [[\"sh\", \"run.sh\"], [\"sh\", \"-c\", \"exit 0\"]]",
    ));
    assert_eq!(r.verdict, Verdict::Ready, "{:?}", r.reasons);
    let smokes: Vec<&str> = r
        .steps
        .iter()
        .filter(|s| s.name.starts_with("smoke"))
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(smokes, vec!["smoke:1", "smoke:2"]);
    let r = audit(&cfg(
        d.path(),
        &co,
        "smoke = [[\"sh\", \"-c\", \"echo cannot start; exit 3\"]]",
    ));
    assert_eq!(r.verdict, Verdict::NotReady);
    assert!(has(&r, "smoke"), "{:?}", r.reasons);
}

#[test]
fn an_unrecognised_repo_with_no_configured_commands_is_not_ready() {
    let d = tempfile::tempdir().unwrap();
    let co = repo(d.path(), &[("README.md", "hello\n")]);
    let r = audit(&cfg(d.path(), &co, ""));
    assert_eq!(r.verdict, Verdict::NotReady);
    assert!(has(&r, "no test command"), "{:?}", r.reasons);
}

#[test]
fn uncommitted_changes_are_noted_and_not_audited() {
    let d = tempfile::tempdir().unwrap();
    let co = repo(d.path(), &good_py());
    std::fs::write(co.join("app/__init__.py"), "def add(a, b):\n    return 0\n").unwrap();
    let r = audit(&cfg(d.path(), &co, ""));
    // It audited HEAD, where add is right.
    assert_eq!(r.verdict, Verdict::Ready, "{:?}", r.reasons);
    assert!(
        r.notes.iter().any(|n| n.contains("uncommitted")),
        "{:?}",
        r.notes
    );
}

#[test]
fn a_repo_with_no_commits_or_not_a_repo_is_not_ready() {
    let d = tempfile::tempdir().unwrap();
    let co = d.path().join("repo");
    std::fs::create_dir(&co).unwrap();
    let r = audit(&cfg(d.path(), &co, ""));
    assert!(has(&r, "not a git repository"), "{:?}", r.reasons);
    git(&co, &["init", "-q", "-b", "main"]);
    let r = audit(&cfg(d.path(), &co, ""));
    assert!(has(&r, "no commits"), "{:?}", r.reasons);
    let r = audit(&cfg(d.path(), &d.path().join("missing"), ""));
    assert!(has(&r, "does not exist"), "{:?}", r.reasons);
}

/// Every file under `dir` with its content, to prove nothing changed.
fn tree(dir: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(base: &Path, d: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(base, &p, out);
            } else {
                out.push((
                    p.strip_prefix(base).unwrap().to_string_lossy().into_owned(),
                    std::fs::read(&p).unwrap(),
                ));
            }
        }
    }
    let mut v = Vec::new();
    walk(dir, dir, &mut v);
    v.sort();
    v
}

#[test]
fn auditing_never_touches_the_checkout() {
    let d = tempfile::tempdir().unwrap();
    let mut files = good_py();
    files.push((
        "app/orphan.py",
        "def f():\n    return 1\n# padding padding padding padding padding padding\n",
    ));
    let co = repo(d.path(), &files);
    let before = tree(&co);
    let r = audit(&cfg(d.path(), &co, ""));
    assert_eq!(r.verdict, Verdict::Ready, "{:?}", r.reasons);
    assert_eq!(tree(&co), before, "the checkout changed");
    assert_eq!(git(&co, &["status", "--porcelain"]), "");
    // The throwaway copy is gone too.
    let work = d.path().join("state/readiness/work");
    assert!(!work.exists() || std::fs::read_dir(work).unwrap().next().is_none());
}

// ---- state, events, autonomy ----------------------------------------

fn job(kind: &str, payload: Value) -> Event {
    Event::new(kind, "test", payload).unwrap()
}

#[test]
fn the_report_is_written_to_state_announced_and_autonomy_follows_it() {
    let d = tempfile::tempdir().unwrap();
    let mut files = good_py();
    files.retain(|(p, _)| !p.starts_with("tests/"));
    let co = repo(d.path(), &files);
    let cfg = cfg(d.path(), &co, "");

    // Before any audit, autonomy is off.
    match readiness::autonomy(&cfg) {
        Autonomy::Off { reason } => assert!(reason.contains("no readiness audit"), "{reason}"),
        a => panic!("{a:?}"),
    }
    let (kind, p) =
        worker::run_stage(&cfg, Stage::Readiness, &job("repo.audit", json!({}))).unwrap();
    assert_eq!(kind, "repo.not_ready");
    assert_eq!(p["verdict"], "not_ready");
    assert!(p["reasons"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r.as_str().unwrap().contains("no tests")));
    assert!(p["benchmarks"].is_object());
    let rec = ReadinessReader::new(&cfg.factory.state_root)
        .get("o-n")
        .unwrap()
        .unwrap();
    assert_eq!(rec.latest.verdict, Verdict::NotReady);
    assert_eq!(rec.history.len(), 1);
    match readiness::autonomy(&cfg) {
        Autonomy::Off { reason } => assert!(reason.contains("no tests"), "{reason}"),
        a => panic!("{a:?}"),
    }

    // The operator fixes it (tests added and committed); the next audit is
    // ready and both are kept.
    for (rel, text) in good_py() {
        if rel.starts_with("tests/") {
            write(&co, &[(rel, text)]);
        }
    }
    git(&co, &["add", "."]);
    git(&co, &["commit", "-q", "-m", "add tests"]);
    let (kind, _) =
        worker::run_stage(&cfg, Stage::Readiness, &job("repo.audit", json!({}))).unwrap();
    assert_eq!(kind, "repo.ready");
    assert_eq!(readiness::autonomy(&cfg), Autonomy::On);
    let rec = ReadinessReader::new(&cfg.factory.state_root)
        .get("o-n")
        .unwrap()
        .unwrap();
    let verdicts: Vec<_> = rec.history.iter().map(|h| h.verdict).collect();
    assert_eq!(verdicts, vec![Verdict::NotReady, Verdict::Ready]);
}

#[test]
fn the_gate_can_be_switched_off_by_config() {
    let d = tempfile::tempdir().unwrap();
    let co = repo(d.path(), &good_py());
    let c = cfg(d.path(), &co, "require_ready = false");
    assert_eq!(readiness::autonomy(&c), Autonomy::NotRequired);
}

#[test]
fn coding_and_merging_are_blocked_while_autonomy_is_off_and_run_once_it_is_on() {
    let d = tempfile::tempdir().unwrap();
    let co = repo(d.path(), &good_py());
    let cfg = cfg(d.path(), &co, "");
    let plan = job("plan.approved", json!({"plan": "plans/none.md"}));
    let (kind, p) = worker::run_stage(&cfg, Stage::Code, &plan).unwrap();
    assert_eq!(kind, "code.blocked");
    assert_eq!(p["stage"], "readiness");
    assert!(
        p["reason"].as_str().unwrap().contains("autonomy is off"),
        "{p}"
    );
    let done = job("code.done", json!({"plan": "plans/none.md"}));
    let (kind, _) = worker::run_stage(&cfg, Stage::Merge, &done).unwrap();
    assert_eq!(kind, "merge.blocked");
    // Planning is not autonomy: grilling and linting are not gated (they
    // fail here only because there is no spec).
    let err = worker::run_stage(
        &cfg,
        Stage::SpecLint,
        &job("spec.saved", json!({"spec": "specs/x.md"})),
    )
    .unwrap_err();
    assert!(err.contains("specs/x.md"), "{err}");

    worker::run_stage(&cfg, Stage::Readiness, &job("repo.audit", json!({}))).unwrap();
    // Now it is not blocked: it gets as far as the (unconfigured) harness.
    let err = worker::run_stage(&cfg, Stage::Code, &plan).unwrap_err();
    assert!(err.contains("must be configured"), "{err}");
}

#[test]
fn a_worker_audits_on_repo_audit_and_the_result_routes_on() {
    let d = tempfile::tempdir().unwrap();
    let co = repo(d.path(), &good_py());
    let cfg = cfg(d.path(), &co, "");
    let disp = Dispatcher::open(&cfg).unwrap();
    disp.inbox().emit(&job("repo.audit", json!({}))).unwrap();
    let outs = disp.drain().unwrap();
    // The dispatcher only hands the audit off: nothing has run yet.
    assert!(outs.iter().any(|o| matches!(o, fabricate_core::dispatcher::Outcome::Dispatched { lane, .. } if lane == "readiness")), "{outs:?}");
    assert!(ReadinessReader::new(&cfg.factory.state_root)
        .get("o-n")
        .unwrap()
        .is_none());
    let reports = worker::drain(&cfg, "readiness").unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].result, "repo.ready");
    assert_eq!(reports[0].detail["verdict"], "ready");
    // repo.ready is routed on, and the readiness slot is free again.
    let outs = disp.drain().unwrap();
    assert!(outs.iter().any(|o| matches!(o, fabricate_core::dispatcher::Outcome::Routed { lane, .. } if lane == "operator")), "{outs:?}");
}
