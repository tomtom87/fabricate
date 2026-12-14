//! The plugin/source registry (s27): an extensible registry of
//! plugins/sources in `fabricate.toml`, readable and editable. This slice
//! records configuration only: nothing is installed, downloaded, executed
//! or contacted. Temp dirs only.

use std::path::Path;

use fabricate_core::config::Config;
use fabricate_core::inbox::Inbox;
use fabricate_core::plugins;
use serde_json::json;

const BASE: &str = "[factory]\nname = \"demo\"\nstate_root = \"state\"\n";

/// A config with comments and an existing `[[lanes]]`.
const COMMENTED: &str = r#"
# factory config
[factory]
# the factory name
name = "demo"
state_root = "state"

# the code lane
[[lanes]]
name = "code"
slots = 1
# a trailing comment
"#;

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
}

fn config_file(text: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fabricate.toml");
    write(&path, text);
    (dir, path)
}

fn plugin_toml(name: &str, kind: &str, source: &str) -> String {
    format!("{BASE}\n[[plugins]]\nname = \"{name}\"\nkind = \"{kind}\"\nsource = \"{source}\"\n")
}

fn two_plugins() -> String {
    format!(
        "{BASE}\n\
         # first plugin\n\
         [[plugins]]\nname = \"a\"\nkind = \"npm\"\nsource = \"x\"\n\n\
         # second plugin\n\
         [[plugins]]\nname = \"b\"\nkind = \"apt\"\nsource = \"y\"\n"
    )
}

/// Like `two_plugins`, but `b` starts disabled.
fn two_plugins_mixed() -> String {
    format!(
        "{BASE}\n\
         # first plugin\n\
         [[plugins]]\nname = \"a\"\nkind = \"npm\"\nsource = \"x\"\n\n\
         # second plugin\n\
         [[plugins]]\nname = \"b\"\nkind = \"apt\"\nsource = \"y\"\nenabled = false\n"
    )
}

// ---- the loader ----

#[test]
fn loader_accepts_one_plugin_of_each_kind() {
    let cases: [(&str, &str, &str); 6] = [
        ("gh", "github", "owner/repo"),
        ("ghurl", "github", "https://github.com/o/r"),
        ("npm", "npm", "@scope/pkg"),
        ("brew", "homebrew", "user/tap/formula"),
        ("apt", "apt", "coreutils"),
        ("gf", "graphify", "/opt/graphify"),
    ];
    for (name, kind, source) in cases {
        let cfg = Config::from_toml_str(&plugin_toml(name, kind, source))
            .unwrap_or_else(|e| panic!("{kind} {source}: {e}"));
        assert_eq!(cfg.plugins.len(), 1);
        assert_eq!(cfg.plugins[0].name, name);
        assert_eq!(cfg.plugins[0].kind, kind);
        assert_eq!(cfg.plugins[0].source, source);
        assert_eq!(cfg.plugins[0].version, None);
        assert!(cfg.plugins[0].enabled, "enabled defaults to true");
    }
}

#[test]
fn loader_rejects_duplicate_names() {
    let s = format!(
        "{BASE}\n\
         [[plugins]]\nname = \"a\"\nkind = \"npm\"\nsource = \"x\"\n\n\
         [[plugins]]\nname = \"a\"\nkind = \"apt\"\nsource = \"y\"\n"
    );
    let msg = Config::from_toml_str(&s).unwrap_err().to_string();
    assert!(msg.contains("a"), "{msg}");
    assert!(msg.contains("declared more than once"), "{msg}");
}

#[test]
fn loader_rejects_unknown_kind() {
    let msg = Config::from_toml_str(&plugin_toml("a", "pip", "x"))
        .unwrap_err()
        .to_string();
    assert!(msg.contains("a"), "{msg}");
    assert!(msg.contains("pip"), "{msg}");
    assert!(msg.contains("kind"), "{msg}");
}

#[test]
fn loader_rejects_bad_names() {
    for name in ["Bad", "has space", ""] {
        let s = format!("{BASE}\n[[plugins]]\nname = \"{name}\"\nkind = \"npm\"\nsource = \"x\"\n");
        let msg = Config::from_toml_str(&s).unwrap_err().to_string();
        assert!(msg.contains("name"), "{name:?}: {msg}");
    }
}

