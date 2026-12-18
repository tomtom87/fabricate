//! The GUI command layer (s45): every `gui_api` function takes the
//! project registry path and an optional named project (the selected one
//! when `None`) and returns JSON or a human-readable error. These tests
//! call the module through `fabricate_core::gui_api`; it does not exist
//! yet, so this file is expected not to compile until s45 lands.

use std::path::{Path, PathBuf};

use fabricate_core::code_graph;
use fabricate_core::config::Config;
use fabricate_core::config_view;
use fabricate_core::event;
use fabricate_core::gui_api;
use fabricate_core::plugins;
use fabricate_core::pm;
use fabricate_core::project_view;
use fabricate_core::projects;
use serde_json::{json, Value};
use tempfile::tempdir;

/// Creates `dir/name/` with a `fabricate.toml` (state_root and repo
/// checkout inside `dir/name/`) and writes the checkout files.
fn project(dir: &Path, name: &str, checkout_files: &[(&str, &str)]) -> PathBuf {
    let root = dir.join(name);
    let checkout = root.join("checkout");
    std::fs::create_dir_all(&checkout).unwrap();
    for (rel, text) in checkout_files {
        let p = checkout.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&p, text).unwrap();
    }
    let cfg = root.join("fabricate.toml");
    std::fs::write(
        &cfg,
        format!(
            "[factory]\nname = \"{name}\"\nstate_root = \"state\"\n\n\
             [repo]\nforge = \"github\"\nowner = \"o\"\nname = \"n\"\ncheckout = \"checkout\"\n"
        ),
    )
    .unwrap();
    cfg
}

fn registry(dir: &Path) -> PathBuf {
    dir.join("projects.toml")
}

/// The event files in the project's inbox, without creating anything.
fn inbox_files(state_root: &Path) -> Vec<PathBuf> {
    let d = state_root.join("inbox").join("events");
    let Ok(rd) = std::fs::read_dir(&d) else {
        return Vec::new();
    };
    rd.filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect()
}

/// The inbox event files whose JSON "kind" is `event::GATE_RESOLVE`.
fn gate_events(state_root: &Path) -> Vec<PathBuf> {
    inbox_files(state_root)
        .into_iter()
        .filter(|p| {
            std::fs::read_to_string(p)
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .map(|v| v["kind"] == event::GATE_RESOLVE)
                .unwrap_or(false)
        })
        .collect()
}

#[test]
fn list_projects_on_a_missing_registry_is_empty() {
    let dir = tempdir().unwrap();
    let reg = registry(dir.path());
    let v = gui_api::list_projects(&reg).unwrap();
    assert_eq!(v, projects::list_projects_status(&reg).unwrap());
    assert_eq!(v["projects"], json!([]));
}

