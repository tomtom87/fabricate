#![cfg(unix)]
//! The plan grill (docs/specs.md): static checks against the real code,
//! then a fresh reviewer per round; failed plans are revised in place, the
//! objections are kept with the plan, and two failed rounds escalate.

mod common;
use common::script;

use std::path::{Path, PathBuf};

use fabricate_core::config::GrillConfig;
use fabricate_core::grill::{
    grill_plan, plan_history, GrillError, GrillInput, PlanReader, PlanStatus, Verdict,
};
use fabricate_core::spec::Limits;

const SPEC: &str = "\
# close-ticket: Remove a ticket's worktree when it closes
Behaviour: a `ticket.closed` event removes the ticket's worktree.
Wiring: the `ticket.closed` route, owned by this spec
Depends: none
Files:
- src/worktree.rs
- tests/tickets.rs
Guard: tests/worktree.rs

## Tests
Acceptance: tests/tickets.rs::closing_removes_the_worktree
New: tests/tickets.rs::closing_removes_the_worktree
Update: none
";

const PLAN: &str = "\
# Plan: close-ticket
Spec: specs/close-ticket.md
Author: planner

## Steps
1. Write tests/tickets.rs::closing_removes_the_worktree; it fails.
2. Add remove_worktree to src/worktree.rs.
";

struct Rig {
    _dir: tempfile::TempDir,
    _tools: tempfile::TempDir,
    checkout: PathBuf,
    state: PathBuf,
    prompts: PathBuf,
    grill: GrillConfig,
}

/// A checkout with the spec, the plan, and the files the spec names. The
/// fake reviewer records each prompt it is sent, and objects when the plan
/// says `BUG`.
fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let co = dir.path().join("checkout");
    for d in ["specs", "plans", "src", "tests"] {
        std::fs::create_dir_all(co.join(d)).unwrap();
    }
    std::fs::write(co.join("specs/close-ticket.md"), SPEC).unwrap();
    std::fs::write(co.join("plans/close-ticket.md"), PLAN).unwrap();
    std::fs::write(co.join("src/worktree.rs"), "pub fn add() {}\n").unwrap();
    std::fs::write(co.join("tests/tickets.rs"), "#[test]\nfn opens() {}\n").unwrap();
    std::fs::write(co.join("tests/worktree.rs"), "#[test]\nfn adds() {}\n").unwrap();
    let prompts = dir.path().join("prompts");
    std::fs::create_dir(&prompts).unwrap();
    let tools = tempfile::tempdir().unwrap();
    let reviewer = script(
        tools.path(),
        "reviewer",
        &format!(
            "[ -z \"$FABRICATE_GRILL_ROUND\" ] && exit 0\nn=$(ls '{p}' | grep -vc env)\nf='{p}'/prompt-$((n+1))\ncat > \"$f\"\necho \"cwd=$PWD round=$FABRICATE_GRILL_ROUND\" >> \"$f.env\"\nif grep -q BUG \"$f\"; then echo '{{\"pass\": false, \"objections\": [\"step 2 calls remove_worktree, which is not in src/worktree.rs\"]}}'; else echo 'looks fine'; echo '{{\"pass\": true, \"objections\": []}}'; fi",
            p = prompts.display()
        ),
    );
    Rig {
        checkout: co,
        state: dir.path().join("state"),
        prompts,
        grill: GrillConfig {
            reviewer: vec![reviewer.to_string_lossy().into_owned()],
            reviewer_name: Some("fresh-reviewer".into()),
            ..GrillConfig::default()
        },
        _dir: dir,
        _tools: tools,
    }
}

impl Rig {
    fn grill(&self, event_id: &str) -> Result<Verdict, GrillError> {
        self.grill_with(event_id, &self.grill)
    }
    fn grill_with(&self, event_id: &str, g: &GrillConfig) -> Result<Verdict, GrillError> {
        grill_plan(&GrillInput {
            checkout: &self.checkout,
            state_root: &self.state,
            specs_dir: Path::new("specs"),
            plan: "plans/close-ticket.md",
            event_id,
            limits: Limits::default(),
            grill: g,
        })
        .map(|r| r.verdict)
    }
    fn plan_text(&self) -> String {
        std::fs::read_to_string(self.checkout.join("plans/close-ticket.md")).unwrap()
    }
    fn write_plan(&self, text: &str) {
        std::fs::write(self.checkout.join("plans/close-ticket.md"), text).unwrap();
    }
    fn edit_spec(&self, from: &str, to: &str) {
        let p = self.checkout.join("specs/close-ticket.md");
        let t = std::fs::read_to_string(&p).unwrap();
        std::fs::write(&p, t.replace(from, to)).unwrap();
    }
    fn reviews(&self) -> Vec<String> {
        let mut out = Vec::new();
        for i in 1.. {
            match std::fs::read_to_string(self.prompts.join(format!("prompt-{i}"))) {
                Ok(t) => out.push(t),
                Err(_) => break,
            }
        }
        out
    }
    fn record(&self) -> fabricate_core::grill::PlanRecord {
        PlanReader::new(&self.state)
            .get("close-ticket")
            .unwrap()
            .unwrap()
    }
}