#[test]
fn loader_rejects_bad_versions() {
    let long = "x".repeat(65);
    for v in ["has space", "a/b", long.as_str()] {
        let s = format!(
            "{BASE}\n[[plugins]]\nname = \"a\"\nkind = \"npm\"\nsource = \"x\"\nversion = \"{v}\"\n"
        );
        let msg = Config::from_toml_str(&s).unwrap_err().to_string();
        assert!(msg.contains("version"), "{v:?}: {msg}");
    }
}

#[test]
fn loader_rejects_bad_sources_per_kind() {
    // github: not owner/repo and not a github URL.
    let msg = Config::from_toml_str(&plugin_toml("a", "github", "a/b/c"))
        .unwrap_err()
        .to_string();
    assert!(msg.contains("github"), "{msg}");
    // npm: a space is not a package name.
    let msg = Config::from_toml_str(&plugin_toml("a", "npm", "bad pkg"))
        .unwrap_err()
        .to_string();
    assert!(msg.contains("npm"), "{msg}");
    // apt: uppercase is not a package name.
    let msg = Config::from_toml_str(&plugin_toml("a", "apt", "Coreutils"))
        .unwrap_err()
        .to_string();
    assert!(msg.contains("apt"), "{msg}");
    // homebrew: four parts is neither a formula nor user/tap/formula.
    let msg = Config::from_toml_str(&plugin_toml("a", "homebrew", "w/x/y/z"))
        .unwrap_err()
        .to_string();
    assert!(msg.contains("homebrew"), "{msg}");
    // graphify: a bare relative word is not a path, a URL or owner/repo.
    let msg = Config::from_toml_str(&plugin_toml("a", "graphify", "rel"))
        .unwrap_err()
        .to_string();
    assert!(msg.contains("graphify"), "{msg}");
}

#[test]
fn loader_rejects_forbidden_source_characters() {
    for c in [";", "|", "&", "`", "$"] {
        let msg = Config::from_toml_str(&plugin_toml("a", "npm", &format!("pkg{c}1")))
            .unwrap_err()
            .to_string();
        assert!(msg.contains("npm"), "{c}: {msg}");
    }
}

#[test]
fn loader_rejects_url_userinfo() {
    let msg = Config::from_toml_str(&plugin_toml("a", "graphify", "https://user:pw@host/x"))
        .unwrap_err()
        .to_string();
    assert!(msg.contains("graphify"), "{msg}");
    assert!(msg.contains("user info"), "{msg}");
}

#[test]
fn loader_rejects_oversized_sources() {
    let msg = Config::from_toml_str(&plugin_toml("a", "npm", &"a".repeat(201)))
        .unwrap_err()
        .to_string();
    assert!(msg.contains("200"), "{msg}");
}

#[test]
fn rejected_sources_are_never_echoed_in_errors() {
    const MARKER: &str = "SUPERSECRET_MARKER";
    let cases: [(&str, &str); 5] = [
        ("github", &format!("{MARKER}/repo")),
        ("npm", &format!("pkg {MARKER}")),
        ("homebrew", &format!("a/b/{MARKER}/d")),
        ("apt", MARKER),
        ("graphify", &format!("https://user:pw{MARKER}@host/x")),
    ];
    for (kind, source) in cases {
        let msg = Config::from_toml_str(&plugin_toml("a", kind, source))
            .unwrap_err()
            .to_string();
        assert!(!msg.contains(MARKER), "{kind}: {msg}");
    }
}

// ---- list ----

