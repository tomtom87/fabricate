#![cfg(unix)]
//! The coder harness: `plan.approved` -> a worker codes the ticket in its
//! worktree, test first, through the briefing and end-of-task hooks, and
//! reports `code.done`, `code.failed` (back for revision, in place) or
//! `code.escalated` (back for re-spec).

mod common;
use common::*;

use fabricate_core::coder::{CodeReader, CodeStatus};
use fabricate_core::config::Config;
use fabricate_core::dispatcher::{Dispatcher, Outcome};
use fabricate_core::event::Event;
use fabricate_core::tickets::TicketReader;
use fabricate_core::worker::{self, WorkReport};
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
1. Write tests/add.sh: source src/add.sh and check `add 2 3` is 5.
2. Fix add in src/add.sh.
";

/// The fake coder. Its behaviour per attempt is read from `mode-<n>` (or
/// `mode`) next to it: good, cheat, green-test, broken, todo, crash. It
/// keeps a copy of every brief it is given.
const CODER: &str = r#"
here=$(dirname "$0")
mode=$(cat "$here/mode-$FABRICATE_ATTEMPT" 2>/dev/null || cat "$here/mode")
cat > "$here/brief-$FABRICATE_PHASE-$FABRICATE_ATTEMPT"
echo "coder $FABRICATE_PHASE attempt $FABRICATE_ATTEMPT mode $mode in $(pwd)"
[ "$mode" = crash ] && { echo "coder fell over" >&2; exit 3; }
mkdir -p tests src
if [ "$FABRICATE_PHASE" = test ]; then
  if [ "$mode" = green-test ]; then echo 'exit 0' > tests/add.sh
  else printf '. ./src/add.sh\n[ "$(add 2 3)" = 5 ]\n' > tests/add.sh; fi
  [ "$mode" = cheat ] && echo 'add() { echo $(($1 + $2)); }' > src/add.sh
  exit 0
fi
case "$mode" in
  broken) echo 'add() { echo 4; }' > src/add.sh ;;
  todo) printf 'add() { echo $(($1 + $2)); }\n# TODO tidy\n' > src/add.sh ;;
  *) echo 'add() { echo $(($1 + $2)); }' > src/add.sh ;;
esac
"#;

struct Rig {
    dir: tempfile::TempDir,
    tools: PathBuf,
    disp: Dispatcher,
    cfg: Config,
}

fn rig(mode: &str) -> Rig {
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
    let tools = dir.path().join("tools");
    std::fs::create_dir(&tools).unwrap();
    let coder = script(&tools, "coder", CODER);
    std::fs::write(tools.join("mode"), mode).unwrap();
    let toml = format!(
        r#"
[factory]
name = "coder"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[worktrees]
root = "{root}/worktrees"
backend = "plain"

[readiness]
require_ready = false

[coder]
command = ["{coder}"]
test = ["sh", "{{file}}", "{{test}}"]

[hooks]
briefing = [["sh", "-c", "echo BRIEFING-HOOK in $(basename $(pwd))"]]
end_of_task = [["sh", "-c", "if grep -rn TODO src; then echo 'lint: no TODOs'; exit 1; fi"]]

[[lanes]]
name = "coder"
slots = 1
stage = "code"

[[lanes]]
name = "review"
slots = 1

[[lanes]]
name = "planner"
slots = 1

[[routes]]
kind = "plan.approved"
lane = "coder"

[[routes]]
kind = "code.failed"
lane = "coder"

[[routes]]
kind = "code.rejected"
lane = "coder"

[[routes]]
kind = "gate.failed"
lane = "coder"

[[routes]]
kind = "pm.revise"
lane = "coder"

[[routes]]
kind = "code.done"
lane = "review"

[[routes]]
kind = "code.escalated"
lane = "planner"

[[routes]]
kind = "code.blocked"
lane = "planner"
"#,
        root = dir.path().display(),
        co = co.display(),
        coder = coder.display(),
    );
    let cfg = Config::from_toml_str(&toml).unwrap();
    let disp = Dispatcher::open(&cfg).unwrap();
    disp.inbox()
        .emit(&Event::ticket_opened("T-1", None))
        .unwrap();
    disp.drain().unwrap();
    Rig {
        dir,
        tools,
        disp,
        cfg,
    }
}

