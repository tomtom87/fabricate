#![cfg(unix)]
//! Built-in stages run on events: `spec.saved` and `plan.saved` route to
//! lanes, the claim runs the stage, and the result is an event routed on.

mod common;
use common::script;

use fabricate_core::config::Config;
use fabricate_core::dispatcher::Dispatcher;
use fabricate_core::event::Event;
use fabricate_core::grill::{PlanReader, PlanStatus};
use fabricate_core::worker::{self, WorkReport};
use serde_json::json;

const SPEC: &str = "\
# close-ticket: Remove a ticket's worktree when it closes
Behaviour: a `ticket.closed` event removes the ticket's worktree.
Wiring: none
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
1. Write the failing test in tests/tickets.rs.
2. Add remove_worktree to src/worktree.rs.
";

struct Rig {
    dir: tempfile::TempDir,
    _tools: tempfile::TempDir,
    disp: Dispatcher,
    cfg: Config,
}

fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let co = dir.path().join("checkout");
    for d in ["specs", "plans", "src", "tests"] {
        std::fs::create_dir_all(co.join(d)).unwrap();
    }
    std::fs::write(co.join("specs/close-ticket.md"), SPEC).unwrap();
    std::fs::write(co.join("plans/close-ticket.md"), PLAN).unwrap();
    std::fs::write(co.join("src/worktree.rs"), "pub fn add() {}\n").unwrap();
    std::fs::write(co.join("tests/tickets.rs"), "\n").unwrap();
    let tools = tempfile::tempdir().unwrap();
    let reviewer = script(
        tools.path(),
        "reviewer",
        "[ -z \"$FABRICATE_GRILL_ROUND\" ] && exit 0\nif grep -q BUG; then echo '{\"pass\": false, \"objections\": [\"no such function\"]}'; else echo '{\"pass\": true, \"objections\": []}'; fi",
    );
    let toml = format!(
        r#"
[factory]
name = "stages"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[grill]
reviewer = ["{rev}"]
reviewer_name = "fresh"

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

[[lanes]]
name = "qa"
slots = 1
stage = "qa"

[[routes]]
kind = "spec.saved"
lane = "specs"

[[routes]]
kind = "plan.saved"
lane = "grill"

[[routes]]
kind = "spec.linted"
lane = "planner"

[[routes]]
kind = "spec.rejected"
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
kind = "land.requested"
lane = "qa"
"#,
        root = dir.path().display(),
        co = co.display(),
        rev = reviewer.display(),
    );
    let cfg = Config::from_toml_str(&toml).unwrap();
    let disp = Dispatcher::open(&cfg).unwrap();
    Rig {
        dir,
        _tools: tools,
        disp,
        cfg,
    }
}

impl Rig {
    /// Emit, then let the dispatcher and the stage workers run until the
    /// work is done. Returns the workers' reports in order.
    fn emit(&self, kind: &str, payload: serde_json::Value) -> Vec<WorkReport> {
        self.disp
            .inbox()
            .emit(&Event::new(kind, "test", payload).unwrap())
            .unwrap();
        self.settle()
    }
    fn settle(&self) -> Vec<WorkReport> {
        let mut reports = Vec::new();
        loop {
            self.disp.drain().unwrap();
            let mut ran = 0;
            for lane in ["specs", "grill", "qa"] {
                let r = worker::drain(&self.cfg, lane).unwrap();
                ran += r.len();
                reports.extend(r);
            }
            if ran == 0 {
                return reports;
            }
        }
    }
    fn lane_kinds(&self, lane: &str) -> Vec<String> {
        let snap = serde_json::to_value(self.disp.lanes().snapshot().unwrap()).unwrap();
        let lane = snap
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["lane"] == lane)
            .unwrap()
            .clone();
        let mut kinds = Vec::new();
        for key in ["running", "queued"] {
            for j in lane[key].as_array().unwrap() {
                kinds.push(j["kind"].as_str().unwrap().to_owned());
            }
        }
        kinds
    }
    fn plan_path(&self) -> std::path::PathBuf {
        self.dir.path().join("checkout/plans/close-ticket.md")
    }
}

fn stage_results(outs: &[WorkReport]) -> Vec<String> {
    outs.iter().map(|r| r.result.clone()).collect()
}

#[test]
fn a_saved_spec_is_linted_on_its_lane_and_the_result_routes_on() {
    let r = rig();
    let outs = r.emit("spec.saved", json!({ "spec": "specs/close-ticket.md" }));
    assert_eq!(stage_results(&outs), vec!["spec.linted"], "{outs:?}");
    assert!(
        r.lane_kinds("specs").is_empty(),
        "the stage finished its job and freed the slot"
    );
    assert_eq!(r.lane_kinds("planner"), vec!["spec.linted"]);
}

