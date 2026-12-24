#![cfg(unix)]
//! Gates (M10): a configurable list of checks on a `code.done` result or a
//! pull request (tests, lint, the acceptance test, spec conformance, blast
//! radius, fail-closed coverage, System 1). Each check passes, fails or
//! holds with a reason; the stage announces `gate.passed`, `gate.failed`,
//! `gate.held` or, after the failure budget, `gate.escalated`. A held change
//! is resolved by a `gate.resolve` event.

mod common;
use common::*;

use fabricate_core::config::{Config, Stage};
use fabricate_core::dispatcher::Dispatcher;
use fabricate_core::event::Event;
use fabricate_core::gate::{self, GateReader, GateStatus};
use fabricate_core::tickets::TicketReader;
use fabricate_core::worker;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const SPEC: &str = "\
# add: Add two numbers
Behaviour: `add 2 3` prints 5.
Wiring: none
Files:
- src/add.sh
- tests/add.sh

## Tests
Acceptance: tests/add.sh::adds
New: tests/add.sh::adds
Update: none
";

const PLAN: &str = "\
# Plan: add
Spec: specs/add.md
Ticket: T-1
Author: planner

## Steps
1. Write tests/add.sh.
2. Fix add in src/add.sh.
";

/// A failing command check that fails early and then prints a lot: its
/// output is well over the excerpt budget.
const LONG_FAILING_CHECK: &str = "\
echo running 3 tests
echo \"assertion failed: left == right\"
echo \"  left: 5\"
echo \" right: 4\"
echo \"test adds ... FAILED\"
i=1
while [ $i -le 300 ]; do
  echo \"later suite output line $i\"
  i=$((i+1))
done
echo \"error: test failed, to rerun pass ...\"
exit 1
";

/// A failing command check whose first failure line is a test panic, with
/// a later script error line buried under more than the excerpt budget of
/// output.
const PANIC_FAILING_CHECK: &str = "\
echo running 1 test
echo \"thread 'adds' panicked at tests/add.sh:2:5\"
i=1
while [ $i -le 300 ]; do
  echo \"later suite output line $i\"
  i=$((i+1))
done
echo \"quickstart: expected 5, got 4\"
i=1
while [ $i -le 300 ]; do
  echo \"trailing output line $i\"
  i=$((i+1))
done
echo \"error: test failed, to rerun pass ...\"
exit 1
";

struct Rig {
    _dir: tempfile::TempDir,
    co: PathBuf,
    cfg: Config,
}

fn rig(gates: &str) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let (co, _) = init_repo(dir.path());
    for d in ["specs", "plans", "src"] {
        std::fs::create_dir_all(co.join(d)).unwrap();
    }
    std::fs::write(co.join("specs/add.md"), SPEC).unwrap();
    std::fs::write(co.join("plans/add.md"), PLAN).unwrap();
    std::fs::write(co.join("src/add.sh"), "add() { echo 0; }\n").unwrap();
    git(&co, &["add", "."]);
    git(&co, &["commit", "-q", "-m", "add spec"]);
    let toml = format!(
        r#"
[factory]
name = "gate"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[worktrees]
root = "{root}/worktrees"
backend = "plain"

[coder]
command = ["true"]
test = ["sh", "{{file}}", "{{test}}"]

{gates}

[[lanes]]
name = "gate"
slots = 1
stage = "gate"
"#,
        root = dir.path().display(),
        co = co.display(),
    );
    let cfg = Config::from_toml_str(&toml).unwrap();
    let disp = Dispatcher::open(&cfg).unwrap();
    disp.inbox()
        .emit(&Event::ticket_opened("T-1", None))
        .unwrap();
    disp.drain().unwrap();
    Rig { _dir: dir, co, cfg }
}