impl Rig {
    fn worktree(&self) -> PathBuf {
        TicketReader::new(&self.cfg.factory.state_root)
            .get("T-1")
            .unwrap()
            .unwrap()
            .path
    }
    /// Emit, then run the dispatcher and the coder worker until quiet.
    fn emit(&self, kind: &str, payload: Value) -> (Vec<WorkReport>, Vec<Outcome>) {
        self.disp
            .inbox()
            .emit(&Event::new(kind, "test", payload).unwrap())
            .unwrap();
        let (mut reports, mut outs) = (Vec::new(), Vec::new());
        loop {
            outs.extend(self.disp.drain().unwrap());
            let r = worker::drain(&self.cfg, "coder").unwrap();
            if r.is_empty() {
                return (reports, outs);
            }
            reports.extend(r);
        }
    }
    fn approve(&self) -> (Vec<WorkReport>, Vec<Outcome>) {
        self.emit(
            "plan.approved",
            json!({"plan": "plans/add.md", "spec": "specs/add.md"}),
        )
    }
    fn brief(&self, phase: &str, attempt: u32) -> String {
        std::fs::read_to_string(self.tools.join(format!("brief-{phase}-{attempt}")))
            .unwrap_or_default()
    }
    fn record(&self) -> fabricate_core::coder::CodeRecord {
        CodeReader::new(&self.cfg.factory.state_root)
            .get("T-1")
            .unwrap()
            .expect("code record")
    }
}

fn results(r: &[WorkReport]) -> Vec<&str> {
    r.iter().map(|r| r.result.as_str()).collect()
}

fn routed_to(r: &Rig, outs: &[Outcome], lane: &str) -> Vec<String> {
    outs.iter()
        .filter_map(|o| match o {
            Outcome::Routed {
                lane: l, event_id, ..
            } if l == lane => Some(event_id),
            _ => None,
        })
        .map(|id| {
            let p = r
                .disp
                .inbox()
                .processed_dir()
                .join(format!("event-{id}.json"));
            r.disp.inbox().read(&p).unwrap().kind
        })
        .collect()
}

fn acceptance_passes(wt: &Path) -> bool {
    std::process::Command::new("sh")
        .arg("tests/add.sh")
        .current_dir(wt)
        .status()
        .unwrap()
        .success()
}

#[test]
fn an_approved_plan_is_coded_test_first_in_the_tickets_worktree() {
    let r = rig("good");
    let (reports, outs) = r.approve();
    assert_eq!(results(&reports), vec!["code.done"]);
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["attempt"], 1);
    assert_eq!(d["worktree"], json!(r.worktree()));
    assert_eq!(d["acceptance"], "tests/add.sh::adds");
    assert_eq!(
        d["checks"],
        json!(["briefing", "test-first", "coder", "end-of-task", "tdd"])
    );
    let changed: Vec<&str> = d["changed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(changed, vec!["src/add.sh", "tests/add.sh"]);
    // The work happened in the worktree, not in the checkout.
    let wt = r.worktree();
    assert!(acceptance_passes(&wt));
    assert!(!r.dir.path().join("checkout/tests/add.sh").exists());
    // It goes on to review.
    assert_eq!(routed_to(&r, &outs, "review"), vec!["code.done"]);
    let rec = r.record();
    assert_eq!(rec.status, CodeStatus::Done);
    assert!(rec.red_proven);
    assert_eq!(rec.attempts.len(), 1);
}

#[test]
fn the_brief_carries_the_spec_the_plan_and_the_briefing_hooks() {
    let r = rig("good");
    r.approve();
    let b = r.brief("test", 1);
    assert!(b.contains("`add 2 3` prints 5."), "{b}");
    assert!(b.contains("Fix add in src/add.sh."), "{b}");
    assert!(b.contains("tests/add.sh::adds"), "{b}");
    assert!(b.contains("BRIEFING-HOOK in"), "{b}");
    assert!(b.contains("phase: test"), "{b}");
    assert!(r.brief("code", 1).contains("phase: code"));
    // The brief is in the worktree but kept out of git.
    let wt = r.worktree();
    assert!(wt.join(".fabricate/brief.md").exists());
    assert!(!git(&wt, &["status", "--porcelain", "-uall"]).contains(".fabricate"));
}

