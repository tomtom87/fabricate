#![cfg(unix)]
//! Flow scenario F6: a ticket goes issue → spec → plan → grill pass or
//! fail, with the history kept in the repo. Real processes, real git.
//! See docs/flow/F6-spec-plan-grill.md.

mod common;

use std::path::PathBuf;

use common::*;

const SPEC: &str = "\
# close-ticket: Remove a ticket's worktree when it closes
Behaviour: a `ticket.closed` event removes the ticket's worktree.
Wiring: the `ticket.closed` route, owned by this spec
Depends: none
Files:
- src/worktree.rs
- tests/tickets.rs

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
1. Write tests/tickets.rs::closing_removes_the_worktree; it fails first.
2. Add remove_worktree to src/worktree.rs; the test passes.
";

struct F6 {
    dir: tempfile::TempDir,
    _tools: tempfile::TempDir,
    cfg: PathBuf,
    calls: PathBuf,
}

/// A factory over a real git checkout. The fake reviewer logs each call
/// and objects while the plan says `BUG`.
fn rig(extra: &str) -> F6 {
    let dir = tempfile::tempdir().unwrap();
    let co = init_repo(dir.path());
    for d in ["specs", "plans", "src", "tests"] {
        std::fs::create_dir_all(co.join(d)).unwrap();
    }
    std::fs::write(co.join("src/worktree.rs"), "pub fn add() {}\n").unwrap();
    std::fs::write(co.join("tests/tickets.rs"), "\n").unwrap();
    git(&co, &["add", "."]);
    git(&co, &["commit", "-q", "-m", "code"]);
    let tools = tempfile::tempdir().unwrap();
    let calls = dir.path().join("reviewer.calls");
    let reviewer = script(
        tools.path(),
        "reviewer",
        &format!(
            "[ -z \"$FABRICATE_GRILL_ROUND\" ] && exit 0\nin=$(cat)\necho \"round=$FABRICATE_GRILL_ROUND plan=$FABRICATE_GRILL_PLAN\" >> '{}'\ncase \"$in\" in *BUG*) echo '{{\"pass\": false, \"objections\": [\"step 3 calls prune_branches, which does not exist\"]}}';; *) echo '{{\"pass\": true, \"objections\": []}}';; esac",
            calls.display()
        ),
    );
    let cfg = dir.path().join("fabricate.toml");
    std::fs::write(
        &cfg,
        format!(
            r#"
[factory]
name = "flow-f6"
state_root = "root"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "checkout"

[worktrees]
root = "wt"
backend = "plain"

[grill]
reviewer = ["{rev}"]
reviewer_name = "fresh-reviewer"
{extra}

[[lanes]]
name = "specs"
slots = 1
stage = "spec-lint"

[[lanes]]
name = "grill"
slots = 1
stage = "grill"

[[lanes]]
name = "planner"
slots = 1

[[lanes]]
name = "coder"
slots = 1

[[lanes]]
name = "operator"
slots = 1

[[routes]]
kind = "spec.saved"
lane = "specs"

[[routes]]
kind = "plan.saved"
lane = "grill"

[[routes]]
kind = "spec.*"
lane = "planner"

[[routes]]
kind = "plan.revise"
lane = "planner"

[[routes]]
kind = "plan.oversized"
lane = "planner"

[[routes]]
kind = "plan.approved"
lane = "coder"

[[routes]]
kind = "plan.escalated"
lane = "operator"

[[routes]]
kind = "plan.blocked"
lane = "operator"

[[routes]]
kind = "plan.reviewer.failed"
lane = "operator"
"#,
            rev = reviewer.display()
        ),
    )
    .unwrap();
    F6 {
        dir,
        _tools: tools,
        cfg,
        calls,
    }
}

