#![cfg(unix)]
//! The plan writer (docs/specs.md): any command that turns a linted spec
//! into a plan, checked and retried in place until it is clean or the
//! attempts run out.

mod common;
use common::script;

use std::path::PathBuf;

use fabricate_core::config::Config;
use fabricate_core::planwriter::{write_plan, PlanWriterError, PlanWriterOutcome};

/// The known-good, lint-clean spec (name `close-ticket`); its `Files:` exist
/// in the checkout (the `(new)` one does not) and its acceptance test is new.
const SPEC: &str = "\
# close-ticket: Remove a ticket's worktree when it closes
Behaviour: a `ticket.closed` event removes the ticket's worktree.
Wiring: the `ticket.closed` route, owned by this spec
Kind: wiring            (optional: only for a wiring spec)
Depends: none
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

/// A clean plan for the spec, with the given ticket and author.
fn good_plan(ticket: &str, author: &str) -> String {
    format!(
        "\
# Plan: close-ticket
Spec: specs/close-ticket.md
Ticket: {ticket}
Author: {author}

## Steps
1. Write tests/tickets.rs::closing_removes_the_worktree; it fails first.
2. Add remove_worktree to src/worktree.rs; the test passes.
"
    )
}

/// A plan writer that records every prompt in the prompts dir and prints
/// `plan`. `{prompts}` is filled in by `rig`; the guard line makes the
/// `script` warm-up run a no-op.
fn echo_body(plan: &str) -> String {
    format!(
        r#"[ -z "$FABRICATE_PLAN_WRITER" ] && exit 0
n=$(ls '{{prompts}}' 2>/dev/null | wc -l)
f='{{prompts}}'/prompt-$((n+1))
cat > "$f"
cat <<'EOF'
{plan}
EOF
"#,
        plan = plan
    )
}

