#![cfg(unix)]
//! The shipped `examples/planner` factory (docs/planner.md): a ready
//! `fabricate.toml` for the issue-to-spec chain with a scripted planner and
//! a fake `gh` under `examples/planner/tools/`. The issue is fetched,
//! planned into a spec, linted, and the outcome lands on the `operator`
//! lane: `spec.linted` for a clean spec, `spec.escalated` when the planner
//! never passes the lint. Real `fabricated` processes, real git, the
//! example's own scripts.

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use common::*;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Copy `src` into `dst`, keeping permissions (the tools are executable
/// scripts).
fn copy_dir(src: &Path, dst: &Path) {
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let to = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            std::fs::create_dir_all(&to).unwrap();
            copy_dir(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), &to).unwrap();
            std::fs::set_permissions(&to, entry.metadata().unwrap().permissions()).unwrap();
        }
    }
}

struct PlannerExample {
    dir: tempfile::TempDir,
    cfg: PathBuf,
}

/// The shipped example factory over a real git checkout: `examples/planner`
/// copied to a tempdir, with a `checkout` repo of one commit.
fn rig() -> PlannerExample {
    let dir = tempfile::tempdir().unwrap();
    copy_dir(&root().join("examples/planner"), dir.path());
    init_repo(dir.path());
    let cfg = dir.path().join("fabricate.toml");
    PlannerExample { dir, cfg }
}

impl PlannerExample {
    fn co(&self) -> PathBuf {
        self.dir.path().join("checkout")
    }
    /// The stage results a `work <lane> --drain` printed, as JSON lines.
    fn work(&self, lane: &str) -> Vec<serde_json::Value> {
        run(&self.cfg, &["work", lane, "--drain"])
            .lines()
            .map(json)
            .collect()
    }
    /// The one line whose `result` is `kind`.
    fn result(&self, lines: &[serde_json::Value], kind: &str) -> serde_json::Value {
        lines
            .iter()
            .find(|l| l["result"] == kind)
            .cloned()
            .unwrap_or_else(|| panic!("no `{kind}` among {lines:?}"))
    }
    /// The kinds of the jobs on the operator lane (queued or claimed),
    /// from `state`.
    fn operator_kinds(&self) -> Vec<String> {
        let st = json(&run(&self.cfg, &["state"]));
        let op = st["lanes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["lane"] == "operator")
            .unwrap_or_else(|| panic!("no `operator` lane in {st:?}"));
        let mut kinds = Vec::new();
        for key in ["queued", "running"] {
            for j in op[key].as_array().unwrap() {
                kinds.push(j["kind"].as_str().unwrap().to_owned());
            }
        }
        kinds
    }
}

/// `common::run` with extra environment for the child, so the scripted
/// planner can be told to print an unfixable spec. Same 30s harness
/// watchdog as `common::run`.
fn run_env(cfg: &Path, args: &[&str], env: &[(&str, &str)]) -> String {
    let (tx, rx) = mpsc::channel();
    let child = Command::new(BIN)
        .arg("--config")
        .arg(cfg)
        .args(args)
        .envs(env.iter().copied())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn fabricated");
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    let out = match rx.recv_timeout(Duration::from_secs(30)) {
        Ok(out) => out.unwrap(),
        Err(_) => {
            let _ = Command::new("kill").arg("-9").arg(pid.to_string()).status();
            panic!("fabricated {args:?} blocked for 30s");
        }
    };
    assert!(
        out.status.success(),
        "fabricated {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn the_example_factory_turns_an_issue_into_a_linted_spec_for_the_operator() {
    let f = rig();

    // Fetch the issue from the fake forge: writes <state_root>/issues/1.md
    // and emits issue.fetched.
    let v = json(&run(&f.cfg, &["issue", "1"]));
    assert_eq!(v["kind"], "issue.fetched");
    assert_eq!(v["ticket"], "GH-1");

    // Route issue.fetched to the planner lane and queue the work order.
    run(&f.cfg, &["drain"]);

    // The scripted planner plans the issue into a spec and announces
    // spec.saved.
    let planner = f.work("planner");
    let saved = f.result(&planner, "spec.saved");
    assert_eq!(saved["detail"]["spec"], "specs/add-two-numbers.md");
    assert_eq!(saved["detail"]["ticket"], "GH-1");
    assert!(f.co().join("specs/add-two-numbers.md").is_file());

    // Route spec.saved to the specs lane and lint it.
    run(&f.cfg, &["drain"]);
    let specs = f.work("specs");
    let linted = f.result(&specs, "spec.linted");
    assert_eq!(linted["detail"]["spec"], "specs/add-two-numbers.md");

    // Route spec.linted to the operator lane: it is queued there.
    run(&f.cfg, &["drain"]);
    assert!(f.operator_kinds().iter().any(|k| k == "spec.linted"));
}

#[test]
fn the_example_factory_sends_an_unfixable_spec_to_the_operator_as_spec_escalated() {
    let f = rig();
    let v = json(&run(&f.cfg, &["issue", "1"]));
    assert_eq!(v["kind"], "issue.fetched");

    run(&f.cfg, &["drain"]);

    // The planner prints a spec with no `Behaviour:` line on every attempt;
    // after max_attempts = 2 it escalates with the findings.
    let planner = run_env(
        &f.cfg,
        &["work", "planner", "--drain"],
        &[("FABRICATE_FAKE_PLANNER_MODE", "bad")],
    )
    .lines()
    .map(json)
    .collect::<Vec<_>>();
    let esc = planner
        .iter()
        .find(|l| l["result"] == "spec.escalated")
        .cloned()
        .unwrap_or_else(|| panic!("no `spec.escalated` among {planner:?}"));
    assert_eq!(esc["detail"]["ticket"], "GH-1");
    assert_eq!(esc["detail"]["attempts"], 2);

    // Nothing was written: the specs lane has nothing to lint.
    run(&f.cfg, &["drain"]);
    assert!(f.work("specs").is_empty());
    let specs_dir = f.co().join("specs");
    let written = std::fs::read_dir(&specs_dir)
        .map(|mut d| d.any(|e| e.unwrap().path().extension().is_some_and(|x| x == "md")))
        .unwrap_or(false);
    assert!(!written, "a spec file was written on escalation");

    // Route spec.escalated to the operator lane: it is queued there.
    run(&f.cfg, &["drain"]);
    assert!(f.operator_kinds().iter().any(|k| k == "spec.escalated"));
}