fn objections(v: &Verdict) -> Vec<String> {
    match v {
        Verdict::Revise { objections, .. } | Verdict::Escalated { objections, .. } => {
            objections.clone()
        }
        other => panic!("expected a failed round, got {other:?}"),
    }
}

#[test]
fn a_good_plan_passes_a_fresh_reviewer_and_the_pass_is_kept_with_the_plan() {
    let r = rig();
    assert_eq!(r.grill("e1").unwrap(), Verdict::Approved { round: 1 });
    let reviews = r.reviews();
    assert_eq!(reviews.len(), 1);
    assert!(reviews[0].contains(SPEC) && reviews[0].contains("Add remove_worktree"));
    let env = std::fs::read_to_string(r.prompts.join("prompt-1.env")).unwrap();
    assert!(env.contains("round=1"), "{env}");
    assert!(
        env.contains(&format!(
            "cwd={}",
            r.checkout.canonicalize().unwrap().display()
        )) || env.contains(&format!("cwd={}", r.checkout.display())),
        "the reviewer runs in the real checkout: {env}"
    );
    let plan = r.plan_text();
    assert!(plan.starts_with(PLAN), "the plan is kept as written");
    assert!(
        plan.contains("## Grill history") && plan.contains("Round 1: passed"),
        "{plan}"
    );
    let rec = r.record();
    assert_eq!(rec.status, PlanStatus::Approved);
    assert_eq!(rec.rounds.len(), 1);
}

#[test]
fn a_failed_plan_is_kept_with_its_objections_and_revised_in_place() {
    let r = rig();
    r.write_plan(&format!("{PLAN}3. BUG: call it from nowhere.\n"));
    let v = r.grill("e1").unwrap();
    assert!(matches!(v, Verdict::Revise { round: 1, .. }), "{v:?}");
    assert!(objections(&v)[0].contains("remove_worktree"));
    let plan = r.plan_text();
    assert!(
        plan.contains("3. BUG"),
        "a rejected plan is never discarded"
    );
    assert!(
        plan.contains("Round 1: failed (reviewer)")
            && plan.contains("- step 2 calls remove_worktree"),
        "{plan}"
    );
    assert_eq!(r.record().status, PlanStatus::Revise);
    assert_eq!(r.record().rounds[0].objections, objections(&v));

    // Revise in place: drop the bad step, keep the history.
    let revised = plan.replace("3. BUG: call it from nowhere.\n", "");
    r.write_plan(&revised);
    assert_eq!(r.grill("e2").unwrap(), Verdict::Approved { round: 2 });
    let plan = r.plan_text();
    assert!(
        plan.contains("Round 1: failed") && plan.contains("Round 2: passed"),
        "{plan}"
    );
    // Fresh eyes: the second reviewer saw the plan, not the earlier objections.
    let reviews = r.reviews();
    assert_eq!(reviews.len(), 2);
    assert!(!reviews[1].contains("Grill history"), "{}", reviews[1]);
    assert!(!reviews[1].contains("step 2 calls remove_worktree"));
    assert!(
        reviews[1].contains("round=2")
            || std::fs::read_to_string(r.prompts.join("prompt-2.env"))
                .unwrap()
                .contains("round=2")
    );
}