#[test]
fn code_changed_before_the_test_fails_is_refused_as_not_test_first() {
    let r = rig("cheat");
    let (reports, _) = r.approve();
    assert_eq!(results(&reports)[0], "code.failed");
    let d = &reports[0].detail;
    assert_eq!(d["stage"], "test-first");
    assert!(d["reason"].as_str().unwrap().contains("src/add.sh"), "{d}");
}

#[test]
fn an_acceptance_test_that_passes_before_coding_is_refused() {
    let r = rig("green-test");
    let (reports, _) = r.approve();
    let d = &reports[0].detail;
    assert_eq!(
        (reports[0].result.as_str(), &d["stage"]),
        ("code.failed", &json!("test-first"))
    );
    assert!(
        d["reason"].as_str().unwrap().contains("passes before"),
        "{d}"
    );
}

#[test]
fn a_failing_end_of_task_lint_hook_fails_the_task_with_its_output() {
    let r = rig("todo");
    let (reports, _) = r.approve();
    let d = &reports[0].detail;
    assert_eq!(
        (reports[0].result.as_str(), &d["stage"]),
        ("code.failed", &json!("end-of-task"))
    );
    assert!(
        d["tail"].as_str().unwrap().contains("lint: no TODOs"),
        "{d}"
    );
}

#[test]
fn a_crashing_coder_fails_at_the_coder_stage() {
    let r = rig("crash");
    let (reports, _) = r.approve();
    let d = &reports[0].detail;
    assert_eq!(d["stage"], "coder");
    assert!(
        d["tail"].as_str().unwrap().contains("coder fell over"),
        "{d}"
    );
}

#[test]
fn a_failure_goes_back_for_revision_in_place_with_the_failure_kept() {
    let r = rig("good");
    std::fs::write(r.tools.join("mode-1"), "broken").unwrap();
    let (reports, _) = r.approve();
    // code.failed routes back to the coder lane: the second attempt runs
    // on that event alone.
    assert_eq!(results(&reports), vec!["code.failed", "code.done"]);
    assert_eq!(reports[0].detail["stage"], "tdd");
    assert_eq!(reports[0].detail["attempts_left"], 1);
    assert_eq!(reports[1].detail["attempt"], 2);
    // The second brief tells the coder what went wrong last time; attempt 2
    // gets it in the code phase, the test phase being skipped.
    assert!(!r.tools.join("brief-test-2").exists());
    let b = r.brief("code", 2);
    assert!(b.contains("attempt 1 failed at tdd"), "{b}");
    // The red proof from attempt 1 is kept; the worktree was not reset.
    let rec = r.record();
    assert!(rec.red_proven);
    assert_eq!(rec.attempts.len(), 2);
    assert_eq!(rec.attempts[0].result, "code.failed");
    assert_eq!(rec.attempts[0].stage.as_deref(), Some("tdd"));
    assert_eq!(rec.status, CodeStatus::Done);
}

#[test]
fn two_failures_escalate_for_re_spec_and_keep_the_worktree() {
    let r = rig("broken");
    let (reports, outs) = r.approve();
    assert_eq!(results(&reports), vec!["code.failed", "code.escalated"]);
    assert_eq!(routed_to(&r, &outs, "planner"), vec!["code.escalated"]);
    let d = &reports[1].detail;
    assert_eq!(d["failures"].as_array().unwrap().len(), 2);
    let rec = r.record();
    assert_eq!(rec.status, CodeStatus::Escalated);
    // Nothing is discarded: the attempted code is still in the worktree.
    let wt = r.worktree();
    assert!(std::fs::read_to_string(wt.join("src/add.sh"))
        .unwrap()
        .contains("echo 4"));
    // The same spec approved again is blocked: no retry spiral.
    let (again, _) = r.approve();
    assert_eq!(results(&again), vec!["code.blocked"]);
    assert_eq!(r.record().attempts.len(), 2);
}

