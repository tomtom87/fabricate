#![cfg(unix)]
//! GH-15: a `plan.revise` is handled automatically. A failed grill round
//! routes `plan.revise` to the `plan-writer` lane, whose stage revises the
//! plan in place (with the reviewer's objections) and re-saves it as
//! `plan.saved`, which routes back to the grill. Nothing waits on the
//! operator lane for a plan that the plan writer can revise.

mod common;
use common::script;

use fabricate_core::config::Config;
use fabricate_core::dispatcher::Dispatcher;
use fabricate_core::event::Event;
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

/// The plan as the plan writer first wrote it: clean structure, but step 3
/// is a defect the fresh reviewer objects to.
const PLAN: &str = "\
# Plan: close-ticket
Spec: specs/close-ticket.md
Author: planner

## Steps
1. Write the failing test in tests/tickets.rs.
2. Add remove_worktree to src/worktree.rs.
3. BUG
";

/// A plan writer that, when its prompt carries the objections under
/// `## Fix these`, revises the plan in place (the defect goes, the header
/// and the author stay); otherwise it prints the defective plan.
const GOOD_WRITER: &str = "\
in=$(cat)
if echo \"$in\" | grep -q '## Fix these'; then
cat <<'EOF'
# Plan: close-ticket
Spec: specs/close-ticket.md
Author: planner

## Steps
1. Write the failing test in tests/tickets.rs.
2. Add remove_worktree to src/worktree.rs.
EOF
else
cat <<'EOF'
# Plan: close-ticket
Spec: specs/close-ticket.md
Author: planner

## Steps
1. Write the failing test in tests/tickets.rs.
2. Add remove_worktree to src/worktree.rs.
3. BUG
EOF
fi
";

/// A plan writer whose revision is structurally invalid (a wrong first
/// line), so it never passes the checks and the revision escalates.
const BAD_WRITER: &str = "\
cat >/dev/null
cat <<'EOF'
# WRONG
Spec: specs/close-ticket.md
Author: planner

## Steps
1. Write the failing test in tests/tickets.rs.
2. Add remove_worktree to src/worktree.rs.
EOF
";

struct Rig {
    dir: tempfile::TempDir,
    _tools: tempfile::TempDir,
    disp: Dispatcher,
    cfg: Config,
}

/// A factory over a checkout holding the spec and the defective plan, with
/// a fresh reviewer (objects while the plan says `BUG`) and the given plan
/// writer. `plan.revise` routes to the `plan-writer` lane, a stage.
fn rig(writer_body: &str) -> Rig {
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
        "[ -z \"$FABRICATE_GRILL_ROUND\" ] && exit 0\nin=$(cat)\ncase \"$in\" in *BUG*) echo '{\"pass\": false, \"objections\": [\"step 3 is not a real step\"]}';; *) echo '{\"pass\": true, \"objections\": []}';; esac",
    );
    let writer = script(
        tools.path(),
        "planwriter",
        &format!("[ -z \"$FABRICATE_PLAN_WRITER\" ] && exit 0\n{writer_body}"),
    );
    let toml = format!(
        r#"
[factory]
name = "plan-revise"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[grill]
reviewer = ["{rev}"]
reviewer_name = "fresh"

[plan_writer]
command = ["{writer}"]
max_attempts = 2

[[lanes]]
name = "grill"
slots = 1
stage = "grill"

[[lanes]]
name = "plan-writer"
slots = 1
stage = "plan-writer"

[[lanes]]
name = "coder"
slots = 1

[[lanes]]
name = "operator"
slots = 1

[[routes]]
kind = "plan.saved"
lane = "grill"

[[routes]]
kind = "plan.revise"
lane = "plan-writer"

[[routes]]
kind = "plan.approved"
lane = "coder"

[[routes]]
kind = "plan.escalated"
lane = "operator"
"#,
        root = dir.path().display(),
        co = co.display(),
        rev = reviewer.display(),
        writer = writer.display(),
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
    fn emit(&self, kind: &str, payload: serde_json::Value) {
        self.disp
            .inbox()
            .emit(&Event::new(kind, "test", payload).unwrap())
            .unwrap();
    }
    /// Route pending events and claim their jobs (no stage runs here).
    fn drain(&self) {
        self.disp.drain().unwrap();
    }
    /// Run the stage worker for one lane until it has no orders left.
    fn run_lane(&self, lane: &str) -> Vec<WorkReport> {
        worker::drain(&self.cfg, lane).unwrap()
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
fn a_plan_revise_is_revised_in_place_and_resaved() {
    let r = rig(GOOD_WRITER);

    // The defective plan is saved and grilled: the fresh reviewer objects,
    // so the round fails as `plan.revise`.
    r.emit("plan.saved", json!({ "plan": "plans/close-ticket.md" }));
    r.drain();
    let outs = r.run_lane("grill");
    assert_eq!(stage_results(&outs), vec!["plan.revise"], "{outs:?}");

    // The `plan.revise` is routed to the plan-writer lane (a stage), not
    // left waiting on a stageless lane for an operator.
    r.drain();
    assert_eq!(r.lane_kinds("plan-writer"), vec!["plan.revise"]);

    // The plan-writer stage revises the plan in place, with the objection,
    // and re-saves it as `plan.saved`.
    let outs = r.run_lane("plan-writer");
    assert_eq!(stage_results(&outs), vec!["plan.saved"], "{outs:?}");
    let text = std::fs::read_to_string(r.plan_path()).unwrap();
    assert!(
        !text.contains("BUG"),
        "the defect was not revised out: {text}"
    );
    assert!(
        text.contains("Round 1: failed"),
        "the grill history was not kept in place: {text}"
    );

    // The re-saved plan routes back to the grill and passes.
    r.drain();
    assert_eq!(r.lane_kinds("grill"), vec!["plan.saved"]);
    let outs = r.run_lane("grill");
    assert_eq!(stage_results(&outs), vec!["plan.approved"], "{outs:?}");
    r.drain();
    assert_eq!(r.lane_kinds("coder"), vec!["plan.approved"]);
}

#[test]
fn a_plan_revise_that_cannot_be_cleaned_escalates() {
    let r = rig(BAD_WRITER);

    r.emit("plan.saved", json!({ "plan": "plans/close-ticket.md" }));
    r.drain();
    let outs = r.run_lane("grill");
    assert_eq!(stage_results(&outs), vec!["plan.revise"], "{outs:?}");

    // The revision attempts run out without cleaning the plan: it escalates
    // and the plan file is left as the grill left it (defect and history
    // intact), not half-rewritten.
    r.drain();
    let outs = r.run_lane("plan-writer");
    assert_eq!(
        stage_results(&outs),
        vec!["plan.write.escalated"],
        "{outs:?}"
    );
    let text = std::fs::read_to_string(r.plan_path()).unwrap();
    assert!(
        text.contains("BUG"),
        "a failed revision must not rewrite the plan: {text}"
    );
    assert!(text.contains("Round 1: failed"), "{text}");
}
