use fabricate_core::config::{
    BacklogOrder, Config, ConfigError, DeployTarget, LaneConfig, MergeMethod,
};
use fabricate_core::qa::{QaBrowser, QaCheck, QaConfigMode, QaReporter, QaSlots, QaTarget};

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

#[test]
fn legacy_config_loads_with_default_qa_and_deploy_targets() {
    let cfg = Config::from_toml_str(SAMPLE).expect("parse");
    assert!(!cfg.qa.enabled);
    assert_eq!(cfg.qa.mode, QaConfigMode::Full);
    assert_eq!(cfg.qa.slots, QaSlots::Auto);
    assert_eq!(cfg.qa.reserve_land_slots(), 1);
    assert_eq!(cfg.qa.fuzz_runs(), 2000);
    assert!(cfg.deploy.targets.is_empty());
}

#[test]
fn parses_full_additive_qa_deploy_and_reporters_schema() {
    let s = format!(
        "{SAMPLE}\n\
         [qa]\n\
         enabled = true\n\
         mode = \"full\"\n\
         slots = 4\n\
         background = [\"ci\", \"fuzz\"]\n\
         reserve_land_slots = 2\n\
         fuzz_runs = 5000\n\
         \n\
         [[qa.targets]]\n\
         name = \"linux-x86_64\"\n\
         \n\
         [[qa.checks]]\n\
         name = \"unit\"\n\
         command = [\"cargo\", \"test\"]\n\
         \n\
         [[qa.browser]]\n\
         name = \"ui\"\n\
         command = [\"playwright\", \"test\"]\n\
         \n\
         [[qa.reporters]]\n\
         kind = \"webhook\"\n\
         url_env = \"FABRICATE_QA_WEBHOOK_URL\"\n\
         \n\
         [[qa.reporters]]\n\
         kind = \"console\"\n\
         \n\
         [[deploy.targets]]\n\
         name = \"prod\"\n\
         adapter = \"local\"\n"
    );
    let cfg = Config::from_toml_str(&s).expect("parse");
    assert!(cfg.qa.enabled);
    assert_eq!(cfg.qa.mode, QaConfigMode::Full);
    assert_eq!(cfg.qa.slots, QaSlots::Fixed(4));
    assert_eq!(cfg.qa.background, vec!["ci".to_owned(), "fuzz".to_owned()]);
    assert_eq!(cfg.qa.reserve_land_slots, Some(2));
    assert_eq!(cfg.qa.reserve_land_slots(), 2);
    assert_eq!(cfg.qa.fuzz_runs, Some(5000));
    assert_eq!(cfg.qa.fuzz_runs(), 5000);
    assert_eq!(
        cfg.qa.targets,
        vec![QaTarget {
            name: "linux-x86_64".to_owned()
        }]
    );
    assert_eq!(
        cfg.qa.checks,
        vec![QaCheck {
            name: "unit".to_owned(),
            command: vec!["cargo".to_owned(), "test".to_owned()],
        }]
    );
    assert_eq!(
        cfg.qa.browser,
        vec![QaBrowser {
            name: "ui".to_owned(),
            command: vec!["playwright".to_owned(), "test".to_owned()],
        }]
    );
    assert_eq!(
        cfg.qa.reporters,
        vec![
            QaReporter {
                kind: "webhook".to_owned(),
                url_env: Some("FABRICATE_QA_WEBHOOK_URL".to_owned()),
            },
            QaReporter {
                kind: "console".to_owned(),
                url_env: None,
            },
        ]
    );
    assert_eq!(
        cfg.deploy.targets,
        vec![DeployTarget {
            name: "prod".to_owned(),
            adapter: "local".to_owned(),
        }]
    );
}

