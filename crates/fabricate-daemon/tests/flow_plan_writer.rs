#![cfg(unix)]
//! Flow scenario F17: a linted spec is written into a plan by the
//! `plan-writer` stage, and the plan is grilled. Real `fabricated`
//! processes, real git, a scripted plan writer and a scripted reviewer.

mod common;

use std::path::PathBuf;

use common::*;

/// The lint-clean spec (name `close-ticket`); its `Files:` exist in the
/// checkout (the `(new)` one does not) and its acceptance test is new.
const SPEC: &str = "\
# close-ticket: Remove a ticket's worktree when it closes
Behaviour: a `ticket.closed` event removes the ticket's worktree.
Wiring: the `ticket.closed` route, owned by this spec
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

/// A plan writer that always prints a clean plan for the spec, with the
/// ticket it is told.
fn good_writer(ticket: &str) -> String {
    format!(
        r#"[ -z "$FABRICATE_PLAN_WRITER" ] && exit 0
cat >/dev/null
cat <<'EOF'
# Plan: close-ticket
Spec: specs/close-ticket.md
Ticket: {ticket}
Author: plan-writer

## Steps
1. Write tests/tickets.rs::closing_removes_the_worktree; it fails first.
2. Add remove_worktree to src/worktree.rs; the test passes.
EOF
"#
    )
}

/// A plan writer that always prints a plan with the wrong `Ticket:` line,
/// so it never passes the checks and escalates.
const BAD_WRITER: &str = r#"[ -z "$FABRICATE_PLAN_WRITER" ] && exit 0
cat >/dev/null
cat <<'EOF'
# Plan: close-ticket
Spec: specs/close-ticket.md
Ticket: WRONG
Author: plan-writer

## Steps
1. Write tests/tickets.rs::closing_removes_the_worktree; it fails first.
EOF
"#;

/// A scripted reviewer that passes any plan (the quickstart reviewer).
const REVIEWER: &str = r#"[ -z "$FABRICATE_GRILL_ROUND" ] && exit 0
cat >/dev/null
echo '{"pass": true, "objections": []}'
"#;

struct F17 {
    dir: tempfile::TempDir,
    _tools: tempfile::TempDir,
    cfg: PathBuf,
}

/// A factory over a real git checkout holding the lint-clean spec, with a
/// scripted plan writer and a scripted reviewer.
fn rig(writer: &str) -> F17 {
    let dir = tempfile::tempdir().unwrap();
    let co = init_repo(dir.path());
    std::fs::create_dir_all(co.join("specs")).unwrap();
    std::fs::write(co.join("specs/close-ticket.md"), SPEC).unwrap();
    std::fs::create_dir_all(co.join("src")).unwrap();
    std::fs::write(co.join("src/worktree.rs"), "pub fn add() {}\n").unwrap();
    std::fs::create_dir_all(co.join("tests")).unwrap();
    std::fs::write(co.join("tests/tickets.rs"), "// tickets\n").unwrap();
    std::fs::write(co.join("tests/worktree.rs"), "// worktree tests\n").unwrap();
    let tools = tempfile::tempdir().unwrap();
    let writer = script(tools.path(), "planwriter", writer);
    let reviewer = script(tools.path(), "reviewer", REVIEWER);
    let cfg = dir.path().join("fabricate.toml");
    std::fs::write(
        &cfg,
        format!(
            r#"
[factory]
name = "flow-f17"
state_root = "root"

[repo]
forge = "github"
owner = "demo"
name = "demo"
checkout = "checkout"

[plan_writer]
command = ["{writer}"]

[grill]
reviewer = ["{rev}"]
reviewer_name = "fresh-reviewer"

[[lanes]]
name = "specs"
slots = 1
stage = "spec-lint"

[[lanes]]
name = "plan-writer"
slots = 1
stage = "plan-writer"

[[lanes]]
name = "grill"
slots = 1
stage = "grill"

[[lanes]]
name = "operator"
slots = 1

[[routes]]
kind = "spec.saved"
lane = "specs"

[[routes]]
kind = "spec.linted"
lane = "plan-writer"

[[routes]]
kind = "plan.saved"
lane = "grill"

[[routes]]
kind = "plan.approved"
lane = "operator"
"#,
            writer = writer.display(),
            rev = reviewer.display(),
        ),
    )
    .unwrap();
    F17 {
        dir,
        _tools: tools,
        cfg,
    }
}

