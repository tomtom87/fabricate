#![cfg(unix)]
//! The spec planner (docs/specs.md): any command that turns an issue into
//! a spec, linted and retried in place until it is clean or the attempts
//! run out.

mod common;
use common::script;

use std::path::PathBuf;

use fabricate_core::config::Config;
use fabricate_core::planner::{plan_spec, PlannerError, PlannerOutcome};

/// The known-good spec from docs/specs.md "Spec format" (name
/// `close-ticket`); it passes the lint as written.
const GOOD: &str = "\
# close-ticket: Remove a ticket's worktree when it closes
Behaviour: a `ticket.closed` event removes the ticket's worktree.
Wiring: the `ticket.closed` route, owned by this spec
Kind: wiring            (optional: only for a wiring spec)
Depends: none           (or: open-ticket, probe-git)
Files:
- src/worktree.rs
- src/close.rs (new)
- tests/tickets.rs
Guard: tests/worktree.rs

## Tests
Acceptance: tests/tickets.rs::closing_removes_the_worktree
New: tests/tickets.rs::closing_removes_the_worktree
Update: none
";

/// The same spec with its one behaviour missing: the lint's `behaviour`
/// rule is its only finding.
fn bad() -> String {
    GOOD.replace(
        "Behaviour: a `ticket.closed` event removes the ticket's worktree.",
        "Summary: it removes the worktree.",
    )
}

/// A planner that records every prompt in the prompts dir and prints
/// `spec`. `{prompts}` is filled in by `rig`; the guard line makes the
/// `script` warm-up run a no-op.
fn echo_body(spec: &str) -> String {
    format!(
        r#"[ -z "$FABRICATE_PLANNER" ] && exit 0
n=$(ls '{{prompts}}' 2>/dev/null | wc -l)
f='{{prompts}}'/prompt-$((n+1))
cat > "$f"
cat <<'EOF'
{spec}
EOF
"#,
        spec = spec
    )
}

/// A planner that prints the bad spec until its prompt carries the
/// findings, then the good one.
fn retry_body(bad: &str, good: &str) -> String {
    format!(
        r#"[ -z "$FABRICATE_PLANNER" ] && exit 0
n=$(ls '{{prompts}}' 2>/dev/null | wc -l)
f='{{prompts}}'/prompt-$((n+1))
cat > "$f"
if grep -q '## Fix these' "$f"; then
cat <<'EOF'
{good}
EOF
else
cat <<'EOF'
{bad}
EOF
fi
"#,
        good = good,
        bad = bad
    )
}

/// A planner wrapped in a ``` fence.
fn fenced_body(spec: &str) -> String {
    format!(
        r#"[ -z "$FABRICATE_PLANNER" ] && exit 0
n=$(ls '{{prompts}}' 2>/dev/null | wc -l)
f='{{prompts}}'/prompt-$((n+1))
cat > "$f"
echo '```'
cat <<'EOF'
{spec}
EOF
echo '```'
"#,
        spec = spec
    )
}

/// A planner that prints nothing and exits 1.
const EXIT_BODY: &str = r#"[ -z "$FABRICATE_PLANNER" ] && exit 0
n=$(ls '{prompts}' 2>/dev/null | wc -l)
f='{prompts}'/prompt-$((n+1))
cat > "$f"
exit 1
"#;

struct Rig {
    _dir: tempfile::TempDir,
    _tools: tempfile::TempDir,
    checkout: PathBuf,
    issue: PathBuf,
    prompts: PathBuf,
    cfg: Config,
}

/// A checkout, an issue, and a fake planner that records every prompt it
/// is sent in `prompts/`. `body` is the planner script, or `None` for no
/// `[planner] command`.
fn rig(body: Option<&str>) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    let checkout = dir.path().join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    // The fixtures' guard file: a guard is an existing test, so the rig
    // creates it on disk.
    std::fs::create_dir_all(checkout.join("tests")).unwrap();
    std::fs::write(checkout.join("tests/worktree.rs"), "// the rig's guard\n").unwrap();
    let issue = dir.path().join("issue.md");
    std::fs::write(
        &issue,
        "When a ticket closes, its worktree should be removed.\n",
    )
    .unwrap();
    let prompts = dir.path().join("prompts");
    std::fs::create_dir(&prompts).unwrap();
    let command: Vec<String> = body
        .map(|b| {
            let b = b.replace("{prompts}", &prompts.display().to_string());
            script(tools.path(), "planner", &b)
                .to_string_lossy()
                .into_owned()
        })
        .into_iter()
        .collect();
    let cmd = serde_json::to_string(&command).unwrap();
    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "planner"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[planner]