impl Rig {
    fn wt(&self) -> PathBuf {
        TicketReader::new(&self.cfg.factory.state_root)
            .get("T-1")
            .unwrap()
            .unwrap()
            .path
    }
    /// What a good coder leaves behind.
    fn code(&self, body: &str) {
        let wt = self.wt();
        std::fs::create_dir_all(wt.join("tests")).unwrap();
        std::fs::write(wt.join("src/add.sh"), body).unwrap();
        std::fs::write(
            wt.join("tests/add.sh"),
            ". ./src/add.sh\n[ \"$(add 2 3)\" = 5 ]\n",
        )
        .unwrap();
    }
    fn good(&self) {
        self.code("add() { echo $(($1 + $2)); }\n");
    }
    fn gate_on(&self, kind: &str) -> (String, Value) {
        let job = Event::new(
            kind,
            "test",
            json!({"ticket": "T-1", "plan": "plans/add.md", "spec": "specs/add.md"}),
        )
        .unwrap();
        let (k, p) = worker::run_stage(&self.cfg, Stage::Gate, &job).unwrap();
        (k.to_owned(), p)
    }
    fn gate(&self) -> (String, Value) {
        self.gate_on("code.done")
    }
    fn resolve(&self, decision: &str) -> Result<(&'static str, Value), String> {
        let job = Event::new(
            "gate.resolve",
            "cli",
            json!({"ticket": "T-1", "decision": decision, "reason": "looked at it", "by": "tom"}),
        )
        .unwrap();
        worker::run_stage(&self.cfg, Stage::Gate, &job)
    }
    fn record(&self) -> gate::GateRecord {
        GateReader::new(&self.cfg.factory.state_root)
            .get("T-1")
            .unwrap()
            .expect("gate record")
    }
}

fn names(p: &Value) -> Vec<String> {
    p["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap().to_owned())
        .collect()
}

fn check<'a>(p: &'a Value, name: &str) -> &'a Value {
    p["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap_or_else(|| panic!("no check {name} in {p}"))
}

#[test]
fn the_default_gate_passes_a_conforming_change() {
    let r = rig("");
    r.good();
    let (k, p) = r.gate();
    assert_eq!(k, "gate.passed", "{p}");
    assert_eq!(
        names(&p),
        vec!["acceptance", "spec-conformance", "blast-radius"]
    );
    assert!(p["checks"]
        .as_array()
        .unwrap()
        .iter()
        .all(|c| c["status"] == "pass"));
    assert_eq!(p["changed"], json!(["src/add.sh", "tests/add.sh"]));
    // The refs travel on, so the merge stage can take `gate.passed`.
    assert_eq!(
        (p["ticket"].as_str(), p["plan"].as_str(), p["spec"].as_str()),
        (Some("T-1"), Some("plans/add.md"), Some("specs/add.md"))
    );
    assert_eq!(p["source"], "code.done");
    let rec = r.record();
    assert_eq!(rec.status, GateStatus::Passed);
    assert_eq!(rec.history.len(), 1);
    // The gate changes nothing: the worktree is as the coder left it.
    assert!(git(&r.wt(), &["status", "--porcelain"]).contains("src/add.sh"));
}

#[test]
fn a_failing_acceptance_test_fails_the_gate_with_the_reason() {
    let r = rig("");
    r.code("add() { echo 4; }\n");
    let (k, p) = r.gate();
    assert_eq!(k, "gate.failed");
    assert_eq!(check(&p, "acceptance")["status"], "fail");
    assert!(p["reason"].as_str().unwrap().contains("acceptance"), "{p}");
    assert_eq!(r.record().failures, 1);
}

#[test]
fn a_change_outside_the_spec_fails_spec_conformance() {
    let r = rig("");
    r.good();
    std::fs::write(r.wt().join("src/extra.sh"), "x() { :; }\n").unwrap();
    let (k, p) = r.gate();
    assert_eq!(k, "gate.failed");
    let c = check(&p, "spec-conformance");
    assert_eq!(c["status"], "fail");
    assert!(
        c["reason"].as_str().unwrap().contains("src/extra.sh"),
        "{c}"
    );
}

