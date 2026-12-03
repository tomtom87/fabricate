#![cfg(unix)]
//! Flow scenario F9: the repo readiness gate (M7). A greenfield repo is
//! scaffolded and audited; an existing repo is audited, found not ready,
//! fixed and audited again. Autonomy (the coder) stays off until the audit
//! is ready. Real processes, real git, fixture repos in temp dirs, and a
//! `readiness` worker process. See docs/flow/F9-repo-readiness.md.

mod common;

use std::path::PathBuf;

use common::*;
use serde_json::Value;

struct F9 {
    dir: tempfile::TempDir,
    cfg: PathBuf,
}

fn rig() -> F9 {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("fabricate.toml");
    std::fs::write(
        &cfg,
        r#"
[factory]
name = "flow-f9"
state_root = "root"

[repo]
forge = "github"
owner = "o"
name = "demo"
checkout = "repo"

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
name = "operator"
slots = 1

[[routes]]
kind = "repo.scaffold"
lane = "readiness"

[[routes]]
kind = "repo.scaffolded"
lane = "readiness"

[[routes]]
kind = "repo.audit"
lane = "readiness"

[[routes]]
kind = "repo.ready"
lane = "operator"

[[routes]]
kind = "repo.not_ready"
lane = "operator"

[[routes]]
kind = "plan.approved"
lane = "coder"

[[routes]]
kind = "code.blocked"
lane = "operator"
"#,
    )
    .unwrap();
    F9 { dir, cfg }
}

