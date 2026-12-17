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
    assert_eq!(
        gui_api::get_config(&reg, Some("a")).unwrap(),
        config_view::config_view(&cfg_a)
    );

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