#[test]
fn blast_radius_limits_files_code_files_and_denied_paths() {
    let r = rig(
        "[[gates.checks]]\nkind = \"blast-radius\"\nmax_files = 1\n\n[[gates.checks]]\nname = \"no-ci\"\nkind = \"blast-radius\"\ndeny = [\"docs/ci/\"]",
    );
    r.good();
    std::fs::create_dir_all(r.wt().join("docs/ci")).unwrap();
    std::fs::write(r.wt().join("docs/ci/ci.yml"), "on: push\n").unwrap();
    let (k, p) = r.gate();
    assert_eq!(k, "gate.failed");
    let c = check(&p, "blast-radius");
    assert!(c["reason"].as_str().unwrap().contains("3 files"), "{c}");
    let c = check(&p, "no-ci");
    assert!(
        c["reason"].as_str().unwrap().contains("docs/ci/ci.yml"),
        "{c}"
    );
    assert_eq!(
        c["detail"]["lines_added"].as_u64().map(|n| n > 0),
        Some(true),
        "{c}"
    );
}

#[test]
fn the_blast_radius_defaults_are_the_measured_spec_limits() {
    let r = rig("[[gates.checks]]\nkind = \"blast-radius\"");
    r.good();
    for f in ["src/a.sh", "src/b.sh"] {
        std::fs::write(r.wt().join(f), "x\n").unwrap();
    }
    let (_, p) = r.gate();
    let c = check(&p, "blast-radius");
    assert_eq!(c["status"], "fail");
    assert!(
        c["reason"].as_str().unwrap().contains("3 code files > 2"),
        "{c}"
    );
    assert_eq!(c["detail"]["max_files"], 7);
}

#[test]
fn command_checks_run_tests_or_lint_in_the_worktree_and_keep_the_output() {
    let r = rig(
        "[[gates.checks]]\nname = \"lint\"\nkind = \"command\"\ncommand = [\"sh\", \"-c\", \"test -f src/add.sh && echo lint clean\"]\n\n[[gates.checks]]\nname = \"tests\"\nkind = \"command\"\ncommand = [\"sh\", \"-c\", \"echo 2 failed; exit 1\"]",
    );
    r.good();
    let (k, p) = r.gate();
    assert_eq!(k, "gate.failed");
    assert_eq!(check(&p, "lint")["status"], "pass");
    let t = check(&p, "tests");
    assert_eq!(t["status"], "fail");
    assert!(t["tail"].as_str().unwrap().contains("2 failed"), "{t}");
}

#[test]
fn a_command_check_verdict_does_not_depend_on_the_workers_environment() {
    // A command check that fails when an operator variable is visible to
    // it, as the dogfood shell's SETTLE_RAW=1 would be.
    let r = rig(
        "[[gates.checks]]\nname = \"env-clean\"\nkind = \"command\"\ncommand = [\"sh\", \"-c\", 'test -z \"${GATE_ENV_LEAK:-}\"']",
    );
    r.good();
    // The worker's own environment carries the operator variable.
    std::env::remove_var("GATE_ENV_LEAK");
    std::env::set_var("GATE_ENV_LEAK", "1");
    let (k, p) = r.gate();
    assert_eq!(k, "gate.passed", "{p}");
    // The same change gets the same verdict once the variable is gone.
    std::env::remove_var("GATE_ENV_LEAK");
    let (k, p) = r.gate();
    assert_eq!(k, "gate.passed", "{p}");
}

