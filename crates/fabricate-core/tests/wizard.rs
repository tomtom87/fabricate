#![cfg(unix)]
//! The hardware wizard (M3), CLI side: `wizard.requested` is profiled
//! (`wizard.profiled`: hardware, tier, coworktree advice, written to
//! state/machine.json) and then verified (`wizard.verified`: the flow check
//! and a canary, a pass or fail stability report). Event driven; the
//! stopwatch times things, nothing waits on it.

mod common;
use common::*;

use fabricate_core::config::{Config, Stage};
use fabricate_core::dispatcher::Dispatcher;
use fabricate_core::event::Event;
use fabricate_core::forge::{DryRunForge, Forge, PullRequestSpec, RepoRef};
use fabricate_core::probe::MachineProfile;
use fabricate_core::readiness::{self, Autonomy};
use fabricate_core::wizard::{Verdict, WizardReader};
use fabricate_core::worker;
use serde_json::{json, Value};
use std::path::Path;

fn toml(dir: &Path, tools: &str, wizard: &str) -> String {
    format!(
        r#"
[factory]
name = "wiz"
state_root = "{root}/state"

[worktrees]
root = "{root}/worktrees"

[tools]
{tools}

[wizard]
cpu_work_millions = 1
ram_buffer_mb = 4
disk_bench_mb = 2
small_files = 20
flow_runs = 2
{wizard}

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
"#,
        root = dir.display(),
    )
}

fn cfg(dir: &Path, tools: &str, wizard: &str) -> Config {
    Config::from_toml_str(&toml(dir, tools, wizard)).unwrap()
}

fn fake_cfg(dir: &Path, f: &FakeTools, wizard: &str) -> Config {
    cfg(
        dir,
        &format!(
            "git = \"{}\"\ncp = \"{}\"\ncoworktree = \"{}\"",
            f.git.display(),
            f.cp.display(),
            f.coworktree.display()
        ),
        wizard,
    )
}

fn job(kind: &str) -> Event {
    Event::new(kind, "test", json!({})).unwrap()
}

fn profile(cfg: &Config) -> Value {
    let (kind, p) = worker::run_stage(cfg, Stage::Wizard, &job("wizard.requested")).unwrap();
    assert_eq!(kind, "wizard.profiled");
    p
}

fn verify(cfg: &Config) -> (String, Value) {
    let (kind, p) = worker::run_stage(cfg, Stage::Wizard, &job("wizard.profiled")).unwrap();
    (kind.to_owned(), p)
}

#[test]
fn profiling_measures_the_machine_and_writes_it_beside_the_git_probe() {
    let d = tempfile::tempdir().unwrap();
    let c = cfg(d.path(), "", "");
    let p = profile(&c);
    for k in ["hardware", "tier", "coworktree", "warnings"] {
        assert!(!p[k].is_null(), "{k} in {p}");
    }
    let hw = &p["hardware"];
    assert!(hw["cpu"]["single_mops"].as_u64().unwrap() > 0);
    assert!(hw["ram"]["copy_mb_s"].as_u64().unwrap() > 0);
    assert!(hw["disk"]["write_mb_s"].as_u64().unwrap() > 0);
    assert!(hw["gpu"]["detected"].is_boolean() && hw["gpu"]["note"].is_string());
    // machine.json has the git and copy-on-write probe and the hardware.
    let m = MachineProfile::read(&c.factory.state_root)
        .unwrap()
        .unwrap();
    assert!(m.git_version.is_some());
    let h = m.hardware.expect("hardware in machine.json");
    assert_eq!(
        h.cpu.logical_cores,
        hw["cpu"]["logical_cores"].as_u64().unwrap() as usize
    );
    assert_eq!(m.tier.unwrap().name, p["tier"]["name"].as_str().unwrap());
    // The raw file shows them side by side.
    let raw: Value = serde_json::from_str(
        &std::fs::read_to_string(c.factory.state_root.join("state/machine.json")).unwrap(),
    )
    .unwrap();
    assert!(
        raw["backend"].is_string()
            && raw["hardware"]["cpu"].is_object()
            && raw["tier"]["level"].is_number()
    );
    // The benchmark scratch is gone.
    let scratch = c.factory.state_root.join("state/wizard/scratch");
    assert!(!scratch.exists() || std::fs::read_dir(scratch).unwrap().next().is_none());
}

