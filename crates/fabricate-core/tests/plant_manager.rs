#![cfg(unix)]
//! The Plant Manager (M9, no GUI): a review packet per ticket, written to
//! `state/plant-manager/<ticket>/` and announced as `pm.review.requested`
//! when a ticket reaches review or escalates, a briefing the operator hands
//! to their own CLI, and a decision (`approve`, `revise`, `respec`) recorded
//! and announced as `pm.approved`, `pm.revise` or `pm.respec`. Fabricate
//! never runs the operator's CLI.

mod common;
use common::*;

use fabricate_core::config::{Config, Stage};
use fabricate_core::dispatcher::Dispatcher;
use fabricate_core::event::Event;
use fabricate_core::inbox::Inbox;
use fabricate_core::pm::{self, Decision, PmReader, PmStatus};
use fabricate_core::tickets::TicketReader;
use fabricate_core::worker;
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
1. Write tests/add.sh.
2. Fix add in src/add.sh.
";

struct Rig {
    dir: tempfile::TempDir,
    cfg: Config,
}

fn rig(extra: &str) -> Rig {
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
    let toml = format!(
        r#"
[factory]
name = "pm"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"

[worktrees]
root = "{root}/worktrees"
backend = "plain"

[coder]
command = ["true"]
test = ["sh", "{{file}}", "{{test}}"]

{extra}

[[lanes]]
name = "plant-manager"
slots = 1
stage = "plant-manager"
"#,
        root = dir.path().display(),
        co = co.display(),
    );
    let cfg = Config::from_toml_str(&toml).unwrap();
    let disp = Dispatcher::open(&cfg).unwrap();
    disp.inbox()
        .emit(&Event::ticket_opened("T-1", None))
        .unwrap();
    disp.drain().unwrap();
    let r = Rig { dir, cfg };
    r.history();
    r
}