#[test]
fn list_an_empty_config() {
    let cfg = Config::from_toml_str(BASE).unwrap();
    let v = plugins::list_plugins(&cfg, None).unwrap();
    assert_eq!(v["plugins"], json!([]));
    assert_eq!(v["counts"], json!({ "total": 0, "enabled": 0 }));
    let names: Vec<&str> = v["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["github", "npm", "homebrew", "apt", "graphify"]);
    for k in v["kinds"].as_array().unwrap() {
        assert!(k["summary"].is_string(), "kinds have summaries");
        assert!(k["source_hint"].is_string(), "kinds have hints");
    }
}

#[test]
fn list_filters_by_kind_and_counts_the_filtered_list() {
    let s = format!(
        "{BASE}\n\
         [[plugins]]\nname = \"a\"\nkind = \"npm\"\nsource = \"x\"\n\n\
         [[plugins]]\nname = \"b\"\nkind = \"npm\"\nsource = \"y\"\nenabled = false\n\n\
         [[plugins]]\nname = \"c\"\nkind = \"apt\"\nsource = \"z\"\n"
    );
    let cfg = Config::from_toml_str(&s).unwrap();

    let v = plugins::list_plugins(&cfg, Some("npm")).unwrap();
    let names: Vec<&str> = v["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["a", "b"]);
    assert_eq!(v["counts"], json!({ "total": 2, "enabled": 1 }));

    let v = plugins::list_plugins(&cfg, None).unwrap();
    assert_eq!(v["counts"], json!({ "total": 3, "enabled": 2 }));

    let e = plugins::list_plugins(&cfg, Some("pip")).unwrap_err();
    assert!(e.contains("pip"), "{e}");
}

// ---- add ----

#[test]
fn add_preserves_comments_and_appends() {
    let (dir, path) = config_file(COMMENTED);

    let v = plugins::add_plugin(
        &path,
        "gh",
        "github",
        "owner/repo",
        Some("1.2.0"),
        true,
        false,
    )
    .expect("the add succeeds");
    assert_eq!(
        v,
        json!({
            "ok": true,
            "action": "added",
            "plugin": {
                "name": "gh",
                "kind": "github",
                "source": "owner/repo",
                "version": "1.2.0",
                "enabled": true
            },
            "restart_required": false,
            "dry_run": false
        })
    );

    let text = std::fs::read_to_string(&path).unwrap();
    for line in [
        "# factory config",
        "# the factory name",
        "# the code lane",
        "# a trailing comment",
    ] {
        assert!(text.contains(line), "lost the comment `{line}`:\n{text}");
    }
    assert!(text.contains("[[plugins]]"), "{text}");
    assert!(
        text.contains("name = \"code\""),
        "the lane is intact:\n{text}"
    );

    let cfg = Config::load(&path).expect("the file still loads");
    assert_eq!(cfg.lanes.len(), 1);
    assert_eq!(cfg.plugins.len(), 1);
    assert_eq!(cfg.plugins[0].name, "gh");

    // No temp file left behind.
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(!name.ends_with(".tmp"), "temp file `{name}` left behind");
    }
}

#[test]
fn add_dry_run_writes_nothing_and_emits_no_event() {
    let (dir, path) = config_file(COMMENTED);
    let before = std::fs::read(&path).unwrap();

    let v = plugins::add_plugin(&path, "gh", "github", "owner/repo", None, true, true).unwrap();
    assert_eq!(v["dry_run"], true);
    assert_eq!(v["restart_required"], false);

    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "dry_run must not write"
    );
    let inbox = Inbox::open(&dir.path().join("state")).unwrap();
    assert!(inbox.history().unwrap().is_empty(), "no audit event");
}

#[test]
fn add_duplicate_name_is_an_error() {
    let (_dir, path) = config_file(&plugin_toml("gh", "github", "owner/repo"));
    let e = plugins::add_plugin(&path, "gh", "npm", "x", None, true, false).unwrap_err();
    assert!(e.contains("plugin gh already exists"), "{e}");
}

#[test]
fn add_invalid_input_is_an_error_and_writes_nothing() {
    let (_dir, path) = config_file(COMMENTED);
    let before = std::fs::read(&path).unwrap();

    let e = plugins::add_plugin(&path, "x", "pip", "src", None, true, false).unwrap_err();
    assert!(e.contains("pip"), "{e}");
    let e = plugins::add_plugin(&path, "x", "npm", "bad pkg", None, true, false).unwrap_err();
    assert!(e.contains("npm"), "{e}");
    let e = plugins::add_plugin(&path, "Bad", "npm", "x", None, true, false).unwrap_err();
    assert!(e.contains("name"), "{e}");
    let e = plugins::add_plugin(&path, "x", "npm", "x", Some("1 2"), true, false).unwrap_err();
    assert!(e.contains("version"), "{e}");

    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "a refused add writes nothing"
    );
}

#[test]
fn add_into_a_config_without_plugins_creates_the_array() {
    let (_dir, path) = config_file(BASE);
    let v = plugins::add_plugin(&path, "gh", "github", "owner/repo", None, true, false).unwrap();
    assert_eq!(v["ok"], true);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("[[plugins]]"), "{text}");
    let cfg = Config::load(&path).unwrap();
    assert_eq!(cfg.plugins.len(), 1);
    assert_eq!(cfg.plugins[0].name, "gh");
}

