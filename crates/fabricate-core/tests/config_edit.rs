//! set_config (s25): change one factory setting in fabricate.toml by its
//! `get_config` key. Comments and formatting survive (toml_edit), the
//! whole result is re-validated through the loader before anything is
//! written, and a successful write is audited as a `config.changed`
//! event. Temp dirs only.

use std::path::Path;

use fabricate_core::config::Config;
use fabricate_core::config_edit;
use fabricate_core::inbox::Inbox;
use serde_json::{json, Value};

/// A config with comments and one lane named `code`.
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

fn config_file() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fabricate.toml");
    write(&path, COMMENTED);
    (dir, path)
}

#[test]
fn comments_are_preserved_and_the_change_is_there() {
    let (_dir, path) = config_file();

    let v = config_edit::set_config(&path, "workers.lanes.code.slots", &json!(3), false)
        .expect("the set succeeds");
    assert_eq!(
        v,
        json!({
            "ok": true,
            "key": "workers.lanes.code.slots",
            "old": 1,
            "new": 3,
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
    assert!(text.contains("slots = 3"), "{text}");

    let cfg = Config::load(&path).expect("the file still loads");
    assert_eq!(cfg.lanes[0].slots, 3);
}

type Case = (&'static str, Value, fn(&Config) -> bool);

#[test]
fn the_scalar_and_array_keys_set_the_loaded_config() {
    let cases: [Case; 6] = [
        ("ci.max_failures", json!(5), |c| {
            c.gates.max_failures == Some(5)
        }),
        ("system1.hold_over_lines", json!(1234), |c| {
            c.system1.hold_over_lines == Some(1234)
        }),
        ("plant_manager.post_decisions", json!(true), |c| {
            c.plant_manager.post_decisions
        }),
        ("coders.coder.command", json!(["sh", "-c", "coder"]), |c| {
            c.coder.command == vec!["sh".to_owned(), "-c".to_owned(), "coder".to_owned()]
        }),
        ("system1.hold_paths", json!(["src/"]), |c| {
            c.system1.hold_paths == vec!["src/".to_owned()]
        }),
        (
            "ci.readiness.smoke",
            json!([["sh", "-c", "a"], ["sh", "-c", "b"]]),
            |c| {
                c.readiness.smoke
                    == vec![
                        vec!["sh".to_owned(), "-c".to_owned(), "a".to_owned()],
                        vec!["sh".to_owned(), "-c".to_owned(), "b".to_owned()],
                    ]
            },
        ),
    ];
    for (key, value, check) in cases {
        let (_dir, path) = config_file();
        let v = config_edit::set_config(&path, key, &value, false)
            .unwrap_or_else(|e| panic!("{key}: {e}"));
        assert_eq!(v["ok"], true, "{key}");
        let cfg = Config::load(&path).unwrap_or_else(|e| panic!("{key} reload: {e}"));
        assert!(check(&cfg), "{key} did not land in the loaded config");
    }
}

#[test]
fn a_missing_table_is_created() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fabricate.toml");
    write(
        &path,
        "[factory]\nname = \"demo\"\nstate_root = \"state\"\n",
    );

    let v = config_edit::set_config(&path, "ci.max_failures", &json!(5), false).unwrap();
    assert_eq!(v["old"], 2, "the view shows the effective default");
    assert_eq!(v["new"], 5);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("[gates]"), "{text}");
    let cfg = Config::load(&path).unwrap();
    assert_eq!(cfg.gates.max_failures, Some(5));
}

#[test]
fn dry_run_validates_without_writing() {
    let (dir, path) = config_file();
    let before = std::fs::read(&path).unwrap();

    let v = config_edit::set_config(&path, "workers.lanes.code.slots", &json!(4), true).unwrap();
    assert_eq!(v["dry_run"], true);
    assert_eq!(v["restart_required"], false);
    assert_eq!(v["old"], 1);
    assert_eq!(v["new"], 4);

    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "dry_run must not write"
    );

    // No config.changed event: nothing was emitted.
    let inbox = Inbox::open(&dir.path().join("state")).unwrap();
    assert!(inbox.history().unwrap().is_empty());
}

#[test]
fn unknown_key_and_unknown_lane_are_errors() {
    let (_dir, path) = config_file();

    let e = config_edit::set_config(&path, "factory.nope", &json!(1), false).unwrap_err();
    assert!(e.contains("unknown config key factory.nope"), "{e}");

    let e =
        config_edit::set_config(&path, "workers.lanes.nope.slots", &json!(1), false).unwrap_err();
    assert!(e.contains("unknown lane nope"), "{e}");
}

#[test]
fn wrong_types_are_refused_and_the_file_is_unchanged() {
    let (_dir, path) = config_file();
    let before = std::fs::read(&path).unwrap();

    // Valid TOML values of the wrong type: the loader catches them.
    let e = config_edit::set_config(&path, "ci.max_failures", &json!("many"), false).unwrap_err();
    assert!(e.contains("config would no longer load"), "{e}");

    let e = config_edit::set_config(&path, "plant_manager.post_decisions", &json!(3), false)
        .unwrap_err();
    assert!(e.contains("config would no longer load"), "{e}");

    // Values that are not TOML values at all.
    let e = config_edit::set_config(&path, "ci.max_failures", &json!(-1), false).unwrap_err();
    assert!(e.contains("value for ci.max_failures must be"), "{e}");
    let e = config_edit::set_config(&path, "ci.max_failures", &json!(null), false).unwrap_err();
    assert!(e.contains("value for ci.max_failures must be"), "{e}");

    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "a refused set writes nothing"
    );
}