#[test]
fn two_failed_rounds_escalate_and_stay_escalated_until_the_spec_changes() {
    let r = rig();
    r.write_plan(&format!("{PLAN}3. BUG\n"));
    assert!(matches!(
        r.grill("e1").unwrap(),
        Verdict::Revise { round: 1, .. }
    ));
    let v = r.grill("e2").unwrap();
    assert!(matches!(v, Verdict::Escalated { rounds: 2, .. }), "{v:?}");
    assert_eq!(r.record().status, PlanStatus::Escalated);
    assert!(
        r.plan_text().contains("escalated after 2 failed rounds"),
        "{}",
        r.plan_text()
    );

    // Grilling again without a re-spec changes nothing and runs no reviewer.
    let v = r.grill("e3").unwrap();
    assert!(matches!(v, Verdict::Blocked { .. }), "{v:?}");
    assert_eq!(r.reviews().len(), 2);

    // A re-spec (the spec changed) starts the rounds again; history is kept.
    r.edit_spec("Wiring: the", "Wiring: still the");
    r.write_plan(&r.plan_text().replace("3. BUG\n", ""));
    assert_eq!(r.grill("e4").unwrap(), Verdict::Approved { round: 1 });
    assert_eq!(r.reviews().len(), 3);
    let rec = r.record();
    assert_eq!(rec.status, PlanStatus::Approved);
    assert!(rec.rounds.len() >= 4, "{:?}", rec.rounds);
}

#[test]
fn max_rounds_is_configurable() {
    let r = rig();
    r.write_plan(&format!("{PLAN}3. BUG\n"));
    let one = GrillConfig {
        max_rounds: Some(1),
        ..r.grill.clone()
    };
    assert!(matches!(
        r.grill_with("e1", &one).unwrap(),
        Verdict::Escalated { rounds: 1, .. }
    ));
}

#[test]
fn static_checks_against_the_real_code_fail_fast_without_the_reviewer() {
    type Setup = Box<dyn Fn(&Rig)>;
    let cases: Vec<(&str, Setup, &str)> = vec![
        (
            "missing file",
            Box::new(|r: &Rig| r.edit_spec("- src/worktree.rs", "- src/close.rs")),
            "src/close.rs is not in the repo and not marked (new)",
        ),
        (
            "new file that exists",
            Box::new(|r: &Rig| r.edit_spec("- src/worktree.rs", "- src/worktree.rs (new)")),
            "marked (new) but already exists",
        ),
        (
            "acceptance test already there",
            Box::new(|r: &Rig| {
                std::fs::write(
                    r.checkout.join("tests/tickets.rs"),
                    "#[test]\nfn closing_removes_the_worktree() {}\n",
                )
                .unwrap()
            }),
            "already exists",
        ),
        (
            "depends on a missing spec",
            Box::new(|r: &Rig| r.edit_spec("Depends: none", "Depends: open-ticket")),
            "open-ticket",
        ),
        (
            "plan names a file the spec does not list",
            Box::new(|r: &Rig| r.write_plan(&format!("{PLAN}3. Also edit `src/dispatcher.rs`.\n"))),
            "src/dispatcher.rs",
        ),
        (
            "plan proposes a timer",
            Box::new(|r: &Rig| r.write_plan(&format!("{PLAN}3. Retry after 30 seconds.\n"))),
            "what event",
        ),
        (
            "author grills their own plan",
            Box::new(|r: &Rig| {
                r.write_plan(&PLAN.replace("Author: planner", "Author: fresh-reviewer"))
            }),
            "fresh reviewer",
        ),
        (
            "spec lint",
            Box::new(|r: &Rig| {
                r.edit_spec(
                    "- tests/tickets.rs",
                    "- src/a.rs (new)\n- src/b.rs (new)\n- tests/tickets.rs",
                )
            }),
            "code files",
        ),
    ];
    for (what, setup, expect) in cases {
        let r = rig();
        setup(&r);
        let v = r.grill("e1").unwrap();
        let obj = match &v {
            Verdict::Revise { objections, .. } => objections.join("\n"),
            other => panic!("{what}: expected a failed round, got {other:?}"),
        };
        assert!(obj.contains(expect), "{what}: {obj}");
        assert!(r.reviews().is_empty(), "{what}: the reviewer must not run");
        assert!(
            r.plan_text().contains("Round 1: failed (static checks)"),
            "{what}"
        );
    }
}

#[test]
fn an_oversized_plan_is_reported_not_sent_and_not_counted() {
    let r = rig();
    std::fs::write(r.checkout.join("src/worktree.rs"), "x".repeat(40_000)).unwrap();
    let small = GrillConfig {
        max_prompt_tokens: Some(5_000),
        ..r.grill.clone()
    };
    let v = r.grill_with("e1", &small).unwrap();
    let Verdict::Oversized { tokens, limit } = v else {
        panic!("{v:?}")
    };
    assert!(tokens > 10_000 && limit == 5_000, "{tokens} {limit}");
    assert!(r.reviews().is_empty(), "an oversized plan is not sent");
    let rec = r.record();
    assert_eq!((rec.status, rec.failed_rounds), (PlanStatus::Oversized, 0));
    assert!(r.plan_text().contains("oversized"), "{}", r.plan_text());
    // With the default budget it goes through.
    assert_eq!(r.grill("e2").unwrap(), Verdict::Approved { round: 1 });
}