#[test]
fn coverage_is_fail_closed() {
    // No way to show coverage: the gate does not open.
    let r = rig("[[gates.checks]]\nkind = \"coverage\"");
    r.good();
    let (k, p) = r.gate();
    assert_eq!(k, "gate.failed");
    assert!(check(&p, "coverage")["reason"]
        .as_str()
        .unwrap()
        .contains("cannot be shown"));

    // A report that leaves a changed code file out fails it.
    let lcov = |body: &str| {
        format!(
            "[[gates.checks]]\nkind = \"coverage\"\ncommand = [\"sh\", \"-c\", \"printf '{body}' > cov.info\"]\nreport = \"cov.info\""
        )
    };
    let r = rig(&lcov("SF:src/other.sh\\nLF:2\\nLH:2\\nend_of_record\\n"));
    r.good();
    let c = check(&r.gate().1, "coverage").clone();
    assert_eq!(c["status"], "fail");
    assert!(c["reason"].as_str().unwrap().contains("src/add.sh"), "{c}");

    // Too little of it covered fails; enough passes (absolute paths match too).
    let r = rig(&lcov(
        "SF:/abs/path/src/add.sh\\nLF:4\\nLH:1\\nend_of_record\\n",
    ));
    r.good();
    let c = check(&r.gate().1, "coverage").clone();
    assert_eq!(c["status"], "fail");
    assert!(c["reason"].as_str().unwrap().contains("25%"), "{c}");
    let r = rig(&lcov(
        "SF:/abs/path/src/add.sh\\nLF:4\\nLH:4\\nend_of_record\\n",
    ));
    r.good();
    assert_eq!(r.gate().0, "gate.passed");

    // A coverage command that fails does not open the gate either.
    let r =
        rig("[[gates.checks]]\nkind = \"coverage\"\ncommand = [\"false\"]\nreport = \"cov.info\"");
    r.good();
    assert_eq!(r.gate().0, "gate.failed");
}

#[test]
fn lcov_is_parsed_per_file() {
    let t = "TN:\nSF:src/a.rs\nDA:1,1\nLF:10\nLH:7\nend_of_record\nSF:src/b.rs\nLF:0\nLH:0\nend_of_record\n";
    assert_eq!(
        gate::parse_lcov(t),
        vec![
            ("src/a.rs".to_owned(), 10, 7),
            ("src/b.rs".to_owned(), 0, 0)
        ]
    );
}

#[test]
fn committed_work_on_the_branch_counts_as_changed() {
    let r = rig("");
    r.good();
    let wt = r.wt();
    git(&wt, &["add", "."]);
    git(&wt, &["commit", "-q", "-m", "work"]);
    let (k, p) = r.gate_on("pr.opened");
    assert_eq!(k, "gate.passed", "{p}");
    assert_eq!(p["changed"], json!(["src/add.sh", "tests/add.sh"]));
    assert_eq!(p["source"], "pr.opened");
}

#[test]
fn repeated_failures_escalate_instead_of_spiralling_and_a_respec_unblocks() {
    let r = rig("");
    r.code("add() { echo 4; }\n");
    assert_eq!(r.gate().0, "gate.failed");
    let (k, p) = r.gate();
    assert_eq!(k, "gate.escalated", "{p}");
    assert!(p["reason"].as_str().unwrap().contains("re-spec"), "{p}");
    // Blocked now, and the checks do not even run.
    let (k, p) = r.gate();
    assert_eq!(k, "gate.blocked");
    assert!(p["checks"].as_array().is_none_or(|a| a.is_empty()));
    assert_eq!(r.record().status, GateStatus::Escalated);
    // Changing the spec unblocks it.
    std::fs::write(
        r.co.join("specs/add.md"),
        SPEC.replace("prints 5", "prints the sum, 5"),
    )
    .unwrap();
    git(&r.co, &["commit", "-qam", "re-spec"]);
    r.good();
    assert_eq!(r.gate().0, "gate.passed");
    assert_eq!(r.record().failures, 0);
}

#[test]
fn a_pass_resets_the_failure_count() {
    let r = rig("");
    r.code("add() { echo 4; }\n");
    assert_eq!(r.gate().0, "gate.failed");
    r.good();
    assert_eq!(r.gate().0, "gate.passed");
    r.code("add() { echo 4; }\n");
    assert_eq!(
        r.gate().0,
        "gate.failed",
        "one failure after a pass is not an escalation"
    );
}