#[test]
fn a_bad_spec_is_rejected_with_its_findings() {
    let r = rig();
    std::fs::write(
        r.dir.path().join("checkout/specs/close-ticket.md"),
        SPEC.replace("Wiring: none\n", ""),
    )
    .unwrap();
    let outs = r.emit("spec.saved", json!({ "spec": "specs/close-ticket.md" }));
    assert_eq!(stage_results(&outs), vec!["spec.rejected"]);
    let detail = outs[0].detail.clone();
    assert_eq!(detail["findings"][0]["rule"], "wiring", "{detail}");
    assert_eq!(r.lane_kinds("planner"), vec!["spec.rejected"]);
}

#[test]
fn a_plan_goes_grill_fail_revise_in_place_then_pass_to_the_coder() {
    let r = rig();
    std::fs::write(r.plan_path(), format!("{PLAN}3. BUG\n")).unwrap();
    let outs = r.emit("plan.saved", json!({ "plan": "plans/close-ticket.md" }));
    assert_eq!(stage_results(&outs), vec!["plan.revise"], "{outs:?}");
    assert_eq!(r.lane_kinds("planner"), vec!["plan.revise"]);
    assert!(r.lane_kinds("grill").is_empty());

    let text = std::fs::read_to_string(r.plan_path()).unwrap();
    std::fs::write(r.plan_path(), text.replace("3. BUG\n", "")).unwrap();
    let outs = r.emit("plan.saved", json!({ "plan": "plans/close-ticket.md" }));
    assert_eq!(stage_results(&outs), vec!["plan.approved"]);
    assert_eq!(r.lane_kinds("coder"), vec!["plan.approved"]);
    let rec = PlanReader::new(&r.cfg.factory.state_root)
        .get("close-ticket")
        .unwrap()
        .unwrap();
    assert_eq!(rec.status, PlanStatus::Approved);
    let text = std::fs::read_to_string(r.plan_path()).unwrap();
    assert!(
        text.contains("Round 1: failed") && text.contains("Round 2: passed"),
        "{text}"
    );
}

#[test]
fn two_failed_rounds_escalate_to_the_operator_lane() {
    let r = rig();
    std::fs::write(r.plan_path(), format!("{PLAN}3. BUG\n")).unwrap();
    r.emit("plan.saved", json!({ "plan": "plans/close-ticket.md" }));
    let outs = r.emit("plan.saved", json!({ "plan": "plans/close-ticket.md" }));
    assert_eq!(stage_results(&outs), vec!["plan.escalated"]);
    assert_eq!(r.lane_kinds("operator"), vec!["plan.escalated"]);
}

#[test]
fn the_grill_lane_runs_one_plan_at_a_time_and_both_get_grilled() {
    let r = rig();
    for _ in 0..2 {
        r.disp
            .inbox()
            .emit(
                &Event::new(
                    "plan.saved",
                    "test",
                    json!({ "plan": "plans/close-ticket.md" }),
                )
                .unwrap(),
            )
            .unwrap();
    }
    let outs = r.settle();
    assert_eq!(stage_results(&outs), vec!["plan.approved", "plan.approved"]);
}

#[test]
fn a_stage_that_cannot_run_finishes_its_job_failed_and_frees_the_slot() {
    let r = rig();
    let outs = r.emit("plan.saved", json!({ "plan": "../outside.md" }));
    assert_eq!(stage_results(&outs), vec!["error"], "{outs:?}");
    assert!(r.lane_kinds("grill").is_empty());
    let outs = r.emit("spec.saved", json!({}));
    assert_eq!(stage_results(&outs), vec!["error"], "{outs:?}");
    assert!(r.lane_kinds("specs").is_empty());
    // The lane still works.
    let outs = r.emit("plan.saved", json!({ "plan": "plans/close-ticket.md" }));
    assert_eq!(stage_results(&outs), vec!["plan.approved"]);
}

#[test]
fn a_land_requested_on_a_qa_lane_is_announced_as_land_queued() {
    let r = rig();
    // A queued QA record the `land.requested` names, at the contract path.
    let qa_dir = r.cfg.factory.state_root.join("state").join("qa");
    std::fs::create_dir_all(&qa_dir).unwrap();
    let record = json!({
        "request_id": "qa-000001",
        "state": "queued",
        "request": {
            "mode": "land",
            "ref": "fabricate/GH-89",
            "patch": null,
            "jobs": ["ci"],
            "targets": [],
            "project": "stages",
        },
    });
    std::fs::write(
        qa_dir.join("qa-000001.json"),
        serde_json::to_string(&record).unwrap(),
    )
    .unwrap();
    let outs = r.emit("land.requested", json!({ "request_id": "qa-000001" }));
    assert_eq!(stage_results(&outs), vec!["land.queued"], "{outs:?}");
    assert_eq!(
        outs[0].detail["request_id"], "qa-000001",
        "the announcement carries the request_id: {:?}",
        outs[0].detail
    );
    assert!(
        r.lane_kinds("qa").is_empty(),
        "the stage finished its job and freed the slot"
    );
}
