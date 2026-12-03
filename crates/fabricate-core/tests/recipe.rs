#![cfg(unix)]
//! Recipes (M11): a machine-verifiable setup with pinned versions, a target
//! hardware tier, and a benchmark and canary it must pass. `check` confirms
//! the schema and the pins; `run` runs the benchmark and writes a sealed
//! result report; `verify` confirms a report against its recipe.

mod common;
use common::script;

use fabricate_core::config::{Config, Stage};
use fabricate_core::event::Event;
use fabricate_core::recipe::{self, Recipe, Req, Version};
use fabricate_core::sha256::sha256_hex;
use fabricate_core::wizard::Verdict;
use fabricate_core::worker;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

// ---- versions ----------------------------------------------------------

#[test]
fn versions_come_from_tool_output_and_compare_by_component() {
    let v = |s: &str| Version::from_output(s).unwrap();
    assert_eq!(v("git version 2.47.3").to_string(), "2.47.3");
    assert_eq!(v("cargo 1.89.0 (abc 2025-06-23)").to_string(), "1.89.0");
    assert_eq!(v("tool v10.2").to_string(), "10.2");
    assert!(Version::from_output("no digits here").is_none());
    assert!(v("2.10.0") > v("2.9.9"), "components, not text");

    let req = |s: &str| Req::parse(s).unwrap();
    assert!(req(">=2.30").matches(&v("2.47.3")));
    assert!(!req(">=2.30").matches(&v("2.29.9")));
    assert!(req("=2.47.3").matches(&v("2.47.3")));
    assert!(!req("=2.47.3").matches(&v("2.47.4")));
    assert!(
        req("2.47").matches(&v("2.47.9")),
        "a bare version pins the components it names"
    );
    assert!(!req("2.47").matches(&v("2.48.0")));
    for bad in ["", ">=", "latest", "^1.2", ">=1.x"] {
        assert!(Req::parse(bad).is_err(), "{bad}");
    }
}

// ---- the recipe on disk --------------------------------------------------

struct Rig {
    dir: tempfile::TempDir,
    tools: PathBuf,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let tools = dir.path().join("tools");
        std::fs::create_dir(&tools).unwrap();
        std::fs::create_dir(dir.path().join("r")).unwrap();
        std::fs::write(dir.path().join("r/fabricate.toml"), "# pinned config\n").unwrap();
        Rig { dir, tools }
    }
    fn rdir(&self) -> PathBuf {
        self.dir.path().join("r")
    }
    fn config_sha(&self) -> String {
        sha256_hex(&std::fs::read(self.rdir().join("fabricate.toml")).unwrap())
    }
    /// A valid recipe; `extra` is appended to it, `replace` rewrites parts.
    fn body(&self) -> String {
        format!(
            r#"schema = 1
name = "unit-recipe"
description = "A recipe for the tests."
tier = "cpu-only"

[pins]
fabricate = "{version}"

[pins.tools]
git = ">=2.20"

[[pins.configs]]
path = "fabricate.toml"
sha256 = "{sha}"

[run]
config = "fabricate.toml"

[benchmark]
kind = "wizard"
cpu_work_millions = 1
ram_buffer_mb = 4
disk_bench_mb = 2
small_files = 20
flow_runs = 2
canary = true

[expect]
min_single_mops = 1
"#,
            version = recipe::VERSION,
            sha = self.config_sha()
        )
    }
    fn write(&self, body: &str) -> PathBuf {
        let p = self.rdir().join("recipe.toml");
        std::fs::write(&p, body).unwrap();
        p
    }
    fn load(&self, body: &str) -> Result<Recipe, Vec<String>> {
        self.write(body);
        Recipe::load(&self.rdir())
    }
    fn cfg(&self) -> Config {
        Config::from_toml_str(&format!(
            r#"
[factory]
name = "recipe"
state_root = "{root}/state"
[worktrees]
root = "{root}/worktrees"
[[lanes]]
name = "recipe"
slots = 1
stage = "recipe"
[[lanes]]
name = "operator"
slots = 1
"#,
            root = self.dir.path().display()
        ))
        .unwrap()
    }
}

fn errors(rig: &Rig, body: &str) -> String {
    rig.load(body).expect_err("should be invalid").join("\n")
}