#[test]
fn the_operator_is_told_whether_coworktree_savings_apply() {
    let d = tempfile::tempdir().unwrap();
    let f = fake_tools("2.47.1", true);
    let p = profile(&fake_cfg(d.path(), &f, ""));
    assert_eq!(p["coworktree"]["applies"], true);
    assert_eq!(p["coworktree"]["backend"], "coworktree");
    assert!(p["coworktree"]["message"]
        .as_str()
        .unwrap()
        .contains("savings apply"));

    let d = tempfile::tempdir().unwrap();
    let f = fake_tools("2.47.1", false);
    let p = profile(&fake_cfg(d.path(), &f, ""));
    assert_eq!(p["coworktree"]["applies"], false);
    assert_eq!(p["coworktree"]["backend"], "plain");
    let m = p["coworktree"]["message"].as_str().unwrap();
    assert!(m.contains("do not apply") && m.contains("reflink"), "{m}");

    let d = tempfile::tempdir().unwrap();
    let f = fake_tools("2.30.0", true);
    let p = profile(&fake_cfg(d.path(), &f, ""));
    assert_eq!(p["coworktree"]["applies"], false);
    assert!(p["coworktree"]["message"]
        .as_str()
        .unwrap()
        .contains("2.30.0"));
}

#[test]
fn a_daemon_restart_re_probes_git_but_keeps_the_hardware_profile() {
    let d = tempfile::tempdir().unwrap();
    let c = cfg(d.path(), "", "");
    profile(&c);
    let before = MachineProfile::read(&c.factory.state_root)
        .unwrap()
        .unwrap();
    let disp = Dispatcher::open(&c).unwrap();
    disp.record_machine_profile().unwrap();
    let after = MachineProfile::read(&c.factory.state_root)
        .unwrap()
        .unwrap();
    assert_eq!(after.hardware, before.hardware);
    assert_eq!(after.tier, before.tier);
    assert_eq!(after.git_version, before.git_version);
}

