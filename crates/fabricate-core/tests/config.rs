use fabricate_core::config::{BacklogOrder, Config, ConfigError, LaneConfig, MergeMethod};

const SAMPLE: &str = r#"
[factory]
name = "homelab"
state_root = "/srv/fabricate"

[repo]
forge = "github"
owner = "example"
name = "widgets"

[[lanes]]
name = "coder"
slots = 1

[[lanes]]
name = "ci"
slots = 2

[[routes]]
kind = "spec.saved"
lane = "coder"

[[routes]]
kind = "ci.*"
lane = "ci"

[secrets.forge_token]
env = "FABRICATE_FORGE_TOKEN"
"#;

#[test]
fn parses_sample_config() {
    let cfg = Config::from_toml_str(SAMPLE).expect("parse");
    assert_eq!(cfg.factory.name, "homelab");
    assert_eq!(cfg.factory.state_root.to_str(), Some("/srv/fabricate"));
    assert_eq!(cfg.repo.as_ref().map(|r| r.name.as_str()), Some("widgets"));
    assert_eq!(
        cfg.lanes,
        vec![
            LaneConfig {
                name: "coder".into(),
                slots: 1,
                stage: None,
            },
            LaneConfig {
                name: "ci".into(),
                slots: 2,
                stage: None,
            },
        ]
    );
    assert_eq!(cfg.routes.len(), 2);
    assert!(cfg.secrets.contains_key("forge_token"));
}

#[test]
fn rejects_route_to_unknown_lane() {
    let bad = SAMPLE.replace("lane = \"ci\"", "lane = \"nope\"");
    match Config::from_toml_str(&bad) {
        Err(ConfigError::UnknownLane { route, lane }) => {
            assert_eq!(route, "ci.*");
            assert_eq!(lane, "nope");
        }
        other => panic!("expected UnknownLane, got {other:?}"),
    }
}

#[test]
fn rejects_duplicate_lane_names() {
    let bad = SAMPLE.replace("name = \"ci\"\nslots = 2", "name = \"coder\"\nslots = 2");
    assert!(matches!(
        Config::from_toml_str(&bad),
        Err(ConfigError::DuplicateLane(name)) if name == "coder"
    ));
}

#[test]
fn rejects_zero_slot_lane() {
    let bad = SAMPLE.replace("slots = 2", "slots = 0");
    assert!(matches!(
        Config::from_toml_str(&bad),
        Err(ConfigError::ZeroSlots(name)) if name == "ci"
    ));
}

#[test]
fn rejects_unknown_fields() {
    let bad = format!("{SAMPLE}\n[factory_typo]\nx = 1\n");
    assert!(matches!(
        Config::from_toml_str(&bad),
        Err(ConfigError::Parse(_))
    ));
}

#[test]
fn loads_from_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fabricate.toml");
    std::fs::write(&path, SAMPLE).unwrap();
    let cfg = Config::load(&path).expect("load");
    assert_eq!(cfg.factory.name, "homelab");
}

#[test]
fn webhook_seen_limit_parses() {
    let s = format!("{SAMPLE}\n[webhook]\nseen_limit = 5\n");
    let cfg = Config::from_toml_str(&s).expect("parse");
    assert_eq!(cfg.webhook.seen_limit(), 5);
}

#[test]
fn webhook_seen_limit_defaults_to_1000() {
    let cfg = Config::from_toml_str(SAMPLE).expect("parse");
    assert_eq!(
        cfg.webhook.seen_limit(),
        fabricate_core::webhook_server::DEFAULT_SEEN_LIMIT
    );
    assert_eq!(cfg.webhook.seen_limit(), 1000);
}

#[test]
fn webhook_rejects_unknown_keys() {
    let s = format!("{SAMPLE}\n[webhook]\nseen_limit_typo = 5\n");
    assert!(matches!(
        Config::from_toml_str(&s),
        Err(ConfigError::Parse(_))
    ));
}

#[test]
fn plugins_default_to_empty() {
    let cfg = Config::from_toml_str(SAMPLE).expect("parse");
    assert!(cfg.plugins.is_empty());
}

#[test]
fn plugin_errors_name_the_plugin_and_the_problem() {
    let bad = format!("{SAMPLE}\n[[plugins]]\nname = \"a\"\nkind = \"nope\"\nsource = \"x\"\n");
    match Config::from_toml_str(&bad) {
        Err(ConfigError::Plugin(msg)) => {
            assert!(msg.contains("a"), "{msg}");
            assert!(msg.contains("nope"), "{msg}");
        }
        other => panic!("expected Plugin, got {other:?}"),
    }
}

#[test]
fn a_valid_plugin_round_trips_through_the_loader() {
    let s = format!(
        "{SAMPLE}\n\
         [[plugins]]\nname = \"gh\"\nkind = \"github\"\nsource = \"owner/repo\"\nversion = \"1.2.0\"\n"
    );
    let cfg = Config::from_toml_str(&s).expect("parse");
    assert_eq!(cfg.plugins.len(), 1);
    assert_eq!(cfg.plugins[0].name, "gh");
    assert_eq!(cfg.plugins[0].kind, "github");
    assert_eq!(cfg.plugins[0].source, "owner/repo");
    assert_eq!(cfg.plugins[0].version.as_deref(), Some("1.2.0"));
    assert!(cfg.plugins[0].enabled);
}

