//! Flow scenario S31c: the MCP server's project-aware tools.
//! `fabricated --config A mcp` with `FABRICATE_PROJECTS` at a registry
//! listing beta: `list_projects` shows the registry, and `get_config`,
//! `project_status` and `code_graph` take an optional `project` and run
//! against the named project's config instead of the server's own.

mod common;

use std::path::PathBuf;

use common::*;

const CONFIG_A: &str = r#"
[factory]
name = "alpha"
state_root = "state"
"#;

const CONFIG_B: &str = r#"
[factory]
name = "beta-factory"
state_root = "state"

[repo]
forge = "github"
owner = "o"
name = "b"
checkout = "checkout"
"#;

/// A tempdir holding config A (no repo), config B (a different factory
/// name and a repo checkout) and the registry at `registry` listing B as
/// `beta`, selected.
fn rig() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("A");
    let b = dir.path().join("B");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    let cfg_a = a.join("fabricate.toml");
    let cfg_b = b.join("fabricate.toml");
    std::fs::write(&cfg_a, CONFIG_A).unwrap();
    std::fs::write(&cfg_b, CONFIG_B).unwrap();
    rust_workspace(&b);
    let registry = dir.path().join("projects.toml");
    std::fs::write(
        &registry,
        format!(
            "selected = \"beta\"\n\n[[projects]]\nname = \"beta\"\nconfig = \"{}\"\n",
            cfg_b.display()
        ),
    )
    .unwrap();
    (dir, cfg_a, cfg_b, registry)
}

/// The parsed JSON of one tools/call result's text.
fn text(lines: &[serde_json::Value], i: usize) -> serde_json::Value {
    json(lines[i]["result"]["content"][0]["text"].as_str().unwrap())
}

#[test]
fn f_mcp_list_projects_shows_the_registry() {
    let (_dir, cfg_a, cfg_b, registry) = rig();
    let lines = mcp(
        &cfg_a,
        &[("FABRICATE_PROJECTS", &registry)],
        &[r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_projects"}}"#],
    );
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["result"]["isError"], false);
    let v = text(&lines, 0);
    assert_eq!(v["selected"], "beta");
    let projects = v["projects"].as_array().expect("a projects array");
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0]["name"], "beta");
    assert_eq!(projects[0]["config"], cfg_b.to_string_lossy().to_string());
    assert_eq!(projects[0]["selected"], true);
    assert_eq!(projects[0]["exists"], true);
    assert_eq!(v["counts"]["total"], 1);
}

#[test]
fn f_mcp_get_config_project_argument() {
    let (_dir, cfg_a, _cfg_b, registry) = rig();
    let lines = mcp(
        &cfg_a,
        &[("FABRICATE_PROJECTS", &registry)],
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_config","arguments":{"project":"beta"}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_config"}}"#,
        ],
    );
    assert_eq!(lines.len(), 2);

    // With project beta: beta's factory name, not the server's own.
    assert_eq!(lines[0]["result"]["isError"], false);
    assert_eq!(text(&lines, 0)["factory"]["name"], "beta-factory");

    // Without: exactly the server's own config, as `fabricated config`
    // prints it.
    assert_eq!(lines[1]["result"]["isError"], false);
    assert_eq!(text(&lines, 1)["factory"]["name"], "alpha");
    assert_eq!(text(&lines, 1), json(&run(&cfg_a, &["config"])));
}

#[test]
fn f_mcp_project_status_and_code_graph_project_argument() {
    let (_dir, cfg_a, _cfg_b, registry) = rig();
    let lines = mcp(
        &cfg_a,
        &[("FABRICATE_PROJECTS", &registry)],
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"project_status","arguments":{"project":"beta"}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"code_graph","arguments":{"project":"beta"}}}"#,
        ],
    );
    assert_eq!(lines.len(), 2);

    // project_status of beta: beta's factory name.
    assert_eq!(lines[0]["result"]["isError"], false);
    assert_eq!(text(&lines, 0)["factory"], "beta-factory");

    // code_graph of beta's checkout: the workspace crates. A has no repo
    // at all, so this proves the named project's config was used.
    assert_eq!(lines[1]["result"]["isError"], false);
    let g = text(&lines, 1);
    assert_eq!(g["ok"], true);
    let ids: Vec<&str> = g["nodes"]
        .as_array()
        .expect("a nodes array")
        .iter()
        .map(|n| n["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"alpha"), "{ids:?}");
    assert!(ids.contains(&"beta"), "{ids:?}");
}

#[test]
fn f_mcp_unknown_project_is_a_tool_error() {
    let (_dir, cfg_a, _cfg_b, registry) = rig();
    let lines = mcp(
        &cfg_a,
        &[("FABRICATE_PROJECTS", &registry)],
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_config","arguments":{"project":"nope"}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"project_status","arguments":{"project":"nope"}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"code_graph","arguments":{"project":"nope"}}}"#,
        ],
    );
    assert_eq!(lines.len(), 3);
    for l in &lines {
        assert_eq!(l["result"]["isError"], true);
        assert!(
            l["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("unknown project"),
            "{l:?}"
        );
    }
}

#[test]
fn f_mcp_project_must_be_a_string() {
    let (_dir, cfg_a, _cfg_b, registry) = rig();
    let lines = mcp(
        &cfg_a,
        &[("FABRICATE_PROJECTS", &registry)],
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_config","arguments":{"project":42}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"project_status","arguments":{"project":42}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"code_graph","arguments":{"project":42}}}"#,
        ],
    );
    assert_eq!(lines.len(), 3);
    for l in &lines {
        assert_eq!(l["error"]["code"], -32602);
        assert!(l["error"]["message"].as_str().unwrap().contains("project"));
    }
}