#[test]
fn add_use_remove_round_trip_and_list_has_live_status() {
    let dir = tempdir().unwrap();
    let reg = registry(dir.path());
    let a = project(dir.path(), "a", &[]);
    let b = project(dir.path(), "b", &[]);

    assert!(gui_api::add_project(&reg, "a", &a).is_ok());
    assert!(gui_api::add_project(&reg, "b", &b).is_ok());
    let loaded = projects::load(&reg).unwrap();
    assert_eq!(
        loaded
            .projects
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert_eq!(
        loaded.selected.as_deref(),
        Some("a"),
        "the first added is selected"
    );

    gui_api::use_project(&reg, "b").unwrap();
    let v = gui_api::list_projects(&reg).unwrap();
    assert_eq!(v["selected"], json!("b"));
    for p in v["projects"].as_array().unwrap() {
        assert!(
            p["status"].is_object(),
            "every entry has a status object: {p}"
        );
        assert!(
            p.get("error").is_none(),
            "a healthy entry has no error: {p}"
        );
    }

    gui_api::remove_project(&reg, "a").unwrap();
    let v = gui_api::list_projects(&reg).unwrap();
    assert_eq!(v["counts"]["total"], json!(1));
    assert_eq!(v["projects"][0]["name"], json!("b"));

    assert!(gui_api::remove_project(&reg, "nope").is_err());
    assert!(gui_api::use_project(&reg, "nope").is_err());
    let before = std::fs::read(&reg).unwrap();
    assert!(gui_api::add_project(&reg, "bad name!", &a).is_err());
    assert_eq!(
        std::fs::read(&reg).unwrap(),
        before,
        "an invalid name writes nothing"
    );
}

#[test]
fn project_status_follows_the_selection_and_names_the_project() {
    let dir = tempdir().unwrap();
    let reg = registry(dir.path());
    let a = project(dir.path(), "a", &[]);
    let b = project(dir.path(), "b", &[]);
    gui_api::add_project(&reg, "a", &a).unwrap();
    gui_api::add_project(&reg, "b", &b).unwrap();

    let v = gui_api::project_status(&reg, None).unwrap();
    assert_eq!(v["project"], json!("a"), "None means the selected project");

    let cfg_b = Config::load_resolved(&b).unwrap();
    let status = project_view::project_status(&cfg_b).unwrap();
    let v = gui_api::project_status(&reg, Some("b")).unwrap();
    assert_eq!(v["project"], json!("b"));
    assert_eq!(v["status"], status);
    assert_eq!(v["summary"], project_view::summarize(&status));
    // The config path string as stored in the registry.
    let list = projects::list_projects(&reg).unwrap();
    let stored = list["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "b")
        .unwrap()["config"]
        .clone();
    assert_eq!(v["config"], stored);

    let err = gui_api::project_status(&reg, Some("nope")).unwrap_err();
    assert!(err.contains("nope"), "{err}");

    let empty = tempdir().unwrap();
    assert!(gui_api::project_status(&registry(empty.path()), None).is_err());
}

#[test]
fn code_graph_levels_and_bad_level() {
    let dir = tempdir().unwrap();
    let reg = registry(dir.path());
    let a = project(
        dir.path(),
        "a",
        &[
            ("pkg/__init__.py", ""),
            ("pkg/a.py", "from pkg import b\n"),
            ("pkg/b.py", ""),
        ],
    );
    gui_api::add_project(&reg, "a", &a).unwrap();
    let cfg = Config::load_resolved(&a).unwrap();

    let v = gui_api::code_graph(&reg, None, "crate").unwrap();
    assert_eq!(v, code_graph::code_graph(&cfg));
    assert!(
        v["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["id"] == "py:pkg"),
        "the python package node: {v}"
    );

    let v = gui_api::code_graph(&reg, None, "module").unwrap();
    assert_eq!(v, code_graph::code_graph_modules(&cfg));

    let err = gui_api::code_graph(&reg, None, "file").unwrap_err();
    assert!(
        err.starts_with("level must be one of crate, module"),
        "{err}"
    );
}

#[test]
fn config_get_and_set_are_per_project_and_dry_run_writes_nothing() {
    let dir = tempdir().unwrap();
    let reg = registry(dir.path());
    let a = project(dir.path(), "a", &[]);
    let b = project(dir.path(), "b", &[]);
    gui_api::add_project(&reg, "a", &a).unwrap();
    gui_api::add_project(&reg, "b", &b).unwrap();

    let cfg_a = Config::load_resolved(&a).unwrap();
    let mut v = gui_api::get_config(&reg, Some("a")).unwrap();
    v.as_object_mut().unwrap().remove("fields");
    assert_eq!(v, config_view::config_view(&cfg_a));

    let before_a = std::fs::read(&a).unwrap();
    let before_b = std::fs::read(&b).unwrap();
    assert!(gui_api::set_config(&reg, Some("a"), "ci.max_failures", &json!(5), true).is_ok());
    assert_eq!(
        std::fs::read(&a).unwrap(),
        before_a,
        "a dry run writes nothing"
    );
    assert_eq!(std::fs::read(&b).unwrap(), before_b);

    assert!(gui_api::set_config(&reg, Some("a"), "ci.max_failures", &json!(5), false).is_ok());
    assert_ne!(
        std::fs::read(&a).unwrap(),
        before_a,
        "the set lands in a's file"
    );
    assert_eq!(
        std::fs::read(&b).unwrap(),
        before_b,
        "b's file is untouched"
    );

    assert!(gui_api::set_config(&reg, Some("a"), "factory.nope", &json!(1), false).is_err());
}

#[test]
fn plugins_list_and_toggle() {
    let dir = tempdir().unwrap();
    let reg = registry(dir.path());
    let a = project(dir.path(), "a", &[]);
    gui_api::add_project(&reg, "a", &a).unwrap();

    plugins::add_plugin(&a, "gh", "github", "owner/repo", None, true, false).unwrap();
    let cfg_a = Config::load_resolved(&a).unwrap();
    assert_eq!(
        gui_api::list_plugins(&reg, Some("a")).unwrap(),
        plugins::list_plugins(&cfg_a, None).unwrap()
    );

    assert!(gui_api::set_plugin_enabled(&reg, Some("a"), "gh", false).is_ok());
    let v = gui_api::list_plugins(&reg, Some("a")).unwrap();
    let gh = v["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "gh")
        .unwrap();
    assert_eq!(gh["enabled"], false);

    assert!(gui_api::set_plugin_enabled(&reg, Some("a"), "nope", false).is_err());
}

#[test]
fn pm_brief_reads_the_briefing_or_says_why_not() {
    let dir = tempdir().unwrap();
    let reg = registry(dir.path());
    let a = project(dir.path(), "a", &[]);
    gui_api::add_project(&reg, "a", &a).unwrap();
    let cfg_a = Config::load_resolved(&a).unwrap();

    let err = gui_api::pm_brief(&reg, Some("a"), "T-1", false).unwrap_err();
    assert!(err.contains("no briefing for T-1"), "{err}");

    let text = format!(
        "Review T-1.\nSee {} for the change.\n",
        dir.path().display()
    );
    let briefing = pm::ticket_dir(&cfg_a.factory.state_root, "T-1").join("briefing.md");
    std::fs::create_dir_all(briefing.parent().unwrap()).unwrap();
    std::fs::write(&briefing, &text).unwrap();

    let v = gui_api::pm_brief(&reg, Some("a"), "T-1", false).unwrap();
    assert_eq!(v["briefing"], text.as_str());
    assert_eq!(v["ticket"], json!("T-1"));
    assert_eq!(v["project"], json!("a"));
    assert_eq!(v["shareable"], json!(false));

    let v = gui_api::pm_brief(&reg, Some("a"), "T-1", true).unwrap();
    assert_eq!(v["briefing"], pm::shareable(&cfg_a, &text));

    assert!(gui_api::pm_brief(&reg, Some("a"), "../x", false).is_err());
}

#[test]
fn pm_decide_rejects_bad_words_and_missing_reviews() {
    let dir = tempdir().unwrap();
    let reg = registry(dir.path());
    let a = project(dir.path(), "a", &[]);
    gui_api::add_project(&reg, "a", &a).unwrap();

    let err = gui_api::pm_decide(&reg, Some("a"), "T-1", "maybe", None).unwrap_err();
    assert!(err.contains("is not a decision"), "{err}");

    let err = gui_api::pm_decide(&reg, Some("a"), "T-1", "approve", None).unwrap_err();
    assert!(err.contains("no review was requested"), "{err}");
}

#[test]
fn gate_resolve_emits_the_event() {
    let dir = tempdir().unwrap();
    let reg = registry(dir.path());
    let a = project(dir.path(), "a", &[]);
    gui_api::add_project(&reg, "a", &a).unwrap();

    let err = gui_api::gate_resolve(&reg, Some("a"), "T-1", "maybe", None).unwrap_err();
    assert!(err.contains("pass or fail"), "{err}");

    let v = gui_api::gate_resolve(&reg, Some("a"), "T-1", "pass", Some("looks fine")).unwrap();
    assert_eq!(
        v.as_object().unwrap().len(),
        3,
        "exactly event_id, kind and file: {v}"
    );
    assert!(!v["event_id"].as_str().unwrap().is_empty());
    assert_eq!(v["kind"], json!(event::GATE_RESOLVE));
    let file = Path::new(v["file"].as_str().unwrap());
    assert!(file.exists(), "the event file {} exists", file.display());
    let ev: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    assert_eq!(ev["payload"]["ticket"], json!("T-1"));
    assert_eq!(ev["payload"]["decision"], json!("pass"));
    assert_eq!(ev["payload"]["reason"], json!("looks fine"));
    assert_eq!(ev["payload"]["by"], json!("gui"));
}

#[test]
fn commands_use_the_named_project_not_the_selected_one() {
    let dir = tempdir().unwrap();
    let reg = registry(dir.path());
    let a = project(dir.path(), "a", &[]);
    let b = project(dir.path(), "b", &[]);
    gui_api::add_project(&reg, "a", &a).unwrap();
    gui_api::add_project(&reg, "b", &b).unwrap();
    // `a` is the selected project; the command names `b`.
    let cfg_a = Config::load_resolved(&a).unwrap();
    let cfg_b = Config::load_resolved(&b).unwrap();

    let before_a = inbox_files(&cfg_a.factory.state_root);
    let gate_a_before = gate_events(&cfg_a.factory.state_root);
    gui_api::gate_resolve(&reg, Some("b"), "T-1", "pass", None).unwrap();

    assert_eq!(
        inbox_files(&cfg_a.factory.state_root),
        before_a,
        "nothing new under a's state root"
    );
    assert_eq!(
        gate_events(&cfg_a.factory.state_root),
        gate_a_before,
        "a gains no gate.resolve events"
    );
    let b_events = gate_events(&cfg_b.factory.state_root);
    assert_eq!(b_events.len(), 1, "b has exactly one gate.resolve event");
    let ev: Value = serde_json::from_str(&std::fs::read_to_string(&b_events[0]).unwrap()).unwrap();
    assert_eq!(ev["kind"], json!(event::GATE_RESOLVE));
}

/// Creates `dir/name/` with an empty `.git` directory: a git repo.
fn git_repo(dir: &Path, name: &str) -> PathBuf {
    let root = dir.join(name);
    std::fs::create_dir_all(root.join(".git")).unwrap();
    root
}

#[test]
fn probe_hardware_reports_cpu_ram_gpu_tier_and_tools() {
    let v = gui_api::probe_hardware().unwrap();
    assert!(v["hardware"]["cpu"]["logical_cores"].as_u64().unwrap() >= 1);
    assert!(v["hardware"]["ram"].is_object());
    assert!(v["hardware"]["gpu"]["detected"].is_boolean());
    let tier = v["tier"]["name"].as_str().unwrap();
    assert!(
        matches!(tier, "cpu-only" | "homelab" | "workstation" | "multi-gpu"),
        "unexpected tier {tier}"
    );
    assert!(v["machine"].is_object());
    assert!(v["machine"].get("backend").is_some());
    let tools = v["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 5);
    for t in tools {
        assert!(t["name"].is_string());
        assert!(t["found"].is_boolean());
        assert!(t.get("path").is_some());
    }
    let git = tools.iter().find(|t| t["name"] == "git").unwrap();
    assert_eq!(git["found"], json!(true));
    let summary = v["summary"].as_str().unwrap();
    assert!(!summary.is_empty());
    assert!(summary.contains(tier), "{summary}");
}

#[test]
fn wizard_check_healthy_project_passes_core_checks() {
    let dir = tempdir().unwrap();
    let reg = registry(dir.path());
    let a = project(dir.path(), "a", &[]);
    let root_a = a.parent().unwrap();
    std::fs::create_dir_all(root_a.join("checkout").join(".git")).unwrap();
    gui_api::add_project(&reg, "a", &a).unwrap();

    // A sorted snapshot of every entry under `root`: (relative path,
    // file bytes, or None for a directory).
    let snapshot = |root: &Path| -> Vec<(String, Option<Vec<u8>>)> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                if path.is_dir() {
                    out.push((rel, None));
                    stack.push(path);
                } else {
                    out.push((rel, Some(std::fs::read(&path).unwrap())));
                }
            }
        }
        out.sort();
        out
    };
    let before = snapshot(root_a);

    let v = gui_api::wizard_check(&reg, None).unwrap();
    assert_eq!(v["project"], json!("a"));
    let checks = v["checks"].as_array().unwrap();
    assert_eq!(checks.len(), 8);
    let expected_ids = [
        "config",
        "git_repo",
        "git_tool",
        "state_root",
        "inbox",
        "wizard_report",
        "readiness",
        "autonomy",
    ];
    for (c, id) in checks.iter().zip(expected_ids) {
        assert_eq!(c["id"], json!(id));
        assert!(c["label"].is_string());
        assert!(matches!(
            c["status"].as_str().unwrap(),
            "pass" | "warn" | "fail"
        ));
        assert!(c["detail"].is_string());
        assert!(c["hint"].is_string());
    }
    let status = |id: &str| {
        checks.iter().find(|c| c["id"] == id).unwrap()["status"]
            .as_str()
            .unwrap()
    };
    assert_eq!(status("config"), "pass");
    assert_eq!(status("git_repo"), "pass");
    assert_eq!(status("git_tool"), "pass");
    assert_eq!(
        status("state_root"),
        "pass",
        "registering the project created the state dir"
    );
    assert_eq!(v["verdict"], json!("warn"), "no check fails");

    let v_named = gui_api::wizard_check(&reg, Some("a")).unwrap();
    assert_eq!(v_named["checks"], v["checks"]);

    assert_eq!(
        snapshot(root_a),
        before,
        "wizard_check creates and changes nothing"
    );
}

#[test]
fn wizard_check_broken_project_reports_failures_with_hints() {
    let dir = tempdir().unwrap();
    let reg = registry(dir.path());

    // b: the checkout directory is gone.
    let b = project(dir.path(), "b", &[]);
    std::fs::remove_dir_all(b.parent().unwrap().join("checkout")).unwrap();
    gui_api::add_project(&reg, "b", &b).unwrap();
    let v = gui_api::wizard_check(&reg, Some("b")).unwrap();
    let git_repo = v["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "git_repo")
        .unwrap();
    assert_eq!(git_repo["status"], json!("fail"));
    assert!(!git_repo["hint"].as_str().unwrap().is_empty());
    assert_eq!(v["verdict"], json!("fail"));

    // c: the state root is a file.
    let c = project(dir.path(), "c", &[]);
    std::fs::write(c.parent().unwrap().join("state"), "not a dir").unwrap();
    gui_api::add_project(&reg, "c", &c).unwrap();
    let v = gui_api::wizard_check(&reg, Some("c")).unwrap();
    let state_root = v["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "state_root")
        .unwrap();
    assert_eq!(state_root["status"], json!("fail"));

    let err = gui_api::wizard_check(&reg, Some("nope")).unwrap_err();
    assert!(err.contains("nope"), "{err}");

    let empty = tempdir().unwrap();
    assert!(gui_api::wizard_check(&registry(empty.path()), None).is_err());
}

#[test]
fn onboard_repo_dry_run_writes_nothing() {
    let dir = tempdir().unwrap();
    let reg = registry(dir.path());
    let repo = git_repo(dir.path(), "newrepo");

    let v = gui_api::onboard_repo(&reg, "newrepo", &repo, None, true).unwrap();
    assert_eq!(v["dry_run"], json!(true));
    assert_eq!(v["created_config"], json!(true));
    let expected = repo.join("fabricate.toml");
    assert!(
        v["config"]
            .as_str()
            .unwrap()
            .ends_with(expected.to_string_lossy().as_ref()),
        "config path {} should point at {}",
        v["config"],
        expected.display()
    );
    let text = v["config_text"].as_str().unwrap();
    assert!(text.contains("[factory]"));
    assert!(text.contains("checkout = \".\""));

    assert!(!expected.exists(), "a dry run writes no config");
    assert!(!reg.exists(), "a dry run writes no registry");
    let leftovers: Vec<String> = std::fs::read_dir(&repo)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        leftovers,
        vec![".git".to_string()],
        "no temp files remain in the repo: {leftovers:?}"
    );
}

#[test]
fn onboard_repo_writes_config_and_registers() {
    let dir = tempdir().unwrap();
    let reg = registry(dir.path());
    let repo = git_repo(dir.path(), "newrepo");

    let v = gui_api::onboard_repo(&reg, "newrepo", &repo, None, false).unwrap();
    assert_eq!(v["created_config"], json!(true));
    let config = repo.join("fabricate.toml");
    assert!(config.exists());
    let cfg = Config::load_resolved(&config).unwrap();
    assert_eq!(
        cfg.repo
            .as_ref()
            .unwrap()
            .checkout
            .as_ref()
            .unwrap()
            .canonicalize()
            .unwrap(),
        repo.canonicalize().unwrap(),
        "checkout '.' resolves to the repo"
    );
    let list = projects::list_projects(&reg).unwrap();
    assert!(
        list["projects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "newrepo"),
        "newrepo is registered: {list}"
    );
    assert_eq!(v["registry"]["dry_run"], json!(false));

    let v = gui_api::wizard_check(&reg, Some("newrepo")).unwrap();
    let git_repo_check = v["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "git_repo")
        .unwrap();
    assert_eq!(git_repo_check["status"], json!("pass"));

    let other = git_repo(dir.path(), "other");
    gui_api::onboard_repo(
        &reg,
        "other",
        &other,
        Some(Path::new("/some/abs/state")),
        false,
    )
    .unwrap();
    let text = std::fs::read_to_string(other.join("fabricate.toml")).unwrap();
    assert!(text.contains("/some/abs/state"));
    Config::load_resolved(&other.join("fabricate.toml")).unwrap();
}

#[test]
fn onboard_repo_existing_config_is_validated_not_overwritten() {
    let dir = tempdir().unwrap();
    let reg = registry(dir.path());
    let a = project(dir.path(), "a", &[]);
    let root_a = a.parent().unwrap();
    std::fs::create_dir_all(root_a.join(".git")).unwrap();
    let before = std::fs::read(&a).unwrap();

    let v = gui_api::onboard_repo(&reg, "a", root_a, None, false).unwrap();
    assert_eq!(v["created_config"], json!(false));
    assert_eq!(
        std::fs::read(&a).unwrap(),
        before,
        "the existing config is untouched"
    );
    let list = projects::list_projects(&reg).unwrap();
    assert!(
        list["projects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "a"),
        "a is registered: {list}"
    );

    let bad = git_repo(dir.path(), "bad");
    let bad_cfg = bad.join("fabricate.toml");
    std::fs::write(&bad_cfg, "not = [valid").unwrap();
    let err = gui_api::onboard_repo(&reg, "bad", &bad, None, false).unwrap_err();
    assert!(err.contains("cannot be loaded"), "{err}");
    assert_eq!(std::fs::read(&bad_cfg).unwrap(), b"not = [valid");
}

#[test]
fn get_config_includes_structured_form_fields() {
    let dir = tempdir().unwrap();
    let reg = registry(dir.path());
    // The checks are written out, so every editable field with a value
    // has a TOML target `set_config` can reach.
    let root = dir.path().join("a");
    std::fs::create_dir_all(root.join("checkout")).unwrap();
    let a = root.join("fabricate.toml");
    std::fs::write(
        &a,
        "[factory]\nname = \"a\"\nstate_root = \"state\"\n\n\
         [repo]\nforge = \"github\"\nowner = \"o\"\nname = \"n\"\ncheckout = \"checkout\"\n\n\
         [[gates.checks]]\nkind = \"acceptance\"\n\n\
         [[gates.checks]]\nkind = \"spec-conformance\"\n\n\
         [[gates.checks]]\nkind = \"blast-radius\"\n",
    )
    .unwrap();
    gui_api::add_project(&reg, "a", &a).unwrap();

    let v = gui_api::get_config(&reg, Some("a")).unwrap();
    let fields = v["fields"].as_array().unwrap();
    assert!(!fields.is_empty(), "get_config returns form fields: {v}");
    let mut types = std::collections::BTreeSet::new();
    for f in fields {
        for key in [
            "key", "section", "label", "type", "value", "editable", "options",
        ] {
            assert!(f.get(key).is_some(), "field {f} is missing {key}");
        }
        let ty = f["type"].as_str().unwrap();
        types.insert(ty);
        assert!(f["editable"].is_boolean(), "field {f}");
        if ty == "secret_ref" {
            assert_eq!(f["editable"], json!(false), "field {f}");
        }
    }
    for ty in ["string", "number", "boolean", "enum", "secret_ref"] {
        assert!(types.contains(ty), "no field of type {ty}: {types:?}");
    }
    // Every editable field with a non-null value survives a dry-run set.
    let mut checked = 0;
    for f in fields {
        if f["editable"] == json!(true) && f["value"] != Value::Null {
            let key = f["key"].as_str().unwrap();
            assert!(
                gui_api::set_config(&reg, Some("a"), key, &f["value"], true).is_ok(),
                "dry-run set of {key} = {}",
                f["value"]
            );
            checked += 1;
        }
    }
    assert!(checked > 0, "some editable field has a non-null value");
}

#[test]
fn project_status_includes_github_repo_url() {
    let dir = tempdir().unwrap();
    let reg = registry(dir.path());
    let a = project(dir.path(), "a", &[]);
    gui_api::add_project(&reg, "a", &a).unwrap();
    let v = gui_api::project_status(&reg, Some("a")).unwrap();
    assert_eq!(v["repo_url"], json!("https://github.com/o/n"));

    // A project without a [repo] section has no repo URL.
    let b_root = dir.path().join("b");
    std::fs::create_dir_all(&b_root).unwrap();
    let b = b_root.join("fabricate.toml");
    std::fs::write(&b, "[factory]\nname = \"b\"\nstate_root = \"state\"\n").unwrap();
    gui_api::add_project(&reg, "b", &b).unwrap();
    let v = gui_api::project_status(&reg, Some("b")).unwrap();
    assert_eq!(v["repo_url"], Value::Null);
}

#[test]
fn tickets_and_open_ticket_via_gui_api() {
    let dir = tempdir().unwrap();
    let reg = registry(dir.path());
    let a = project(dir.path(), "a", &[]);
    gui_api::add_project(&reg, "a", &a).unwrap();

    assert_eq!(
        gui_api::list_tickets(&reg, Some("a")).unwrap(),
        json!([]),
        "no tickets yet"
    );

    for bad in ["", "   "] {
        let err = gui_api::open_ticket(&reg, Some("a"), bad, None).unwrap_err();
        assert!(err.contains("ticket name must not be empty"), "{err}");
    }

    let v = gui_api::open_ticket(&reg, Some("a"), "GH-42", None).unwrap();
    assert_eq!(v["kind"], json!(event::TICKET_OPENED));
    assert_eq!(v["ticket"], json!("GH-42"));
    let file = Path::new(v["file"].as_str().unwrap());
    assert!(file.exists(), "the event file {} exists", file.display());
    let ev: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    assert_eq!(ev["kind"], json!(event::TICKET_OPENED));
    assert_eq!(ev["payload"]["ticket"], json!("GH-42"));

    let list = gui_api::list_tickets(&reg, Some("a")).unwrap();
    assert_eq!(list.as_array().unwrap().len(), 1, "{list}");
    assert_eq!(list[0]["ticket"], json!("GH-42"));
    assert_eq!(list[0]["issue_number"], json!(42));
    assert_eq!(
        list[0]["github_url"],
        json!("https://github.com/o/n/issues/42")
    );

    let d = gui_api::get_ticket(&reg, Some("a"), "GH-42").unwrap();
    assert_eq!(d["ticket"], json!("GH-42"));
    assert_eq!(d["issue_number"], json!(42));
    assert_eq!(d["github_url"], json!("https://github.com/o/n/issues/42"));
    assert!(
        d["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == event::TICKET_OPENED),
        "{d}"
    );

    assert!(gui_api::get_ticket(&reg, Some("a"), "NO-SUCH").is_err());
}

#[test]
fn add_plugin_via_gui_api() {
    let dir = tempdir().unwrap();
    let reg = registry(dir.path());
    let a = project(dir.path(), "a", &[]);
    gui_api::add_project(&reg, "a", &a).unwrap();

    let before = std::fs::read(&a).unwrap();
    let v = gui_api::add_plugin(&reg, Some("a"), "gh", "github", "o/n", None, true, true).unwrap();
    assert_eq!(
        std::fs::read(&a).unwrap(),
        before,
        "a dry run writes nothing"
    );
    assert_eq!(v["dry_run"], json!(true));

    gui_api::add_plugin(&reg, Some("a"), "gh", "github", "o/n", None, true, false).unwrap();
    let cfg_a = Config::load_resolved(&a).unwrap();
    assert_eq!(
        gui_api::list_plugins(&reg, Some("a")).unwrap(),
        plugins::list_plugins(&cfg_a, None).unwrap()
    );
    let v = gui_api::list_plugins(&reg, Some("a")).unwrap();
    let gh = v["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "gh")
        .unwrap();
    assert_eq!(gh["kind"], json!("github"));
    assert_eq!(gh["source"], json!("o/n"));
    assert_eq!(gh["enabled"], json!(true));

    assert!(
        gui_api::add_plugin(&reg, Some("a"), "gh", "github", "o/n", None, true, false).is_err(),
        "a duplicate plugin is refused"
    );
}

#[test]
fn onboard_repo_duplicate_and_invalid_paths_are_errors_and_write_nothing() {
    let dir = tempdir().unwrap();
    let reg = registry(dir.path());
    let repo = git_repo(dir.path(), "newrepo");
    gui_api::onboard_repo(&reg, "newrepo", &repo, None, false).unwrap();
    let before = std::fs::read(&reg).unwrap();

    let other = git_repo(dir.path(), "other");
    let err = gui_api::onboard_repo(&reg, "newrepo", &other, None, false).unwrap_err();
    assert!(err.contains("already exists"), "{err}");
    assert!(
        !other.join("fabricate.toml").exists(),
        "the rolled-back config is removed"
    );

    let err = gui_api::onboard_repo(&reg, "Bad Name", &other, None, false).unwrap_err();
    assert!(err.contains("invalid name"), "{err}");

    let missing = dir.path().join("missing");
    let err = gui_api::onboard_repo(&reg, "x", &missing, None, false).unwrap_err();
    assert!(err.contains("not a directory"), "{err}");

    let plain = dir.path().join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let err = gui_api::onboard_repo(&reg, "plain", &plain, None, false).unwrap_err();
    assert!(err.contains("not a git repository"), "{err}");

    assert_eq!(
        std::fs::read(&reg).unwrap(),
        before,
        "the failed calls leave the registry unchanged"
    );
}