#[test]
fn a_valid_recipe_loads_from_its_directory_or_its_file() {
    let r = Rig::new();
    let body = r.body();
    let p = r.write(&body);
    let by_dir = Recipe::load(&r.rdir()).unwrap();
    let by_file = Recipe::load(&p).unwrap();
    assert_eq!(by_dir.name(), "unit-recipe");
    assert_eq!(by_dir.tier(), "cpu-only");
    assert_eq!(by_dir.sha256, sha256_hex(body.as_bytes()));
    assert_eq!(by_dir.sha256, by_file.sha256);
}

#[test]
fn schema_errors_are_all_reported_at_once() {
    let r = Rig::new();
    let good = r.body();
    let e = errors(
        &r,
        &good
            .replace("schema = 1", "schema = 2")
            .replace("unit-recipe", "Bad Name!")
            .replace("\"cpu-only\"", "\"supercomputer\""),
    );
    assert!(
        e.contains("schema") && e.contains("name") && e.contains("tier"),
        "{e}"
    );
}

#[test]
fn every_part_of_the_schema_is_checked() {
    let r = Rig::new();
    let good = r.body();
    let cases: Vec<(String, &str)> = vec![
        (good.replace("fabricate = ", "fabricate_ = "), "unknown"),
        (
            good.replace(&format!("fabricate = \"{}\"", recipe::VERSION), "x = 1"),
            "fabricate",
        ),
        (good.replace(">=2.20", "latest"), "git"),
        (good.replace(&r.config_sha(), "abc"), "sha256"),
        (
            good.replace("path = \"fabricate.toml\"", "path = \"../fabricate.toml\""),
            "path",
        ),
        (
            good.replace("path = \"fabricate.toml\"", "path = \"/etc/passwd\""),
            "path",
        ),
        (good.replace("canary = true", "canary = false"), "canary"),
        (good.replace("kind = \"wizard\"", "kind = \"fio\""), "kind"),
        (good.replace("flow_runs = 2", "flow_runs = 0"), "flow_runs"),
        (
            good.replace(
                "[run]\nconfig = \"fabricate.toml\"",
                "[run]\nconfig = \"other.toml\"",
            ),
            "pinned",
        ),
        (
            good.replace("description = \"A recipe for the tests.\"\n", ""),
            "description",
        ),
        (
            format!("{good}\n[[pins.models]]\nname = \"m\"\nsha256 = \"zz\"\n"),
            "sha256",
        ),
        (good.replace("[pins]", "[pinz]"), "unknown"),
    ];
    for (body, needle) in cases {
        let e = errors(&r, &body);
        assert!(
            e.contains(needle),
            "wanted `{needle}` in:\n{e}\nfor:\n{body}"
        );
    }
}

#[test]
fn a_missing_recipe_is_an_error() {
    let d = tempfile::tempdir().unwrap();
    assert!(Recipe::load(d.path()).is_err());
    assert!(Recipe::load(&d.path().join("nope.toml")).is_err());
}

// ---- pins --------------------------------------------------------------

fn pin<'a>(pins: &'a [recipe::PinResult], kind: &str, name: &str) -> &'a recipe::PinResult {
    pins.iter()
        .find(|p| p.kind == kind && p.name == name)
        .unwrap_or_else(|| panic!("no {kind} pin {name} in {pins:?}"))
}

#[test]
fn pins_are_confirmed_against_this_machine() {
    let r = Rig::new();
    let rec = r.load(&r.body()).unwrap();
    let pins = recipe::check_pins(&rec);
    assert!(pins.iter().all(|p| p.ok), "{pins:?}");
    assert_eq!(
        pin(&pins, "fabricate", "fabricate").found.as_deref(),
        Some(recipe::VERSION)
    );
    assert!(pin(&pins, "tool", "git").found.is_some());
    assert!(pin(&pins, "config", "fabricate.toml").ok);
}

