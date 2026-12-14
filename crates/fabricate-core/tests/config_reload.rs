//! Hot config reload (s28): the running daemon applies edits to
//! fabricate.toml without a restart, triggered by a `config.changed`
//! event. The file is loaded through the same loader and validation as at
//! start; the restart-only settings (the ones read only at start by the
//! webhook listener, the control socket and the MCP server) are kept at
//! their current values and reported as pending_restart. Temp dirs only.

use fabricate_core::config::Config;
use fabricate_core::config_reload;

const BASE: &str = r#"
[factory]
name = "reload"
state_root = "state"

[webhook]
listen = "127.0.0.1:8787"

[[lanes]]
name = "coder"
slots = 1

[[routes]]
kind = "spec.saved"
lane = "coder"
"#;

fn rig() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fabricate.toml");
    std::fs::write(&path, BASE).unwrap();
    (dir, path)
}

#[test]
fn the_restart_table_names_the_other_processes_settings() {
    // Hot: the running daemon applies these itself.
    for key in [
        "coders.coder.max_attempts",
        "ci.max_failures",
        "workers.lanes.coder.slots",
        "plugins.foo",
        "paths.worktrees_root",
        "factory.name",
    ] {
        assert!(!config_reload::requires_restart(key), "`{key}` is hot");
    }
    // Restart: the webhook listener, the control socket and the MCP
    // server read these only at start.
    for key in [
        "factory.state_root",
        "webhook.listen",
        "webhook.path",
        "plant_manager.post_decisions",
        "repo.owner",
    ] {
        assert!(
            config_reload::requires_restart(key),
            "`{key}` needs a restart"
        );
    }
}

#[test]
fn reload_picks_up_a_changed_hot_key() {
    let (_dir, path) = rig();
    let current = Config::load_resolved(&path).expect("the file loads");
    assert_eq!(current.coder.max_attempts(), 2, "the default");

    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str("\n[coder]\nmax_attempts = 5\n");
    std::fs::write(&path, text).unwrap();

    let r = config_reload::reload(&current).expect("the reload succeeds");
    assert_eq!(r.config.coder.max_attempts(), 5, "the hot key is applied");
    assert!(r.pending_restart.is_empty(), "{:?}", r.pending_restart);
}

#[test]
fn a_changed_webhook_listen_keeps_the_old_value_and_is_pending() {
    let (_dir, path) = rig();
    let current = Config::load_resolved(&path).expect("the file loads");

    std::fs::write(&path, BASE.replace("127.0.0.1:8787", "127.0.0.1:9999")).unwrap();

    let r = config_reload::reload(&current).expect("the reload succeeds");
    assert_eq!(
        r.config.webhook.listen.as_deref(),
        Some("127.0.0.1:8787"),
        "the restart-only value is kept"
    );
    assert_eq!(r.pending_restart, vec!["webhook.listen"]);
}

#[test]
fn a_changed_state_root_keeps_the_old_value_and_is_pending() {
    let (_dir, path) = rig();
    let current = Config::load_resolved(&path).expect("the file loads");
    let root = current.factory.state_root.clone();

    std::fs::write(
        &path,
        BASE.replace("state_root = \"state\"", "state_root = \"state2\""),
    )
    .unwrap();

    let r = config_reload::reload(&current).expect("the reload succeeds");
    assert_eq!(r.config.factory.state_root, root, "the state root is kept");
    assert_eq!(r.pending_restart, vec!["factory.state_root"]);
}

#[test]
fn an_invalid_file_is_an_error_and_the_config_is_unchanged() {
    let (_dir, path) = rig();
    let current = Config::load_resolved(&path).expect("the file loads");
    let before = current.clone();

    std::fs::write(&path, "this is [not toml").unwrap();
    let e = config_reload::reload(&current).expect_err("an invalid file is refused");
    assert!(!e.is_empty());
    assert_eq!(current, before, "the input config is untouched");
}

#[test]
fn a_value_the_loader_rejects_is_an_error() {
    let (_dir, path) = rig();
    let current = Config::load_resolved(&path).expect("the file loads");

    // slots = 0 is refused by the loader.
    std::fs::write(
        &path,
        r#"
[factory]
name = "reload"
state_root = "state"

[[lanes]]
name = "coder"
slots = 0
"#,
    )
    .unwrap();
    let e = config_reload::reload(&current).expect_err("the loader refuses slots = 0");
    assert!(e.contains("slot"), "{e}");
}

#[test]
fn a_config_without_a_source_path_cannot_reload() {
    let cfg = Config::from_toml_str(BASE).expect("the text loads");
    let e = config_reload::reload(&cfg).expect_err("no source path, no reload");
    assert!(e.contains("config file path unknown"), "{e}");
}

#[test]
fn an_unchanged_file_reloads_with_nothing_pending() {
    let (_dir, path) = rig();
    let current = Config::load_resolved(&path).expect("the file loads");

    let r = config_reload::reload(&current).expect("the reload succeeds");
    assert!(r.pending_restart.is_empty(), "{:?}", r.pending_restart);
    assert_eq!(r.config, current);
}
