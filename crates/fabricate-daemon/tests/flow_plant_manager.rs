#![cfg(unix)]
//! Flow scenario F13: the Plant Manager (M9, no GUI). A ticket that reaches
//! review (`pr.opened`) or escalates (`gate.escalated`) gets a review packet
//! and a briefing in `state/plant-manager/<ticket>/`, announced as
//! `pm.review.requested`. The operator hands the briefing to their own CLI
//! (Fabricate runs none) and records a decision with `fabricated pm decide`:
//! `pm.approved`, `pm.revise` (back to the coder, then back for review) or
//! `pm.respec`, each routed by config. Real processes, real git, a local
//! bare remote and a fake `gh`. See docs/flow/F13-plant-manager.md.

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
Ticket: T-13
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
  'pr create') echo 'https://github.example/o/n/pull/13' ;;
esac
"#;

struct F13 {
    dir: tempfile::TempDir,
    cfg: PathBuf,
}

fn rig(gates: &str) -> F13 {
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
name = "flow-f13"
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
name = "plant-manager"
slots = 1
stage = "plant-manager"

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
kind = "pm.revise"
lane = "coder"

[[routes]]
kind = "code.done"
lane = "gate"

[[routes]]
kind = "gate.passed"
lane = "merge"

[[routes]]
kind = "pr.*"
lane = "plant-manager"

[[routes]]
kind = "gate.escalated"
lane = "plant-manager"

[[routes]]
kind = "code.escalated"
lane = "plant-manager"

[[routes]]
kind = "gate.blocked"
lane = "operator"

[[routes]]
kind = "pm.review.requested"
lane = "operator"

[[routes]]
kind = "pm.approved"
lane = "operator"

[[routes]]
kind = "pm.respec"
lane = "operator"
"#,
            tools = tools.display(),
        ),
    )
    .unwrap();
    let f = F13 { dir, cfg };
    f.run(&["open", "T-13"]);
    f
}