#[test]
fn secret_keys_are_refused_without_echoing_values() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fabricate.toml");
    write(
        &path,
        "[factory]\nname = \"demo\"\nstate_root = \"state\"\n\n\
         [webhook]\nsecret = \"hook\"\n\n\
         [secrets.hook]\nenv = \"SUPERSECRET_ENV_MARKER\"\n",
    );

    for key in [
        "webhook.secret",
        "ci.merge.token",
        "secrets",
        "secrets.count",
        "secrets.hook",
    ] {
        let e = config_edit::set_config(&path, key, &json!("x"), false).unwrap_err();
        assert!(e.contains("secret"), "{key}: {e}");
        assert!(!e.contains("SUPERSECRET_ENV_MARKER"), "{key}: {e}");
    }
    // The file is untouched by the refusals.
    let cfg = Config::load(&path).unwrap();
    assert_eq!(cfg.webhook.secret.as_deref(), Some("hook"));
}

#[test]
fn setting_the_same_value_writes_nothing() {
    let (dir, path) = config_file();
    let before = std::fs::read(&path).unwrap();

    let v = config_edit::set_config(&path, "workers.lanes.code.slots", &json!(1), false).unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(v["old"], 1);
    assert_eq!(v["new"], 1);
    assert_eq!(v["restart_required"], false);
    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "old == new writes nothing"
    );

    // No temp file left, and no audit event.
    assert!(!dir.path().join(".fabricate.toml.tmp").exists());
    let inbox = Inbox::open(&dir.path().join("state")).unwrap();
    assert!(inbox.history().unwrap().is_empty());
}

#[test]
fn restart_required_follows_the_key_not_the_change() {
    // A restart-only key: the webhook listener reads it only at start.
    let (_dir, path) = config_file();
    let v =
        config_edit::set_config(&path, "webhook.listen", &json!("127.0.0.1:9999"), false).unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(
        v["old"], "127.0.0.1:8787",
        "the view shows the effective default"
    );
    assert_eq!(v["new"], "127.0.0.1:9999");
    assert_eq!(v["restart_required"], true, "{v}");

    // A hot key: the running daemon applies it.
    let (_dir, path) = config_file();
    let v = config_edit::set_config(&path, "coders.coder.max_attempts", &json!(5), false).unwrap();
    assert_eq!(v["restart_required"], false, "{v}");

    // An unchanged value: no write, no event, no restart.
    let (dir, path) = config_file();
    let before = std::fs::read(&path).unwrap();
    let v =
        config_edit::set_config(&path, "webhook.listen", &json!("127.0.0.1:8787"), false).unwrap();
    assert_eq!(v["restart_required"], false, "{v}");
    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "an unchanged value writes nothing"
    );
    let inbox = Inbox::open(&dir.path().join("state")).unwrap();
    assert!(
        inbox.history().unwrap().is_empty(),
        "an unchanged value emits nothing"
    );
}

#[test]
fn a_successful_change_is_audited_in_the_inbox() {
    let (dir, path) = config_file();
    config_edit::set_config(&path, "workers.lanes.code.slots", &json!(3), false).unwrap();

    let inbox = Inbox::open(&dir.path().join("state")).unwrap();
    let events = inbox.history().unwrap();
    let changed: Vec<_> = events
        .iter()
        .filter(|e| e.kind == "config.changed")
        .collect();
    assert_eq!(changed.len(), 1, "exactly one config.changed event");
    assert_eq!(changed[0].source, "config");
    assert_eq!(
        changed[0].payload,
        json!({ "key": "workers.lanes.code.slots", "old": 1, "new": 3 })
    );
}

#[test]
fn the_write_is_atomic_and_leaves_no_temp_file() {
    let (dir, path) = config_file();
    config_edit::set_config(&path, "factory.name", &json!("renamed"), false).unwrap();
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(!name.ends_with(".tmp"), "temp file `{name}` left behind");
    }
}

#[test]
fn a_missing_file_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nope.toml");
    let e = config_edit::set_config(&path, "factory.name", &json!("x"), false).unwrap_err();
    assert!(e.contains("cannot read config"), "{e}");
}

#[test]
fn form_fields_carry_distinct_lane_labels_and_descriptions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fabricate.toml");
    write(
        &path,
        "[factory]\nname = \"demo\"\nstate_root = \"state\"\n\n\
         [[lanes]]\nname = \"coder\"\nslots = 2\n\n\
         [[lanes]]\nname = \"grill\"\nslots = 1\n",
    );
    let cfg = Config::load(&path).unwrap();
    let fields = config_edit::config_form_fields(&cfg);
    assert!(!fields.is_empty(), "the form has fields");

    // Every field carries a non-empty plain-English description.
    for f in &fields {
        assert!(
            f["description"].as_str().is_some_and(|d| !d.is_empty()),
            "field {} has no description: {f}",
            f["key"]
        );
    }

    // Every workers.lanes.*.slots field has a distinct, human-readable
    // label; none is the bare "Lane slots".
    let slots: Vec<&Value> = fields
        .iter()
        .filter(|f| {
            f["key"]
                .as_str()
                .is_some_and(|k| k.starts_with("workers.lanes.") && k.ends_with(".slots"))
        })
        .collect();
    assert_eq!(slots.len(), 2, "one slots field per lane");
    let mut labels: Vec<&str> = slots
        .iter()
        .map(|f| f["label"].as_str().unwrap_or(""))
        .collect();
    for label in &labels {
        assert_ne!(*label, "Lane slots", "a bare lane label survived: {label}");
    }
    labels.sort_unstable();
    labels.dedup();
    assert_eq!(
        labels.len(),
        slots.len(),
        "lane labels are distinct: {labels:?}"
    );
}