command = {cmd}

[coder]
test = ["cargo", "test", "--test", "{{stem}}", "{{test}}"]
"#,
        root = dir.path().display(),
        co = checkout.display(),
    ))
    .unwrap();
    Rig {
        _dir: dir,
        _tools: tools,
        checkout,
        issue,
        prompts,
        cfg,
    }
}

impl Rig {
    fn plan(&self) -> Result<PlannerOutcome, PlannerError> {
        plan_spec(&self.cfg, &self.issue)
    }
    fn spec_path(&self) -> PathBuf {
        self.checkout.join("specs/close-ticket.md")
    }
    fn prompt(&self, n: usize) -> String {
        std::fs::read_to_string(self.prompts.join(format!("prompt-{n}"))).unwrap()
    }
    fn n_prompts(&self) -> usize {
        std::fs::read_dir(&self.prompts).unwrap().count()
    }
}

#[test]
fn a_good_spec_is_linted_and_saved() {
    let r = rig(Some(&echo_body(GOOD)));
    let out = r.plan().unwrap();
    assert_eq!(
        out,
        PlannerOutcome::Saved {
            spec: "specs/close-ticket.md".into(),
            name: "close-ticket".into(),
            attempts: 1,
        }
    );
    assert_eq!(r.n_prompts(), 1);
    let saved = std::fs::read_to_string(r.spec_path()).unwrap();
    assert_eq!(saved.trim(), GOOD.trim());
    let p = r.prompt(1);
    assert!(
        p.contains("When a ticket closes"),
        "the issue is in the prompt: {p}"
    );
    assert!(p.contains("Spec format"), "{p}");
    assert!(!p.contains("## Fix these"), "{p}");
}

#[test]
fn a_bad_spec_is_retried_with_the_findings_and_then_saved() {
    let bad = bad();
    let r = rig(Some(&retry_body(&bad, GOOD)));
    let out = r.plan().unwrap();
    assert_eq!(
        out,
        PlannerOutcome::Saved {
            spec: "specs/close-ticket.md".into(),
            name: "close-ticket".into(),
            attempts: 2,
        }
    );
    assert_eq!(r.n_prompts(), 2);
    assert!(!r.prompt(1).contains("## Fix these"), "{}", r.prompt(1));
    let p2 = r.prompt(2);
    assert!(p2.contains("## Fix these"), "{p2}");
    // Revise in place: the retry prompt carries the previous attempt.
    assert!(p2.contains(bad.trim()), "{p2}");
    // And each finding, as `- <rule>: <message>`.
    assert!(p2.contains("- behaviour: no `Behaviour:` line"), "{p2}");
    let saved = std::fs::read_to_string(r.spec_path()).unwrap();
    assert_eq!(saved.trim(), GOOD.trim());
}

#[test]
fn persistent_failure_escalates_and_writes_nothing() {
    let r = rig(Some(&echo_body(&bad())));
    match r.plan().unwrap() {
        PlannerOutcome::Escalated { attempts, findings } => {
            assert_eq!(attempts, 2);
            assert_eq!(findings.len(), 2);
            for f in &findings {
                assert_eq!(f.len(), 1);
                assert!(
                    f[0].starts_with("behaviour: no `Behaviour:` line"),
                    "{}",
                    f[0]
                );
            }
        }
        other => panic!("expected escalation, got {other:?}"),
    }
    assert!(!r.checkout.join("specs").exists(), "nothing is written");
    assert_eq!(r.n_prompts(), 2);
}

#[test]
fn a_fenced_output_is_unwrapped() {
    let r = rig(Some(&fenced_body(GOOD)));
    let out = r.plan().unwrap();
    assert_eq!(
        out,
        PlannerOutcome::Saved {
            spec: "specs/close-ticket.md".into(),
            name: "close-ticket".into(),
            attempts: 1,
        }
    );
    let saved = std::fs::read_to_string(r.spec_path()).unwrap();
    assert!(!saved.starts_with("```"), "{saved}");
    assert_eq!(saved.trim(), GOOD.trim());
}

