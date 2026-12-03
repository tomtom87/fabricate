#![cfg(unix)]
//! System 1 (M10): the adapter interface for a local fast classifier or
//! decision engine, the rule-based adapter that ships, and the command
//! adapter a local Jev-style engine plugs into. No model is bundled.

mod common;
use common::script;

use fabricate_core::config::Config;
use fabricate_core::system1::{
    self, ChangeStats, CheckSummary, CommandEngine, Question, RulesEngine, S1Verdict, System1,
};

fn question() -> Question {
    Question {
        task: "gate".into(),
        ticket: Some("T-1".into()),
        spec: Some("specs/add.md".into()),
        spec_files: vec!["src/add.sh".into(), "tests/add.sh".into()],
        changed: vec!["src/add.sh".into(), "tests/add.sh".into()],
        stats: ChangeStats {
            files: 2,
            code_files: 1,
            test_files: 1,
            lines_added: 3,
            lines_removed: 1,
        },
        checks: vec![CheckSummary {
            name: "acceptance".into(),
            status: "pass".into(),
        }],
    }
}

fn rules() -> RulesEngine {
    RulesEngine {
        hold_paths: vec![".github/".into(), "docs/ci/".into()],
        hold_over_lines: 400,
    }
}

#[test]
fn the_rules_adapter_passes_an_ordinary_change_and_says_it_is_rule_based() {
    let d = rules().decide(&question()).unwrap();
    assert_eq!(d.verdict, S1Verdict::Pass);
    assert_eq!(d.engine, "rules");
    assert!(d.confidence <= 100);
    assert!(d.reason.contains("rule"), "{}", d.reason);
}

#[test]
fn the_rules_adapter_fails_when_an_earlier_check_failed() {
    let mut q = question();
    q.checks.push(CheckSummary {
        name: "tests".into(),
        status: "fail".into(),
    });
    let d = rules().decide(&q).unwrap();
    assert_eq!(d.verdict, S1Verdict::Fail);
    assert!(d.reason.contains("tests"), "{}", d.reason);
}

#[test]
fn the_rules_adapter_holds_sensitive_paths_big_changes_and_pure_deletions() {
    let mut q = question();
    q.changed.push(".github/workflows/ci.yml".into());
    let d = rules().decide(&q).unwrap();
    assert_eq!(d.verdict, S1Verdict::Hold);
    assert!(
        d.reason.contains(".github/workflows/ci.yml"),
        "{}",
        d.reason
    );

    let mut q = question();
    q.stats.lines_added = 500;
    let d = rules().decide(&q).unwrap();
    assert_eq!(d.verdict, S1Verdict::Hold);
    assert!(
        d.reason.contains("501") || d.reason.contains("lines"),
        "{}",
        d.reason
    );

    let mut q = question();
    q.stats.lines_added = 0;
    q.stats.lines_removed = 40;
    let d = rules().decide(&q).unwrap();
    assert_eq!(d.verdict, S1Verdict::Hold);
    assert!(d.reason.contains("remove"), "{}", d.reason);
}

#[test]
fn a_local_engine_plugs_in_as_a_command_speaking_json() {
    let dir = tempfile::tempdir().unwrap();
    let engine = script(
        dir.path(),
        "engine",
        r#"q=$(cat); [ -z "$q" ] && exit 0
case "$q" in *'"protocol":"fabricate.system1.v1"'*) ;; *) echo 'no protocol' >&2; exit 2;; esac
case "$q" in *'"task":"gate"'*'"ticket":"T-1"'*) ;; *) echo 'no question' >&2; exit 2;; esac
echo 'thinking...'
echo '{"verdict": "hold", "confidence": 250, "reason": "looks like a refactor"}'"#,
    );
    let e = CommandEngine::new(vec![engine.display().to_string()]);
    let d = e.decide(&question()).unwrap();
    assert_eq!(d.verdict, S1Verdict::Hold);
    assert_eq!(d.confidence, 100, "clamped to 0..=100");
    assert_eq!(d.reason, "looks like a refactor");
    assert_eq!(d.engine, "command");
}

#[test]
fn a_broken_engine_is_an_error_not_a_pass() {
    let dir = tempfile::tempdir().unwrap();
    let crash = script(
        dir.path(),
        "crash",
        "cat >/dev/null; echo 'model not loaded' >&2; exit 3",
    );
    let err = CommandEngine::new(vec![crash.display().to_string()])
        .decide(&question())
        .unwrap_err();
    assert!(err.contains("model not loaded"), "{err}");
    let junk = script(dir.path(), "junk", "cat >/dev/null; echo 'ok I guess'");
    assert!(CommandEngine::new(vec![junk.display().to_string()])
        .decide(&question())
        .is_err());
    let bad = script(
        dir.path(),
        "bad",
        "cat >/dev/null; echo '{\"verdict\": \"maybe\"}'",
    );
    assert!(CommandEngine::new(vec![bad.display().to_string()])
        .decide(&question())
        .is_err());
}

fn cfg(system1: &str) -> Config {
    Config::from_toml_str(&format!(
        "[factory]\nname=\"s1\"\nstate_root=\"s\"\n{system1}\n"
    ))
    .unwrap()
}

#[test]
fn the_configured_adapter_is_chosen_and_rules_is_the_default() {
    assert_eq!(system1::engine_for(&cfg("")).unwrap().name(), "rules");
    assert_eq!(
        system1::engine_for(&cfg("[system1]\nadapter = \"command\"\ncommand = [\"x\"]"))
            .unwrap()
            .name(),
        "command"
    );
    let e = system1::engine_for(&cfg("[system1]\nadapter = \"command\""))
        .err()
        .unwrap();
    assert!(e.contains("command"), "{e}");
    let e = system1::engine_for(&cfg("[system1]\nadapter = \"bundled-llm\""))
        .err()
        .unwrap();
    assert!(e.contains("bundled-llm"), "{e}");
}