#[test]
fn verifying_passes_a_healthy_machine_with_a_flow_check_and_a_canary() {
    let d = tempfile::tempdir().unwrap();
    let c = cfg(d.path(), "", "");
    profile(&c);
    let (kind, p) = verify(&c);
    assert_eq!(kind, "wizard.verified", "{p}");
    assert_eq!(p["verdict"], "pass", "{p}");
    let flow = &p["flow_check"];
    assert_eq!(
        (flow["runs"].as_u64(), flow["failures"].as_u64()),
        (Some(2), Some(0)),
        "{flow}"
    );
    assert!(flow["scenario"].as_str().unwrap().contains("ticket"));
    // The canary ran the real pipeline in a scratch repo, every step ok.
    let steps: Vec<(&str, bool)> = p["canary"]["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["name"].as_str().unwrap(), s["ok"].as_bool().unwrap()))
        .collect();
    let names: Vec<&str> = steps.iter().map(|s| s.0).collect();
    assert_eq!(
        names,
        vec![
            "open-ticket",
            "code-test-first",
            "merge-hooks",
            "pull-request",
            "close-ticket"
        ]
    );
    assert!(steps.iter().all(|s| s.1), "{steps:?}");
    assert_eq!(p["canary"]["pull_request"]["number"], 1);
    assert!(p["canary"]["label"].as_str().unwrap().contains("canary"));
    // The report is in state with the tier and the coworktree advice.
    let rec = WizardReader::new(&c.factory.state_root)
        .get()
        .unwrap()
        .unwrap();
    assert_eq!(rec.latest.verdict, Verdict::Pass);
    assert_eq!(rec.history.len(), 1);
    assert!(rec.latest.tier.is_some() && rec.latest.coworktree.is_some());
    assert!(c
        .factory
        .state_root
        .join("state/wizard/report.json")
        .exists());
    // Nothing is left in the worktrees root or the scratch area.
    let wt = c.worktrees_root();
    assert!(
        !wt.exists() || std::fs::read_dir(&wt).unwrap().next().is_none(),
        "left behind in {wt:?}"
    );
    let canary = c.factory.state_root.join("state/wizard/canary");
    assert!(!canary.exists() || std::fs::read_dir(&canary).unwrap().next().is_none());
}

#[test]
fn the_canary_and_flow_check_use_the_machines_real_backend() {
    let d = tempfile::tempdir().unwrap();
    let f = fake_tools("2.47.1", true);
    let c = fake_cfg(d.path(), &f, "");
    profile(&c);
    let (_, p) = verify(&c);
    assert_eq!(p["verdict"], "pass", "{p}");
    // The fake git-coworktree was used for the scratch tickets.
    assert!(
        !coworktree_calls(&f).is_empty(),
        "coworktree was never called"
    );
    let open = &p["canary"]["steps"][0];
    assert_eq!(open["detail"]["backend"], "coworktree");
}

#[test]
fn a_flow_command_that_fails_fails_the_report_with_its_output() {
    let d = tempfile::tempdir().unwrap();
    let c = cfg(
        d.path(),
        "",
        "flow_commands = [[\"sh\", \"-c\", \"echo flow scenario broke; exit 1\"]]",
    );
    profile(&c);
    let (kind, p) = verify(&c);
    assert_eq!(kind, "wizard.verified");
    assert_eq!(p["verdict"], "fail");
    let cmd = &p["flow_check"]["commands"][0];
    assert_eq!(cmd["ok"], false);
    assert!(
        cmd["tail"]
            .as_str()
            .unwrap()
            .contains("flow scenario broke"),
        "{cmd}"
    );
    assert!(
        p["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r.as_str().unwrap().contains("flow command")),
        "{p}"
    );
    // A passing command is recorded too, and the verdict is pass again.
    let d2 = tempfile::tempdir().unwrap();
    let c2 = cfg(
        d2.path(),
        "",
        "flow_commands = [[\"sh\", \"-c\", \"exit 0\"]]",
    );
    profile(&c2);
    assert_eq!(verify(&c2).1["verdict"], "pass");
}

#[test]
fn a_machine_whose_worktrees_fail_fails_the_flow_check_and_the_canary() {
    let d = tempfile::tempdir().unwrap();
    let bad_git = script(
        d.path(),
        "git",
        &format!(
            "case \"$*\" in *\"worktree add\"*) echo 'boom: cannot make worktree' >&2; exit 1;; esac\nexec {} \"$@\"",
            real_git().display()
        ),
    );
    let c = cfg(d.path(), &format!("git = \"{}\"", bad_git.display()), "");
    profile(&c);
    let (_, p) = verify(&c);
    assert_eq!(p["verdict"], "fail", "{p}");
    assert_eq!(p["flow_check"]["failures"], 2, "{p}");
    assert!(
        p["flow_check"]["first_failure"]
            .as_str()
            .unwrap()
            .contains("worktree"),
        "{p}"
    );
    assert_eq!(p["canary"]["ok"], false);
    assert_eq!(p["canary"]["steps"][0]["ok"], false);
    // It is kept: a pass later does not erase it.
    let c2 = cfg(d.path(), "", "");
    let rec = WizardReader::new(&c2.factory.state_root)
        .get()
        .unwrap()
        .unwrap();
    assert_eq!(rec.latest.verdict, Verdict::Fail);
    verify(&c2);
    let rec = WizardReader::new(&c2.factory.state_root)
        .get()
        .unwrap()
        .unwrap();
    let verdicts: Vec<_> = rec.history.iter().map(|h| h.verdict).collect();
    assert_eq!(verdicts, vec![Verdict::Fail, Verdict::Pass]);
}

#[test]
fn the_canary_can_be_switched_off_and_says_so() {
    let d = tempfile::tempdir().unwrap();
    let c = cfg(d.path(), "", "canary = false");
    profile(&c);
    let (_, p) = verify(&c);
    assert_eq!(p["verdict"], "pass");
    assert_eq!(p["canary"]["skipped"], true);
}

#[test]
fn a_dry_run_forge_opens_nothing_and_answers_like_one() {
    let f = DryRunForge::default();
    let r = RepoRef {
        owner: "o".into(),
        name: "n".into(),
    };
    assert_eq!(f.find_open(&r, "b").unwrap(), None);
    let pr = f
        .open(&PullRequestSpec {
            repo: r.clone(),
            head: "b".into(),
            base: "main".into(),
            title: "t".into(),
            body: "x".into(),
        })
        .unwrap();
    assert_eq!(pr.number, Some(1));
    assert!(pr.url.starts_with("dry-run:"), "{}", pr.url);
    assert_eq!(f.find_open(&r, "b").unwrap(), Some(pr));
    assert_eq!(f.name(), "dry-run");
}

#[test]
fn autonomy_can_also_wait_for_a_passing_wizard_report() {
    let d = tempfile::tempdir().unwrap();
    // Readiness gate off so only the wizard gate is in play.
    let toml = format!(
        "{}\n[readiness]\nrequire_ready = false\n",
        toml(d.path(), "", "require_verified = true")
    );
    let c2 = Config::from_toml_str(&toml).unwrap();
    match readiness::autonomy(&c2) {
        Autonomy::Off { reason } => assert!(reason.contains("wizard"), "{reason}"),
        a => panic!("{a:?}"),
    }
    profile(&c2);
    verify(&c2);
    assert_eq!(readiness::autonomy(&c2), Autonomy::NotRequired);
    // Default: the wizard is not required.
    let c3 = Config::from_toml_str(&format!(
        "{}\n[readiness]\nrequire_ready = false\n",
        toml_for_default(d.path())
    ))
    .unwrap();
    assert_eq!(readiness::autonomy(&c3), Autonomy::NotRequired);
}

fn toml_for_default(dir: &Path) -> String {
    toml(dir, "", "")
}

#[test]
fn an_unknown_wizard_event_is_an_error() {
    let d = tempfile::tempdir().unwrap();
    let c = cfg(d.path(), "", "");
    assert!(worker::run_stage(&c, Stage::Wizard, &job("wizard.other")).is_err());
}
