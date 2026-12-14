//! Flow scenario S25: `fabricated config set <key> <json-value> [--dry-run]`
//! changes one factory setting in `fabricate.toml` by its `get_config` key.
//! A successful set prints one JSON object and re-validates the file before
//! writing; a bare non-JSON value is stored as a string; `--dry-run`
//! validates without writing; secret keys are refused; and a missing value
//! is a usage error. Plain `config` still prints the read-only view.

mod common;

use common::*;

const CONFIG: &str = r#"
[factory]
name = "flow-config-set"
state_root = "state"

[webhook]
secret = "hook"

[secrets.hook]
env = "SUPERSECRET_ENV_MARKER"
"#;

/// A factory config in a temp dir. `config` and `config set` only read and
/// write the config file (and the audit inbox), never the repo, so no
/// checkout is needed.
fn rig() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("fabricate.toml");
    std::fs::write(&cfg, CONFIG).unwrap();
    (dir, cfg)
}

#[test]
fn f_config_set_ci_max_failures_rewrites_the_file() {
    let (_dir, cfg) = rig();
    let out = run(&cfg, &["config", "set", "ci.max_failures", "5"]);
    let v = json(&out);
    assert_eq!(v["ok"], true);
    assert_eq!(v["key"], "ci.max_failures");
    assert_eq!(v["new"], 5);
    assert_eq!(v["restart_required"], false);
    let text = std::fs::read_to_string(&cfg).unwrap();
    assert!(text.contains("max_failures = 5"), "{text}");
}

#[test]
fn f_config_set_bare_word_is_stored_as_a_string() {
    let (_dir, cfg) = rig();
    let out = run(&cfg, &["config", "set", "factory.name", "demo"]);
    let v = json(&out);
    assert_eq!(v["ok"], true);
    assert_eq!(v["key"], "factory.name");
    assert_eq!(v["new"], "demo");
    let text = std::fs::read_to_string(&cfg).unwrap();
    assert!(text.contains("name = \"demo\""), "{text}");
}

#[test]
fn f_config_set_dry_run_leaves_the_file_unchanged() {
    let (_dir, cfg) = rig();
    let before = std::fs::read(&cfg).unwrap();
    let out = run(
        &cfg,
        &["config", "set", "ci.max_failures", "5", "--dry-run"],
    );
    let v = json(&out);
    assert_eq!(v["ok"], true);
    assert_eq!(v["dry_run"], true);
    let after = std::fs::read(&cfg).unwrap();
    assert_eq!(before, after, "dry-run must not write");
}

#[test]
fn f_config_set_secret_key_is_refused() {
    let (_dir, cfg) = rig();
    let out = run_raw(&cfg, &["config", "set", "webhook.secret", "x"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("secret"), "{stderr}");
}

#[test]
fn f_config_plain_still_prints_the_view() {
    let (_dir, cfg) = rig();
    let out = run(&cfg, &["config"]);
    let v = json(&out);
    assert!(
        v.get("factory").is_some(),
        "the view has a factory key: {out}"
    );
    assert_eq!(v["factory"]["name"], "flow-config-set");
}

#[test]
fn f_config_set_missing_value_is_a_usage_error() {
    let (_dir, cfg) = rig();
    let out = run_raw(&cfg, &["config", "set", "ci.max_failures"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("usage: fabricated"), "{stderr}");
}