#[test]
fn a_wrong_fabricate_version_a_missing_tool_and_a_tampered_config_fail_their_pins() {
    let r = Rig::new();
    let fake = script(&r.tools, "faketool", "echo 'faketool 3.4.5'");
    let tools_dir = r.tools.display().to_string();
    let mut body = r.body().replace(
        &format!("fabricate = \"{}\"", recipe::VERSION),
        "fabricate = \"=9.9.9\"",
    );
    body.push_str(&format!(
        "\n[pins.tools.faketool]\nversion = \"=3.4.4\"\nprogram = \"{}\"\n\n[pins.tools.nosuchtool]\nversion = \">=1\"\nprogram = \"{}/nosuchtool\"\n",
        fake.display(),
        tools_dir
    ));
    // `[pins.tools]` is a table of version strings or tables with a program.
    let rec = r.load(&body).unwrap_or_else(|e| panic!("{e:?}"));
    std::fs::write(r.rdir().join("fabricate.toml"), "# tampered\n").unwrap();
    let pins = recipe::check_pins(&rec);
    let f = pin(&pins, "fabricate", "fabricate");
    assert!(
        !f.ok && f.found.as_deref() == Some(recipe::VERSION),
        "{f:?}"
    );
    let t = pin(&pins, "tool", "faketool");
    assert!(!t.ok && t.found.as_deref() == Some("3.4.5"), "{t:?}");
    let n = pin(&pins, "tool", "nosuchtool");
    assert!(!n.ok && n.note.contains("not found"), "{n:?}");
    let c = pin(&pins, "config", "fabricate.toml");
    assert!(!c.ok && c.note.contains("sha256"), "{c:?}");
}

#[test]
fn a_model_is_pinned_by_the_hash_of_a_local_file_and_none_is_bundled() {
    let r = Rig::new();
    let model = r.dir.path().join("tiny.gguf");
    std::fs::write(&model, b"not really a model").unwrap();
    let sha = sha256_hex(b"not really a model");
    let body = |sha: &str, path: &Path| {
        format!(
            "{}\n[[pins.models]]\nname = \"tiny\"\npath = \"{}\"\nsha256 = \"{sha}\"\n",
            r.body(),
            path.display()
        )
    };
    let pins = recipe::check_pins(&r.load(&body(&sha, &model)).unwrap());
    assert!(pin(&pins, "model", "tiny").ok);
    let pins = recipe::check_pins(&r.load(&body(&"0".repeat(64), &model)).unwrap());
    assert!(!pin(&pins, "model", "tiny").ok);
    let pins = recipe::check_pins(
        &r.load(&body(&sha, &r.dir.path().join("absent.gguf")))
            .unwrap(),
    );
    let m = pin(&pins, "model", "tiny");
    assert!(!m.ok && m.note.contains("not present"), "{m:?}");
}

// ---- running -----------------------------------------------------------

fn run(r: &Rig, body: &str) -> recipe::Report {
    let rec = r.load(body).unwrap_or_else(|e| panic!("{e:?}"));
    recipe::execute(&r.cfg(), &rec).unwrap()
}

#[test]
fn a_recipe_runs_the_benchmark_and_canary_and_writes_a_sealed_report() {
    let r = Rig::new();
    let rep = run(&r, &r.body());
    assert_eq!(rep.verdict, Verdict::Pass, "{:?}", rep.reasons);
    assert_eq!(rep.schema, recipe::RESULT_SCHEMA);
    assert_eq!(rep.recipe.name, "unit-recipe");
    assert_eq!(rep.fabricate_version, recipe::VERSION);
    let m = rep.machine.as_ref().unwrap();
    assert!(m.hardware.cpu.single_mops > 0 && !m.tier.name.is_empty());
    assert!(m.git_version.is_some() && m.fs_type.is_some());
    let b = rep.benchmark.as_ref().unwrap();
    assert_eq!((b.flow_check.runs, b.flow_check.failures), (2, 0));
    let steps: Vec<&str> = b.canary.steps.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        steps,
        vec![
            "open-ticket",
            "code-test-first",
            "merge-hooks",
            "pull-request",
            "close-ticket"
        ]
    );
    assert!(rep.expectations.iter().all(|e| e.ok) && !rep.expectations.is_empty());
    assert!(rep.timings.total_ms >= rep.timings.verify_ms);
    assert_eq!(rep.digest, recipe::seal(&rep));
    assert!(recipe::verify(&r.load(&r.body()).unwrap(), &rep).is_empty());
}

#[test]
fn the_report_carries_no_paths_names_or_hosts() {
    let r = Rig::new();
    let rep = run(&r, &r.body());
    let text = serde_json::to_string(&rep).unwrap();
    let tmp = r.dir.path().display().to_string();
    assert!(!text.contains(&tmp), "a temp path leaked into the report");
    for key in ["hostname", "username", "worktree\":\"/"] {
        assert!(!text.contains(key), "{key}");
    }
}