#[test]
fn a_re_spec_unblocks_an_escalated_ticket() {
    let r = rig("broken");
    r.approve();
    let spec = r.dir.path().join("checkout/specs/add.md");
    std::fs::write(&spec, SPEC.replace("prints 5.", "prints 5 (re-spec).")).unwrap();
    std::fs::write(r.tools.join("mode"), "good").unwrap();
    let (reports, _) = r.approve();
    assert_eq!(results(&reports), vec!["code.done"]);
    assert_eq!(reports[0].detail["attempt"], 3);
    assert_eq!(r.record().attempts.len(), 3);
}

#[test]
fn rejected_code_goes_back_with_the_reason_and_is_revised_in_place() {
    let r = rig("good");
    r.approve();
    let (reports, _) = r.emit(
        "code.rejected",
        json!({"ticket": "T-1", "plan": "plans/add.md", "reason": "handle negative numbers"}),
    );
    assert_eq!(results(&reports), vec!["code.done"]);
    assert_eq!(reports[0].detail["attempt"], 2);
    assert!(r.brief("code", 2).contains("handle negative numbers"));
    let rec = r.record();
    let kinds: Vec<&str> = rec.attempts.iter().map(|a| a.result.as_str()).collect();
    assert_eq!(kinds, vec!["code.done", "code.rejected", "code.done"]);
}

#[test]
fn a_failed_gate_goes_back_to_the_coder_with_its_reasons() {
    let r = rig("good");
    r.approve();
    let (reports, _) = r.emit(
        "gate.failed",
        json!({"ticket": "T-1", "plan": "plans/add.md", "reason": "blast-radius: touches docs/ci/"}),
    );
    assert_eq!(results(&reports), vec!["code.done"]);
    assert_eq!(reports[0].detail["attempt"], 2);
    let brief = r.brief("code", 2);
    assert!(
        brief.contains("failed at the gate") && brief.contains("touches docs/ci/"),
        "{brief}"
    );
    let rec = r.record();
    let gate = &rec.attempts[1];
    assert_eq!(
        (gate.result.as_str(), gate.stage.as_deref()),
        ("code.rejected", Some("gate"))
    );
}

#[test]
fn a_failed_gate_retry_brief_carries_the_failing_checks_output() {
    let r = rig("good");
    r.approve();
    let (reports, _) = r.emit(
        "gate.failed",
        json!({
            "ticket": "T-1",
            "plan": "plans/add.md",
            "reason": "check: failed",
            "checks": [
                {
                    "name": "fmt",
                    "kind": "command",
                    "status": "pass",
                    "reason": "ok",
                    "ms": 1,
                    "tail": "all formatted"
                },
                {
                    "name": "check",
                    "kind": "command",
                    "status": "fail",
                    "reason": "exit 1",
                    "ms": 2,
                    "tail": "error[E0308]: mismatched types\n --> src/lib.rs:7:5"
                },
                {
                    "name": "quiet",
                    "kind": "command",
                    "status": "fail",
                    "reason": "exit 2",
                    "ms": 3,
                    "tail": "  \n"
                },
                {
                    "name": "silent",
                    "kind": "command",
                    "status": "fail",
                    "reason": "exit 3",
                    "ms": 4
                }
            ]
        }),
    );
    assert_eq!(results(&reports), vec!["code.done"]);
    let brief = r.brief("code", 2);
    assert!(brief.contains("failed at the gate"), "{brief}");
    assert!(brief.contains("## check"), "{brief}");
    assert!(brief.contains("error[E0308]: mismatched types"), "{brief}");
    assert!(brief.contains("src/lib.rs:7:5"), "{brief}");
    // A passing check's output, and a failing check's blank or absent
    // tail, are not part of the rejection.
    assert!(!brief.contains("all formatted"), "{brief}");
    assert!(!brief.contains("## quiet"), "{brief}");
    assert!(!brief.contains("## silent"), "{brief}");
    let rec = r.record();
    let gate = &rec.attempts[1];
    assert!(
        gate.tail.as_deref().unwrap_or("").contains("error[E0308]"),
        "{gate:?}"
    );
}