impl F17 {
    fn co(&self) -> PathBuf {
        self.dir.path().join("checkout")
    }
    /// The stage results a `work <lane> --drain` printed, as JSON lines.
    fn work(&self, lane: &str) -> Vec<serde_json::Value> {
        run(&self.cfg, &["work", lane, "--drain"])
            .lines()
            .map(json)
            .collect()
    }
    /// The one line whose `result` is `kind`.
    fn result(&self, lines: &[serde_json::Value], kind: &str) -> serde_json::Value {
        lines
            .iter()
            .find(|l| l["result"] == kind)
            .cloned()
            .unwrap_or_else(|| panic!("no `{kind}` among {lines:?}"))
    }
    fn state(&self) -> serde_json::Value {
        json(&run(&self.cfg, &["state"]))
    }
    /// The kinds queued or running on a lane.
    fn lane(&self, name: &str) -> Vec<String> {
        let st = self.state();
        let lane = st["lanes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["lane"] == name)
            .unwrap()
            .clone();
        ["running", "queued"]
            .iter()
            .flat_map(|k| lane[*k].as_array().unwrap().clone())
            .map(|j| j["kind"].as_str().unwrap().to_owned())
            .collect()
    }
    /// Start the chain from a `spec.saved` carrying the spec and the ticket.
    fn save_spec(&self, ticket: &str) {
        run(
            &self.cfg,
            &[
                "emit",
                "spec.saved",
                "--payload",
                &format!(r#"{{"spec":"specs/close-ticket.md","ticket":"{ticket}"}}"#),
            ],
        );
    }
}

#[test]
fn f17_a_linted_spec_becomes_a_plan_the_grill_approves() {
    let f = rig(&good_writer("T-17"));
    f.save_spec("T-17");

    // spec.saved -> specs: the spec-lint stage lints it and passes the
    // ticket through to spec.linted.
    run(&f.cfg, &["drain"]);
    let specs = f.work("specs");
    let linted = f.result(&specs, "spec.linted");
    assert_eq!(linted["detail"]["spec"], "specs/close-ticket.md");
    assert_eq!(linted["detail"]["name"], "close-ticket");
    assert_eq!(linted["detail"]["ticket"], "T-17");

    // spec.linted -> plan-writer: the plan writer writes the plan.
    run(&f.cfg, &["drain"]);
    let pw = f.work("plan-writer");
    let saved = f.result(&pw, "plan.saved");
    assert_eq!(saved["detail"]["plan"], "plans/close-ticket.md");
    assert_eq!(saved["detail"]["name"], "close-ticket");
    assert_eq!(saved["detail"]["ticket"], "T-17");
    assert_eq!(saved["detail"]["attempts"], 1);

    // The plan file is in the checkout, with the Ticket line.
    let plan = f.co().join("plans/close-ticket.md");
    assert!(plan.is_file(), "{}", plan.display());
    let text = std::fs::read_to_string(&plan).unwrap();
    assert!(text.contains("Ticket: T-17"), "{text}");

    // plan.saved -> grill: the fresh reviewer approves it.
    run(&f.cfg, &["drain"]);
    let grill = f.work("grill");
    let approved = f.result(&grill, "plan.approved");
    assert_eq!(approved["detail"]["plan"], "plans/close-ticket.md");

    // plan.approved -> operator: the operator lane waits for the person.
    run(&f.cfg, &["drain"]);
    assert_eq!(f.lane("operator"), vec!["plan.approved"]);
}

#[test]
fn f17_a_plan_writer_that_never_passes_escalates() {
    let f = rig(BAD_WRITER);
    f.save_spec("T-17");

    run(&f.cfg, &["drain"]);
    let specs = f.work("specs");
    assert_eq!(
        f.result(&specs, "spec.linted")["detail"]["name"],
        "close-ticket"
    );

    run(&f.cfg, &["drain"]);
    let pw = f.work("plan-writer");
    let esc = f.result(&pw, "plan.write.escalated");
    assert_eq!(esc["detail"]["ticket"], "T-17");
    assert_eq!(esc["detail"]["spec"], "specs/close-ticket.md");
    // Two attempts (the default budget), each kept with its findings.
    assert_eq!(esc["detail"]["attempts"], 2);
    let findings = esc["detail"]["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 2);
    assert!(
        findings[0][0].as_str().unwrap().contains("Ticket"),
        "a finding about the wrong ticket: {findings:?}"
    );

    // Nothing was written.
    assert!(
        !f.co().join("plans").exists(),
        "a plan file was written on escalation"
    );
}
