#![cfg(unix)]
//! Flow scenario F7: an approved plan is coded test first in the ticket's
//! worktree by a worker process, through the briefing and end-of-task
//! hooks. Failures and rejections go back for revision in place; repeated
//! failure escalates for re-spec. Real processes, real git, fake reviewer
//! and coder scripts. See docs/flow/F7-coder-hooks.md.

mod common;

use std::path::PathBuf;

use common::*;
use serde_json::Value;

const SPEC: &str = "\
# add: Add two numbers
Behaviour: `add 2 3` prints 5.
Wiring: none
Depends: none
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
Ticket: T-7
Author: planner

## Steps
1. Write tests/add.sh: source src/add.sh and check `add 2 3` is 5; it fails first.
2. Fix add in src/add.sh; the test passes.
";

/// Mode per attempt in `mode-<n>`, else `mode`: good, broken, cheat. With
/// a `gate` FIFO present, the code phase waits until the test opens it.
const CODER: &str = r#"
here=$(dirname "$0")
mode=$(cat "$here/mode-$FABRICATE_ATTEMPT" 2>/dev/null || cat "$here/mode")
cat > "$here/brief-$FABRICATE_PHASE-$FABRICATE_ATTEMPT"
echo "$FABRICATE_TICKET $FABRICATE_PHASE $FABRICATE_ATTEMPT" >> "$here/coder.calls"
if [ "$FABRICATE_PHASE" = test ]; then
  printf '. ./src/add.sh\n[ "$(add 2 3)" = 5 ]\n' > tests/add.sh
  [ "$mode" = cheat ] && echo 'add() { echo $(($1 + $2)); }' > src/add.sh
  exit 0
fi
[ -p "$here/gate" ] && cat "$here/gate" >/dev/null
case "$mode" in
  broken) echo 'add() { echo 4; }' > src/add.sh ;;
  *) echo 'add() { echo $(($1 + $2)); }' > src/add.sh ;;
esac
"#;

struct F7 {
    dir: tempfile::TempDir,
    cfg: PathBuf,
}

fn rig(mode: &str) -> F7 {
    let dir = tempfile::tempdir().unwrap();
    let co = init_repo(dir.path());
    for d in ["specs", "plans", "src", "tests"] {
        std::fs::create_dir_all(co.join(d)).unwrap();
    }
    std::fs::write(co.join("src/add.sh"), "add() { echo 0; }\n").unwrap();
    std::fs::write(co.join("tests/add.sh"), "").unwrap();
    git(&co, &["add", "."]);
    git(&co, &["commit", "-q", "-m", "code"]);
    let tools = dir.path().join("tools");
    std::fs::create_dir(&tools).unwrap();
    std::fs::write(tools.join("mode"), mode).unwrap();
    script(&tools, "coder", CODER);
    script(
        &tools,
        "reviewer",
        "[ -z \"$FABRICATE_GRILL_ROUND\" ] && exit 0\ncase \"$(cat)\" in *BUG*) echo '{\"pass\": false, \"objections\": [\"step 3 calls sum, which does not exist\"]}';; *) echo '{\"pass\": true, \"objections\": []}';; esac",
    );
    let cfg = dir.path().join("fabricate.toml");
    std::fs::write(
        &cfg,
        r#"
[factory]
name = "flow-f7"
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
reviewer = ["tools/reviewer"]
reviewer_name = "fresh-reviewer"

[readiness]
require_ready = false

[coder]
command = ["tools/coder"]
test = ["sh", "{file}", "{test}"]
max_attempts = 3

[hooks]
briefing = [["git", "log", "--oneline", "-1"]]
end_of_task = [["sh", "-n", "src/add.sh"]]

[[lanes]]
name = "specs"
slots = 1
stage = "spec-lint"

[[lanes]]
name = "grill"
slots = 1
stage = "grill"

[[lanes]]
name = "coder"
slots = 1
stage = "code"

[[lanes]]
name = "planner"
slots = 1

[[lanes]]
name = "review"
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
kind = "plan.*"
lane = "planner"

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
kind = "code.done"
lane = "review"

[[routes]]
kind = "code.escalated"
lane = "planner"

[[routes]]
kind = "code.blocked"
lane = "planner"
"#,
    )
    .unwrap();
    let f = F7 { dir, cfg };
    f.write("specs/add.md", SPEC);
    f.write("plans/add.md", PLAN);
    run(&f.cfg, &["open", "T-7"]);
    f
}

