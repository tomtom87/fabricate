#![cfg(unix)]
//! Flow scenario F11: gates and System 1 (M10, no GUI). A coded change goes
//! through the gate stage before the merge: `gate.passed` goes on to the
//! merge hooks, `gate.failed` goes back to the coder with its reasons, a
//! change that keeps failing escalates instead of spiralling, and a change
//! System 1 holds waits for `fabricated resolve`. Real processes, real git,
//! a local bare remote and a fake `gh`. See docs/flow/F11-gates.md.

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
Ticket: T-11
Author: planner

## Steps
1. Write tests/add.sh: source src/add.sh and check `add 2 3` is 5; it fails first.
2. Fix add in src/add.sh; the test passes.
";

const CODER: &str = r#"
cat >/dev/null
if [ "$FABRICATE_PHASE" = test ]; then
  printf '. ./src/add.sh\n[ "$(add 2 3)" = 5 ]\n' > tests/add.sh
else
  echo 'add() { echo $(($1 + $2)); }' > src/add.sh
fi
"#;

const GH: &str = r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
case "$1 $2" in
  'pr list') echo '[]' ;;
  'pr create') echo 'https://github.example/o/n/pull/11' ;;
esac
"#;

struct F11 {
    dir: tempfile::TempDir,
    cfg: PathBuf,
}

fn rig(gates: &str) -> F11 {
    let dir = tempfile::tempdir().unwrap();
    let co = init_repo(dir.path());
    for d in ["specs", "plans", "src", "tests"] {
        std::fs::create_dir_all(co.join(d)).unwrap();
    }
    std::fs::write(co.join("src/add.sh"), "add() { echo 0; }\n").unwrap();
    std::fs::write(co.join("tests/add.sh"), "").unwrap();
    git(&co, &["add", "."]);
    git(&co, &["commit", "-q", "-m", "code"]);
    git(
        dir.path(),
        &["init", "--bare", "-q", "-b", "main", "remote.git"],
    );
    git(
        &co,
        &[
            "remote",
            "add",
            "origin",
            dir.path().join("remote.git").to_str().unwrap(),
        ],
    );
    git(&co, &["push", "-q", "origin", "main"]);
    std::fs::write(co.join("specs/add.md"), SPEC).unwrap();
    std::fs::write(co.join("plans/add.md"), PLAN).unwrap();
    let tools = dir.path().join("tools");
    std::fs::create_dir(&tools).unwrap();
    script(&tools, "coder", CODER);
    script(&tools, "gh", GH);
    let _ = std::fs::remove_file(tools.join("gh.log"));
    let cfg = dir.path().join("fabricate.toml");
    std::fs::write(
        &cfg,
        format!(
            r#"
[factory]
name = "flow-f11"
state_root = "root"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "checkout"

[worktrees]
root = "wt"
backend = "plain"

[tools]
gh = "{tools}/gh"

[readiness]
require_ready = false

[coder]
command = ["tools/coder"]
test = ["sh", "{{file}}", "{{test}}"]
max_attempts = 3

[merge]
remote = "origin"
base = "main"
author_name = "Fabricate Bot"
author_email = "bot@example.com"

{gates}

[[lanes]]
name = "coder"
slots = 1
stage = "code"

[[lanes]]
name = "gate"
slots = 1
stage = "gate"

[[lanes]]
name = "merge"
slots = 1
stage = "merge"

[[lanes]]
name = "operator"
slots = 1

[[lanes]]
name = "review"
slots = 1

[[routes]]
kind = "plan.approved"
lane = "coder"

[[routes]]
kind = "code.failed"
lane = "coder"

[[routes]]
kind = "gate.failed"
lane = "coder"

[[routes]]
kind = "code.done"
lane = "gate"

[[routes]]
kind = "gate.requested"
lane = "gate"

[[routes]]
kind = "gate.resolve"
lane = "gate"

[[routes]]
kind = "gate.passed"
lane = "merge"

[[routes]]
kind = "gate.held"
lane = "operator"

[[routes]]
kind = "gate.escalated"
lane = "operator"

[[routes]]
kind = "gate.blocked"
lane = "operator"

[[routes]]
kind = "pr.*"
lane = "review"
"#,
            tools = tools.display(),
        ),
    )
    .unwrap();
    let f = F11 { dir, cfg };
    f.run(&["open", "T-11"]);
    f
}