#[test]
fn empty_output_and_nonzero_exit_are_failed_attempts() {
    let r = rig(Some(EXIT_BODY));
    match r.plan().unwrap() {
        PlannerOutcome::Escalated { attempts, findings } => {
            assert_eq!(attempts, 2);
            assert_eq!(findings.len(), 2);
            for f in &findings {
                assert_eq!(
                    f,
                    &vec!["planner: planner printed nothing / exited 1".to_string()]
                );
            }
        }
        other => panic!("expected escalation, got {other:?}"),
    }
    assert!(!r.checkout.join("specs").exists(), "nothing is written");
}

#[test]
fn no_command_is_an_error() {
    let r = rig(None);
    let err = r.plan().unwrap_err();
    assert!(matches!(err, PlannerError::NoCommand));
    assert_eq!(err.to_string(), "no [planner] command is configured");
}

#[test]
fn an_existing_spec_is_never_overwritten() {
    let r = rig(Some(&echo_body(GOOD)));
    let p = r.spec_path();
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, "the original spec\n").unwrap();
    let err = r.plan().unwrap_err();
    assert!(matches!(err, PlannerError::AlreadyExists(ref rel) if rel == "specs/close-ticket.md"));
    assert_eq!(
        err.to_string(),
        "spec `specs/close-ticket.md` already exists"
    );
    assert_eq!(
        std::fs::read_to_string(&p).unwrap(),
        "the original spec\n",
        "an existing spec is never overwritten"
    );
}