impl F7 {
    fn co(&self) -> PathBuf {
        self.dir.path().join("checkout")
    }
    fn tools(&self) -> PathBuf {
        self.dir.path().join("tools")
    }
    fn write(&self, rel: &str, text: &str) {
        std::fs::write(self.co().join(rel), text).unwrap();
    }
    fn state(&self) -> Value {
        json(&run(&self.cfg, &["state"]))
    }
    fn worktree(&self) -> PathBuf {
        PathBuf::from(self.state()["tickets"][0]["path"].as_str().unwrap())
    }
    /// Emit, then run the dispatcher and the workers (separate processes)
    /// until nothing is left. Returns the stage results.
    fn emit(&self, kind: &str, payload: &str) -> Vec<Value> {
        run(&self.cfg, &["emit", kind, "--payload", payload]);
        let mut out = Vec::new();
        loop {
            run(&self.cfg, &["drain"]);
            let mut ran = 0;
            for lane in ["specs", "grill", "coder"] {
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
    fn results(out: &[Value]) -> Vec<String> {
        out.iter()
            .map(|l| l["result"].as_str().unwrap().to_owned())
            .collect()
    }
    fn acceptance_passes(&self) -> bool {
        std::process::Command::new("sh")
            .arg("tests/add.sh")
            .current_dir(self.worktree())
            .status()
            .unwrap()
            .success()
    }
}

#[test]
fn f7_issue_spec_plan_grill_code_fail_revise_done_reject_revise_done() {
    let f = rig("good");
    std::fs::write(f.tools().join("mode-1"), "broken").unwrap();
    let out = f.emit("spec.saved", r#"{"spec":"specs/add.md"}"#);
    assert_eq!(F7::results(&out), vec!["spec.linted"]);

    // A plan the reviewer objects to is revised in place, then approved;
    // approval alone sets the coder going.
    f.write("plans/add.md", &format!("{PLAN}3. BUG: call sum.\n"));
    let out = f.emit("plan.saved", r#"{"plan":"plans/add.md"}"#);
    assert_eq!(F7::results(&out), vec!["plan.revise"]);
    f.write("plans/add.md", PLAN);
    let out = f.emit("plan.saved", r#"{"plan":"plans/add.md"}"#);
    assert_eq!(
        F7::results(&out),
        vec!["plan.approved", "code.failed", "code.done"]
    );
    assert_eq!(out[1]["detail"]["stage"], "tdd");
    assert_eq!(out[2]["detail"]["attempt"], 2);
    assert_eq!(
        out[2]["detail"]["changed"],
        serde_json::json!(["src/add.sh", "tests/add.sh"])
    );

    // The work is in the worktree; the checkout is untouched.
    assert!(f.acceptance_passes());
    assert_eq!(
        std::fs::read_to_string(f.co().join("src/add.sh")).unwrap(),
        "add() { echo 0; }\n"
    );
    // The second brief had the first failure; both briefs had the hook.
    // Attempt 2 skipped the test phase (red proof kept), so its brief is
    // the code phase one.
    let b2 = std::fs::read_to_string(f.tools().join("brief-code-2")).unwrap();
    assert!(b2.contains("attempt 1 failed at tdd"), "{b2}");
    assert!(b2.contains("## `git log --oneline -1`"), "{b2}");

    // Review rejects: back to the coder with the reason, revised in place.
    let out = f.emit(
        "code.rejected",
        r#"{"ticket":"T-7","plan":"plans/add.md","reason":"also handle 0 + 0"}"#,
    );
    assert_eq!(F7::results(&out), vec!["code.done"]);
    assert!(std::fs::read_to_string(f.tools().join("brief-code-3"))
        .unwrap()
        .contains("also handle 0 + 0"));

    let s = f.state();
    let rec = &s["code"][0];
    assert_eq!(
        (rec["ticket"].as_str(), rec["status"].as_str()),
        (Some("T-7"), Some("done"))
    );
    let kinds: Vec<&str> = rec["attempts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["result"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        vec!["code.failed", "code.done", "code.rejected", "code.done"]
    );
    assert_eq!(s["work"]["coder"]["pending"], 0);
    assert_eq!(s["work"]["coder"]["active"], 0);
    // Every staged lane freed its slot (planner and review have no worker
    // here, so their jobs wait, as they should).
    for l in s["lanes"].as_array().unwrap() {
        if ["specs", "grill", "coder"].contains(&l["lane"].as_str().unwrap()) {
            assert_eq!(l["running"], serde_json::json!([]), "{l}");
        }
    }
}

#[test]
fn f7_repeated_failure_escalates_for_re_spec_and_blocks_until_it_changes() {
    let f = rig("broken");
    let out = f.emit("plan.saved", r#"{"plan":"plans/add.md"}"#);
    // Failures and review rejections share one budget per spec version
    // (here 3): no retry spiral.
    assert_eq!(
        F7::results(&out),
        vec![
            "plan.approved",
            "code.failed",
            "code.failed",
            "code.escalated"
        ]
    );
    assert_eq!(out[3]["detail"]["failures"].as_array().unwrap().len(), 3);
    assert_eq!(f.state()["code"][0]["status"], "escalated");
    // Kept, not discarded.
    let wt = f.worktree();
    assert!(std::fs::read_to_string(wt.join("src/add.sh"))
        .unwrap()
        .contains("echo 4"));
    let out = f.emit(
        "plan.approved",
        r#"{"plan":"plans/add.md","spec":"specs/add.md"}"#,
    );
    assert_eq!(F7::results(&out), vec!["code.blocked"]);
    // A re-spec gives a fresh budget on the same worktree.
    std::fs::write(f.tools().join("mode"), "good").unwrap();
    f.write(
        "specs/add.md",
        &SPEC.replace("prints 5.", "prints 5 for any two integers."),
    );
    let out = f.emit("plan.saved", r#"{"plan":"plans/add.md"}"#);
    assert_eq!(F7::results(&out), vec!["plan.approved", "code.done"]);
}

#[test]
fn f7_code_written_before_the_test_is_refused_as_not_test_first() {
    let f = rig("cheat");
    let out = f.emit(
        "plan.approved",
        r#"{"plan":"plans/add.md","spec":"specs/add.md"}"#,
    );
    let r = F7::results(&out);
    assert_eq!(r[0], "code.failed");
    assert_eq!(out[0]["detail"]["stage"], "test-first");
    assert!(out[0]["detail"]["reason"]
        .as_str()
        .unwrap()
        .contains("src/add.sh"));
}

#[test]
fn f7_a_slow_coder_in_its_own_process_does_not_hold_the_factory() {
    let f = rig("good");
    let gate = f.tools().join("gate");
    assert!(std::process::Command::new("mkfifo")
        .arg(&gate)
        .status()
        .unwrap()
        .success());
    let d = Running::start(&f.cfg);
    d.next_where(&|l| l["status"] == "ready");
    let mut workers = Vec::new();
    for lane in ["specs", "grill", "coder"] {
        let w = Running::start_with(&f.cfg, &["work", lane]);
        w.next_where(&|l| l["status"] == "working");
        workers.push(w);
    }
    let (specs, grill, coder) = (&workers[0], &workers[1], &workers[2]);
    run(
        &f.cfg,
        &[
            "emit",
            "plan.saved",
            "--payload",
            r#"{"plan":"plans/add.md"}"#,
        ],
    );
    assert_eq!(
        grill.next_where(&|l| l["outcome"] == "stage")["result"],
        "plan.approved"
    );
    d.next_where(&|l| l["outcome"] == "dispatched" && l["lane"] == "coder");
    // The coder is now stuck in its code phase. The daemon and the other
    // workers carry on.
    run(
        &f.cfg,
        &[
            "emit",
            "spec.saved",
            "--payload",
            r#"{"spec":"specs/add.md"}"#,
        ],
    );
    assert_eq!(
        specs.next_where(&|l| l["outcome"] == "stage")["result"],
        "spec.linted"
    );
    d.next_where(&|l| l["outcome"] == "routed" && l["lane"] == "planner");
    let s = f.state();
    assert_eq!(s["work"]["coder"]["active"], 1);
    assert_eq!(s["code"], serde_json::json!([]));
    // Let it finish.
    std::fs::write(&gate, "go").unwrap();
    assert_eq!(
        coder.next_where(&|l| l["outcome"] == "stage")["result"],
        "code.done"
    );
    d.next_where(&|l| l["outcome"] == "routed" && l["lane"] == "review");
}