/// A plan writer that prints the bad plan until its prompt carries the
/// findings, then the good one.
fn retry_body(bad: &str, good: &str) -> String {
    format!(
        r#"[ -z "$FABRICATE_PLAN_WRITER" ] && exit 0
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

/// A plan writer that wraps the plan in a ``` fence.
fn fenced_body(plan: &str) -> String {
    format!(
        r#"[ -z "$FABRICATE_PLAN_WRITER" ] && exit 0
n=$(ls '{{prompts}}' 2>/dev/null | wc -l)
f='{{prompts}}'/prompt-$((n+1))
cat > "$f"
echo '```'
cat <<'EOF'
{plan}
EOF
echo '```'
"#,
        plan = plan
    )
}

/// A plan writer that prints nothing and exits 1.
const EXIT_BODY: &str = r#"[ -z "$FABRICATE_PLAN_WRITER" ] && exit 0
n=$(ls '{prompts}' 2>/dev/null | wc -l)
f='{prompts}'/prompt-$((n+1))
cat > "$f"
exit 1
"#;

struct Rig {
    _dir: tempfile::TempDir,
    _tools: tempfile::TempDir,
    checkout: PathBuf,
    prompts: PathBuf,
    cfg: Config,
}

/// A checkout holding a lint-clean spec whose `Files:` exist, and a fake
/// plan writer that records every prompt it is sent in `prompts/`. `body` is
/// the plan writer script, or `None` for no `[plan_writer] command`; `extra`
/// is additional toml appended to the config.
fn rig(body: Option<&str>, extra: &str) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    let checkout = dir.path().join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    // The lint-clean spec.
    std::fs::create_dir_all(checkout.join("specs")).unwrap();
    std::fs::write(checkout.join("specs/close-ticket.md"), SPEC).unwrap();
    // The spec's `Files:` (the `(new)` one is left absent).
    std::fs::create_dir_all(checkout.join("src")).unwrap();
    std::fs::write(checkout.join("src/worktree.rs"), "// worktree\n").unwrap();
    std::fs::create_dir_all(checkout.join("tests")).unwrap();
    std::fs::write(checkout.join("tests/tickets.rs"), "// tickets\n").unwrap();
    std::fs::write(checkout.join("tests/worktree.rs"), "// worktree tests\n").unwrap();
    let prompts = dir.path().join("prompts");
    std::fs::create_dir(&prompts).unwrap();
    let command: Vec<String> = body
        .map(|b| {
            let b = b.replace("{prompts}", &prompts.display().to_string());
            script(tools.path(), "planwriter", &b)
                .to_string_lossy()
                .into_owned()
        })
        .into_iter()
        .collect();
    let cmd = serde_json::to_string(&command).unwrap();
    let cfg = Config::from_toml_str(&format!(
        r#"
[factory]
name = "planwriter"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[plan_writer]
command = {cmd}
{extra}
"#,
        root = dir.path().display(),
        co = checkout.display(),
        extra = extra,
    ))
    .unwrap();
    Rig {
        _dir: dir,
        _tools: tools,
        checkout,
        prompts,
        cfg,
    }
}

impl Rig {
    fn write(&self, ticket: &str) -> Result<PlanWriterOutcome, PlanWriterError> {
        write_plan(&self.cfg, "specs/close-ticket.md", ticket)
    }
    fn plan_path(&self) -> PathBuf {
        self.checkout.join("plans/close-ticket.md")
    }
    fn prompt(&self, n: usize) -> String {
        std::fs::read_to_string(self.prompts.join(format!("prompt-{n}"))).unwrap()
    }
    fn n_prompts(&self) -> usize {
        std::fs::read_dir(&self.prompts).unwrap().count()
    }
}

#[test]
fn a_good_plan_is_checked_and_saved() {
    let r = rig(Some(&echo_body(&good_plan("1071", "plan-writer"))), "");
    let out = r.write("1071").unwrap();
    assert_eq!(
        out,
        PlanWriterOutcome::Saved {
            plan: "plans/close-ticket.md".into(),
            name: "close-ticket".into(),
            attempts: 1,
        }
    );
    assert_eq!(r.n_prompts(), 1);
    let saved = std::fs::read_to_string(r.plan_path()).unwrap();
    assert_eq!(saved.trim(), good_plan("1071", "plan-writer").trim());
    let p = r.prompt(1);
    assert!(p.contains("close-ticket"), "the spec is in the prompt: {p}");
    assert!(p.contains("Plan format"), "{p}");
    assert!(p.contains("Ticket: 1071"), "{p}");
    assert!(p.contains("Author: plan-writer"), "{p}");
    assert!(!p.contains("## Fix these"), "{p}");
}

#[test]
fn a_bad_plan_is_retried_with_the_findings_and_then_saved() {
    let bad = good_plan("WRONG", "plan-writer");
    let good = good_plan("1071", "plan-writer");
    let r = rig(Some(&retry_body(&bad, &good)), "");
    let out = r.write("1071").unwrap();
    assert_eq!(
        out,
        PlanWriterOutcome::Saved {
            plan: "plans/close-ticket.md".into(),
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
    // And the finding about the wrong ticket.
    assert!(p2.contains("Ticket"), "{p2}");
    let saved = std::fs::read_to_string(r.plan_path()).unwrap();
    assert_eq!(saved.trim(), good.trim());
}

#[test]
fn persistent_failure_escalates_and_writes_nothing() {
    let r = rig(Some(&echo_body(&good_plan("WRONG", "plan-writer"))), "");
    match r.write("1071").unwrap() {
        PlanWriterOutcome::Escalated { attempts, findings } => {
            assert_eq!(attempts, 2);
            assert_eq!(findings.len(), 2);
            for f in &findings {
                assert!(
                    f.iter().any(|x| x.contains("Ticket")),
                    "a finding about the wrong ticket: {f:?}"
                );
            }
        }
        other => panic!("expected escalation, got {other:?}"),
    }
    assert!(!r.checkout.join("plans").exists(), "nothing is written");
    assert_eq!(r.n_prompts(), 2);
}

#[test]
fn the_author_must_not_be_the_reviewer() {
    let plan = good_plan("1071", "plan-writer");
    let extra = "\n[grill]\nreviewer_name = \"plan-writer\"\n";
    let r = rig(Some(&echo_body(&plan)), extra);
    match r.write("1071").unwrap() {
        PlanWriterOutcome::Escalated { attempts, findings } => {
            assert_eq!(attempts, 2);
            for f in &findings {
                assert!(
                    f.iter().any(|x| x.contains("reviewer")),
                    "a finding says the author is the reviewer: {f:?}"
                );
            }
        }
        other => panic!("expected escalation, got {other:?}"),
    }
    assert!(!r.checkout.join("plans").exists(), "nothing is written");
}

#[test]
fn a_fenced_output_is_unwrapped() {
    let r = rig(Some(&fenced_body(&good_plan("1071", "plan-writer"))), "");
    let out = r.write("1071").unwrap();
    assert_eq!(
        out,
        PlanWriterOutcome::Saved {
            plan: "plans/close-ticket.md".into(),
            name: "close-ticket".into(),
            attempts: 1,
        }
    );
    let saved = std::fs::read_to_string(r.plan_path()).unwrap();
    assert!(!saved.starts_with("```"), "{saved}");
    assert_eq!(saved.trim(), good_plan("1071", "plan-writer").trim());
}

#[test]
fn empty_output_and_nonzero_exit_are_failed_attempts() {
    let r = rig(Some(EXIT_BODY), "");
    match r.write("1071").unwrap() {
        PlanWriterOutcome::Escalated { attempts, findings } => {
            assert_eq!(attempts, 2);
            assert_eq!(findings.len(), 2);
            for f in &findings {
                assert_eq!(
                    f,
                    &vec!["plan writer: plan writer printed nothing / exited 1".to_string()]
                );
            }
        }
        other => panic!("expected escalation, got {other:?}"),
    }
    assert!(!r.checkout.join("plans").exists(), "nothing is written");
}

#[test]
fn no_command_is_an_error() {
    let r = rig(None, "");
    let err = r.write("1071").unwrap_err();
    assert!(matches!(err, PlanWriterError::NoCommand));
    assert_eq!(err.to_string(), "no [plan_writer] command is configured");
}

#[test]
fn an_existing_plan_is_never_overwritten() {
    let r = rig(Some(&echo_body(&good_plan("1071", "plan-writer"))), "");
    let p = r.plan_path();
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, "the original plan\n").unwrap();
    let err = r.write("1071").unwrap_err();
    assert!(
        matches!(err, PlanWriterError::AlreadyExists(ref rel) if rel == "plans/close-ticket.md")
    );
    assert_eq!(
        err.to_string(),
        "plan `plans/close-ticket.md` already exists"
    );
    assert_eq!(
        std::fs::read_to_string(&p).unwrap(),
        "the original plan\n",
        "an existing plan is never overwritten"
    );
}

#[test]
fn the_plan_writer_prompt_names_the_factory_test_runner() {
    let extra = "\n[coder]\ntest = [\"cargo\", \"test\", \"--test\", \"{stem}\", \"{test}\"]\n";
    let r = rig(Some(&echo_body(&good_plan("1071", "plan-writer"))), extra);
    // A Cargo.toml in the checkout: the detected language is rust.
    std::fs::write(
        r.checkout.join("Cargo.toml"),
        "[package]\nname = \"n\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    let out = r.write("1071").unwrap();
    assert_eq!(
        out,
        PlanWriterOutcome::Saved {
            plan: "plans/close-ticket.md".into(),
            name: "close-ticket".into(),
            attempts: 1,
        }
    );
    let p = r.prompt(1);
    assert!(p.contains("Language: rust"), "{p}");
    assert!(p.contains("cargo test --test {stem} {test}"), "{p}");
}