#[test]
fn system1_can_hold_a_change_and_the_operator_resolves_it() {
    let r = rig("[[gates.checks]]\nkind = \"acceptance\"\n\n[[gates.checks]]\nkind = \"system1\"\n\n[system1]\nhold_paths = [\"src/\"]");
    r.good();
    let (k, p) = r.gate();
    assert_eq!(k, "gate.held", "{p}");
    let c = check(&p, "system1");
    assert_eq!(c["status"], "hold");
    assert_eq!(c["detail"]["engine"], "rules");
    assert!(c["reason"].as_str().unwrap().contains("src/add.sh"), "{c}");
    assert_eq!(r.record().status, GateStatus::Held);
    // Resolved by an event: pass releases it, with the refs and who decided.
    let (k, p) = r.resolve("pass").unwrap();
    assert_eq!(k, "gate.passed");
    assert_eq!(
        (p["ticket"].as_str(), p["plan"].as_str()),
        (Some("T-1"), Some("plans/add.md"))
    );
    assert_eq!(p["resolved_by"], "tom");
    assert_eq!(r.record().status, GateStatus::Passed);
    // Nothing is held now, so another resolve is refused.
    assert!(r.resolve("pass").unwrap_err().contains("not held"));
}

#[test]
fn a_held_change_resolved_as_a_fail_goes_back_and_counts() {
    let r = rig("[[gates.checks]]\nkind = \"system1\"\n\n[system1]\nhold_paths = [\"src/\"]");
    r.good();
    assert_eq!(r.gate().0, "gate.held");
    let (k, p) = r.resolve("fail").unwrap();
    assert_eq!(k, "gate.failed");
    assert!(
        p["reason"].as_str().unwrap().contains("looked at it"),
        "{p}"
    );
    assert_eq!(r.record().failures, 1);
    assert!(r.resolve("maybe").is_err());
}

#[test]
fn a_local_engine_decides_through_the_command_adapter_and_its_failure_holds() {
    let d = tempfile::tempdir().unwrap();
    let engine = script(d.path(), "engine", "cat >/dev/null; echo '{\"verdict\": \"fail\", \"confidence\": 80, \"reason\": \"tests do not cover negatives\"}'");
    let r = rig(&format!(
        "[[gates.checks]]\nkind = \"system1\"\n\n[system1]\nadapter = \"command\"\ncommand = [\"{}\"]",
        engine.display()
    ));
    r.good();
    let (k, p) = r.gate();
    assert_eq!(k, "gate.failed");
    let c = check(&p, "system1");
    assert_eq!(
        (
            c["detail"]["engine"].as_str(),
            c["detail"]["confidence"].as_u64()
        ),
        (Some("command"), Some(80))
    );
    assert!(c["reason"].as_str().unwrap().contains("negatives"));

    // An engine that is down does not open the gate: by default it holds.
    let down = script(
        d.path(),
        "down",
        "cat >/dev/null; echo 'connection refused' >&2; exit 1",
    );
    let r = rig(&format!(
        "[[gates.checks]]\nkind = \"system1\"\n\n[system1]\nadapter = \"command\"\ncommand = [\"{}\"]",
        down.display()
    ));
    r.good();
    let (k, p) = r.gate();
    assert_eq!(k, "gate.held");
    assert!(check(&p, "system1")["reason"]
        .as_str()
        .unwrap()
        .contains("connection refused"));
    // ... or fails, if configured so.
    let r = rig(&format!(
        "[[gates.checks]]\nkind = \"system1\"\n\n[system1]\nadapter = \"command\"\ncommand = [\"{}\"]\non_error = \"fail\"",
        down.display()
    ));
    r.good();
    assert_eq!(r.gate().0, "gate.failed");
}

#[test]
fn a_replayed_gate_job_is_refused() {
    let r = rig("");
    r.good();
    let job = Event::new(
        "code.done",
        "test",
        json!({"ticket": "T-1", "plan": "plans/add.md"}),
    )
    .unwrap();
    worker::run_stage(&r.cfg, Stage::Gate, &job).unwrap();
    assert!(worker::run_stage(&r.cfg, Stage::Gate, &job)
        .unwrap_err()
        .contains("replay"));
}

