#![cfg(unix)]
//! Flow scenario F12: recipes (M11). A recipe pins what it was made with,
//! names a hardware tier, and carries a benchmark and canary it must pass.
//! `recipe check` confirms the schema and pins, `recipe run` runs it and
//! writes a sealed result report, `recipe verify` checks a report against
//! its recipe. Real `fabricated` processes, and the shipped example recipe.
//! See docs/flow/F12-recipes.md.

mod common;

use std::path::{Path, PathBuf};

use common::*;
use serde_json::Value;

/// A scratch copy of the shipped example recipe.
struct F12 {
    dir: tempfile::TempDir,
}

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../recipes/baseline-cpu-only")
}

fn rig() -> F12 {
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path().join("recipe");
    std::fs::create_dir(&r).unwrap();
    for f in ["recipe.toml", "fabricate.toml"] {
        std::fs::copy(example().join(f), r.join(f)).unwrap();
    }
    F12 { dir }
}

impl F12 {
    fn recipe(&self) -> PathBuf {
        self.dir.path().join("recipe")
    }
    fn out(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }
    fn edit(&self, from: &str, to: &str) {
        let p = self.recipe().join("recipe.toml");
        let t = std::fs::read_to_string(&p).unwrap();
        assert!(t.contains(from), "{from} not in the example recipe");
        std::fs::write(&p, t.replace(from, to)).unwrap();
    }
    /// `fabricated recipe ...`, whatever the status. The config is not used.
    fn cmd(&self, args: &[&str]) -> std::process::Output {
        let none = self.dir.path().join("none.toml");
        let mut a = vec!["recipe"];
        a.extend_from_slice(args);
        run_raw(&none, &a)
    }
    fn report(&self, name: &str) -> Value {
        json(&std::fs::read_to_string(self.out(name)).unwrap())
    }
}

