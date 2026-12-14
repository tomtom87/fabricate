//! The config view (s22): the factory's configuration as one read-only
//! JSON object, effective values, no secret values.

use fabricate_core::config::Config;
use fabricate_core::config_view;
use serde_json::{json, Value};

fn view(toml: &str) -> Value {
    let cfg = Config::from_toml_str(toml).expect("the config parses");
    config_view::config_view(&cfg)
}

#[test]
fn minimal_config_has_every_key_with_effective_defaults() {
    let v = view("[factory]\nname = \"f\"\nstate_root = \"state\"\n");

    for k in [
        "factory",
        "repo",
        "paths",
        "workers",
        "coders",
        "ci",
        "system1",
        "specs",
        "webhook",
        "plant_manager",
        "secrets",
    ] {
        assert!(v.get(k).is_some(), "missing top-level key `{k}`");
    }

    assert_eq!(v["factory"], json!({ "name": "f", "state_root": "state" }));
    assert!(v["repo"].is_null());
    assert_eq!(
        v["paths"],
        json!({
            "state_root": "state",
            "worktrees_root": "state/worktrees",
            "specs_dir": "specs",
            "plans_dir": "plans"
        })
    );
    assert_eq!(
        v["workers"],
        json!({
            "lanes": [],
            "routes": [],
            "watchdog": { "max_active_secs": 7200, "pending_grace_secs": 300 }
        })
    );
    assert_eq!(
        v["coders"],
        json!({
            "coder": { "command": [], "test": [], "max_attempts": 2 },
            "planner": { "command": [], "max_attempts": 2 },
            "plan_writer": { "command": [], "max_attempts": 2, "author": "plan-writer" },
            "grill": {
                "reviewer": [],
                "reviewer_name": null,
                "max_rounds": 2,
                "max_prompt_tokens": 150000
            }
        })
    );
    assert_eq!(
        v["ci"]["checks"],
        json!([
            {
                "name": "acceptance", "kind": "acceptance", "command": [],
                "report": null, "min_percent": 50, "max_files": 7,
                "max_code_files": 2, "deny": []
            },
            {
                "name": "spec-conformance", "kind": "spec-conformance", "command": [],
                "report": null, "min_percent": 50, "max_files": 7,
                "max_code_files": 2, "deny": []
            },
            {
                "name": "blast-radius", "kind": "blast-radius", "command": [],
                "report": null, "min_percent": 50, "max_files": 7,
                "max_code_files": 2, "deny": []
            }
        ])
    );
    assert_eq!(v["ci"]["max_failures"], 2);
    assert!(v["ci"]["base"].is_null());
    assert_eq!(
        v["ci"]["readiness"],
        json!({
            "require_ready": true, "require_lint": true, "language": null,
            "build": [], "test": [], "lint": [], "smoke": [],
            "max_probes": 3, "min_caught_percent": 50
        })
    );
    assert_eq!(
        v["ci"]["hooks"],
        json!({ "briefing": [], "end_of_task": [] })
    );
    assert_eq!(
        v["ci"]["merge"],
        json!({
            "remote": "origin", "base": "main", "token_configured": false,
            "author_name": null, "author_email": null
        })
    );
    assert_eq!(
        v["system1"],
        json!({
            "adapter": "rules", "command": [], "hold_paths": [],
            "hold_over_lines": 400, "on_error_fails": false
        })
    );
    assert_eq!(
        v["specs"],
        json!({
            "limits": {
                "max_code_files": 2, "max_listed_files": 7,
                "max_wiring_code_files": 1, "max_wiring_listed_files": 3
            }
        })
    );
    assert_eq!(
        v["webhook"],
        json!({
            "listen": "127.0.0.1:8787", "path": "/webhook",
            "read_timeout_ms": 30000, "seen_limit": 1000,
            "secret_configured": false
        })
    );
    assert_eq!(
        v["plant_manager"],
        json!({ "post_decisions": false, "template": null })
    );
    assert_eq!(v["secrets"], json!({ "count": 0 }));
}