impl F6 {
    fn co(&self) -> PathBuf {
        self.dir.path().join("checkout")
    }
    fn write(&self, rel: &str, text: &str) {
        std::fs::write(self.co().join(rel), text).unwrap();
    }
    fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.co().join(rel)).unwrap()
    }
    /// Emit, then run the dispatcher and the stage workers (separate
    /// processes) until the work is done. Returns the stage results.
    fn emit_drain(&self, kind: &str, payload: &str) -> Vec<serde_json::Value> {
        run(&self.cfg, &["emit", kind, "--payload", payload]);
        let mut out = Vec::new();
        loop {
            run(&self.cfg, &["drain"]);
            let mut ran = 0;
            for lane in ["specs", "grill"] {
                for l in run(&self.cfg, &["work", lane, "--drain"]).lines().map(json) {
                    ran += 1;
                    out.push(l);
                }
            }
            if ran == 0 {
                return out;
            }
        }
    }
    fn save_spec(&self) -> Vec<serde_json::Value> {
        self.emit_drain("spec.saved", r#"{"spec":"specs/close-ticket.md"}"#)
    }
    fn save_plan(&self) -> Vec<serde_json::Value> {
        self.emit_drain("plan.saved", r#"{"plan":"plans/close-ticket.md"}"#)
    }
    fn state(&self) -> serde_json::Value {
        json(&run(&self.cfg, &["state"]))
    }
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
    fn reviews(&self) -> usize {
        std::fs::read_to_string(&self.calls)
            .unwrap_or_default()
            .lines()
            .count()
    }
}

fn results(v: &[serde_json::Value]) -> Vec<&str> {
    v.iter().map(|s| s["result"].as_str().unwrap()).collect()
}

#[test]
fn f6_issue_spec_plan_grill_fail_revise_pass_with_history_in_the_repo() {
    let f = rig("");
    // Issue → ticket: the ticket gets its lane and worktree (F4).
    run(&f.cfg, &["open", "T-1"]);
    run(&f.cfg, &["drain"]);
    assert!(f.dir.path().join("wt/T-1/README").is_file());

    // Spec: saved, linted on the specs lane, handed to the planner.
    f.write("specs/close-ticket.md", SPEC);
    assert_eq!(results(&f.save_spec()), vec!["spec.linted"]);
    assert_eq!(f.lane("planner"), vec!["spec.linted"]);

    // Plan with a defect: the fresh reviewer fails it, it goes back to the planner.
    f.write(
        "plans/close-ticket.md",
        &format!("{PLAN}3. BUG: also prune old branches.\n"),
    );
    let r = f.save_plan();
    assert_eq!(results(&r), vec!["plan.revise"]);
    assert_eq!(
        r[0]["detail"]["objections"][0],
        "step 3 calls prune_branches, which does not exist"
    );
    assert!(f.lane("planner").contains(&"plan.revise".to_owned()));

    // Revised in place: the history stays, the defect goes.
    let revised = f
        .read("plans/close-ticket.md")
        .replace("3. BUG: also prune old branches.\n", "");
    assert!(revised.contains("Round 1: failed (reviewer)"));
    f.write("plans/close-ticket.md", &revised);
    assert_eq!(results(&f.save_plan()), vec!["plan.approved"]);
    assert_eq!(f.lane("coder"), vec!["plan.approved"]);
    assert_eq!(f.reviews(), 2, "one fresh reviewer per round");

    let plan = f.read("plans/close-ticket.md");
    assert!(plan.starts_with(PLAN), "{plan}");
    assert!(
        plan.contains("Round 1: failed (reviewer)")
            && plan.contains("- step 3 calls prune_branches")
    );
    assert!(plan.contains("Round 2: passed (reviewer)"));
    let st = f.state();
    let rec = &st["plans"][0];
    assert_eq!(
        (rec["name"].as_str(), rec["status"].as_str()),
        (Some("close-ticket"), Some("approved"))
    );
    assert_eq!(rec["rounds"].as_array().unwrap().len(), 2);

    // History is preserved in the repo: the plan file, with its rounds, is committed.
    git(&f.co(), &["add", "specs", "plans"]);
    git(
        &f.co(),
        &["commit", "-q", "-m", "close-ticket: spec and grilled plan"],
    );
    let shown = git(&f.co(), &["show", "HEAD:plans/close-ticket.md"]);
    assert!(shown.contains("Round 1: failed") && shown.contains("Round 2: passed"));
}

#[test]
fn f6_two_failed_rounds_escalate_and_only_a_respec_unblocks() {
    let f = rig("");
    f.write("specs/close-ticket.md", SPEC);
    f.write("plans/close-ticket.md", &format!("{PLAN}3. BUG\n"));
    assert_eq!(results(&f.save_plan()), vec!["plan.revise"]);
    assert_eq!(results(&f.save_plan()), vec!["plan.escalated"]);
    assert_eq!(f.lane("operator"), vec!["plan.escalated"]);
    assert!(f
        .read("plans/close-ticket.md")
        .contains("escalated after 2 failed rounds"));

    // Saving again without a re-spec: blocked, no reviewer.
    assert_eq!(results(&f.save_plan()), vec!["plan.blocked"]);
    assert_eq!(f.reviews(), 2);

    // Re-spec, revise, and it is grilled again from round 1.
    f.write(
        "specs/close-ticket.md",
        &SPEC.replace("Wiring: the", "Wiring: still the"),
    );
    f.write(
        "plans/close-ticket.md",
        &f.read("plans/close-ticket.md").replace("3. BUG\n", ""),
    );
    let r = f.save_plan();
    assert_eq!(results(&r), vec!["plan.approved"]);
    assert_eq!(r[0]["detail"]["round"], 1);
}

#[test]
fn f6_an_oversized_plan_is_reported_at_once_and_never_sent() {
    let f = rig("max_prompt_tokens = 2000");
    f.write("src/worktree.rs", &"// filler\n".repeat(2000));
    f.write("specs/close-ticket.md", SPEC);
    f.write("plans/close-ticket.md", PLAN);
    let r = f.save_plan();
    assert_eq!(results(&r), vec!["plan.oversized"]);
    assert!(r[0]["detail"]["tokens"].as_u64().unwrap() > 2000);
    assert_eq!(r[0]["detail"]["limit"], 2000);
    assert_eq!(
        f.reviews(),
        0,
        "an oversized plan is not sent to the reviewer"
    );
    assert_eq!(f.lane("planner"), vec!["plan.oversized"]);
    assert!(f
        .read("plans/close-ticket.md")
        .contains("Not reviewed: oversized"));
}

#[test]
fn f6_a_spec_that_breaks_the_rules_is_rejected_and_lint_says_why() {
    let f = rig("");
    let big = SPEC.replace(
        "- tests/tickets.rs",
        "- src/a.rs (new)\n- src/b.rs (new)\n- tests/tickets.rs",
    );
    f.write("specs/close-ticket.md", &big);
    let r = f.save_spec();
    assert_eq!(results(&r), vec!["spec.rejected"]);
    assert_eq!(r[0]["detail"]["findings"][0]["rule"], "code-files");
    assert_eq!(f.lane("planner"), vec!["spec.rejected"]);

    let spec = f.co().join("specs/close-ticket.md");
    let out = run_raw(&f.cfg, &["lint", spec.to_str().unwrap()]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("\"rule\":\"code-files\""));
    f.write("specs/close-ticket.md", SPEC);
    assert!(run(&f.cfg, &["lint", spec.to_str().unwrap()]).contains("\"clean\":true"));
}

#[test]
fn f6_a_running_daemon_lints_and_grills_on_events_alone() {
    let f = rig("");
    f.write("specs/close-ticket.md", SPEC);
    f.write("plans/close-ticket.md", PLAN);
    let d = Running::start(&f.cfg);
    d.next_where(&|l| l["status"] == "ready");
    // The work runs in separate worker processes, not in the daemon.
    let specs = Running::start_with(&f.cfg, &["work", "specs"]);
    specs.next_where(&|l| l["status"] == "working");
    let grill = Running::start_with(&f.cfg, &["work", "grill"]);
    grill.next_where(&|l| l["status"] == "working");
    run(
        &f.cfg,
        &[
            "emit",
            "spec.saved",
            "--payload",
            r#"{"spec":"specs/close-ticket.md"}"#,
        ],
    );
    d.next_where(&|l| l["outcome"] == "dispatched" && l["lane"] == "specs");
    let s = specs.next_where(&|l| l["outcome"] == "stage");
    assert_eq!(s["result"], "spec.linted");
    run(
        &f.cfg,
        &[
            "emit",
            "plan.saved",
            "--payload",
            r#"{"plan":"plans/close-ticket.md"}"#,
        ],
    );
    let s = grill.next_where(&|l| l["outcome"] == "stage");
    assert_eq!(s["result"], "plan.approved");
    d.next_where(&|l| l["outcome"] == "routed" && l["lane"] == "coder");
    // state is safe next to the daemon and shows the plan.
    assert_eq!(f.state()["plans"][0]["status"], "approved");
}

#[test]
fn f6_an_escalated_plan_keeps_the_ticket_status_consistent_with_the_plan() {
    let f = rig("");
    // Issue → ticket: the ticket gets its lane and worktree (F4).
    run(&f.cfg, &["open", "T-6"]);
    run(&f.cfg, &["drain"]);

    // Spec: saved, linted on the specs lane.
    f.write("specs/close-ticket.md", SPEC);
    assert_eq!(results(&f.save_spec()), vec!["spec.linted"]);

    // Plan: it names the ticket and carries the reviewer's defect.
    let plan = format!("{PLAN}3. BUG: also prune old branches.\n")
        .replace("Author: planner", "Ticket: T-6\nAuthor: planner");
    f.write("plans/close-ticket.md", &plan);

    // Two failed rounds escalate the plan; every plan event it announces
    // names the ticket, so the events attach to T-6's history.
    let r = f.save_plan();
    assert_eq!(results(&r), vec!["plan.revise"]);
    assert_eq!(r[0]["detail"]["ticket"], "T-6");
    let r = f.save_plan();
    assert_eq!(results(&r), vec!["plan.escalated"]);
    assert_eq!(r[0]["detail"]["ticket"], "T-6");

    // The ticket's status tracks the plan: plan.escalated while the plan
    // record is escalated.
    let st = f.state();
    assert_eq!(st["plans"][0]["status"], "escalated");
    let tickets = json(&run(&f.cfg, &["tickets"]));
    let t = tickets
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["ticket"] == "T-6")
        .unwrap();
    assert_eq!(t["status"], "plan.escalated");
    assert_eq!(t["plan"], "escalated");
}