#[test]
fn a_failed_pin_fails_the_recipe_without_running_the_benchmark() {
    let r = Rig::new();
    let body = r.body().replace(
        &format!("fabricate = \"{}\"", recipe::VERSION),
        "fabricate = \"=9.9.9\"",
    );
    let rep = run(&r, &body);
    assert_eq!(rep.verdict, Verdict::Fail);
    assert!(rep.benchmark.is_none() && rep.machine.is_none());
    assert!(
        rep.reasons
            .iter()
            .any(|x| x.contains("pin") && x.contains("fabricate")),
        "{:?}",
        rep.reasons
    );
    assert!(
        rep.reasons
            .iter()
            .any(|x| x.contains("benchmark was not run")),
        "{:?}",
        rep.reasons
    );
    // A failing report is still sealed and still consistent with its recipe.
    assert_eq!(rep.digest, recipe::seal(&rep));
    assert!(recipe::verify(&r.load(&body).unwrap(), &rep).is_empty());
}

#[test]
fn a_target_tier_the_machine_does_not_reach_fails_but_the_numbers_are_kept() {
    let r = Rig::new();
    let body = r
        .body()
        .replace("tier = \"cpu-only\"", "tier = \"multi-gpu\"");
    let rep = run(&r, &body);
    assert_eq!(rep.verdict, Verdict::Fail);
    assert!(
        rep.reasons
            .iter()
            .any(|x| x.contains("tier") && x.contains("multi-gpu")),
        "{:?}",
        rep.reasons
    );
    assert!(rep.machine.is_some() && rep.benchmark.is_some());
    assert!(recipe::verify(&r.load(&body).unwrap(), &rep).is_empty());
}

#[test]
fn an_unmet_expectation_and_a_failing_flow_command_fail_the_recipe() {
    let r = Rig::new();
    let body = r
        .body()
        .replace("min_single_mops = 1", "min_single_mops = 999999999");
    let rep = run(&r, &body);
    assert_eq!(rep.verdict, Verdict::Fail);
    let e = rep
        .expectations
        .iter()
        .find(|e| e.name == "min_single_mops")
        .unwrap();
    assert!(!e.ok && e.got.is_some());
    assert!(
        rep.reasons.iter().any(|x| x.contains("min_single_mops")),
        "{:?}",
        rep.reasons
    );

    let body = r.body().replace(
        "canary = true",
        "canary = true\nflow_commands = [[\"sh\", \"-c\", \"echo scenario broke; exit 1\"]]",
    );
    let rep = run(&r, &body);
    assert_eq!(rep.verdict, Verdict::Fail);
    assert!(
        rep.reasons.iter().any(|x| x.contains("benchmark")),
        "{:?}",
        rep.reasons
    );
    let c = &rep.benchmark.as_ref().unwrap().flow_check.commands[0];
    assert!(!c.ok && c.command.contains("scenario broke"));
}

// ---- verifying -----------------------------------------------------------

#[test]
fn verify_catches_tampering_and_forgery() {
    let r = Rig::new();
    let rec = r.load(&r.body()).unwrap();
    let good = run(&r, &r.body());
    assert!(recipe::verify(&rec, &good).is_empty());

    // Editing a number breaks the seal.
    let mut t = good.clone();
    t.machine.as_mut().unwrap().hardware.cpu.single_mops += 1;
    let p = recipe::verify(&rec, &t).join("\n");
    assert!(p.contains("seal"), "{p}");

    // Re-sealing a forged number still fails: the claim no longer follows.
    let r2 = Rig::new();
    let strict = r2
        .body()
        .replace("min_single_mops = 1", "min_single_mops = 999999999");
    let rec2 = r2.load(&strict).unwrap();
    let mut forged = run(&r2, &r2.body()); // a pass, for the lenient recipe
    forged.recipe.sha256 = rec2.sha256.clone();
    forged.digest = recipe::seal(&forged);
    let p = recipe::verify(&rec2, &forged).join("\n");
    assert!(
        p.contains("min_single_mops") || p.contains("verdict"),
        "{p}"
    );

    // A report for another version of the recipe is refused.
    let other = r
        .body()
        .replace("A recipe for the tests.", "A different recipe.");
    let rec3 = r.load(&other).unwrap();
    let p = recipe::verify(&rec3, &good).join("\n");
    assert!(
        p.contains("different version") || p.contains("sha256"),
        "{p}"
    );

    // A pass claimed with a failed pin is caught.
    let mut lie = good.clone();
    lie.pins[0].ok = false;
    lie.digest = recipe::seal(&lie);
    let p = recipe::verify(&rec, &lie).join("\n");
    assert!(p.contains("verdict"), "{p}");
}