fn lines(o: &std::process::Output) -> Vec<Value> {
    String::from_utf8_lossy(&o.stdout)
        .lines()
        .map(json)
        .collect()
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

#[test]
fn f12_check_confirms_the_schema_and_every_pin() {
    let f = rig();
    let o = f.cmd(&["check", s(&f.recipe())]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let l = lines(&o);
    let kinds: Vec<_> = l.iter().filter_map(|x| x["pin"].as_str()).collect();
    assert_eq!(kinds, vec!["fabricate", "tool", "config"]);
    let sum = l.last().unwrap();
    assert_eq!(
        (sum["recipe"].as_str(), sum["tier"].as_str()),
        (Some("ok"), Some("cpu-only"))
    );
    assert!(sum["sha256"].as_str().unwrap().len() == 64);

    // A pinned file that changed no longer matches its hash.
    let p = f.recipe().join("fabricate.toml");
    let t = std::fs::read_to_string(&p).unwrap();
    std::fs::write(&p, format!("{t}\n# edited\n")).unwrap();
    let o = f.cmd(&["check", s(&f.recipe())]);
    assert!(!o.status.success());
    let bad = lines(&o).into_iter().find(|x| x["ok"] == false).unwrap();
    assert_eq!(
        (bad["pin"].as_str(), bad["name"].as_str()),
        (Some("config"), Some("fabricate.toml"))
    );
    assert!(bad["note"].as_str().unwrap().contains("sha256"));
}

#[test]
fn f12_check_names_a_wrong_version_and_a_missing_tool_and_a_bad_schema() {
    let f = rig();
    f.edit("fabricate = \"0.0\"", "fabricate = \"9.9\"");
    f.edit("git = \">=2.20\"", "nosuchtool-xyz = \">=1.0\"");
    let o = f.cmd(&["check", s(&f.recipe())]);
    assert!(!o.status.success());
    let l = lines(&o);
    let notes: String = l
        .iter()
        .filter_map(|x| x["note"].as_str())
        .collect::<Vec<_>>()
        .join("|");
    assert!(
        notes.contains("not the pinned Fabricate") && notes.contains("not found"),
        "{notes}"
    );

    f.edit("tier = \"cpu-only\"", "tier = \"quantum\"\nsurprise = 1");
    let o = f.cmd(&["check", s(&f.recipe())]);
    assert!(!o.status.success());
    let l = lines(&o);
    assert_eq!(l[0]["recipe"], "invalid", "{l:?}");
}

#[test]
fn f12_run_writes_a_sealed_report_that_verify_accepts_and_tampering_breaks() {
    let f = rig();
    let out = f.out("result.json");
    let work = f.out("work");
    let o = f.cmd(&["run", s(&f.recipe()), "--out", s(&out), "--work", s(&work)]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let l = lines(&o);
    assert!(l
        .iter()
        .any(|x| x["outcome"] == "stage" && x["result"] == "recipe.passed"));
    assert!(
        l.iter()
            .any(|x| x["outcome"] == "routed" && x["lane"] == "operator"),
        "announced by event"
    );
    let rep = f.report("result.json");
    assert_eq!(rep["schema"], "fabricate.recipe-result.v1");
    assert_eq!(rep["verdict"], "pass");
    assert_eq!(rep["recipe"]["name"], "baseline-cpu-only");
    assert_eq!(rep["machine"]["tier"]["name"], "cpu-only");
    assert_eq!(rep["benchmark"]["flow_check"]["runs"], 3);
    assert_eq!(rep["benchmark"]["flow_check"]["failures"], 0);
    assert_eq!(
        rep["benchmark"]["canary"]["steps"]
            .as_array()
            .unwrap()
            .len(),
        5
    );
    assert!(rep["timings"]["total_ms"].is_u64());
    assert_eq!(rep["digest"].as_str().unwrap().len(), 64);
    // No path, user or host in what is meant to be shared.
    let raw = std::fs::read_to_string(&out).unwrap();
    assert!(!raw.contains(s(f.dir.path())), "the report leaks a path");
    // The work directory held the scratch factory and nothing is left in tickets.
    assert!(work.join("root").exists());

    let v = f.cmd(&["verify", s(&f.recipe()), s(&out)]);
    assert!(v.status.success(), "{}", String::from_utf8_lossy(&v.stderr));
    assert_eq!(lines(&v)[0]["verify"], "ok");

    // Tamper: a flipped verdict, a doctored number.
    let mut t = rep.clone();
    t["machine"]["hardware"]["cpu"]["single_mops"] = Value::from(0);
    let forged = f.out("forged.json");
    std::fs::write(&forged, t.to_string()).unwrap();
    let v = f.cmd(&["verify", s(&f.recipe()), s(&forged)]);
    assert!(!v.status.success());
    assert_eq!(lines(&v)[0]["verify"], "fail");

    // A different recipe: the report no longer belongs to it.
    f.edit("flow_runs = 3", "flow_runs = 4");
    let v = f.cmd(&["verify", s(&f.recipe()), s(&out)]);
    assert!(!v.status.success());
    assert!(lines(&v)[0]["problems"][0]
        .as_str()
        .unwrap()
        .contains("different version"));
}

#[test]
fn f12_a_recipe_that_fails_says_why_and_exits_non_zero() {
    let f = rig();
    // A flow scenario that breaks: the benchmark fails, the report says so.
    f.edit(
        "canary = true",
        "canary = true\nflow_commands = [[\"sh\", \"-c\", \"exit 1\"]]",
    );
    let out = f.out("fail.json");
    let o = f.cmd(&["run", s(&f.recipe()), "--out", s(&out)]);
    assert!(!o.status.success());
    let rep = f.report("fail.json");
    assert_eq!(rep["verdict"], "fail");
    assert!(
        rep["reasons"][0]
            .as_str()
            .unwrap()
            .contains("benchmark failed"),
        "{rep}"
    );
    // It is an honest report: consistent, and still a fail.
    let v = f.cmd(&["verify", s(&f.recipe()), s(&out)]);
    assert!(!v.status.success());
    assert_eq!(lines(&v)[0]["verify"], "ok");
    assert_eq!(lines(&v)[0]["verdict"], "fail");
    // `check` shows the commands a recipe would run.
    let c = f.cmd(&["check", s(&f.recipe())]);
    assert_eq!(lines(&c).last().unwrap()["flow_commands"][0][0], "sh");
}

#[test]
fn f12_a_pin_that_does_not_hold_stops_the_run_before_the_benchmark() {
    let f = rig();
    f.edit("fabricate = \"0.0\"", "fabricate = \"9.9\"");
    let out = f.out("pin.json");
    let o = f.cmd(&["run", s(&f.recipe()), "--out", s(&out)]);
    assert!(!o.status.success());
    let rep = f.report("pin.json");
    assert_eq!(rep["verdict"], "fail");
    assert!(rep["benchmark"].is_null() && rep["machine"].is_null());
    let why = rep["reasons"].to_string();
    assert!(
        why.contains("pin fabricate") && why.contains("benchmark was not run"),
        "{why}"
    );
}

#[test]
fn f12_a_running_recipe_worker_runs_on_events_alone() {
    let f = rig();
    let cfg = f.dir.path().join("factory.toml");
    std::fs::write(
        &cfg,
        r#"
[factory]
name = "flow-f12"
state_root = "root"
[worktrees]
root = "worktrees"
[[lanes]]
name = "recipe"
slots = 1
stage = "recipe"
[[lanes]]
name = "operator"
slots = 1
[[routes]]
kind = "recipe.requested"
lane = "recipe"
[[routes]]
kind = "recipe.passed"
lane = "operator"
[[routes]]
kind = "recipe.failed"
lane = "operator"
"#,
    )
    .unwrap();
    let d = Running::start(&cfg);
    d.next_where(&|l| l["status"] == "ready");
    let w = Running::start_with(&cfg, &["work", "recipe"]);
    w.next_where(&|l| l["status"] == "working");
    let payload = serde_json::json!({ "recipe": f.recipe() }).to_string();
    run(&cfg, &["emit", "recipe.requested", "--payload", &payload]);
    d.next_where(&|l| l["outcome"] == "dispatched" && l["lane"] == "recipe");
    assert_eq!(
        w.next_where(&|l| l["outcome"] == "stage")["result"],
        "recipe.passed"
    );
    d.next_where(&|l| l["outcome"] == "routed" && l["lane"] == "operator");
    // The report is where the factory keeps it, and it verifies.
    let saved = f
        .dir
        .path()
        .join("root/state/recipes/baseline-cpu-only.json");
    assert!(saved.exists());
    let v = f.cmd(&["verify", s(&f.recipe()), s(&saved)]);
    assert!(v.status.success(), "{}", String::from_utf8_lossy(&v.stderr));
}

#[test]
fn f12_the_committed_sample_report_belongs_to_the_example_recipe() {
    // If the recipe or its pinned config changes, re-run it and commit the
    // new report: `fabricated recipe run recipes/baseline-cpu-only --out
    // recipes/baseline-cpu-only/results/linux-x86_64.json`.
    let f = rig();
    let sample = example().join("results/linux-x86_64.json");
    let v = f.cmd(&["verify", s(&f.recipe()), s(&sample)]);
    assert!(v.status.success(), "{}", String::from_utf8_lossy(&v.stderr));
}