#[test]
fn full_config_shows_every_section() {
    let toml = r#"
[factory]
name = "full"
state_root = "/srv/f"

[repo]
forge = "github"
owner = "acme"
name = "plant"
checkout = "src/plant"

[worktrees]
root = "/srv/wt"

[specs]
dir = "specz"
plans_dir = "planz"
max_code_files = 3

[[lanes]]
name = "coder"
slots = 2
stage = "code"

[[lanes]]
name = "gate"
slots = 1
stage = "gate"

[[routes]]
kind = "code.done"
lane = "gate"

[watchdog]
max_active_secs = 600
pending_grace_secs = 60

[coder]
command = ["coder-cli", "--fast"]
test = ["cargo", "test", "--test", "{stem}", "{test}"]
max_attempts = 4

[planner]
command = ["planner-cli"]
max_attempts = 3

[plan_writer]
command = ["pw-cli"]
max_attempts = 3
author = "pw"

[grill]
reviewer = ["reviewer-cli"]
reviewer_name = "grill-bot"
max_rounds = 5
max_prompt_tokens = 90000

[[gates.checks]]
name = "unit"
kind = "command"
command = ["cargo", "test"]
min_percent = 60
max_files = 8
max_code_files = 4
deny = ["docs/"]

[[gates.checks]]
name = "cov"
kind = "coverage"
command = ["cov-tool"]
report = "lcov.info"
min_percent = 75

[gates]
max_failures = 5
base = "develop"

[readiness]
require_ready = false
require_lint = false
language = "rust"
build = ["cargo", "build"]
test = ["cargo", "test"]
lint = ["cargo", "clippy"]
smoke = [["app", "--help"]]
max_probes = 5
min_caught_percent = 80

[hooks]
briefing = [["a", "b"], ["c"]]
end_of_task = [["d"]]

[merge]
remote = "upstream"
base = "mainline"
token = "forge_token"
author_name = "Bot"
author_email = "bot@x"

[system1]
adapter = "command"
command = ["s1", "--strict"]
hold_paths = ["secrets/"]
hold_over_lines = 100
on_error = "fail"

[webhook]
listen = "127.0.0.1:9999"
path = "/hook"
seen_limit = 42
read_timeout_ms = 1234
secret = "whsec"

[plant_manager]
post_decisions = true
template = "brief.md"

[secrets.forge_token]
env = "FORGE_TOKEN"

[secrets.whsec]
file = "/run/secrets/whsec"
"#;
    let v = view(toml);

    assert_eq!(
        v["factory"],
        json!({ "name": "full", "state_root": "/srv/f" })
    );
    assert_eq!(
        v["repo"],
        json!({
            "forge": "github", "owner": "acme", "name": "plant",
            "full_name": "acme/plant", "checkout": "src/plant"
        })
    );
    assert_eq!(
        v["paths"],
        json!({
            "state_root": "/srv/f", "worktrees_root": "/srv/wt",
            "specs_dir": "specz", "plans_dir": "planz"
        })
    );
    assert_eq!(
        v["workers"],
        json!({
            "lanes": [
                { "name": "coder", "slots": 2, "stage": "code" },
                { "name": "gate", "slots": 1, "stage": "gate" }
            ],
            "routes": [{ "kind": "code.done", "lane": "gate" }],
            "watchdog": { "max_active_secs": 600, "pending_grace_secs": 60 }
        })
    );
    assert_eq!(
        v["coders"],
        json!({
            "coder": {
                "command": ["coder-cli", "--fast"],
                "test": ["cargo", "test", "--test", "{stem}", "{test}"],
                "max_attempts": 4
            },
            "planner": { "command": ["planner-cli"], "max_attempts": 3 },
            "plan_writer": { "command": ["pw-cli"], "max_attempts": 3, "author": "pw" },
            "grill": {
                "reviewer": ["reviewer-cli"],
                "reviewer_name": "grill-bot",
                "max_rounds": 5,
                "max_prompt_tokens": 90000
            }
        })
    );
    assert_eq!(
        v["ci"]["checks"],
        json!([
            {
                "name": "unit", "kind": "command",
                "command": ["cargo", "test"], "report": null,
                "min_percent": 60, "max_files": 8, "max_code_files": 4,
                "deny": ["docs/"]
            },
            {
                "name": "cov", "kind": "coverage",
                "command": ["cov-tool"], "report": "lcov.info",
                "min_percent": 75, "max_files": 7, "max_code_files": 2,
                "deny": []
            }
        ])
    );
    assert_eq!(v["ci"]["max_failures"], 5);
    assert_eq!(v["ci"]["base"], "develop");
    assert_eq!(
        v["ci"]["readiness"],
        json!({
            "require_ready": false, "require_lint": false, "language": "rust",
            "build": ["cargo", "build"], "test": ["cargo", "test"],
            "lint": ["cargo", "clippy"], "smoke": [["app", "--help"]],
            "max_probes": 5, "min_caught_percent": 80
        })
    );
    assert_eq!(
        v["ci"]["hooks"],
        json!({ "briefing": [["a", "b"], ["c"]], "end_of_task": [["d"]] })
    );
    assert_eq!(
        v["ci"]["merge"],
        json!({
            "remote": "upstream", "base": "mainline", "token_configured": true,
            "author_name": "Bot", "author_email": "bot@x"
        })
    );
    assert_eq!(
        v["system1"],
        json!({
            "adapter": "command", "command": ["s1", "--strict"],
            "hold_paths": ["secrets/"], "hold_over_lines": 100,
            "on_error_fails": true
        })
    );
    assert_eq!(
        v["specs"],
        json!({
            "limits": {
                "max_code_files": 3, "max_listed_files": 7,
                "max_wiring_code_files": 1, "max_wiring_listed_files": 3
            }
        })
    );
    assert_eq!(
        v["webhook"],
        json!({
            "listen": "127.0.0.1:9999", "path": "/hook",
            "read_timeout_ms": 1234, "seen_limit": 42,
            "secret_configured": true
        })
    );
    assert_eq!(
        v["plant_manager"],
        json!({ "post_decisions": true, "template": "brief.md" })
    );
    assert_eq!(v["secrets"], json!({ "count": 2 }));
}