impl Rig {
    fn root(&self) -> &Path {
        &self.cfg.factory.state_root
    }
    fn wt(&self) -> PathBuf {
        TicketReader::new(self.root())
            .get("T-1")
            .unwrap()
            .unwrap()
            .path
    }
    /// What the factory has seen: a grill that took two rounds, a coder
    /// attempt that failed its test, a good change in the worktree, a gate.
    fn history(&self) {
        let st = self.root().join("state");
        std::fs::create_dir_all(st.join("plans")).unwrap();
        std::fs::create_dir_all(st.join("code")).unwrap();
        std::fs::write(
            st.join("plans/add.json"),
            json!({
                "name": "add", "plan": "plans/add.md", "spec": "specs/add.md",
                "status": "approved", "failed_rounds": 0,
                "rounds": [
                    {"round": 1, "event_id": "e1", "outcome": "failed", "by": "reviewer",
                     "objections": ["step 2 does not say which test proves it"],
                     "estimated_tokens": 900, "plan_hash": "a", "spec_hash": "b"},
                    {"round": 2, "event_id": "e2", "outcome": "passed", "by": "reviewer",
                     "objections": [], "estimated_tokens": 950, "plan_hash": "c", "spec_hash": "b"}
                ]
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            st.join("code/T-1.json"),
            json!({
                "ticket": "T-1", "plan": "plans/add.md", "spec": "specs/add.md",
                "spec_hash": "b", "status": "done", "red_proven": true, "epoch_start": 0,
                "attempts": [
                    {"attempt": 1, "event_id": "c1", "result": "code.failed", "stage": "acceptance",
                     "reason": "the acceptance test still fails", "tail": "FAIL adds: expected 5, got 0"},
                    {"attempt": 2, "event_id": "c2", "result": "code.done"}
                ]
            })
            .to_string(),
        )
        .unwrap();
        let wt = self.wt();
        std::fs::create_dir_all(wt.join("tests")).unwrap();
        std::fs::write(wt.join("src/add.sh"), "add() { echo $(($1 + $2)); }\n").unwrap();
        std::fs::write(
            wt.join("tests/add.sh"),
            ". ./src/add.sh\n[ \"$(add 2 3)\" = 5 ]\n",
        )
        .unwrap();
        let job = Event::new(
            "code.done",
            "test",
            json!({"ticket": "T-1", "plan": "plans/add.md", "spec": "specs/add.md"}),
        )
        .unwrap();
        let (k, _) = worker::run_stage(&self.cfg, Stage::Gate, &job).unwrap();
        assert_eq!(k, "gate.passed");
    }
    fn review(&self, kind: &str, payload: Value) -> Result<(&'static str, Value), String> {
        let job = Event::new(kind, "test", payload).unwrap();
        worker::run_stage(&self.cfg, Stage::PlantManager, &job)
    }
    fn on_pr(&self) -> Value {
        let (k, p) = self
            .review(
                "pr.opened",
                json!({"ticket": "T-1", "plan": "plans/add.md", "spec": "specs/add.md",
                       "number": 7, "url": "https://example.invalid/pr/7"}),
            )
            .unwrap();
        assert_eq!(k, "pm.review.requested", "{p}");
        p
    }
    fn packet(&self) -> Value {
        let p = self.root().join("state/plant-manager/T-1/packet.json");
        serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
    }
    fn briefing(&self) -> String {
        std::fs::read_to_string(self.root().join("state/plant-manager/T-1/briefing.md")).unwrap()
    }
    fn inbox_kinds(&self) -> Vec<String> {
        let d = self.root().join("inbox/events");
        let mut out: Vec<(String, String)> = std::fs::read_dir(d)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| {
                let t = std::fs::read_to_string(e.path()).unwrap();
                let v: Value = serde_json::from_str(&t).unwrap();
                (
                    e.file_name().to_string_lossy().into_owned(),
                    v["kind"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        out.sort();
        out.into_iter().map(|(_, k)| k).collect()
    }
}

#[test]
fn a_ticket_at_review_gets_a_packet_with_everything_a_reviewer_needs() {
    let r = rig("");
    let p = r.on_pr();
    assert_eq!(p["ticket"], "T-1");
    assert_eq!(p["trigger"], "pr.opened");
    assert_eq!(p["revision"], 1);
    assert_eq!(
        (p["plan"].as_str(), p["spec"].as_str()),
        (Some("plans/add.md"), Some("specs/add.md"))
    );
    assert!(
        Path::new(p["packet"].as_str().unwrap()).ends_with("state/plant-manager/T-1/packet.json")
    );
    assert!(
        Path::new(p["briefing"].as_str().unwrap()).ends_with("state/plant-manager/T-1/briefing.md")
    );

    let k = r.packet();
    assert_eq!(k["schema"], "fabricate.pm-packet.v1");
    assert_eq!(k["ticket"], "T-1");
    assert_eq!(k["revision"], 1);
    assert_eq!(k["trigger"]["kind"], "pr.opened");
    assert!(k["spec"]["text"]
        .as_str()
        .unwrap()
        .contains("Add two numbers"));
    assert!(k["plan"]["text"]
        .as_str()
        .unwrap()
        .contains("Write tests/add.sh"));
    // Grill history: both rounds and their objections.
    let rounds = k["grill"]["rounds"].as_array().unwrap();
    assert_eq!(rounds.len(), 2);
    assert!(rounds[0]["objections"][0]
        .as_str()
        .unwrap()
        .contains("which test"));
    // Gate results: the latest verdict and each check.
    assert_eq!(k["gate"]["status"], "passed");
    assert_eq!(k["gate"]["latest"]["checks"].as_array().unwrap().len(), 3);
    // Diff summary against the base.
    assert_eq!(k["diff"]["files"], json!(["src/add.sh", "tests/add.sh"]));
    assert!(k["diff"]["stats"]["lines_added"].as_u64().unwrap() >= 3);
    // Test output: the coder's failed attempt and the gate's checks.
    let tests = k["tests"].as_array().unwrap();
    assert!(
        tests.iter().any(|t| t["output"]
            .as_str()
            .unwrap_or("")
            .contains("expected 5, got 0")),
        "{tests:?}"
    );
    assert!(tests.iter().any(|t| t["source"] == "gate"), "{tests:?}");
    assert_eq!(k["code"]["attempts"].as_array().unwrap().len(), 2);
    assert_eq!(k["refs"]["number"], 7);
    assert_eq!(
        k["refs"]["branch"].as_str().map(|b| b.contains("T-1")),
        Some(true)
    );

    // The briefing is filled in and ends with the decision commands.
    let b = r.briefing();
    assert!(!b.contains("{{"), "unfilled placeholders: {b}");
    assert!(b.contains("T-1") && b.contains("Add two numbers"));
    assert!(b.contains("step 2 does not say which test proves it"));
    assert!(b.contains("src/add.sh"));
    for d in ["approve", "revise", "respec"] {
        assert!(b.contains(&format!("fabricated pm decide T-1 {d}")), "{b}");
    }

    let rec = PmReader::new(r.root()).get("T-1").unwrap().unwrap();
    assert_eq!(rec.status, PmStatus::Awaiting);
    assert_eq!(rec.reviews.len(), 1);
    assert_eq!(rec.reviews[0].packet_sha256.len(), 64);
}

#[test]
fn the_packet_and_briefing_show_the_merge_train_position_and_latest_deploy() {
    let r = rig("");
    let train = r.root().join("state").join("merge-train");
    std::fs::create_dir_all(train.join("deploy")).unwrap();
    // Two entries in queue order: T-2 (number 6) at the head, T-1 (number 7)
    // second.
    std::fs::write(
        train.join("queue.json"),
        json!([
            {"ticket": "T-2", "number": 6, "commit": "aaa111"},
            {"ticket": "T-1", "number": 7, "commit": "bbb222"},
        ])
        .to_string(),
    )
    .unwrap();
    // T-1's latest deploy record: a failed hook. Its output must not leak
    // into the packet or the briefing.
    std::fs::write(
        train.join("deploy/7.json"),
        json!({
            "ticket": "T-1", "number": 7, "commit": "bbb222",
            "ok": false, "exit_code": 1, "timed_out": false,
            "output": "deploy output that must not appear",
        })
        .to_string(),
    )
    .unwrap();
    r.on_pr();

    let k = r.packet();
    assert_eq!(
        k["merge_train"],
        json!({
            "position": 2,
            "queued": 2,
            "deploy": {
                "ticket": "T-1", "number": 7, "commit": "bbb222",
                "ok": false, "exit_code": 1, "timed_out": false,
            }
        }),
        "{k}"
    );
    assert!(
        k["merge_train"]["deploy"].get("output").is_none(),
        "the deploy record keeps its output: {k}"
    );

    let b = r.briefing();
    assert!(!b.contains("{{"), "unfilled placeholders: {b}");
    assert!(
        b.contains("## Merge train"),
        "no ## Merge train section:\n{b}"
    );
    let section = b
        .split("## Merge train")
        .nth(1)
        .unwrap()
        .split("\n## ")
        .next()
        .unwrap();
    assert!(section.contains("2 of 2"), "{b}");
    assert!(section.contains("failed"), "{b}");
    assert!(section.contains("exit code 1"), "{b}");
    assert!(!b.contains("deploy output that must not appear"), "{b}");
}

#[test]
fn the_packet_and_briefing_show_the_ticket_ci_result() {
    let r = rig("");
    // A failing CI read for T-1, in the inbox before the review is asked.
    Inbox::open(&r.cfg.factory.state_root)
        .unwrap()
        .emit(
            &Event::new(
                "ci.failed",
                "worker",
                json!({
                    "ticket": "T-1", "number": 7, "commit": "deadbeef",
                    "failing": [{"name": "ci/build", "url": "https://ci.example.com/build/7"}],
                }),
            )
            .unwrap(),
        )
        .unwrap();
    r.on_pr();

    // The packet's top-level `ci` is the ticket's latest `ci.*` result:
    // the same object the project status `ci` section shows.
    let k = r.packet();
    assert_eq!(
        k["ci"],
        json!({
            "ticket": "T-1",
            "status": "failed",
            "event": "ci.failed",
            "number": 7,
            "commit": "deadbeef",
            "missing": [],
            "failing": [{"name": "ci/build", "url": "https://ci.example.com/build/7"}],
            "timed_out": [],
            "refused": false,
            "reason": null
        }),
        "{k}"
    );

    // The briefing's `## CI` section names the result and the failing
    // checks.
    let b = r.briefing();
    assert!(!b.contains("{{"), "unfilled placeholders: {b}");
    assert!(b.contains("## CI"), "no ## CI section:\n{b}");
    let section = b
        .split("## CI")
        .nth(1)
        .unwrap()
        .split("\n## ")
        .next()
        .unwrap();
    assert!(section.contains("CI failed for PR #7 at deadbeef."), "{b}");
    assert!(section.contains("Failing checks: ci/build."), "{b}");
}

/// The `## CI` section of the briefing, from its header to the next one.
fn ci_section(r: &Rig) -> String {
    r.briefing()
        .split("## CI")
        .nth(1)
        .unwrap()
        .split("\n## ")
        .next()
        .unwrap()
        .to_owned()
}

#[test]
fn a_ticket_without_ci_events_gets_a_null_ci() {
    let r = rig("");
    r.on_pr();

    let k = r.packet();
    assert_eq!(k["ci"], Value::Null, "{k}");

    let b = r.briefing();
    assert!(!b.contains("{{"), "unfilled placeholders: {b}");
    assert!(b.contains("## CI"), "no ## CI section:\n{b}");
    assert!(ci_section(&r).contains("No CI result recorded."), "{b}");
}

#[test]
fn a_later_ci_passed_replaces_the_earlier_result() {
    let r = rig("");
    let inbox = Inbox::open(&r.cfg.factory.state_root).unwrap();
    inbox
        .emit(
            &Event::new(
                "ci.failed",
                "worker",
                json!({
                    "ticket": "T-1", "number": 7, "commit": "deadbeef",
                    "failing": [{"name": "ci/build", "url": "https://ci.example.com/build/7"}],
                }),
            )
            .unwrap(),
        )
        .unwrap();
    inbox
        .emit(
            &Event::new(
                "ci.passed",
                "worker",
                json!({ "ticket": "T-1", "number": 7, "commit": "cafebabe" }),
            )
            .unwrap(),
        )
        .unwrap();
    r.on_pr();

    let k = r.packet();
    assert_eq!(
        k["ci"],
        json!({
            "ticket": "T-1",
            "status": "passed",
            "event": "ci.passed",
            "number": 7,
            "commit": "cafebabe",
            "missing": [],
            "failing": [],
            "timed_out": [],
            "refused": false,
            "reason": null
        }),
        "{k}"
    );

    let s = ci_section(&r);
    assert!(s.contains("CI passed for PR #7 at cafebabe."), "{s}");
    assert!(!s.contains("ci/build"), "{s}");
}

#[test]
fn ci_pending_ci_timed_out_and_a_refused_ci_failed_render_their_details() {
    let r = rig("");
    let inbox = Inbox::open(&r.cfg.factory.state_root).unwrap();

    // A pending read with missing required checks.
    inbox
        .emit(
            &Event::new(
                "ci.pending",
                "worker",
                json!({
                    "ticket": "T-1", "number": 7, "commit": "aaaa1111",
                    "missing": ["CI / docs", "CI / lint"],
                }),
            )
            .unwrap(),
        )
        .unwrap();
    r.on_pr();
    let s = ci_section(&r);
    assert!(s.contains("CI pending for PR #7 at aaaa1111."), "{s}");
    assert!(
        s.contains("Missing required checks: CI / docs, CI / lint."),
        "{s}"
    );

    // A timed-out read, with the other failing checks.
    inbox
        .emit(
            &Event::new(
                "ci.timed_out",
                "worker",
                json!({
                    "ticket": "T-1", "number": 7, "commit": "bbbb2222",
                    "timed_out": [{"name": "ci/e2e", "url": "https://ci.example.com/e2e/7"}],
                    "failing": [{"name": "ci/build", "url": "https://ci.example.com/build/7"}],
                }),
            )
            .unwrap(),
        )
        .unwrap();
    r.on_pr();
    let s = ci_section(&r);
    assert!(s.contains("CI timed_out for PR #7 at bbbb2222."), "{s}");
    assert!(s.contains("Timed-out checks: ci/e2e."), "{s}");
    assert!(s.contains("Failing checks: ci/build."), "{s}");

    // A refused read: the forge's reason, not a failing check.
    inbox
        .emit(
            &Event::new(
                "ci.failed",
                "worker",
                json!({
                    "ticket": "T-1", "number": 7, "commit": "cccc3333",
                    "refused": true, "reason": "401: the token expired",
                }),
            )
            .unwrap(),
        )
        .unwrap();
    r.on_pr();
    let s = ci_section(&r);
    assert!(s.contains("CI failed for PR #7 at cccc3333."), "{s}");
    assert!(
        s.contains("The forge refused the read: 401: the token expired."),
        "{s}"
    );
}

#[test]
fn another_tickets_ci_events_do_not_show() {
    let r = rig("");
    Inbox::open(&r.cfg.factory.state_root)
        .unwrap()
        .emit(
            &Event::new(
                "ci.passed",
                "worker",
                json!({ "ticket": "T-2", "number": 6, "commit": "aaa111" }),
            )
            .unwrap(),
        )
        .unwrap();
    r.on_pr();

    let k = r.packet();
    assert_eq!(k["ci"], Value::Null, "{k}");
    assert!(ci_section(&r).contains("No CI result recorded."), "{k}");
}

#[test]
fn an_operator_template_without_the_ci_placeholder_still_renders() {
    let r = rig("");
    let t = r.dir.path().join("brief.md");
    std::fs::write(
        &t,
        "Review {{ticket}} ({{trigger}}).\nFiles:\n{{diff}}\nThen: {{decide}}\n",
    )
    .unwrap();
    let cfg = Config::from_toml_str(&format!(
        "{}\n[plant_manager]\ntemplate = \"{}\"\n",
        toml_of(&r),
        t.display()
    ))
    .unwrap();
    let job = Event::new(
        "pr.opened",
        "test",
        json!({"ticket": "T-1", "plan": "plans/add.md"}),
    )
    .unwrap();
    worker::run_stage(&cfg, Stage::PlantManager, &job).unwrap();
    let b = r.briefing();
    assert!(b.starts_with("Review T-1 (pr.opened)."), "{b}");
    assert!(!b.contains("{{"), "unfilled placeholders: {b}");
    assert!(!b.contains("## CI"), "{b}");
}

#[test]
fn a_ticket_not_in_the_merge_train_queue_says_so() {
    let r = rig("");
    let train = r.root().join("state").join("merge-train");
    std::fs::create_dir_all(&train).unwrap();
    // The queue holds only T-2; T-1 is not queued, and there are no
    // deploy files.
    std::fs::write(
        train.join("queue.json"),
        json!([{"ticket": "T-2", "number": 6, "commit": "aaa111"}]).to_string(),
    )
    .unwrap();
    r.on_pr();

    let k = r.packet();
    assert_eq!(k["merge_train"]["position"], Value::Null, "{k}");
    assert_eq!(k["merge_train"]["queued"], json!(1), "{k}");
    assert_eq!(k["merge_train"]["deploy"], Value::Null, "{k}");

    let b = r.briefing();
    let section = b
        .split("## Merge train")
        .nth(1)
        .unwrap()
        .split("\n## ")
        .next()
        .unwrap();
    assert!(section.contains("Not queued"), "{b}");
    assert!(section.contains("No deploy yet."), "{b}");
}

#[test]
fn a_malformed_merge_train_queue_still_requests_review() {
    let r = rig("");
    let train = r.root().join("state").join("merge-train");
    std::fs::create_dir_all(&train).unwrap();
    std::fs::write(train.join("queue.json"), "{ not valid json").unwrap();
    // A malformed queue gives the empty values, never an error: the review
    // is still requested.
    r.on_pr();
    let k = r.packet();
    assert_eq!(k["merge_train"]["position"], Value::Null, "{k}");
    assert_eq!(k["merge_train"]["queued"], json!(0), "{k}");
    assert_eq!(k["merge_train"]["deploy"], Value::Null, "{k}");
}

#[test]
fn a_deploy_record_of_another_ticket_does_not_show() {
    let r = rig("");
    let train = r.root().join("state").join("merge-train");
    std::fs::create_dir_all(train.join("deploy")).unwrap();
    std::fs::write(
        train.join("queue.json"),
        json!([
            {"ticket": "T-2", "number": 6, "commit": "aaa111"},
            {"ticket": "T-1", "number": 7, "commit": "bbb222"},
        ])
        .to_string(),
    )
    .unwrap();
    // A deploy record for T-2, not T-1: it must not show in T-1's packet.
    std::fs::write(
        train.join("deploy/6.json"),
        json!({
            "ticket": "T-2", "number": 6, "commit": "aaa111",
            "ok": true, "exit_code": 0, "timed_out": false,
            "output": "t-2 deploy output",
        })
        .to_string(),
    )
    .unwrap();
    r.on_pr();

    let k = r.packet();
    assert_eq!(k["merge_train"]["position"], json!(2), "{k}");
    assert_eq!(k["merge_train"]["queued"], json!(2), "{k}");
    assert_eq!(k["merge_train"]["deploy"], Value::Null, "{k}");
}

#[test]
fn escalations_ask_for_review_too_and_say_why() {
    let r = rig("");
    let (k, p) = r
        .review(
            "gate.escalated",
            json!({"ticket": "T-1", "plan": "plans/add.md", "spec": "specs/add.md",
                   "reason": "2 failed gate runs; back for re-spec"}),
        )
        .unwrap();
    assert_eq!(k, "pm.review.requested");
    assert_eq!(p["trigger"], "gate.escalated");
    assert!(p["reason"].as_str().unwrap().contains("failed gate runs"));
    let (_, p) = r
        .review(
            "code.escalated",
            json!({"ticket": "T-1", "plan": "plans/add.md", "spec": "specs/add.md",
                   "reason": "2 failed attempts; back for re-spec"}),
        )
        .unwrap();
    assert_eq!(p["revision"], 2);
    assert!(r.briefing().contains("2 failed attempts"));
    // A plan escalates before it has a ticket of its own: the ticket comes
    // from the plan's `Ticket:` line, and the objections travel.
    let (_, p) = r
        .review(
            "plan.escalated",
            json!({"plan": "plans/add.md", "spec": "specs/add.md", "name": "add", "rounds": 2,
                   "objections": ["the plan never names the test file"]}),
        )
        .unwrap();
    assert_eq!(p["ticket"], "T-1");
    assert_eq!(p["revision"], 3);
    assert_eq!(
        r.packet()["trigger"]["objections"][0],
        "the plan never names the test file"
    );
    assert!(r.briefing().contains("the plan never names the test file"));
}

#[test]
fn a_packet_says_what_it_could_not_collect_instead_of_failing() {
    let r = rig("");
    let co = r.dir.path().join("checkout");
    std::fs::write(co.join("plans/sub.md"), PLAN.replace("T-1", "T-9")).unwrap();
    let (k, p) = r
        .review(
            "plan.escalated",
            json!({"plan": "plans/sub.md", "spec": "specs/add.md"}),
        )
        .unwrap();
    assert_eq!(k, "pm.review.requested", "{p}");
    assert_eq!(p["ticket"], "T-9");
    let k = serde_json::from_str::<Value>(
        &std::fs::read_to_string(r.root().join("state/plant-manager/T-9/packet.json")).unwrap(),
    )
    .unwrap();
    assert!(
        k["diff"]["missing"].as_str().unwrap().contains("worktree"),
        "{k}"
    );
    assert!(k["gate"]["missing"].is_string());
    assert!(k["spec"]["text"]
        .as_str()
        .unwrap()
        .contains("Add two numbers"));
}

#[test]
fn bad_requests_are_errors_and_replays_are_refused() {
    let r = rig("");
    assert!(r
        .review("pr.merged", json!({"ticket": "T-1"}))
        .unwrap_err()
        .contains("pr.merged"));
    assert!(r.review("pr.opened", json!({})).is_err());
    assert!(r.review("pr.opened", json!({"ticket": "../etc"})).is_err());
    let job = Event::new(
        "pr.opened",
        "test",
        json!({"ticket": "T-1", "plan": "plans/add.md"}),
    )
    .unwrap();
    worker::run_stage(&r.cfg, Stage::PlantManager, &job).unwrap();
    let e = worker::run_stage(&r.cfg, Stage::PlantManager, &job).unwrap_err();
    assert!(e.contains("replay"), "{e}");
}

#[test]
fn a_decision_is_recorded_once_and_announced_by_event() {
    let r = rig("");
    let e = pm::decide(&r.cfg, "T-1", Decision::Approve, None, "tom").unwrap_err();
    assert!(e.contains("no review"), "{e}");
    r.on_pr();
    let ev = pm::decide(
        &r.cfg,
        "T-1",
        Decision::Revise,
        Some("name the helper add_two"),
        "tom",
    )
    .unwrap();
    assert_eq!(ev.kind, "pm.revise");
    assert_eq!(ev.payload["ticket"], "T-1");
    assert_eq!(ev.payload["plan"], "plans/add.md");
    assert_eq!(ev.payload["spec"], "specs/add.md");
    assert_eq!(ev.payload["note"], "name the helper add_two");
    assert_eq!(ev.payload["reason"], "name the helper add_two");
    assert_eq!(ev.payload["by"], "tom");
    assert_eq!(ev.payload["revision"], 1);
    assert!(r.inbox_kinds().contains(&"pm.revise".to_owned()));
    let rec = PmReader::new(r.root()).get("T-1").unwrap().unwrap();
    assert_eq!(rec.status, PmStatus::Revise);
    assert_eq!(rec.decisions.len(), 1);
    assert_eq!(rec.decisions[0].event_id, ev.id);

    // Once is enough: a second decision on the same packet is refused.
    let e = pm::decide(&r.cfg, "T-1", Decision::Approve, None, "tom").unwrap_err();
    assert!(e.contains("already decided"), "{e}");

    // A new review reopens it.
    r.on_pr();
    let ev = pm::decide(&r.cfg, "T-1", Decision::Approve, None, "tom").unwrap();
    assert_eq!(
        (ev.kind.as_str(), ev.payload["revision"].as_u64()),
        ("pm.approved", Some(2))
    );
    r.on_pr();
    let ev = pm::decide(
        &r.cfg,
        "T-1",
        Decision::Respec,
        Some("the spec is two features"),
        "tom",
    )
    .unwrap();
    assert_eq!(ev.kind, "pm.respec");
    let rec = PmReader::new(r.root()).get("T-1").unwrap().unwrap();
    assert_eq!(rec.status, PmStatus::Respec);
    assert_eq!(rec.decisions.len(), 3);
    assert_eq!(Decision::parse("approve"), Some(Decision::Approve));
    assert_eq!(Decision::parse("ship"), None);
}

#[test]
fn the_operator_can_bring_their_own_briefing_template() {
    let r = rig("");
    let t = r.dir.path().join("brief.md");
    std::fs::write(
        &t,
        "Review {{ticket}} ({{trigger}}).\nFiles:\n{{diff}}\nThen: {{decide}}\n",
    )
    .unwrap();
    let cfg = Config::from_toml_str(&format!(
        "{}\n[plant_manager]\ntemplate = \"{}\"\n",
        toml_of(&r),
        t.display()
    ))
    .unwrap();
    let job = Event::new(
        "pr.opened",
        "test",
        json!({"ticket": "T-1", "plan": "plans/add.md"}),
    )
    .unwrap();
    worker::run_stage(&cfg, Stage::PlantManager, &job).unwrap();
    let b = r.briefing();
    assert!(b.starts_with("Review T-1 (pr.opened)."), "{b}");
    assert!(b.contains("src/add.sh") && b.contains("fabricated pm decide T-1 approve"));
    // A template that cannot be read is an error, not an empty briefing.
    let bad = Config::from_toml_str(&format!(
        "{}\n[plant_manager]\ntemplate = \"{}/nope.md\"\n",
        toml_of(&r),
        r.dir.path().display()
    ))
    .unwrap();
    let job = Event::new(
        "pr.opened",
        "test",
        json!({"ticket": "T-1", "plan": "plans/add.md"}),
    )
    .unwrap();
    assert!(worker::run_stage(&bad, Stage::PlantManager, &job)
        .unwrap_err()
        .contains("template"));
    assert!(pm::DEFAULT_TEMPLATE.contains("{{decide}}"));
}

/// The rig's config as TOML, to add a section to.
fn toml_of(r: &Rig) -> String {
    format!(
        r#"
[factory]
name = "pm"
state_root = "{root}"
[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"
[worktrees]
root = "{wt}"
backend = "plain"
[[lanes]]
name = "plant-manager"
slots = 1
stage = "plant-manager"
"#,
        root = r.root().display(),
        co = r.dir.path().join("checkout").display(),
        wt = r.dir.path().join("worktrees").display(),
    )
}

#[test]
fn a_shareable_briefing_has_no_local_absolute_paths() {
    let r = rig("");
    r.on_pr();
    let local = r.briefing();
    let here = r.dir.path().display().to_string();
    assert!(
        local.contains(&here),
        "the local briefing names local paths"
    );

    let s = pm::shareable(&r.cfg, &local);
    assert!(!s.contains(&here), "a local path leaked:\n{s}");
    // The known roots keep a label, so it still reads.
    assert!(
        s.contains("<state>/state/plant-manager/T-1/packet.json"),
        "{s}"
    );
    // What is not a local path is left alone.
    assert!(s.contains("src/add.sh") && s.contains("Add two numbers"));
    assert!(s.contains("fabricated pm decide T-1 approve"));
    assert!(
        !s.contains("Worktree:"),
        "the worktree line says nothing shareable"
    );
}

#[test]
fn redaction_takes_paths_and_leaves_prose_urls_and_relative_paths() {
    let r = rig("");
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home/someone".into());
    let text = format!(
        "see {home}/proj/src/main.rs and (/var/tmp/build-1/out.log), \"/opt/tool/bin/x\"\n\
         error at /tmp/x/y/z.rs:12:5 in `/usr/lib/foo`\n\
         https://example.invalid/o/n/pull/7 and src/add.sh and and/or a / b and 10/20\n\
         path=/srv/data/db and [/mnt/disk/a/b]\n"
    );
    let s = pm::shareable(&r.cfg, &text);
    for leaked in [
        &home,
        "/var/tmp",
        "/opt/tool",
        "/tmp/x",
        "/usr/lib",
        "/srv/data",
        "/mnt/disk",
    ] {
        assert!(!s.contains(leaked), "{leaked} leaked:\n{s}");
    }
    assert!(s.contains("<path>"));
    assert!(s.contains("https://example.invalid/o/n/pull/7"));
    assert!(
        s.contains("src/add.sh")
            && s.contains("and/or")
            && s.contains("a / b")
            && s.contains("10/20")
    );
    assert!(
        !s.contains("main.rs"),
        "file names inside a local path go too"
    );
}

#[test]
fn gui_pm_decide_records_a_decision() {
    let r = rig("");
    r.on_pr();

    // The rig's config is a string; write `toml_of(&r)` to a file that
    // loads to the same state root and register it in a temp registry.
    let cfg_file = r.dir.path().join("fabricate.toml");
    std::fs::write(&cfg_file, toml_of(&r)).unwrap();
    let reg = r.dir.path().join("projects.toml");
    fabricate_core::projects::add_project(&reg, "rig", &cfg_file, false).unwrap();

    let v =
        fabricate_core::gui_api::pm_decide(&reg, Some("rig"), "T-1", "approve", Some("ship it"))
            .unwrap();
    assert_eq!(v["ticket"], json!("T-1"));
    assert_eq!(v["decision"], json!("approve"));
    assert!(v.get("post_error").is_some(), "{v}");
    assert!(v["post_error"].is_null(), "{v}");

    let e =
        fabricate_core::gui_api::pm_decide(&reg, Some("rig"), "T-1", "approve", Some("ship it"))
            .unwrap_err();
    assert!(e.contains("already decided"), "{e}");
}

#[test]
fn a_review_writes_a_commit_bound_receipt_beside_the_packet() {
    let r = rig("");
    r.on_pr();

    // The receipt is written beside the packet and the briefing.
    let dir = r.root().join("state/plant-manager/T-1");
    let receipt_path = dir.join("receipt.html");
    assert!(dir.join("packet.json").is_file(), "the packet is written");
    assert!(dir.join("briefing.md").is_file(), "the briefing is written");
    assert!(
        receipt_path.is_file(),
        "receipt.html is not written beside the packet"
    );

    let html = std::fs::read_to_string(&receipt_path).unwrap();
    let lower = html.to_lowercase();

    // Bound to the review: the ticket, the review revision, the trigger
    // kind, the branch, the pull request number, the commit and the
    // packet SHA-256.
    assert!(
        html.contains("T-1"),
        "the receipt does not name the ticket:\n{html}"
    );
    assert!(
        lower.contains("revision"),
        "the receipt does not name the review revision:\n{html}"
    );
    assert!(
        html.contains("pr.opened"),
        "the receipt does not name the trigger kind:\n{html}"
    );
    let packet = r.packet();
    let branch = packet["refs"]["branch"].as_str().unwrap();
    assert!(
        html.contains(branch),
        "the receipt does not name the branch {branch}:\n{html}"
    );
    assert!(
        html.contains("7"),
        "the receipt does not name the pull request number:\n{html}"
    );

    // The commit: the ticket worktree's HEAD, as `git rev-parse HEAD` reads
    // it in the worktree.
    let head = git(&r.wt(), &["rev-parse", "HEAD"]);
    assert!(
        html.contains(&head),
        "the receipt does not name the worktree HEAD {head}:\n{html}"
    );

    // The packet SHA-256: the same value record.json records for the
    // revision, computed as sha256_hex(packet.to_string().as_bytes()).
    let rec = PmReader::new(r.root()).get("T-1").unwrap().unwrap();
    let sha = &rec.reviews[0].packet_sha256;
    assert!(
        html.contains(sha),
        "the receipt does not name the packet SHA-256:\n{html}"
    );
    let computed = fabricate_core::sha256::sha256_hex(packet.to_string().as_bytes());
    assert_eq!(
        computed, *sha,
        "record.json's packet_sha256 does not match the packet"
    );

    // One row per section, with the section's figures.
    // Grill: the rounds and their objections.
    assert!(
        html.contains("which test proves it"),
        "the receipt does not show the grill rounds:\n{html}"
    );
    // Gate: the status, the failures and each latest check's name and status.
    assert_eq!(packet["gate"]["status"], "passed");
    for c in packet["gate"]["latest"]["checks"].as_array().unwrap() {
        let name = c["name"].as_str().unwrap();
        assert!(
            html.contains(name),
            "the receipt does not show the gate check {name}:\n{html}"
        );
    }
    // Diff: the files changed.
    for f in packet["diff"]["files"].as_array().unwrap() {
        let f = f.as_str().unwrap();
        assert!(
            html.contains(f),
            "the receipt does not show the changed file {f}:\n{html}"
        );
    }
    // Tests: each entry's source, name and ok.
    for t in packet["tests"].as_array().unwrap() {
        let name = t["name"].as_str().unwrap();
        assert!(
            html.contains(name),
            "the receipt does not show the test entry {name}:\n{html}"
        );
    }

    // The derived verdict, from the packet's gate status.
    assert!(
        html.contains("gate passed"),
        "the receipt does not end with the verdict:\n{html}"
    );

    // Self-contained: inline CSS only, no scripts, no external links or
    // assets.
    assert!(
        !lower.contains("<script"),
        "the receipt has a script:\n{html}"
    );
    assert!(
        !lower.contains("<link"),
        "the receipt links an external asset:\n{html}"
    );
    assert!(
        !html.contains("http://") && !html.contains("https://"),
        "the receipt references an external resource:\n{html}"
    );

    // Safe: no local absolute path, the worktree path or the state root.
    let wt = r.wt().display().to_string();
    let root = r.root().display().to_string();
    assert!(
        !html.contains(&wt),
        "the worktree path leaked into the receipt:\n{html}"
    );
    assert!(
        !html.contains(&root),
        "the state root leaked into the receipt:\n{html}"
    );
}

/// The value of a receipt binding-table row: the text of the `<td>` after the
/// row whose `<th>` is `label`.
fn receipt_row(html: &str, label: &str) -> String {
    let row = html
        .split("<tr>")
        .find(|r| r.contains(&format!("<th>{label}</th>")))
        .unwrap_or_else(|| panic!("no {label} row in the receipt:\n{html}"));
    let td = row
        .split("<td>")
        .nth(1)
        .unwrap_or_else(|| panic!("no value in the {label} row:\n{html}"));
    td.split("</td>").next().unwrap().trim().to_owned()
}

#[test]
fn a_second_review_of_an_unchanged_ticket_gives_the_same_receipt_binding() {
    let r = rig("");
    r.on_pr();

    let dir = r.root().join("state/plant-manager/T-1");
    let receipt1 = std::fs::read_to_string(dir.join("receipt.html")).unwrap();
    let commit1 = receipt_row(&receipt1, "Commit");
    let sha1 = receipt_row(&receipt1, "Packet SHA-256");
    // Read the first review's packet back before the second review
    // overwrites it.
    let packet: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("packet.json")).unwrap()).unwrap();
    let rec1 = PmReader::new(r.root()).get("T-1").unwrap().unwrap();
    assert_eq!(
        sha1, rec1.reviews[0].packet_sha256,
        "receipt 1's packet SHA-256 != record 1's"
    );

    // A second review of the unchanged ticket binds to the same commit, and
    // its receipt's SHA-256 is the record's for that revision.
    r.on_pr();
    let receipt2 = std::fs::read_to_string(dir.join("receipt.html")).unwrap();
    let commit2 = receipt_row(&receipt2, "Commit");
    let sha2 = receipt_row(&receipt2, "Packet SHA-256");
    let rec2 = PmReader::new(r.root()).get("T-1").unwrap().unwrap();
    assert_eq!(
        commit1, commit2,
        "the second review bound a different commit"
    );
    assert_eq!(
        sha2, rec2.reviews[1].packet_sha256,
        "receipt 2's packet SHA-256 != record 2's"
    );

    // Determinism through the public renderer, on the first review's
    // (packet, commit): a second review's packet necessarily differs
    // (revision, event id), so this is proven on the first, not by comparing
    // two reviews' receipts. The same input gives byte-identical HTML, equal
    // to what the review wrote.
    let a = fabricate_core::pm::render_receipt(&packet, &commit1);
    let b = fabricate_core::pm::render_receipt(&packet, &commit1);
    assert_eq!(a, b, "render_receipt is not deterministic");
    assert_eq!(
        a, receipt1,
        "render_receipt does not match the written receipt"
    );
}

#[test]
fn a_receipt_escapes_packet_values_that_look_like_html() {
    let r = rig("");
    let (k, _) = r
        .review(
            "gate.escalated",
            json!({
                "ticket": "T-1", "plan": "plans/add.md", "spec": "specs/add.md",
                "reason": "<script>alert(\"x\")</script> & \"quotes\" > <tags>",
            }),
        )
        .unwrap();
    assert_eq!(k, "pm.review.requested");

    let html =
        std::fs::read_to_string(r.root().join("state/plant-manager/T-1/receipt.html")).unwrap();
    let lower = html.to_lowercase();
    assert!(
        !lower.contains("<script"),
        "raw script markup in the receipt:\n{html}"
    );
    assert!(
        html.contains("&lt;script&gt;"),
        "the reason is not HTML-escaped:\n{html}"
    );
    assert!(html.contains("&amp;"), "the & is not escaped:\n{html}");
    assert!(html.contains("&quot;"), "the quote is not escaped:\n{html}");
    assert!(html.contains("&gt;"), "the > is not escaped:\n{html}");
    assert!(
        html.contains("&lt;tags&gt;"),
        "the <tags> is not escaped:\n{html}"
    );
}

#[test]
fn a_review_without_an_open_worktree_says_the_commit_is_missing() {
    let r = rig("");
    let co = r.dir.path().join("checkout");
    std::fs::write(co.join("plans/sub.md"), PLAN.replace("T-1", "T-9")).unwrap();

    // No open worktree and no commit in the payload: a `missing:` line.
    let (k, p) = r
        .review(
            "plan.escalated",
            json!({"plan": "plans/sub.md", "spec": "specs/add.md"}),
        )
        .unwrap();
    assert_eq!(k, "pm.review.requested", "{p}");
    let html =
        std::fs::read_to_string(r.root().join("state/plant-manager/T-9/receipt.html")).unwrap();
    let commit = receipt_row(&html, "Commit");
    assert!(
        commit.starts_with("missing:"),
        "the commit line is not a missing line: {commit}"
    );

    // A payload that names a commit binds the receipt to it instead.
    let (k, p) = r
        .review(
            "plan.escalated",
            json!({"plan": "plans/sub.md", "spec": "specs/add.md", "commit": "deadbeef"}),
        )
        .unwrap();
    assert_eq!(k, "pm.review.requested", "{p}");
    let html =
        std::fs::read_to_string(r.root().join("state/plant-manager/T-9/receipt.html")).unwrap();
    let commit = receipt_row(&html, "Commit");
    assert_eq!(
        commit, "deadbeef",
        "the receipt did not bind to the payload commit: {commit}"
    );
}