impl F11 {
    fn tools(&self) -> PathBuf {
        self.dir.path().join("tools")
    }
    fn run(&self, args: &[&str]) -> String {
        run(&self.cfg, args)
    }
    fn state(&self) -> Value {
        json(&self.run(&["state"]))
    }
    fn gh_log(&self) -> String {
        std::fs::read_to_string(self.tools().join("gh.log")).unwrap_or_default()
    }
    /// Run the dispatcher and the workers (separate processes) until
    /// nothing is left. Returns the stage lines.
    fn settle(&self) -> Vec<Value> {
        let mut out = Vec::new();
        loop {
            self.run(&["drain"]);
            let mut ran = 0;
            for lane in ["coder", "gate", "merge"] {
                for l in self.run(&["work", lane, "--drain"]).lines().map(json) {
                    ran += 1;
                    out.push(l);
                }
            }
            if ran == 0 {
                return out;
            }
        }
    }
    fn emit(&self, kind: &str, payload: &str) -> Vec<Value> {
        self.run(&["emit", kind, "--payload", payload]);
        self.settle()
    }
    fn approve(&self) -> Vec<Value> {
        self.emit(
            "plan.approved",
            r#"{"plan": "plans/add.md", "spec": "specs/add.md"}"#,
        )
    }
    fn lane_kinds(&self, lane: &str) -> Vec<String> {
        let s = self.state();
        let l = s["lanes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["lane"] == lane)
            .unwrap();
        l["running"]
            .as_array()
            .unwrap()
            .iter()
            .chain(l["queued"].as_array().unwrap())
            .map(|j| j["kind"].as_str().unwrap().to_owned())
            .collect()
    }
    fn gate_record(&self) -> Value {
        self.state()["gates"][0].clone()
    }
}

fn results(out: &[Value]) -> Vec<String> {
    out.iter()
        .map(|l| l["result"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn f11_a_good_change_passes_the_gate_and_goes_on_to_the_merge() {
    let f = rig("");
    let out = f.approve();
    assert_eq!(
        results(&out),
        vec!["code.done", "gate.passed", "pr.opened"],
        "{out:?}"
    );
    let gate = &out[1]["detail"];
    let names: Vec<&str> = gate["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec!["acceptance", "spec-conformance", "blast-radius"]
    );
    assert!(f.gh_log().contains("pr create"));
    assert_eq!(f.gate_record()["status"], "passed");
    assert_eq!(f.lane_kinds("review"), vec!["pr.opened"]);
}

#[test]
fn f11_a_failing_gate_goes_back_to_the_coder_and_the_revision_passes() {
    let f = rig(
        "[[gates.checks]]\nkind = \"acceptance\"\n\n[[gates.checks]]\nname = \"tests\"\nkind = \"command\"\ncommand = [\"sh\", \"-c\", \"if [ -e ../../tools/fail-once ]; then rm ../../tools/fail-once; echo 'tests: 1 failed'; exit 1; fi\"]",
    );
    std::fs::write(f.tools().join("fail-once"), "").unwrap();
    let out = f.approve();
    assert_eq!(
        results(&out),
        vec![
            "code.done",
            "gate.failed",
            "code.done",
            "gate.passed",
            "pr.opened"
        ],
        "{out:?}"
    );
    let failed = &out[1]["detail"];
    assert!(
        failed["reason"].as_str().unwrap().contains("tests"),
        "{failed}"
    );
    // The coder revised in place: the second code.done is attempt 2.
    assert_eq!(out[2]["detail"]["attempt"], 2);
    let rec = f.gate_record();
    assert_eq!(rec["status"], "passed");
    assert_eq!(rec["failures"], 0);
    assert_eq!(rec["history"].as_array().unwrap().len(), 2);
}

#[test]
fn f11_a_change_that_keeps_failing_escalates_instead_of_spiralling() {
    let f = rig(
        "[[gates.checks]]\nname = \"tests\"\nkind = \"command\"\ncommand = [\"sh\", \"-c\", \"echo 'tests: still failing'; exit 1\"]",
    );
    let out = f.approve();
    assert_eq!(
        results(&out),
        vec!["code.done", "gate.failed", "code.done", "gate.escalated"],
        "{out:?}"
    );
    assert!(out[3]["detail"]["reason"]
        .as_str()
        .unwrap()
        .contains("re-spec"));
    assert_eq!(f.lane_kinds("operator"), vec!["gate.escalated"]);
    assert!(!f.gh_log().contains("pr create"), "nothing was merged");
    // Asking again does not run the checks: it is blocked until a re-spec.
    let out = f.emit(
        "gate.requested",
        r#"{"ticket": "T-11", "plan": "plans/add.md"}"#,
    );
    assert_eq!(results(&out), vec!["gate.blocked"]);
}

#[test]
fn f11_system1_holds_a_change_until_the_operator_resolves_it() {
    let f = rig(
        "[[gates.checks]]\nkind = \"acceptance\"\n\n[[gates.checks]]\nkind = \"system1\"\n\n[system1]\nhold_paths = [\"src/\"]",
    );
    let out = f.approve();
    assert_eq!(results(&out), vec!["code.done", "gate.held"], "{out:?}");
    let s1 = out[1]["detail"]["checks"][1].clone();
    assert_eq!(
        (s1["status"].as_str(), s1["detail"]["engine"].as_str()),
        (Some("hold"), Some("rules"))
    );
    assert_eq!(f.lane_kinds("operator"), vec!["gate.held"]);
    assert!(!f.gh_log().contains("pr create"), "held, not merged");
    assert_eq!(f.gate_record()["status"], "held");
    // The operator resolves it from the CLI, by an event.
    let r = json(&f.run(&[
        "resolve",
        "T-11",
        "pass",
        "--reason",
        "reviewed the src change",
        "--by",
        "tom",
    ]));
    assert_eq!(r["kind"], "gate.resolve");
    let out = f.settle();
    assert_eq!(results(&out), vec!["gate.passed", "pr.opened"], "{out:?}");
    assert_eq!(out[0]["detail"]["resolved_by"], "tom");
    assert!(f.gh_log().contains("pr create"));
    // A second resolve finds nothing held and finishes failed with the reason.
    f.run(&["resolve", "T-11", "fail"]);
    let out = f.settle();
    assert_eq!(out[0]["result"], "error", "{out:?}");
    assert!(out[0]["detail"]["reason"]
        .as_str()
        .unwrap()
        .contains("not held"));
}

#[test]
fn f11_a_local_engine_decides_through_the_command_adapter() {
    let d = tempfile::tempdir().unwrap();
    let engine = script(
        d.path(),
        "engine",
        r#"q=$(cat); case "$q" in *'"changed":["src/add.sh","tests/add.sh"]'*) echo '{"verdict":"pass","confidence":91,"reason":"small, tested change"}';; *) echo '{"verdict":"fail","reason":"unexpected"}';; esac"#,
    );
    let f = rig(&format!(
        "[[gates.checks]]\nkind = \"system1\"\n\n[system1]\nadapter = \"command\"\ncommand = [\"{}\"]",
        engine.display()
    ));
    let out = f.approve();
    assert_eq!(
        results(&out),
        vec!["code.done", "gate.passed", "pr.opened"],
        "{out:?}"
    );
    let c = &out[1]["detail"]["checks"][0];
    assert_eq!(
        (
            c["detail"]["engine"].as_str(),
            c["detail"]["confidence"].as_u64()
        ),
        (Some("command"), Some(91))
    );
    assert!(c["reason"]
        .as_str()
        .unwrap()
        .contains("small, tested change"));
}

#[test]
fn f11_a_running_gate_worker_works_on_events_alone() {
    let f = rig("");
    let d = Running::start(&f.cfg);
    d.next_where(&|l| l["status"] == "ready");
    let mut workers = Vec::new();
    for lane in ["coder", "gate", "merge"] {
        let w = Running::start_with(&f.cfg, &["work", lane]);
        w.next_where(&|l| l["status"] == "working");
        workers.push(w);
    }
    f.run(&[
        "emit",
        "plan.approved",
        "--payload",
        r#"{"plan": "plans/add.md"}"#,
    ]);
    assert_eq!(
        workers[0].next_where(&|l| l["outcome"] == "stage")["result"],
        "code.done"
    );
    assert_eq!(
        workers[1].next_where(&|l| l["outcome"] == "stage")["result"],
        "gate.passed"
    );
    assert_eq!(
        workers[2].next_where(&|l| l["outcome"] == "stage")["result"],
        "pr.opened"
    );
    d.next_where(&|l| l["outcome"] == "routed" && l["lane"] == "review");
    assert_eq!(f.gate_record()["status"], "passed");
}