#[test]
fn the_view_has_a_plugins_array() {
    // Empty when no plugins are configured.
    let v = view("[factory]\nname = \"f\"\nstate_root = \"state\"\n");
    assert_eq!(v["plugins"], json!([]));

    // Populated: the same item shape list_plugins uses.
    let toml = "[factory]\nname = \"f\"\nstate_root = \"state\"\n\n\
                [[plugins]]\nname = \"a\"\nkind = \"npm\"\nsource = \"x\"\nversion = \"1.0\"\nenabled = false\n\
                [[plugins]]\nname = \"b\"\nkind = \"github\"\nsource = \"owner/repo\"\n";
    let v = view(toml);
    assert_eq!(
        v["plugins"],
        json!([
            {
                "name": "a", "kind": "npm", "source": "x",
                "version": "1.0", "enabled": false
            },
            {
                "name": "b", "kind": "github", "source": "owner/repo",
                "version": null, "enabled": true
            }
        ])
    );

    // No other top-level key changed: every one is still there.
    for k in [
        "factory",
        "repo",
        "paths",
        "workers",
        "coders",
        "ci",
        "system1",
        "specs",
        "webhook",
        "plant_manager",
        "secrets",
    ] {
        assert!(v.get(k).is_some(), "missing top-level key `{k}`");
    }
}

#[test]
fn config_view_never_leaks_secret_values() {
    let toml = r#"
[factory]
name = "leak"
state_root = "state"

[webhook]
secret = "hook"

[merge]
token = "tok"

[secrets.hook]
env = "SUPERSECRET_ENV_MARKER"

[secrets.tok]
file = "/tmp/SUPERSECRET_FILE_MARKER"
"#;
    let v = view(toml);
    let s = v.to_string();
    assert!(!s.contains("SUPERSECRET_ENV_MARKER"), "{s}");
    assert!(!s.contains("SUPERSECRET_FILE_MARKER"), "{s}");

    // The entry names do not appear as keys or values under webhook,
    // ci.merge or secrets.
    for obj in [&v["webhook"], &v["ci"]["merge"], &v["secrets"]] {
        let m = obj.as_object().expect("an object");
        for n in ["hook", "tok"] {
            assert!(!m.contains_key(n), "`{n}` must not be a key");
            assert!(
                !m.values().any(|x| x.as_str() == Some(n)),
                "`{n}` must not be a value"
            );
        }
    }
    assert_eq!(v["webhook"]["secret_configured"], true);
    assert_eq!(v["ci"]["merge"]["token_configured"], true);
    assert_eq!(v["secrets"]["count"], 2);

    // With neither set, both flags are false.
    let v = view("[factory]\nname = \"f\"\nstate_root = \"state\"\n");
    assert_eq!(v["webhook"]["secret_configured"], false);
    assert_eq!(v["ci"]["merge"]["token_configured"], false);
}