#[test]
fn merge_defaults_to_auto_merge_true_and_method_rebase() {
    let cfg = Config::from_toml_str(SAMPLE).expect("parse");
    assert!(cfg.merge.auto_merge());
    assert_eq!(cfg.merge.method(), MergeMethod::Rebase);
}

#[test]
fn merge_parses_auto_merge_false_and_method_merge() {
    let s = format!("{SAMPLE}\n[merge]\nauto_merge = false\nmethod = \"merge\"\n");
    let cfg = Config::from_toml_str(&s).expect("parse");
    assert!(!cfg.merge.auto_merge());
    assert_eq!(cfg.merge.method(), MergeMethod::Merge);
}

#[test]
fn merge_rejects_an_unknown_method() {
    let s = format!("{SAMPLE}\n[merge]\nmethod = \"squash\"\n");
    match Config::from_toml_str(&s) {
        Err(ConfigError::Parse(e)) => assert!(e.to_string().contains("squash"), "{e}"),
        other => panic!("expected Parse, got {other:?}"),
    }
}

#[test]
fn deploy_parses_command_and_timeout_secs() {
    let s = format!(
        "{SAMPLE}\n[deploy]\ncommand = [\"./scripts/deploy.sh\", \"--env\", \"prod\"]\ntimeout_secs = 30\n"
    );
    let cfg = Config::from_toml_str(&s).expect("parse");
    assert_eq!(
        cfg.deploy.command,
        vec!["./scripts/deploy.sh", "--env", "prod"]
    );
    assert_eq!(cfg.deploy.timeout_secs, Some(30));
    assert_eq!(cfg.deploy.timeout_secs(), 30);
}

#[test]
fn deploy_defaults_to_an_empty_command_and_600_second_timeout() {
    let cfg = Config::from_toml_str(SAMPLE).expect("parse");
    assert!(cfg.deploy.command.is_empty());
    assert_eq!(cfg.deploy.timeout_secs, None);
    assert_eq!(cfg.deploy.timeout_secs(), 600);
}

#[test]
fn ci_required_defaults_to_empty() {
    let cfg = Config::from_toml_str(SAMPLE).expect("parse");
    assert!(cfg.ci.required.is_empty());
    let s = format!("{SAMPLE}\n[ci]\nenabled = true\n");
    let cfg = Config::from_toml_str(&s).expect("parse");
    assert!(cfg.ci.enabled);
    assert!(cfg.ci.required.is_empty());
}

#[test]
fn ci_rejects_unknown_keys() {
    let s = format!("{SAMPLE}\n[ci]\nenabled = true\nenabled_typo = true\n");
    assert!(matches!(
        Config::from_toml_str(&s),
        Err(ConfigError::Parse(_))
    ));
}

#[test]
fn deploy_rejects_a_zero_timeout_and_unknown_keys() {
    let zero = format!("{SAMPLE}\n[deploy]\ncommand = [\"x\"]\ntimeout_secs = 0\n");
    assert!(matches!(
        Config::from_toml_str(&zero),
        Err(ConfigError::ZeroDeployTimeout)
    ));
    let unknown = format!("{SAMPLE}\n[deploy]\ntimeout_typo = 30\n");
    assert!(matches!(
        Config::from_toml_str(&unknown),
        Err(ConfigError::Parse(_))
    ));
}

#[test]
fn backlog_defaults_to_disabled_no_label_and_oldest() {
    let cfg = Config::from_toml_str(SAMPLE).expect("parse");
    assert!(!cfg.backlog.enabled());
    assert_eq!(cfg.backlog.label(), None);
    assert_eq!(cfg.backlog.order(), BacklogOrder::Oldest);
}

#[test]
fn backlog_parses_enabled_label_and_milestone_order() {
    let s =
        format!("{SAMPLE}\n[backlog]\nenabled = true\nlabel = \"ready\"\norder = \"milestone\"\n");
    let cfg = Config::from_toml_str(&s).expect("parse");
    assert!(cfg.backlog.enabled());
    assert_eq!(cfg.backlog.label(), Some("ready"));
    assert_eq!(cfg.backlog.order(), BacklogOrder::Milestone);
}

#[test]
fn backlog_parses_newest_order() {
    let s = format!("{SAMPLE}\n[backlog]\norder = \"newest\"\n");
    let cfg = Config::from_toml_str(&s).expect("parse");
    assert_eq!(cfg.backlog.order(), BacklogOrder::Newest);
}

#[test]
fn backlog_rejects_an_unknown_order() {
    let s = format!("{SAMPLE}\n[backlog]\norder = \"random\"\n");
    match Config::from_toml_str(&s) {
        Err(ConfigError::Parse(e)) => assert!(e.to_string().contains("random"), "{e}"),
        other => panic!("expected Parse, got {other:?}"),
    }
}

#[test]
fn backlog_rejects_unknown_keys() {
    let s = format!("{SAMPLE}\n[backlog]\nshuffle = true\n");
    match Config::from_toml_str(&s) {
        Err(ConfigError::Parse(e)) => assert!(e.to_string().contains("shuffle"), "{e}"),
        other => panic!("expected Parse, got {other:?}"),
    }
}