#[test]
fn a_reviewer_that_fails_or_answers_badly_does_not_burn_a_round() {
    let r = rig();
    let tools = tempfile::tempdir().unwrap();
    for (name, body) in [
        ("garbled", "[ -z \"$FABRICATE_GRILL_ROUND\" ] && exit 0\ncat >/dev/null\necho 'I think it is fine'"),
        ("crashes", "[ -z \"$FABRICATE_GRILL_ROUND\" ] && exit 0\ncat >/dev/null\necho boom >&2\nexit 3"),
        ("contradicts", "[ -z \"$FABRICATE_GRILL_ROUND\" ] && exit 0\ncat >/dev/null\necho '{\"pass\": true, \"objections\": [\"but this\"]}'"),
    ] {
        let g = GrillConfig {
            reviewer: vec![script(tools.path(), name, body).to_string_lossy().into_owned()],
            ..r.grill.clone()
        };
        let v = r.grill_with(name, &g).unwrap();
        if name == "contradicts" {
            // pass with objections is a fail: the objections win.
            assert!(matches!(v, Verdict::Revise { round: 1, .. }), "{v:?}");
        } else {
            assert!(matches!(v, Verdict::ReviewerFailed { .. }), "{name}: {v:?}");
            assert_eq!(r.record().failed_rounds, 0, "{name}");
        }
    }
    let none = GrillConfig {
        reviewer: vec![],
        ..r.grill.clone()
    };
    let r2 = rig();
    let v = r2.grill_with("e1", &none).unwrap();
    let Verdict::ReviewerFailed { reason } = v else {
        panic!("{v:?}")
    };
    assert!(reason.contains("reviewer"), "{reason}");
}

#[test]
fn bad_requests_are_errors_and_write_nothing() {
    let r = rig();
    for plan in ["../outside.md", "/etc/passwd", "plans/missing.md"] {
        let res = grill_plan(&GrillInput {
            checkout: &r.checkout,
            state_root: &r.state,
            specs_dir: Path::new("specs"),
            plan,
            event_id: "e1",
            limits: Limits::default(),
            grill: &r.grill,
        });
        assert!(
            matches!(res, Err(GrillError::BadRequest(_))),
            "{plan}: {res:?}"
        );
    }
    r.write_plan(&PLAN.replace("Spec: specs/close-ticket.md\n", ""));
    assert!(matches!(r.grill("e1"), Err(GrillError::BadRequest(_))));
    assert!(PlanReader::new(&r.state).list().unwrap().is_empty());
    assert!(r.reviews().is_empty());
}

#[test]
fn the_history_section_is_parsed_back_out_of_the_plan() {
    let r = rig();
    r.write_plan(&format!("{PLAN}3. BUG\n"));
    r.grill("e1").unwrap();
    let text = r.plan_text();
    let (body, history) = plan_history(&text);
    assert!(body.trim_end().ends_with("3. BUG"), "{body}");
    assert!(history.unwrap().contains("Round 1"));
}

#[test]
fn a_plan_that_mentions_a_path_as_content_passes_the_static_check() {
    // A path the plan only mentions as content is not a touched file:
    // the static check passes and the fresh reviewer runs.
    let r = rig();
    r.write_plan(&format!(
        "{PLAN}3. The deliverable must contain the text `scripts/check.sh`.\n"
    ));
    assert_eq!(r.grill("e1").unwrap(), Verdict::Approved { round: 1 });
    assert_eq!(
        r.reviews().len(),
        1,
        "the static checks pass, so the reviewer runs"
    );
    assert!(
        r.plan_text().contains("Round 1: passed (reviewer)"),
        "{}",
        r.plan_text()
    );

    // A path the plan edits is still a touched file, and the objection
    // says the plan touches it rather than names it.
    let r = rig();
    r.write_plan(&format!("{PLAN}3. Also edit `src/dispatcher.rs`.\n"));
    let v = r.grill("e1").unwrap();
    let obj = objections(&v).join("\n");
    assert!(obj.contains("src/dispatcher.rs"), "{obj}");
    assert!(
        obj.contains("touches"),
        "the objection says the plan touches the file: {obj}"
    );
    assert!(r.reviews().is_empty(), "the reviewer must not run");
}