#[test]
fn a_report_survives_a_json_round_trip_and_still_verifies() {
    let r = Rig::new();
    let rec = r.load(&r.body()).unwrap();
    let rep = run(&r, &r.body());
    let text = serde_json::to_string_pretty(&rep).unwrap();
    let back: recipe::Report = serde_json::from_str(&text).unwrap();
    assert!(recipe::verify(&rec, &back).is_empty());
}

// ---- the stage -----------------------------------------------------------

fn job(kind: &str, payload: Value) -> Event {
    Event::new(kind, "test", payload).unwrap()
}

#[test]
fn the_recipe_stage_answers_recipe_passed_or_recipe_failed_and_writes_the_files() {
    let r = Rig::new();
    r.write(&r.body());
    let out = r.dir.path().join("out/result.json");
    let (kind, p) = worker::run_stage(
        &r.cfg(),
        Stage::Recipe,
        &job("recipe.requested", json!({"recipe": r.rdir(), "out": out})),
    )
    .unwrap();
    assert_eq!(kind, "recipe.passed", "{p}");
    assert_eq!(p["verdict"], "pass");
    let written: recipe::Report =
        serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(written.digest, p["digest"].as_str().unwrap());
    let state = r.dir.path().join("state/state/recipes/unit-recipe.json");
    assert!(state.exists());

    r.write(
        &r.body()
            .replace("tier = \"cpu-only\"", "tier = \"multi-gpu\""),
    );
    let (kind, _) = worker::run_stage(
        &r.cfg(),
        Stage::Recipe,
        &job("recipe.requested", json!({"recipe": r.rdir()})),
    )
    .unwrap();
    assert_eq!(kind, "recipe.failed");
}

#[test]
fn the_recipe_stage_refuses_what_it_cannot_run() {
    let r = Rig::new();
    let cfg = r.cfg();
    assert!(worker::run_stage(&cfg, Stage::Recipe, &job("recipe.other", json!({}))).is_err());
    assert!(worker::run_stage(&cfg, Stage::Recipe, &job("recipe.requested", json!({}))).is_err());
    r.write("schema = 3\n");
    let e = worker::run_stage(
        &cfg,
        Stage::Recipe,
        &job("recipe.requested", json!({"recipe": r.rdir()})),
    )
    .unwrap_err();
    assert!(e.contains("schema"), "{e}");
}

#[test]
fn a_recipe_run_inside_a_live_factory_leaves_its_machine_profile_and_wizard_report_alone() {
    use fabricate_core::probe::machine_profile_path;
    let r = Rig::new();
    r.write(&r.body());
    let cfg = r.cfg();
    let root = &cfg.factory.state_root;
    let machine = machine_profile_path(root);
    let wizard = fabricate_core::wizard::report_path(root);
    for p in [&machine, &wizard] {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    }
    std::fs::write(&machine, "{\"marker\": \"the factory's own profile\"}").unwrap();
    std::fs::write(&wizard, "{\"marker\": \"the factory's own report\"}").unwrap();
    let (kind, p) = worker::run_stage(
        &cfg,
        Stage::Recipe,
        &job("recipe.requested", json!({"recipe": r.rdir()})),
    )
    .unwrap();
    assert_eq!(kind, "recipe.passed", "{p}");
    assert!(
        p["machine"]["tier"]["name"].is_string(),
        "measured all the same"
    );
    assert!(std::fs::read_to_string(&machine)
        .unwrap()
        .contains("own profile"));
    assert!(std::fs::read_to_string(&wizard)
        .unwrap()
        .contains("own report"));
    // The scratch it used is gone; only the recipe's own report is kept.
    let wt = cfg.worktrees_root();
    assert!(
        !wt.exists() || std::fs::read_dir(&wt).unwrap().next().is_none(),
        "scratch left in {}",
        wt.display()
    );
    assert!(recipe::report_path(root, "unit-recipe").exists());
    let inbox = root.join("inbox");
    assert!(
        !inbox.exists(),
        "the scratch factory's inbox is not the factory's"
    );
}