#[test]
fn add_stores_version_and_disabled() {
    let (_dir, path) = config_file(BASE);
    plugins::add_plugin(
        &path,
        "n1",
        "npm",
        "@scope/pkg",
        Some("2.0.0"),
        false,
        false,
    )
    .unwrap();
    let cfg = Config::load(&path).unwrap();
    assert_eq!(cfg.plugins[0].version.as_deref(), Some("2.0.0"));
    assert!(!cfg.plugins[0].enabled);

    // The list shows the stored version and enabled state.
    let v = plugins::list_plugins(&cfg, None).unwrap();
    assert_eq!(v["plugins"][0]["version"], "2.0.0");
    assert_eq!(v["plugins"][0]["enabled"], false);
    assert_eq!(v["counts"], json!({ "total": 1, "enabled": 0 }));
}

#[test]
fn add_is_audited_with_old_null() {
    let (dir, path) = config_file(BASE);
    plugins::add_plugin(&path, "gh", "github", "owner/repo", None, true, false).unwrap();

    let inbox = Inbox::open(&dir.path().join("state")).unwrap();
    let events = inbox.history().unwrap();
    let changed: Vec<_> = events
        .iter()
        .filter(|e| e.kind == "config.changed")
        .collect();
    assert_eq!(changed.len(), 1, "exactly one config.changed event");
    assert_eq!(changed[0].source, "config");
    assert_eq!(changed[0].payload["key"], "plugins.gh");
    assert!(changed[0].payload["old"].is_null());
    assert_eq!(changed[0].payload["new"]["name"], "gh");
    assert_eq!(changed[0].payload["new"]["kind"], "github");
    assert_eq!(changed[0].payload["new"]["source"], "owner/repo");
}

// ---- remove ----

#[test]
fn remove_deletes_exactly_that_entry() {
    let (_dir, path) = config_file(&two_plugins());

    let v = plugins::remove_plugin(&path, "a", false).expect("the remove succeeds");
    assert_eq!(
        v,
        json!({
            "ok": true,
            "action": "removed",
            "plugin": {
                "name": "a",
                "kind": "npm",
                "source": "x",
                "version": null,
                "enabled": true
            },
            "restart_required": false,
            "dry_run": false
        })
    );

    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("name = \"b\""),
        "the other plugin is intact:\n{text}"
    );
    assert!(!text.contains("name = \"a\""), "the entry is gone:\n{text}");
    assert!(
        text.contains("# second plugin"),
        "the other comment survives:\n{text}"
    );
    assert!(
        !text.contains("# first plugin"),
        "the removed entry's comment goes with it:\n{text}"
    );

    let cfg = Config::load(&path).expect("the file still loads");
    assert_eq!(cfg.plugins.len(), 1);
    assert_eq!(cfg.plugins[0].name, "b");
}

#[test]
fn remove_is_atomic_and_leaves_no_temp_file() {
    let (dir, path) = config_file(&two_plugins());
    plugins::remove_plugin(&path, "a", false).unwrap();
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(!name.ends_with(".tmp"), "temp file `{name}` left behind");
    }
}

#[test]
fn remove_unknown_is_an_error() {
    let (_dir, path) = config_file(BASE);
    let e = plugins::remove_plugin(&path, "nope", false).unwrap_err();
    assert!(e.contains("unknown plugin nope"), "{e}");
}

#[test]
fn remove_dry_run_leaves_the_file() {
    let (dir, path) = config_file(&two_plugins());
    let before = std::fs::read(&path).unwrap();

    let v = plugins::remove_plugin(&path, "a", true).unwrap();
    assert_eq!(v["dry_run"], true);
    assert_eq!(v["restart_required"], false);
    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "dry_run must not write"
    );

    let inbox = Inbox::open(&dir.path().join("state")).unwrap();
    assert!(inbox.history().unwrap().is_empty(), "no audit event");
}

#[test]
fn remove_is_audited_with_old_plugin_and_null_new() {
    let (dir, path) = config_file(&two_plugins());
    plugins::remove_plugin(&path, "a", false).unwrap();

    let inbox = Inbox::open(&dir.path().join("state")).unwrap();
    let events = inbox.history().unwrap();
    let changed: Vec<_> = events
        .iter()
        .filter(|e| e.kind == "config.changed")
        .collect();
    assert_eq!(changed.len(), 1, "exactly one config.changed event");
    assert_eq!(changed[0].source, "config");
    assert_eq!(changed[0].payload["key"], "plugins.a");
    assert_eq!(changed[0].payload["old"]["name"], "a");
    assert_eq!(changed[0].payload["old"]["kind"], "npm");
    assert!(changed[0].payload["new"].is_null());
}