impl F9 {
    fn repo(&self) -> PathBuf {
        self.dir.path().join("repo")
    }
    fn run(&self, args: &[&str]) -> String {
        run(&self.cfg, args)
    }
    fn state(&self) -> Value {
        json(&self.run(&["state"]))
    }
    /// Emit, then run the dispatcher and the workers (separate processes)
    /// until nothing is left. Returns the stage results.
    fn emit(&self, kind: &str, payload: &str) -> Vec<Value> {
        self.run(&["emit", kind, "--payload", payload]);
        let mut out = Vec::new();
        loop {
            self.run(&["drain"]);
            let mut ran = 0;
            for lane in ["readiness", "coder"] {
                for l in self.run(&["work", lane, "--drain"]).lines().map(json) {
                    ran += 1;
                    out.push(l);
                }
            }
            if ran == 0 {
                return out;
            }
        }
    }
    fn results(out: &[Value]) -> Vec<String> {
        out.iter()
            .map(|l| l["result"].as_str().unwrap().to_owned())
            .collect()
    }
    fn lane_kinds(&self, lane: &str) -> Vec<String> {
        let s = self.state();
        let l = s["lanes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["lane"] == lane)
            .unwrap();
        l["running"]
            .as_array()
            .unwrap()
            .iter()
            .chain(l["queued"].as_array().unwrap())
            .map(|j| j["kind"].as_str().unwrap().to_owned())
            .collect()
    }
}

/// A Python project with code but no tests, committed, as an existing repo.
fn existing_without_tests(f: &F9) {
    let co = f.repo();
    std::fs::create_dir_all(co.join("app")).unwrap();
    std::fs::create_dir_all(co.join(".fabricate")).unwrap();
    std::fs::write(
        co.join("app/__init__.py"),
        "def add(a, b):\n    return a + b\n",
    )
    .unwrap();
    std::fs::write(
        co.join(".fabricate/readiness.toml"),
        "lint = [\"python3\", \"-m\", \"compileall\", \"-q\", \"app\", \"tests\"]\n",
    )
    .unwrap();
    git(&co, &["init", "-q", "-b", "main"]);
    git(&co, &["add", "."]);
    git(&co, &["commit", "-q", "-m", "an existing project"]);
}

#[test]
fn f9_a_greenfield_repo_is_scaffolded_audited_and_only_then_may_the_coder_run() {
    let f = rig();
    // Autonomy starts off, and the coder refuses.
    let s = f.state();
    assert_eq!(s["autonomy"]["state"], "off");
    assert!(s["autonomy"]["reason"]
        .as_str()
        .unwrap()
        .contains("no readiness audit"));
    let out = f.emit("plan.approved", r#"{"plan":"plans/none.md"}"#);
    assert_eq!(F9::results(&out), vec!["code.blocked"]);
    assert_eq!(out[0]["detail"]["stage"], "readiness");
    assert_eq!(f.lane_kinds("operator"), vec!["code.blocked"]);

    // Scaffold, which chains into the audit on events alone.
    assert!(!f.repo().exists());
    let out = f.emit("repo.scaffold", r#"{"language":"python","name":"demo"}"#);
    assert_eq!(F9::results(&out), vec!["repo.scaffolded", "repo.ready"]);
    let ready = &out[1]["detail"];
    assert_eq!(
        (ready["origin"].as_str(), ready["language"].as_str()),
        (Some("scaffold"), Some("python"))
    );
    assert_eq!(ready["tdd"]["sampled"], ready["tdd"]["caught"]);
    assert!(ready["benchmarks"]["test_ms"].is_u64());
    // The repo is laid out and committed once; the work copy is gone.
    let co = f.repo();
    assert_eq!(git(&co, &["rev-list", "--count", "HEAD"]), "1");
    assert_eq!(git(&co, &["status", "--porcelain", "--ignored"]), "");
    assert!(co.join("docs/RULES.md").exists() && co.join("scripts/check.sh").exists());
    // repo.ready was announced and routed; autonomy is on.
    assert!(f.lane_kinds("operator").contains(&"repo.ready".to_string()));
    let s = f.state();
    assert_eq!(s["autonomy"]["state"], "on");
    assert_eq!(s["readiness"][0]["latest"]["verdict"], "ready");
    // The coder is no longer blocked (it stops at its own missing config).
    let out = f.emit("plan.approved", r#"{"plan":"plans/none.md"}"#);
    assert_eq!(F9::results(&out), vec!["error"]);
    assert!(out[0]["detail"]["reason"]
        .as_str()
        .unwrap()
        .contains("[coder]"));
}

#[test]
fn f9_an_existing_repo_is_not_ready_until_its_gaps_are_fixed_and_it_is_audited_again() {
    let f = rig();
    existing_without_tests(&f);
    let co = f.repo();
    let out = f.emit("repo.audit", "{}");
    assert_eq!(F9::results(&out), vec!["repo.not_ready"]);
    let d = &out[0]["detail"];
    assert_eq!(d["language"], "python");
    assert!(
        d["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r.as_str().unwrap().contains("no tests")),
        "{d}"
    );
    assert_eq!(f.lane_kinds("operator"), vec!["repo.not_ready"]);
    assert_eq!(f.state()["autonomy"]["state"], "off");
    // Autonomy stays off: the coder is blocked and says why.
    let out = f.emit("plan.approved", r#"{"plan":"plans/none.md"}"#);
    assert_eq!(F9::results(&out), vec!["code.blocked"]);
    assert!(out[0]["detail"]["reason"]
        .as_str()
        .unwrap()
        .contains("no tests"));
    // The audit never touched the repo.
    assert_eq!(git(&co, &["status", "--porcelain", "--ignored"]), "");
    assert_eq!(git(&co, &["rev-list", "--count", "HEAD"]), "1");

    // The operator adds a test and commits; the next audit is ready.
    std::fs::create_dir_all(co.join("tests")).unwrap();
    std::fs::write(co.join("tests/__init__.py"), "").unwrap();
    std::fs::write(
        co.join("tests/test_app.py"),
        "import unittest\nfrom app import add\n\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add(2, 3), 5)\n",
    )
    .unwrap();
    git(&co, &["add", "."]);
    git(&co, &["commit", "-q", "-m", "add a test"]);
    let out = f.emit("repo.audit", "{}");
    assert_eq!(F9::results(&out), vec!["repo.ready"]);
    let s = f.state();
    assert_eq!(s["autonomy"]["state"], "on");
    // Both audits are kept.
    let hist: Vec<&str> = s["readiness"][0]["history"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["verdict"].as_str().unwrap())
        .collect();
    assert_eq!(hist, vec!["not_ready", "ready"]);
    let out = f.emit("plan.approved", r#"{"plan":"plans/none.md"}"#);
    assert_ne!(F9::results(&out), vec!["code.blocked"]);
    // The audit's benchmarks and tests are in the report.
    let r = &s["readiness"][0]["latest"];
    assert_eq!(r["tests"]["functions"], 1);
    assert!(r["benchmarks"]["build_ms"].is_u64() && r["benchmarks"]["test_ms"].is_u64());
}

#[test]
fn f9_a_scaffold_refuses_an_existing_repo_and_leaves_it_alone() {
    let f = rig();
    existing_without_tests(&f);
    let before = git(&f.repo(), &["rev-parse", "HEAD"]);
    let out = f.emit("repo.scaffold", r#"{"language":"python","name":"demo"}"#);
    assert_eq!(F9::results(&out), vec!["error"]);
    assert!(out[0]["detail"]["reason"]
        .as_str()
        .unwrap()
        .contains("not empty"));
    assert_eq!(git(&f.repo(), &["rev-parse", "HEAD"]), before);
    assert_eq!(git(&f.repo(), &["status", "--porcelain", "--ignored"]), "");
    assert_eq!(f.state()["autonomy"]["state"], "off");
}

#[test]
fn f9_a_running_readiness_worker_audits_on_events_alone() {
    let f = rig();
    existing_without_tests(&f);
    let co = f.repo();
    std::fs::create_dir_all(co.join("tests")).unwrap();
    std::fs::write(co.join("tests/__init__.py"), "").unwrap();
    std::fs::write(
        co.join("tests/test_app.py"),
        "import unittest\nfrom app import add\n\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add(2, 3), 5)\n",
    )
    .unwrap();
    git(&co, &["add", "."]);
    git(&co, &["commit", "-q", "-m", "tests"]);
    let d = Running::start(&f.cfg);
    d.next_where(&|l| l["status"] == "ready");
    let w = Running::start_with(&f.cfg, &["work", "readiness"]);
    w.next_where(&|l| l["status"] == "working");
    run(&f.cfg, &["emit", "repo.audit"]);
    d.next_where(&|l| l["outcome"] == "dispatched" && l["lane"] == "readiness");
    let s = w.next_where(&|l| l["outcome"] == "stage");
    assert_eq!(s["result"], "repo.ready");
    d.next_where(&|l| l["outcome"] == "routed" && l["lane"] == "operator");
    assert_eq!(f.state()["autonomy"]["state"], "on");
}