#[test]
fn rejects_unknown_qa_background_job_and_unknown_target_adapter() {
    // `[qa].background` is checked against `KNOWN_JOBS`.
    let bad = format!("{SAMPLE}\n[qa]\nbackground = [\"nope\"]\n");
    match Config::from_toml_str(&bad) {
        Err(ConfigError::Qa(msg)) => assert!(msg.contains("nope"), "{msg}"),
        other => panic!("expected Qa, got {other:?}"),
    }

    // `[[deploy.targets]]` adapters are checked against
    // `KNOWN_TARGET_ADAPTERS`.
    let bad =
        format!("{SAMPLE}\n[[deploy.targets]]\nname = \"prod\"\nadapter = \"carrier-pigeon\"\n");
    match Config::from_toml_str(&bad) {
        Err(ConfigError::Qa(msg)) => assert!(msg.contains("carrier-pigeon"), "{msg}"),
        other => panic!("expected Qa, got {other:?}"),
    }

    // `slots = 0` is `QaSlots::Fixed(0)`.
    let bad = format!("{SAMPLE}\n[qa]\nslots = 0\n");
    match Config::from_toml_str(&bad) {
        Err(ConfigError::Qa(msg)) => assert!(msg.contains("slots"), "{msg}"),
        other => panic!("expected Qa, got {other:?}"),
    }

    // Duplicate names in `[[qa.targets]]`, `[[qa.checks]]` and
    // `[[qa.browser]]`.
    let dup_targets =
        format!("{SAMPLE}\n[[qa.targets]]\nname = \"dup\"\n\n[[qa.targets]]\nname = \"dup\"\n");
    let dup_checks = format!(
        "{SAMPLE}\n[[qa.checks]]\nname = \"dup\"\ncommand = [\"x\"]\n\n[[qa.checks]]\nname = \"dup\"\ncommand = [\"x\"]\n"
    );
    let dup_browser = format!(
        "{SAMPLE}\n[[qa.browser]]\nname = \"dup\"\ncommand = [\"x\"]\n\n[[qa.browser]]\nname = \"dup\"\ncommand = [\"x\"]\n"
    );
    for bad in [dup_targets, dup_checks, dup_browser] {
        match Config::from_toml_str(&bad) {
            Err(ConfigError::Qa(msg)) => assert!(msg.contains("dup"), "{msg}"),
            other => panic!("expected Qa, got {other:?}"),
        }
    }

    // Empty names in the same three sections.
    let empty_targets = format!("{SAMPLE}\n[[qa.targets]]\nname = \"\"\n");
    let empty_checks = format!("{SAMPLE}\n[[qa.checks]]\nname = \"\"\ncommand = [\"x\"]\n");
    let empty_browser = format!("{SAMPLE}\n[[qa.browser]]\nname = \"\"\ncommand = [\"x\"]\n");
    for bad in [empty_targets, empty_checks, empty_browser] {
        assert!(matches!(
            Config::from_toml_str(&bad),
            Err(ConfigError::Qa(_))
        ));
    }

    // Empty `command` in `[[qa.checks]]` and `[[qa.browser]]`.
    let no_check_command = format!("{SAMPLE}\n[[qa.checks]]\nname = \"a\"\ncommand = []\n");
    let no_browser_command = format!("{SAMPLE}\n[[qa.browser]]\nname = \"a\"\ncommand = []\n");
    for bad in [no_check_command, no_browser_command] {
        assert!(matches!(
            Config::from_toml_str(&bad),
            Err(ConfigError::Qa(_))
        ));
    }

    // A `kind = "webhook"` reporter needs a non-blank `url_env`.
    let no_url_env = format!("{SAMPLE}\n[[qa.reporters]]\nkind = \"webhook\"\n");
    let blank_url_env =
        format!("{SAMPLE}\n[[qa.reporters]]\nkind = \"webhook\"\nurl_env = \"   \"\n");
    for bad in [no_url_env, blank_url_env] {
        assert!(matches!(
            Config::from_toml_str(&bad),
            Err(ConfigError::Qa(_))
        ));
    }
}
