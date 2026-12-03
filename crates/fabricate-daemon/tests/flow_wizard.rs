#![cfg(unix)]
//! Flow scenario F10: the hardware wizard (M3, CLI). `wizard.requested` is
//! profiled (`wizard.profiled`, with the hardware, the tier and whether
//! coworktree savings apply, written to `state/machine.json`) and then
//! verified (`wizard.verified`: flow check and canary, a pass or fail
//! stability report). Real `fabricated` processes. See
//! docs/flow/F10-wizard.md.

mod common;

use std::path::PathBuf;

use common::*;
use serde_json::Value;

struct F10 {
    _dir: tempfile::TempDir,
    cfg: PathBuf,
}

fn rig(extra: &str) -> F10 {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("fabricate.toml");
    std::fs::write(
        &cfg,
        format!(
            r#"
[factory]
name = "flow-f10"
state_root = "root"

[worktrees]
root = "worktrees"

[wizard]
cpu_work_millions = 2
ram_buffer_mb = 4
disk_bench_mb = 2
small_files = 20
flow_runs = 2
{extra}

[[lanes]]
name = "wizard"
slots = 1
stage = "wizard"

[[lanes]]
name = "operator"
slots = 1

[[routes]]
kind = "wizard.requested"
lane = "wizard"

[[routes]]
kind = "wizard.profiled"
lane = "wizard"

[[routes]]
kind = "wizard.verified"
lane = "operator"
"#
        ),
    )
    .unwrap();
    F10 { _dir: dir, cfg }
}

impl F10 {
    fn state(&self) -> Value {
        json(&run(&self.cfg, &["state"]))
    }
}