#[test]
fn the_planner_prompt_names_the_factory_test_runner() {
    let r = rig(Some(&echo_body(GOOD)));
    // A Cargo.toml in the checkout: the detected language is rust.
    std::fs::write(
        r.checkout.join("Cargo.toml"),
        "[package]\nname = \"n\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    let out = r.plan().unwrap();
    assert_eq!(
        out,
        PlannerOutcome::Saved {
            spec: "specs/close-ticket.md".into(),
            name: "close-ticket".into(),
            attempts: 1,
        }
    );
    let p = r.prompt(1);
    assert!(p.contains("Language: rust"), "{p}");
    assert!(p.contains("cargo test --test {stem} {test}"), "{p}");
}

/// A spec whose `Guard:` line is marked (new), in every marker order: a
/// guard is an existing test, so the planner rejects it and retries with
/// the finding.
#[test]
fn a_guard_marked_new_is_retried_and_then_saved() {
    for guard in [
        "Guard: tests/beam.test.js (new)",
        "Guard: tests/beam.test.js (new) (guard)",
    ] {
        let bad = GOOD.replace("Guard: tests/worktree.rs", guard);
        let r = rig(Some(&retry_body(&bad, GOOD)));
        let out = r.plan().unwrap();
        assert_eq!(
            out,
            PlannerOutcome::Saved {
                spec: "specs/close-ticket.md".into(),
                name: "close-ticket".into(),
                attempts: 2,
            },
            "guard line {guard:?}"
        );
        let p2 = r.prompt(2);
        assert!(
            p2.contains("- guard: tests/beam.test.js is marked (new)"),
            "{p2}"
        );
    }
}

/// A `Files:` entry marked (guard) and (new), in either marker order.
#[test]
fn a_guard_file_entry_marked_new_in_either_order_is_retried_and_then_saved() {
    for entry in [
        "- tests/beam.test.js (new) (guard)",
        "- tests/beam.test.js (guard) (new)",
    ] {
        let bad = GOOD.replace(
            "- tests/tickets.rs",
            &format!("{entry}\n- tests/tickets.rs"),
        );
        let r = rig(Some(&retry_body(&bad, GOOD)));
        let out = r.plan().unwrap();
        assert_eq!(
            out,
            PlannerOutcome::Saved {
                spec: "specs/close-ticket.md".into(),
                name: "close-ticket".into(),
                attempts: 2,
            },
            "entry {entry:?}"
        );
        let p2 = r.prompt(2);
        assert!(
            p2.contains("- guard: tests/beam.test.js is marked (new)"),
            "{p2}"
        );
    }
}

/// The observed bug: the spec lists the guard as (new) under `Files:` and
/// names it on the `Guard:` line, so the guard is not in the checkout.
#[test]
fn a_new_file_that_is_also_a_guard_is_retried_and_then_saved() {
    let bad = GOOD.replace(
        "- tests/tickets.rs\nGuard: tests/worktree.rs",
        "- tests/tickets.rs\n- tests/beam.test.js (new)\nGuard: tests/beam.test.js",
    );
    let r = rig(Some(&retry_body(&bad, GOOD)));
    let out = r.plan().unwrap();
    assert_eq!(
        out,
        PlannerOutcome::Saved {
            spec: "specs/close-ticket.md".into(),
            name: "close-ticket".into(),
            attempts: 2,
        }
    );
    let p2 = r.prompt(2);
    assert!(
        p2.contains("- guard: tests/beam.test.js does not exist in the checkout"),
        "{p2}"
    );
}

#[test]
fn a_guard_that_is_not_in_the_checkout_is_retried_and_then_saved() {
    let bad = GOOD.replace("Guard: tests/worktree.rs", "Guard: tests/beam.test.js");
    let r = rig(Some(&retry_body(&bad, GOOD)));
    let out = r.plan().unwrap();
    assert_eq!(
        out,
        PlannerOutcome::Saved {
            spec: "specs/close-ticket.md".into(),
            name: "close-ticket".into(),
            attempts: 2,
        }
    );
    let p2 = r.prompt(2);
    assert!(p2.contains("## Fix these"), "{p2}");
    // Revise in place: the retry prompt carries the previous attempt.
    assert!(p2.contains(bad.trim()), "{p2}");
    assert!(
        p2.contains("- guard: tests/beam.test.js does not exist in the checkout"),
        "{p2}"
    );
}

#[test]
fn a_persistent_guard_finding_escalates_and_writes_nothing() {
    let bad = GOOD.replace("Guard: tests/worktree.rs", "Guard: tests/beam.test.js");
    let r = rig(Some(&echo_body(&bad)));
    match r.plan().unwrap() {
        PlannerOutcome::Escalated { attempts, findings } => {
            assert_eq!(attempts, 2);
            assert_eq!(findings.len(), 2);
            for f in &findings {
                assert_eq!(f.len(), 1);
                assert!(
                    f[0].starts_with("guard: tests/beam.test.js does not exist in the checkout"),
                    "{}",
                    f[0]
                );
            }
        }
        other => panic!("expected escalation, got {other:?}"),
    }
    assert!(!r.checkout.join("specs").exists(), "nothing is written");
    assert_eq!(r.n_prompts(), 2);
}

#[test]
fn a_guard_outside_the_checkout_is_rejected() {
    let bad = GOOD.replace("Guard: tests/worktree.rs", "Guard: ../outside.js");
    let r = rig(Some(&retry_body(&bad, GOOD)));
    let out = r.plan().unwrap();
    assert_eq!(
        out,
        PlannerOutcome::Saved {
            spec: "specs/close-ticket.md".into(),
            name: "close-ticket".into(),
            attempts: 2,
        }
    );
    let p2 = r.prompt(2);
    assert!(
        p2.contains("guard: `../outside.js` must be a relative path inside the repo"),
        "{p2}"
    );
}

#[test]
fn valid_existing_guards_pass_on_the_first_attempt() {
    for guard in [
        "Guard: tests/worktree.rs",
        "Guard: none",
        "Guard: tests/worktree.rs, tests/worktree.rs",
    ] {
        let spec = GOOD.replace("Guard: tests/worktree.rs", guard);
        let r = rig(Some(&echo_body(&spec)));
        let out = r.plan().unwrap();
        assert_eq!(
            out,
            PlannerOutcome::Saved {
                spec: "specs/close-ticket.md".into(),
                name: "close-ticket".into(),
                attempts: 1,
            },
            "guard line {guard:?}"
        );
        assert_eq!(r.n_prompts(), 1, "guard line {guard:?}");
    }
}

#[test]
fn equivalent_guard_paths_are_normalized() {
    for guard in [
        "Guard: ./tests/worktree.rs",
        "Guard: `tests/worktree.rs`",
        "Guard: `./tests/worktree.rs`",
    ] {
        let spec = GOOD.replace("Guard: tests/worktree.rs", guard);
        let r = rig(Some(&echo_body(&spec)));
        let out = r.plan().unwrap();
        assert_eq!(
            out,
            PlannerOutcome::Saved {
                spec: "specs/close-ticket.md".into(),
                name: "close-ticket".into(),
                attempts: 1,
            },
            "guard line {guard:?}"
        );
    }
}

#[test]
fn a_guard_naming_an_existing_file_test_passes() {
    let spec = GOOD.replace(
        "Guard: tests/worktree.rs",
        "Guard: tests/worktree.rs::keeps_passing",
    );
    let r = rig(Some(&echo_body(&spec)));
    let out = r.plan().unwrap();
    assert_eq!(
        out,
        PlannerOutcome::Saved {
            spec: "specs/close-ticket.md".into(),
            name: "close-ticket".into(),
            attempts: 1,
        }
    );
}