// ---- toggle ----

#[test]
fn disable_sets_enabled_false_and_keeps_comments_and_others() {
    let (_dir, path) = config_file(&two_plugins());

    let v = plugins::set_plugin_enabled(&path, "a", false, false).expect("the toggle succeeds");
    assert_eq!(v["ok"], true);
    assert_eq!(v["action"], "disabled");
    assert_eq!(v["plugin"]["name"], "a");
    assert_eq!(v["plugin"]["enabled"], false);
    assert_eq!(v["restart_required"], false);
    assert_eq!(v["dry_run"], false);

    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("name = \"b\""),
        "the other plugin is intact:\n{text}"
    );
    assert!(
        text.contains("# first plugin"),
        "the entry's comment survives:\n{text}"
    );
    assert!(
        text.contains("# second plugin"),
        "the other comment survives:\n{text}"
    );
    assert!(
        text.contains("enabled = false"),
        "the entry is disabled:\n{text}"
    );

    let cfg = Config::load(&path).expect("the file still loads");
    let v = plugins::list_plugins(&cfg, None).unwrap();
    let a = v["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "a")
        .unwrap();
    assert_eq!(a["enabled"], false);
    assert_eq!(v["counts"], json!({ "total": 2, "enabled": 1 }));
}

#[test]
fn enable_sets_enabled_true() {
    let (_dir, path) = config_file(&two_plugins_mixed());

    let v = plugins::set_plugin_enabled(&path, "b", true, false).unwrap();
    assert_eq!(v["action"], "enabled");
    assert_eq!(v["plugin"]["name"], "b");
    assert_eq!(v["plugin"]["enabled"], true);

    let cfg = Config::load(&path).unwrap();
    let v = plugins::list_plugins(&cfg, None).unwrap();
    let b = v["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "b")
        .unwrap();
    assert_eq!(b["enabled"], true);
    assert_eq!(v["counts"], json!({ "total": 2, "enabled": 2 }));
}

#[test]
fn toggle_to_same_state_is_a_noop() {
    let (dir, path) = config_file(&two_plugins());
    let before = std::fs::read(&path).unwrap();

    let v = plugins::set_plugin_enabled(&path, "a", true, false).unwrap();
    assert_eq!(v["action"], "unchanged");
    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "no write when the state already matches"
    );

    let inbox = Inbox::open(&dir.path().join("state")).unwrap();
    assert!(inbox.history().unwrap().is_empty(), "no audit event");
}

#[test]
fn toggle_unknown_is_an_error() {
    let (_dir, path) = config_file(BASE);
    let e = plugins::set_plugin_enabled(&path, "nope", false, false).unwrap_err();
    assert!(e.contains("unknown plugin nope"), "{e}");
}

#[test]
fn toggle_dry_run_leaves_file_and_emits_no_event() {
    let (dir, path) = config_file(&two_plugins());
    let before = std::fs::read(&path).unwrap();

    let v = plugins::set_plugin_enabled(&path, "a", false, true).unwrap();
    assert_eq!(v["dry_run"], true);
    assert_eq!(v["action"], "disabled");
    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "dry_run must not write"
    );

    let inbox = Inbox::open(&dir.path().join("state")).unwrap();
    assert!(inbox.history().unwrap().is_empty(), "no audit event");
}

#[test]
fn toggle_is_audited() {
    let (dir, path) = config_file(&two_plugins());
    plugins::set_plugin_enabled(&path, "a", false, false).unwrap();

    let inbox = Inbox::open(&dir.path().join("state")).unwrap();
    let events = inbox.history().unwrap();
    let changed: Vec<_> = events
        .iter()
        .filter(|e| e.kind == "config.changed")
        .collect();
    assert_eq!(changed.len(), 1, "exactly one config.changed event");
    assert_eq!(changed[0].source, "config");
    assert_eq!(changed[0].payload["key"], "plugins.a");
    assert_eq!(changed[0].payload["old"]["enabled"], true);
    assert_eq!(changed[0].payload["new"]["enabled"], false);
}