fn stages(out: &str) -> Vec<String> {
    out.lines()
        .map(json)
        .filter(|l| l["outcome"] == "stage")
        .map(|l| l["result"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn f10_the_wizard_profiles_and_verifies_this_machine() {
    let f = rig("");
    let out = run(&f.cfg, &["wizard"]);
    assert_eq!(
        stages(&out),
        vec!["wizard.profiled", "wizard.verified"],
        "{out}"
    );
    let summary = out
        .lines()
        .map(json)
        .find(|l| l["wizard"].is_string())
        .unwrap();
    assert_eq!(summary["wizard"], "pass", "{summary}");
    assert!(summary["tier"].is_string());
    assert!(summary["coworktree"]["message"]
        .as_str()
        .unwrap()
        .contains("coworktree savings"));
    assert!(
        summary["gpu"].as_str().unwrap().len() > 5,
        "the GPU is reported either way"
    );
    // wizard.verified was announced to the operator lane.
    assert!(
        out.lines()
            .map(json)
            .any(|l| l["outcome"] == "routed" && l["lane"] == "operator"),
        "{out}"
    );

    let s = f.state();
    // The hardware profile sits beside the git and copy-on-write probe.
    let m = &s["machine"];
    assert!(
        m["git_version"].is_string() && m["backend"].is_string(),
        "{m}"
    );
    assert!(m["hardware"]["cpu"]["single_mops"].as_u64().unwrap() > 0);
    assert!(m["hardware"]["ram"]["copy_mb_s"].as_u64().unwrap() > 0);
    assert!(m["hardware"]["disk"]["write_mb_s"].as_u64().unwrap() > 0);
    assert!(m["hardware"]["gpu"]["detected"].is_boolean());
    assert!(m["tier"]["basis"]
        .as_str()
        .unwrap()
        .contains("not measured"));
    // The stability report is in state: pass, a flow check, a canary.
    let w = &s["wizard"]["latest"];
    assert_eq!(w["verdict"], "pass", "{w}");
    assert_eq!(
        (
            w["flow_check"]["runs"].as_u64(),
            w["flow_check"]["failures"].as_u64()
        ),
        (Some(2), Some(0))
    );
    assert_eq!(w["canary"]["ok"], true);
    assert_eq!(w["canary"]["steps"].as_array().unwrap().len(), 5);
    assert_eq!(w["canary"]["pull_request"]["number"], 1);
    // Nothing is left behind where tickets live.
    let wt = f.cfg.parent().unwrap().join("worktrees");
    assert!(!wt.exists() || std::fs::read_dir(&wt).unwrap().next().is_none());
}

#[test]
fn f10_a_failing_flow_scenario_makes_the_report_and_the_exit_status_a_fail() {
    let f = rig("flow_commands = [[\"sh\", \"-c\", \"echo scenario F-x broke; exit 1\"]]");
    let out = run_raw(&f.cfg, &["wizard"]);
    assert!(!out.status.success(), "a failed report exits non-zero");
    let stdout = String::from_utf8(out.stdout).unwrap();
    let summary = stdout
        .lines()
        .map(json)
        .find(|l| l["wizard"].is_string())
        .unwrap();
    assert_eq!(summary["wizard"], "fail");
    assert!(
        summary["reasons"][0]
            .as_str()
            .unwrap()
            .contains("flow command"),
        "{summary}"
    );
    let w = &f.state()["wizard"]["latest"];
    assert_eq!(w["verdict"], "fail");
    assert!(w["flow_check"]["commands"][0]["tail"]
        .as_str()
        .unwrap()
        .contains("scenario F-x broke"));
    // The machine profile was still written: profiling is separate from verifying.
    assert!(f.state()["machine"]["hardware"].is_object());
}

#[test]
fn f10_a_wizard_that_cannot_run_says_what_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("fabricate.toml");
    std::fs::write(
        &cfg,
        "[factory]\nname = \"x\"\nstate_root = \"root\"\n[[lanes]]\nname = \"wizard\"\nslots = 1\nstage = \"wizard\"\n",
    )
    .unwrap();
    let out = run_raw(&cfg, &["wizard"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("route") && err.contains("wizard.requested"),
        "{err}"
    );
}

#[test]
fn f10_autonomy_can_wait_for_a_passing_report_and_a_restart_keeps_the_hardware() {
    let f = rig("require_verified = true\n[readiness]\nrequire_ready = false");
    // Before the wizard: off, with the reason.
    let a = &f.state()["autonomy"];
    assert_eq!(a["state"], "off");
    assert!(a["reason"].as_str().unwrap().contains("wizard"), "{a}");
    run(&f.cfg, &["wizard"]);
    assert_eq!(f.state()["autonomy"]["state"], "on");
    // A daemon restart re-probes git and keeps the measured hardware.
    let d = Running::start(&f.cfg);
    d.next_where(&|l| l["status"] == "ready");
    let m = f.state()["machine"].clone();
    assert!(
        m["hardware"]["cpu"].is_object() && m["tier"]["name"].is_string(),
        "{m}"
    );
}

#[test]
fn f10_a_running_wizard_worker_runs_on_events_alone() {
    let f = rig("");
    let d = Running::start(&f.cfg);
    d.next_where(&|l| l["status"] == "ready");
    let w = Running::start_with(&f.cfg, &["work", "wizard"]);
    w.next_where(&|l| l["status"] == "working");
    run(&f.cfg, &["emit", "wizard.requested"]);
    d.next_where(&|l| l["outcome"] == "dispatched" && l["lane"] == "wizard");
    assert_eq!(
        w.next_where(&|l| l["outcome"] == "stage")["result"],
        "wizard.profiled"
    );
    d.next_where(&|l| l["outcome"] == "dispatched" && l["lane"] == "wizard");
    assert_eq!(
        w.next_where(&|l| l["outcome"] == "stage")["result"],
        "wizard.verified"
    );
    d.next_where(&|l| l["outcome"] == "routed" && l["lane"] == "operator");
    let s = f.state();
    assert_eq!(s["wizard"]["latest"]["verdict"], "pass");
    assert!(s["machine"]["hardware"].is_object());
}
