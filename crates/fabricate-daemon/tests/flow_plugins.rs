//! Flow scenario S27: the plugin registry CLI — `fabricated plugins
//! [list | add | remove]` reads and edits the `[[plugins]]` entries in
//! fabricate.toml. `config` and `config set` are unchanged.

mod common;

use std::path::Path;

use common::*;

const CONFIG: &str = r#"
[factory]
name = "flow-plugins"
state_root = "state"
"#;

/// Run `fabricated plugins <rest...>` to completion and require success.
fn plugins(cfg: &Path, rest: &[&str]) -> serde_json::Value {
    let mut args: Vec<&str> = vec!["plugins"];
    args.extend_from_slice(rest);
    json(&run(cfg, &args))
}

#[test]
fn f_plugins_add_list_remove_round_trip() {
    let (_dir, cfg) = common::factory(CONFIG);

    let v = plugins(&cfg, &["add", "my-plugin", "github", "owner/repo"]);
    assert_eq!(v["ok"], true);
    assert_eq!(v["action"], "added");
    assert_eq!(v["plugin"]["name"], "my-plugin");
    assert_eq!(v["plugin"]["kind"], "github");
    assert_eq!(v["plugin"]["source"], "owner/repo");
    assert_eq!(v["plugin"]["enabled"], true);

    // list shows it, with the counts and the kinds table.
    let v = plugins(&cfg, &["list"]);
    assert_eq!(v["counts"], serde_json::json!({ "total": 1, "enabled": 1 }));
    assert_eq!(v["plugins"][0]["name"], "my-plugin");
    assert!(v["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .any(|k| k["name"] == "github"));

    // A bare `plugins` lists too.
    let v = json(&run(&cfg, &["plugins"]));
    assert_eq!(v["counts"]["total"], 1);
    assert_eq!(v["plugins"][0]["name"], "my-plugin");

    let v = plugins(&cfg, &["remove", "my-plugin"]);
    assert_eq!(v["ok"], true);
    assert_eq!(v["action"], "removed");
    assert_eq!(v["plugin"]["name"], "my-plugin");

    let v = plugins(&cfg, &["list"]);
    assert_eq!(v["counts"]["total"], 0);
}

#[test]
fn f_plugins_dry_run_leaves_the_file() {
    let (_dir, cfg) = common::factory(CONFIG);
    let before = std::fs::read_to_string(&cfg).unwrap();

    let v = plugins(
        &cfg,
        &["add", "my-plugin", "github", "owner/repo", "--dry-run"],
    );
    assert_eq!(v["ok"], true);
    assert_eq!(v["action"], "added");
    assert_eq!(v["dry_run"], true);
    assert_eq!(std::fs::read_to_string(&cfg).unwrap(), before);

    let v = plugins(&cfg, &["list"]);
    assert_eq!(v["counts"]["total"], 0);
}

#[test]
fn f_plugins_disabled_and_version_are_stored() {
    let (_dir, cfg) = common::factory(CONFIG);

    let v = plugins(
        &cfg,
        &[
            "add",
            "my-plugin",
            "npm",
            "@scope/pkg",
            "--version",
            "1.2.3",
            "--disabled",
        ],
    );
    assert_eq!(v["ok"], true);
    assert_eq!(v["plugin"]["version"], "1.2.3");
    assert_eq!(v["plugin"]["enabled"], false);

    // list --kind keeps only the matching entries.
    let v = plugins(&cfg, &["list", "--kind", "npm"]);
    assert_eq!(v["counts"]["total"], 1);
    assert_eq!(v["plugins"][0]["version"], "1.2.3");
    assert_eq!(v["plugins"][0]["enabled"], false);
    let v = plugins(&cfg, &["list", "--kind", "apt"]);
    assert_eq!(v["counts"]["total"], 0);
}

#[test]
fn f_plugins_bad_args_print_usage_and_fail() {
    let (_dir, cfg) = common::factory(CONFIG);

    let bad: &[&[&str]] = &[
        &["plugins", "add", "my-plugin"],
        &["plugins", "add", "my-plugin", "github"],
        &["plugins", "remove"],
        &["plugins", "list", "nope"],
        &["plugins", "bogus"],
        &["plugins", "add", "a", "b", "c", "--bogus"],
    ];
    for args in bad {
        let out = run_raw(&cfg, args);
        assert!(!out.status.success(), "{args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("usage:"), "{args:?}: {stderr}");
    }

    // A runtime error is on stderr with a non-zero exit, not on stdout.
    let out = run_raw(&cfg, &["plugins", "remove", "nope"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("unknown plugin"), "{stderr}");
}

#[test]
fn f_config_and_config_set_are_unchanged() {
    let (_dir, cfg) = common::factory(CONFIG);

    // `config` still prints the config view, now with an empty plugins list.
    let v = json(&run(&cfg, &["config"]));
    assert_eq!(v["factory"]["name"], "flow-plugins");
    assert_eq!(v["plugins"], serde_json::json!([]));

    // `config set` still edits one setting, dry-run included.
    let v = json(&run(
        &cfg,
        &["config", "set", "factory.name", "renamed", "--dry-run"],
    ));
    assert_eq!(v["ok"], true);
    assert_eq!(v["old"], "flow-plugins");
    assert_eq!(v["new"], "renamed");
    assert_eq!(v["dry_run"], true);
}