#[test]
fn a_failed_gate_retry_brief_excerpt_is_bounded() {
    let r = rig("good");
    r.approve();
    let tail_a = "x".repeat(3000);
    let tail_b = format!("MARK-B{}", "y".repeat(3000 - "MARK-B".len()));
    let (reports, _) = r.emit(
        "gate.failed",
        json!({
            "ticket": "T-1",
            "plan": "plans/add.md",
            "reason": "check: failed",
            "checks": [
                {
                    "name": "first",
                    "kind": "command",
                    "status": "fail",
                    "reason": "exit 1",
                    "ms": 1,
                    "tail": tail_a
                },
                {
                    "name": "second",
                    "kind": "command",
                    "status": "fail",
                    "reason": "exit 2",
                    "ms": 2,
                    "tail": tail_b
                }
            ]
        }),
    );
    assert_eq!(results(&reports), vec!["code.done"]);
    let rec = r.record();
    let gate = &rec.attempts[1];
    let t = gate
        .tail
        .as_deref()
        .expect("the gate rejection keeps the failing checks' output");
    assert!(t.len() <= 3000, "the kept tail is {} bytes", t.len());
    let brief = r.brief("code", 2);
    assert!(brief.contains("failed at the gate"), "{brief}");
    // The excerpt keeps the end of the output.
    assert!(brief.contains(&tail_b[2950..]), "{brief}");
}

#[test]
fn a_failed_gate_without_check_output_keeps_the_brief_as_before() {
    let r = rig("good");
    r.approve();
    let (reports, _) = r.emit(
        "gate.failed",
        json!({"ticket": "T-1", "plan": "plans/add.md", "reason": "blast-radius: touches docs/ci/"}),
    );
    assert_eq!(results(&reports), vec!["code.done"]);
    let rec = r.record();
    let gate = &rec.attempts[1];
    assert_eq!(gate.tail, None);
    let brief = r.brief("code", 2);
    assert!(brief.contains("failed at the gate"), "{brief}");
    assert!(!brief.contains("## check"), "{brief}");
}

#[test]
fn a_retry_after_a_failed_gate_with_the_red_proof_kept_goes_straight_to_the_code_phase() {
    let r = rig("good");
    r.approve();
    // Attempt 1 ran both phases and kept the red proof.
    assert!(r.tools.join("brief-test-1").exists());
    assert!(r.tools.join("brief-code-1").exists());
    assert!(r.record().red_proven);
    let (reports, _) = r.emit(
        "gate.failed",
        json!({"ticket": "T-1", "plan": "plans/add.md", "reason": "blast-radius: touches docs/ci/"}),
    );
    assert_eq!(results(&reports), vec!["code.done"]);
    assert_eq!(reports[0].detail["attempt"], 2);
    // The coder was never invoked with FABRICATE_PHASE=test on attempt 2.
    assert!(!r.tools.join("brief-test-2").exists());
    assert!(r.tools.join("brief-code-2").exists());
    // The retry brief still carries the gate's reason.
    let brief = r.brief("code", 2);
    assert!(
        brief.contains("failed at the gate") && brief.contains("touches docs/ci/"),
        "{brief}"
    );
    assert!(acceptance_passes(&r.worktree()));
    assert!(r.record().red_proven);
}

#[test]
fn a_plant_manager_revise_goes_back_to_the_coder_with_the_note() {
    let r = rig("good");
    r.approve();
    let (reports, _) = r.emit(
        "pm.revise",
        json!({"ticket": "T-1", "plan": "plans/add.md", "note": "name the helper add_two", "by": "tom"}),
    );
    assert_eq!(results(&reports), vec!["code.done"]);
    assert_eq!(reports[0].detail["attempt"], 2);
    let brief = r.brief("code", 2);
    assert!(
        brief.contains("plant manager") && brief.contains("name the helper add_two"),
        "{brief}"
    );
    let rec = r.record();
    let pm = &rec.attempts[1];
    assert_eq!(
        (pm.result.as_str(), pm.stage.as_deref()),
        ("code.rejected", Some("plant-manager"))
    );
}

#[test]
fn a_plan_without_an_open_ticket_finishes_the_job_failed_with_a_reason() {
    let r = rig("good");
    std::fs::write(
        r.dir.path().join("checkout/plans/add.md"),
        PLAN.replace("T-1", "T-9"),
    )
    .unwrap();
    let (reports, _) = r.approve();
    assert_eq!(results(&reports), vec!["error"]);
    assert!(reports[0].detail["reason"]
        .as_str()
        .unwrap()
        .contains("T-9"));
}