impl F13 {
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
            for lane in ["coder", "gate", "merge", "plant-manager"] {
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
    fn pm_record(&self) -> Value {
        self.state()["plant_manager"][0].clone()
    }
    fn packet(&self) -> Value {
        json(
            &std::fs::read_to_string(
                self.dir
                    .path()
                    .join("root/state/plant-manager/T-13/packet.json"),
            )
            .unwrap(),
        )
    }
    fn decide(&self, args: &[&str]) -> std::process::Output {
        let mut a = vec!["pm", "decide", "T-13"];
        a.extend_from_slice(args);
        run_raw(&self.cfg, &a)
    }
}

fn results(out: &[Value]) -> Vec<String> {
    out.iter()
        .map(|l| l["result"].as_str().unwrap().to_owned())
        .collect()
}

fn kinds(out: &[Value]) -> Vec<String> {
    results(out)
        .into_iter()
        .map(|k| {
            if k == "pr.updated" {
                "pr.opened".to_owned()
            } else {
                k
            }
        })
        .collect()
}

#[test]
fn f13_a_pull_request_gets_a_packet_and_the_operator_approves() {
    let f = rig("");
    let out = f.approve();
    assert_eq!(
        results(&out),
        vec![
            "code.done",
            "gate.passed",
            "pr.opened",
            "pm.review.requested"
        ],
        "{out:?}"
    );
    let req = &out[3]["detail"];
    assert_eq!(
        (req["ticket"].as_str(), req["revision"].as_u64()),
        (Some("T-13"), Some(1))
    );
    assert_eq!(req["trigger"], "pr.opened");
    assert_eq!(req["number"], 13);
    // The packet holds the spec, plan, gate results and the diff.
    let k = f.packet();
    assert!(k["spec"]["text"]
        .as_str()
        .unwrap()
        .contains("Add two numbers"));
    assert!(k["plan"]["text"].as_str().unwrap().contains("Fix add"));
    assert_eq!(k["gate"]["status"], "passed");
    assert!(
        k["diff"]["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x == "src/add.sh"),
        "{k}"
    );
    assert_eq!(f.pm_record()["status"], "awaiting");
    assert_eq!(f.lane_kinds("operator"), vec!["pm.review.requested"]);
    // Fabricate ran the coder and gh it was configured with, and no review CLI.
    assert!(f.gh_log().contains("pr create"));

    // The briefing, for the operator's own CLI.
    let b = f.run(&["pm", "brief", "T-13"]);
    assert!(b.starts_with("# Plant Manager review: T-13"), "{b}");
    assert!(b.contains("fabricated pm decide T-13 approve"));
    assert!(b.contains("Add two numbers") && b.contains("src/add.sh"));
    // The shareable form has no local absolute path in it.
    let here = f.dir.path().display().to_string();
    assert!(b.contains(&here), "the local briefing is for this machine");
    let sh = f.run(&["pm", "brief", "T-13", "--shareable"]);
    assert!(!sh.contains(&here), "{sh}");
    assert!(sh.contains("<state>/state/plant-manager/T-13/packet.json"));
    assert!(sh.contains("fabricated pm decide T-13 approve") && sh.contains("src/add.sh"));
    assert!(!run_raw(&f.cfg, &["pm", "brief", "T-13", "--nope"])
        .status
        .success());

    let o = f.decide(&[
        "approve",
        "--note",
        "does what the spec says",
        "--by",
        "tom",
    ]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let ev = json(&String::from_utf8_lossy(&o.stdout));
    assert_eq!(ev["kind"], "pm.approved");
    f.settle();
    assert_eq!(
        f.lane_kinds("operator"),
        vec!["pm.review.requested", "pm.approved"]
    );
    let rec = f.pm_record();
    assert_eq!(rec["status"], "approved");
    assert_eq!(rec["decisions"][0]["by"], "tom");
    assert_eq!(rec["decisions"][0]["note"], "does what the spec says");
    // One decision per review.
    let o = f.decide(&["revise"]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("already decided"));
}

#[test]
fn f13_revise_goes_back_to_the_coder_and_comes_back_for_review() {
    let f = rig("");
    f.approve();
    let o = f.decide(&["revise", "--note", "say in the test why 5"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let out = f.settle();
    assert_eq!(
        kinds(&out),
        vec![
            "code.done",
            "gate.passed",
            "pr.opened",
            "pm.review.requested"
        ],
        "{out:?}"
    );
    assert_eq!(out[0]["detail"]["attempt"], 2);
    assert_eq!(out[3]["detail"]["revision"], 2);
    let code = &f.state()["code"][0];
    let back = &code["attempts"][1];
    assert_eq!(
        (back["stage"].as_str(), back["reason"].as_str()),
        (Some("plant-manager"), Some("say in the test why 5"))
    );
    // The second packet shows the trip back.
    let k = f.packet();
    assert!(
        k["code"]["attempts"]
            .to_string()
            .contains("say in the test why 5"),
        "{k}"
    );
    assert_eq!(f.pm_record()["status"], "awaiting");
    assert!(f.decide(&["approve"]).status.success());
    assert_eq!(f.pm_record()["status"], "approved");
}

#[test]
fn f13_an_escalation_asks_for_review_and_respec_goes_to_the_operator() {
    let f = rig(
        "[gates]\nmax_failures = 1\n\n[[gates.checks]]\nname = \"tests\"\nkind = \"command\"\ncommand = [\"sh\", \"-c\", \"echo 'tests: 1 failed (overflow)'; exit 1\"]",
    );
    let out = f.approve();
    assert_eq!(
        results(&out),
        vec!["code.done", "gate.escalated", "pm.review.requested"],
        "{out:?}"
    );
    assert_eq!(out[2]["detail"]["trigger"], "gate.escalated");
    let k = f.packet();
    assert_eq!(k["gate"]["status"], "escalated");
    assert!(
        k["tests"]
            .to_string()
            .contains("tests: 1 failed (overflow)"),
        "{k}"
    );
    let b = f.run(&["pm", "brief", "T-13"]);
    assert!(b.contains("gate.escalated") && b.contains("tests: 1 failed (overflow)"));
    assert!(f
        .decide(&["respec", "--note", "the spec hides an overflow case"])
        .status
        .success());
    f.settle();
    assert_eq!(
        f.lane_kinds("operator"),
        vec!["pm.review.requested", "pm.respec"]
    );
    assert_eq!(f.pm_record()["status"], "respec");
}

#[test]
fn f13_decide_needs_a_review_and_a_known_decision() {
    let f = rig("");
    let o = f.decide(&["approve"]);
    assert!(!o.status.success());
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("no review"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let o = f.decide(&["ship"]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("approve|revise|respec"));
    let o = run_raw(&f.cfg, &["pm", "brief", "T-13"]);
    assert!(!o.status.success(), "no briefing before a review");
    let t = f.run(&["pm", "template"]);
    assert!(t.contains("{{decide}}") && t.contains("{{diff}}"));
}

#[test]
fn f13_a_running_plant_manager_worker_works_on_events_alone() {
    let f = rig("");
    let d = Running::start(&f.cfg);
    d.next_where(&|l| l["status"] == "ready");
    let mut workers = Vec::new();
    for lane in ["coder", "gate", "merge", "plant-manager"] {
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
        workers[3].next_where(&|l| l["outcome"] == "stage")["result"],
        "pm.review.requested"
    );
    d.next_where(&|l| l["outcome"] == "routed" && l["lane"] == "operator");
    // The decision is an event like any other: the daemon routes it.
    assert!(f.decide(&["approve"]).status.success());
    d.next_where(&|l| l["outcome"] == "routed" && l["lane"] == "operator");
    assert_eq!(f.pm_record()["status"], "approved");
}

#[test]
fn f21_decisions_are_not_posted_by_default() {
    let f = rig("");
    f.approve();
    let o = f.decide(&["approve", "--note", "looks right", "--by", "tom"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let ev = json(&String::from_utf8_lossy(&o.stdout));
    assert_eq!(ev["posted"], Value::Null, "{ev}");
    assert!(!f.gh_log().contains("comment"), "{}", f.gh_log());
    assert_eq!(f.pm_record()["status"], "approved");
}

#[test]
fn f21_an_enabled_plant_manager_posts_its_decision_as_a_comment() {
    let f = rig("[plant_manager]\npost_decisions = true");
    f.approve();
    let o = f.decide(&[
        "approve",
        "--note",
        "does what the spec says",
        "--by",
        "tom",
    ]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let ev = json(&String::from_utf8_lossy(&o.stdout));
    assert_eq!(ev["posted"], 13, "{ev}");
    let log = f.gh_log();
    assert!(log.contains("issue comment 13 --repo o/n --body"), "{log}");
    assert!(log.contains("Plant Manager decision: approve"), "{log}");
    assert!(log.contains("T-13"), "{log}");
    assert!(log.contains("tom"), "{log}");
    assert!(log.contains("does what the spec says"), "{log}");
    assert_eq!(f.pm_record()["status"], "approved");
}

#[test]
fn f21_a_failing_comment_does_not_undo_the_decision() {
    let f = rig("[plant_manager]\npost_decisions = true");
    // A gh that fails only on `issue comment`; everything else is GH.
    script(
        &f.tools(),
        "gh",
        &format!("case \"$1 $2\" in 'issue comment') echo boom >&2; exit 1;; esac\n{GH}"),
    );
    f.approve();
    let o = f.decide(&[
        "approve",
        "--note",
        "does what the spec says",
        "--by",
        "tom",
    ]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(
        err.contains("the decision was recorded but the GitHub comment failed"),
        "{err}"
    );
    assert_eq!(f.pm_record()["status"], "approved");
}