#[test]
fn a_gate_without_a_ticket_or_an_open_worktree_is_an_error() {
    let r = rig("");
    let job = Event::new("code.done", "test", json!({"plan": "plans/nope.md"})).unwrap();
    assert!(worker::run_stage(&r.cfg, Stage::Gate, &job).is_err());
    let _ = Path::new("");
}

#[test]
fn a_long_failing_check_keeps_the_early_failure_line_and_the_end() {
    // The check's output must be well over the excerpt budget.
    let o = std::process::Command::new("sh")
        .arg("-c")
        .arg(LONG_FAILING_CHECK)
        .output()
        .unwrap();
    let total = o.stdout.len() + o.stderr.len();
    assert!(total > 6000, "the check prints only {total} bytes");
    let r = rig(&format!(
        "[[gates.checks]]\nname = \"check\"\nkind = \"command\"\ncommand = [\"sh\", \"-c\", \"\"\"\n{LONG_FAILING_CHECK}\"\"\"]"
    ));
    r.good();
    let (k, p) = r.gate();
    assert_eq!(k, "gate.failed");
    let out = check(&p, "check")["tail"].as_str().unwrap();
    // The early failure is kept, not just the end.
    assert!(out.contains("assertion failed: left == right"), "{out}");
    // So is the end.
    assert!(out.contains("error: test failed, to rerun pass"), "{out}");
    // The cut is marked.
    assert!(out.contains("bytes omitted"), "{out}");
    assert!(out.len() <= 3000, "kept {} bytes", out.len());
    // The saved record keeps the same text.
    let rec = r.record();
    let saved = rec.history[0]
        .checks
        .iter()
        .find(|c| c.name == "check")
        .expect("the check in the record");
    assert_eq!(saved.tail.as_deref(), Some(out));
}

#[test]
fn a_long_failing_check_keeps_the_script_error_line_when_the_first_failure_is_a_test_panic() {
    // The check's output must be well over the excerpt budget.
    let o = std::process::Command::new("sh")
        .arg("-c")
        .arg(PANIC_FAILING_CHECK)
        .output()
        .unwrap();
    let total = o.stdout.len() + o.stderr.len();
    assert!(total > 6000, "the check prints only {total} bytes");
    let r = rig(&format!(
        "[[gates.checks]]\nname = \"check\"\nkind = \"command\"\ncommand = [\"sh\", \"-c\", \"\"\"\n{PANIC_FAILING_CHECK}\"\"\"]"
    ));
    r.good();
    let (k, p) = r.gate();
    assert_eq!(k, "gate.failed");
    let out = check(&p, "check")["tail"].as_str().unwrap();
    // The test panic, the first failure line, is kept.
    assert!(out.contains("thread 'adds' panicked at"), "{out}");
    // So is the later script error line, not only the end.
    assert!(out.contains("quickstart: expected 5, got 4"), "{out}");
    // So is the end.
    assert!(out.contains("error: test failed, to rerun pass"), "{out}");
    // The cuts are marked.
    assert!(out.contains("bytes omitted"), "{out}");
    assert!(out.len() <= 3000, "kept {} bytes", out.len());
    // The saved record keeps the same text.
    let rec = r.record();
    let saved = rec.history[0]
        .checks
        .iter()
        .find(|c| c.name == "check")
        .expect("the check in the record");
    assert_eq!(saved.tail.as_deref(), Some(out));
}

#[test]
fn a_short_failing_check_keeps_all_of_its_output() {
    let r = rig(
        "[[gates.checks]]\nname = \"check\"\nkind = \"command\"\ncommand = [\"sh\", \"-c\", \"echo first line; echo second line; exit 1\"]",
    );
    r.good();
    let (k, p) = r.gate();
    assert_eq!(k, "gate.failed");
    assert_eq!(
        check(&p, "check")["tail"].as_str().unwrap(),
        "first line\nsecond line\n"
    );
}
