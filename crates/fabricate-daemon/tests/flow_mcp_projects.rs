//! Flow scenario S31c: the MCP server's project-aware tools.
//! `fabricated --config A mcp` with `FABRICATE_PROJECTS` at a registry
//! listing beta: `list_projects` shows the registry, and `get_config`,
//! `project_status` and `code_graph` take an optional `project` and run
//! against the named project's config instead of the server's own.

mod common;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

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

/// The parsed JSON of one resources/read result's text.
fn rtext(lines: &[serde_json::Value], i: usize) -> serde_json::Value {
    json(lines[i]["result"]["contents"][0]["text"].as_str().unwrap())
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
fn f_mcp_list_projects_include_status() {
    let (dir, cfg_a, cfg_b, registry) = rig();
    // A second project, "gamma", whose config is deleted after the
    // registry lists it.
    let g = dir.path().join("G");
    std::fs::create_dir_all(&g).unwrap();
    let cfg_g = g.join("fabricate.toml");
    std::fs::write(&cfg_g, CONFIG_B).unwrap();
    rust_workspace(&g);
    std::fs::write(
        &registry,
        format!(
            "selected = \"beta\"\n\n[[projects]]\nname = \"beta\"\nconfig = \"{}\"\n\n[[projects]]\nname = \"gamma\"\nconfig = \"{}\"\n",
            cfg_b.display(),
            cfg_g.display(),
        ),
    )
    .unwrap();
    std::fs::remove_file(&cfg_g).unwrap();
    let lines = mcp(
        &cfg_a,
        &[("FABRICATE_PROJECTS", &registry)],
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_projects","arguments":{}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_projects","arguments":{"include_status":false}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_projects","arguments":{"include_status":true}}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"list_projects","arguments":{"include_status":"yes"}}}"#,
        ],
    );
    assert_eq!(lines.len(), 4);

    // (a) Without the flag, and with it false: the plain list, no
    // "status" key on any entry.
    for i in [0, 1] {
        assert_eq!(lines[i]["result"]["isError"], false);
        let v = text(&lines, i);
        let projects = v["projects"].as_array().expect("a projects array");
        assert!(projects[0].get("status").is_none(), "{v:?}");
        assert!(projects[1].get("status").is_none(), "{v:?}");
    }

    // (b) With the flag: the healthy entry gains its compact status and
    // no "error" key.
    assert_eq!(lines[2]["result"]["isError"], false);
    let v = text(&lines, 2);
    let projects = v["projects"].as_array().expect("a projects array");
    assert_eq!(projects[0]["name"], "beta");
    assert_eq!(projects[0]["status"]["factory"], "beta-factory");
    assert_eq!(projects[0]["status"]["tickets"]["total"], 0);
    assert_eq!(projects[0]["status"]["stages"], serde_json::json!({}));
    assert_eq!(projects[0]["status"]["overdue"], serde_json::json!([]));
    assert!(projects[0]["status"]["coverage_percent"].is_null());
    assert!(projects[0].get("error").is_none(), "{v:?}");

    // (c) The deleted config: status null and the reason, the call still
    // succeeds, and the count covers both entries.
    assert_eq!(v["counts"]["total"], 2);
    assert_eq!(projects[1]["name"], "gamma");
    assert!(projects[1]["status"].is_null());
    assert_eq!(projects[1]["error"]["reason"], "config_unloadable");

    // (d) A non-boolean include_status is a -32602, like other bad types.
    assert_eq!(lines[3]["error"]["code"], -32602);
    assert!(lines[3]["error"]["message"]
        .as_str()
        .unwrap()
        .contains("include_status"));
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

    // With project beta: beta's factory name, not the server's own, and
    // a successful result carries no `data`.
    assert_eq!(lines[0]["result"]["isError"], false);
    assert_eq!(text(&lines, 0)["factory"]["name"], "beta-factory");
    assert!(lines[0]["result"].get("data").is_none(), "{:?}", lines[0]);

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
fn f_mcp_resources_project_query() {
    let (_dir, cfg_a, _cfg_b, registry) = rig();
    let lines = mcp(
        &cfg_a,
        &[("FABRICATE_PROJECTS", &registry)],
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"resources/read","params":{"uri":"fabricate://config?project=beta"}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"resources/read","params":{"uri":"fabricate://config"}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"resources/read","params":{"uri":"fabricate://project?project=beta"}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"resources/read","params":{"uri":"fabricate://graph?project=beta"}}"#,
            r#"{"jsonrpc":"2.0","id":5,"method":"resources/read","params":{"uri":"fabricate://state?project=nope"}}"#,
            r#"{"jsonrpc":"2.0","id":6,"method":"resources/read","params":{"uri":"fabricate://metrics?project=beta"}}"#,
        ],
    );
    assert_eq!(lines.len(), 6);

    // config?project=beta: the uri echoes the query, the text is beta's config.
    assert_eq!(
        lines[0]["result"]["contents"][0]["uri"],
        "fabricate://config?project=beta"
    );
    assert_eq!(rtext(&lines, 0)["factory"]["name"], "beta-factory");

    // config, no query: the server's own config.
    assert_eq!(
        lines[1]["result"]["contents"][0]["uri"],
        "fabricate://config"
    );
    assert_eq!(rtext(&lines, 1)["factory"]["name"], "alpha");

    // project?project=beta: beta's status.
    assert_eq!(rtext(&lines, 2)["factory"], "beta-factory");

    // graph?project=beta: beta's checkout workspace crates. A has no repo
    // at all, so this proves the named project's config was used.
    let g = rtext(&lines, 3);
    assert_eq!(g["ok"], true);
    let ids: Vec<&str> = g["nodes"]
        .as_array()
        .expect("a nodes array")
        .iter()
        .map(|n| n["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"alpha"), "{ids:?}");
    assert!(ids.contains(&"beta"), "{ids:?}");

    // state?project=nope: an unknown project is a -32602 carrying the uri.
    assert_eq!(lines[4]["error"]["code"], -32602);
    assert_eq!(
        lines[4]["error"]["data"]["uri"],
        "fabricate://state?project=nope"
    );

    // metrics?project=beta: a result echoing the queried uri, no error.
    assert!(lines[5].get("error").is_none(), "{:?}", lines[5]);
    assert_eq!(
        lines[5]["result"]["contents"][0]["uri"],
        "fabricate://metrics?project=beta"
    );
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
        assert_eq!(l["result"]["data"]["reason"], "unknown_project");
        assert_eq!(l["result"]["data"]["project"], "nope");
    }
}

#[test]
fn f_mcp_broken_project_config_is_a_tool_error_with_data() {
    let (dir, cfg_a, cfg_b, registry) = rig();
    // Re-register the registry with a second project, "broken", whose
    // config path is a missing file.
    let broken_cfg = dir.path().join("missing/fabricate.toml");
    assert!(!broken_cfg.exists());
    std::fs::write(
        &registry,
        format!(
            "selected = \"beta\"\n\n[[projects]]\nname = \"beta\"\nconfig = \"{}\"\n\n[[projects]]\nname = \"broken\"\nconfig = \"{}\"\n",
            cfg_b.display(),
            broken_cfg.display(),
        ),
    )
    .unwrap();
    let lines = mcp(
        &cfg_a,
        &[("FABRICATE_PROJECTS", &registry)],
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_config","arguments":{"project":"broken"}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"project_status","arguments":{"project":"broken"}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"code_graph","arguments":{"project":"broken"}}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"resources/read","params":{"uri":"fabricate://state?project=broken"}}"#,
        ],
    );
    assert_eq!(lines.len(), 4);

    // The three project-aware tools: tool errors carrying the reason.
    for l in &lines[..3] {
        assert_eq!(l["result"]["isError"], true, "{l:?}");
        assert_eq!(l["result"]["data"]["reason"], "config_unloadable");
        assert_eq!(l["result"]["data"]["project"], "broken");
    }

    // The resource read: a -32602 carrying uri, reason and project.
    assert_eq!(lines[3]["error"]["code"], -32602);
    assert_eq!(lines[3]["error"]["data"]["reason"], "config_unloadable");
    assert_eq!(lines[3]["error"]["data"]["project"], "broken");
    assert_eq!(
        lines[3]["error"]["data"]["uri"],
        "fabricate://state?project=broken"
    );
}

#[test]
fn f_mcp_unreadable_registry_is_a_distinct_reason() {
    let (_dir, cfg_a, _cfg_b, registry) = rig();
    // The registry file itself no longer parses: a distinct reason, not
    // config_unloadable.
    std::fs::write(&registry, "selected = [").unwrap();
    let lines = mcp(
        &cfg_a,
        &[("FABRICATE_PROJECTS", &registry)],
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_config","arguments":{"project":"beta"}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"project_status","arguments":{"project":"beta"}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"code_graph","arguments":{"project":"beta"}}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"resources/read","params":{"uri":"fabricate://state?project=beta"}}"#,
            r#"{"jsonrpc":"2.0","id":5,"method":"resources/read","params":{"uri":"fabricate://config?project=beta"}}"#,
        ],
    );
    assert_eq!(lines.len(), 5);

    // The three project-aware tools: tool errors carrying the reason.
    for l in &lines[..3] {
        assert_eq!(l["result"]["isError"], true, "{l:?}");
        assert_eq!(l["result"]["data"]["reason"], "registry_unreadable");
        assert_eq!(l["result"]["data"]["project"], "beta");
    }

    // The resource reads: -32602 carrying uri, reason and project.
    assert_eq!(lines[3]["error"]["code"], -32602);
    assert_eq!(lines[3]["error"]["data"]["reason"], "registry_unreadable");
    assert_eq!(lines[3]["error"]["data"]["project"], "beta");
    assert_eq!(
        lines[3]["error"]["data"]["uri"],
        "fabricate://state?project=beta"
    );
    assert_eq!(lines[4]["error"]["code"], -32602);
    assert_eq!(lines[4]["error"]["data"]["reason"], "registry_unreadable");
    assert_eq!(lines[4]["error"]["data"]["project"], "beta");
    assert_eq!(
        lines[4]["error"]["data"]["uri"],
        "fabricate://config?project=beta"
    );
}

#[test]
fn f_mcp_registry_path_is_a_directory_is_a_distinct_reason() {
    let (_dir, cfg_a, _cfg_b, registry) = rig();
    // The registry path is a directory: it cannot be read.
    std::fs::remove_file(&registry).unwrap();
    std::fs::create_dir(&registry).unwrap();
    let lines = mcp(
        &cfg_a,
        &[("FABRICATE_PROJECTS", &registry)],
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_config","arguments":{"project":"beta"}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"resources/read","params":{"uri":"fabricate://config?project=beta"}}"#,
        ],
    );
    assert_eq!(lines.len(), 2);

    assert_eq!(lines[0]["result"]["isError"], true, "{:?}", lines[0]);
    assert_eq!(lines[0]["result"]["data"]["reason"], "registry_unreadable");
    assert_eq!(lines[0]["result"]["data"]["project"], "beta");

    assert_eq!(lines[1]["error"]["code"], -32602);
    assert_eq!(lines[1]["error"]["data"]["reason"], "registry_unreadable");
    assert_eq!(lines[1]["error"]["data"]["project"], "beta");
    assert_eq!(
        lines[1]["error"]["data"]["uri"],
        "fabricate://config?project=beta"
    );
}

#[test]
fn f_mcp_resources_percent_encoded_project_query() {
    let (_dir, cfg_a, _cfg_b, registry) = rig();
    let lines = mcp(
        &cfg_a,
        &[("FABRICATE_PROJECTS", &registry)],
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"resources/read","params":{"uri":"fabricate://config?project=%62eta"}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"resources/read","params":{"uri":"fabricate://config?project=beta%2"}}"#,
        ],
    );
    assert_eq!(lines.len(), 2);

    // %62eta decodes to "beta": beta's config.
    assert!(lines[0].get("error").is_none(), "{:?}", lines[0]);
    assert_eq!(rtext(&lines, 0)["factory"]["name"], "beta-factory");

    // "beta%2" is not valid percent-encoding: a -32602 bad_query.
    assert_eq!(lines[1]["error"]["code"], -32602);
    assert_eq!(lines[1]["error"]["data"]["reason"], "bad_query");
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

/// A tempdir holding config A (no repo) and config B, with no registry
/// file at `registry` yet: the project-editing tools start from an empty
/// registry.
fn empty_rig() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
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
    (dir, cfg_a, cfg_b, registry)
}

/// One `tools/call` line for a project-editing tool, with the arguments
/// JSON interpolated.
fn edit_call(id: u32, tool: &str, args: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{tool}","arguments":{args}}}}}"#
    )
}

#[test]
fn f_mcp_add_project_dry_run_leaves_the_registry() {
    let (_dir, cfg_a, cfg_b, registry) = empty_rig();
    let add = edit_call(
        1,
        "add_project",
        &format!(
            r#"{{"name":"beta","config":"{}","dry_run":true}}"#,
            cfg_b.display()
        ),
    );
    let lines = mcp(
        &cfg_a,
        &[("FABRICATE_PROJECTS", &registry)],
        &[add.as_str()],
    );
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["result"]["isError"], false);
    let v = text(&lines, 0);
    assert_eq!(v["ok"], true);
    assert_eq!(v["action"], "added");
    assert_eq!(v["dry_run"], true);
    assert_eq!(v["selected"], "beta", "the first project would be selected");
    assert!(!registry.exists(), "dry_run must not create the registry");
}

#[test]
fn f_mcp_add_project_real_shows_in_list_and_selects_first() {
    let (_dir, cfg_a, cfg_b, registry) = empty_rig();
    let add = edit_call(
        1,
        "add_project",
        &format!(r#"{{"name":"beta","config":"{}"}}"#, cfg_b.display()),
    );
    let lines = mcp(
        &cfg_a,
        &[("FABRICATE_PROJECTS", &registry)],
        &[
            add.as_str(),
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_projects"}}"#,
        ],
    );
    assert_eq!(lines.len(), 2);

    // The add: ok, and the first project added becomes the selected one.
    assert_eq!(lines[0]["result"]["isError"], false);
    let v = text(&lines, 0);
    assert_eq!(v["ok"], true);
    assert_eq!(v["action"], "added");
    assert_eq!(v["selected"], "beta");
    assert_eq!(v["project"]["name"], "beta");
    assert_eq!(v["project"]["config"], cfg_b.to_string_lossy().to_string());

    // The list shows it, selected and existing.
    assert_eq!(lines[1]["result"]["isError"], false);
    let v = text(&lines, 1);
    assert_eq!(v["selected"], "beta");
    assert_eq!(v["counts"]["total"], 1);
    assert_eq!(v["projects"][0]["name"], "beta");
    assert_eq!(v["projects"][0]["selected"], true);
    assert_eq!(v["projects"][0]["exists"], true);
}

#[test]
fn f_mcp_use_project_switches_the_selected() {
    let (_dir, cfg_a, cfg_b, registry) = empty_rig();
    let add_alpha = edit_call(
        1,
        "add_project",
        &format!(r#"{{"name":"alpha","config":"{}"}}"#, cfg_a.display()),
    );
    let add_beta = edit_call(
        2,
        "add_project",
        &format!(r#"{{"name":"beta","config":"{}"}}"#, cfg_b.display()),
    );
    let use_beta = edit_call(3, "use_project", r#"{"name":"beta"}"#);
    let use_alpha = edit_call(5, "use_project", r#"{"name":"alpha"}"#);
    let lines = mcp(
        &cfg_a,
        &[("FABRICATE_PROJECTS", &registry)],
        &[
            add_alpha.as_str(),
            add_beta.as_str(),
            use_beta.as_str(),
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"list_projects"}}"#,
            use_alpha.as_str(),
            r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"list_projects"}}"#,
        ],
    );
    assert_eq!(lines.len(), 6);
    for l in &lines {
        assert_eq!(l["result"]["isError"], false, "{l:?}");
    }
    assert_eq!(text(&lines, 0)["selected"], "alpha", "first add selects");
    assert_eq!(text(&lines, 1)["selected"], "alpha", "second add keeps it");
    assert_eq!(text(&lines, 2)["action"], "selected");
    assert_eq!(text(&lines, 2)["selected"], "beta");
    assert_eq!(text(&lines, 3)["selected"], "beta");
    assert_eq!(text(&lines, 4)["selected"], "alpha");
    assert_eq!(text(&lines, 5)["selected"], "alpha");
}

#[test]
fn f_mcp_remove_project_removes_the_entry() {
    let (_dir, cfg_a, cfg_b, registry) = empty_rig();
    let add_alpha = edit_call(
        1,
        "add_project",
        &format!(r#"{{"name":"alpha","config":"{}"}}"#, cfg_a.display()),
    );
    let add_beta = edit_call(
        2,
        "add_project",
        &format!(r#"{{"name":"beta","config":"{}"}}"#, cfg_b.display()),
    );
    let use_beta = edit_call(3, "use_project", r#"{"name":"beta"}"#);
    let remove_alpha = edit_call(4, "remove_project", r#"{"name":"alpha"}"#);
    let lines = mcp(
        &cfg_a,
        &[("FABRICATE_PROJECTS", &registry)],
        &[
            add_alpha.as_str(),
            add_beta.as_str(),
            use_beta.as_str(),
            remove_alpha.as_str(),
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"list_projects"}}"#,
        ],
    );
    assert_eq!(lines.len(), 5);
    for l in &lines {
        assert_eq!(l["result"]["isError"], false, "{l:?}");
    }
    assert_eq!(text(&lines, 3)["action"], "removed");
    assert_eq!(text(&lines, 3)["project"]["name"], "alpha");
    assert_eq!(text(&lines, 3)["selected"], "beta");
    assert_eq!(text(&lines, 4)["counts"]["total"], 1);
    assert_eq!(text(&lines, 4)["projects"][0]["name"], "beta");
    assert_eq!(text(&lines, 4)["selected"], "beta");
}

#[test]
fn f_mcp_use_and_remove_unknown_project_are_tool_errors() {
    let (_dir, cfg_a, cfg_b, registry) = empty_rig();
    let add_beta = edit_call(
        1,
        "add_project",
        &format!(r#"{{"name":"beta","config":"{}"}}"#, cfg_b.display()),
    );
    let use_nope = edit_call(2, "use_project", r#"{"name":"nope"}"#);
    let remove_nope = edit_call(3, "remove_project", r#"{"name":"nope"}"#);
    let lines = mcp(
        &cfg_a,
        &[("FABRICATE_PROJECTS", &registry)],
        &[add_beta.as_str(), use_nope.as_str(), remove_nope.as_str()],
    );
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["result"]["isError"], false);
    for l in &lines[1..] {
        assert_eq!(l["result"]["isError"], true, "{l:?}");
        assert!(
            l["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("unknown project nope"),
            "{l:?}"
        );
    }
}

#[test]
fn f_mcp_add_project_missing_or_invalid_config_is_a_tool_error() {
    let (dir, cfg_a, _cfg_b, registry) = empty_rig();
    let missing = dir.path().join("nope/fabricate.toml");
    let bad = dir.path().join("bad/fabricate.toml");
    std::fs::create_dir_all(bad.parent().unwrap()).unwrap();
    std::fs::write(&bad, "this is [ not toml").unwrap();

    let add_missing = edit_call(
        1,
        "add_project",
        &format!(r#"{{"name":"a","config":"{}"}}"#, missing.display()),
    );
    let add_bad = edit_call(
        2,
        "add_project",
        &format!(r#"{{"name":"b","config":"{}"}}"#, bad.display()),
    );
    let lines = mcp(
        &cfg_a,
        &[("FABRICATE_PROJECTS", &registry)],
        &[add_missing.as_str(), add_bad.as_str()],
    );
    assert_eq!(lines.len(), 2);
    for l in &lines {
        assert_eq!(l["result"]["isError"], true, "{l:?}");
    }
    assert!(!registry.exists(), "the registry must stay untouched");
}

#[test]
fn f_mcp_add_project_canonicalizes_a_dot_dot_path() {
    let (_dir, cfg_a, cfg_b, registry) = empty_rig();
    // The same file, addressed through a `..` segment.
    let dotted = cfg_b
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("B/../B/fabricate.toml");
    let add = edit_call(
        1,
        "add_project",
        &format!(r#"{{"name":"beta","config":"{}"}}"#, dotted.display()),
    );
    let lines = mcp(
        &cfg_a,
        &[("FABRICATE_PROJECTS", &registry)],
        &[add.as_str()],
    );
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["result"]["isError"], false);
    let v = text(&lines, 0);
    assert_eq!(
        v["project"]["config"],
        cfg_b.to_string_lossy().to_string(),
        "the stored config is canonicalized"
    );
}

#[test]
fn f_mcp_add_project_audits_projects_changed_in_the_project_inbox() {
    let (_dir, cfg_a, cfg_b, registry) = empty_rig();
    let add = edit_call(
        1,
        "add_project",
        &format!(r#"{{"name":"beta","config":"{}"}}"#, cfg_b.display()),
    );
    let lines = mcp(
        &cfg_a,
        &[("FABRICATE_PROJECTS", &registry)],
        &[add.as_str()],
    );
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["result"]["isError"], false);
    let v = text(&lines, 0);
    assert!(v.get("audit_error").is_none(), "{v:?}");

    // The added project's own inbox holds exactly one projects.changed.
    let inbox = fabricate_core::inbox::Inbox::open(&cfg_b.parent().unwrap().join("state"))
        .expect("the project's inbox opens");
    let events = inbox.history().expect("the history loads");
    let changed: Vec<_> = events
        .iter()
        .filter(|e| e.kind == "projects.changed")
        .collect();
    assert_eq!(changed.len(), 1, "exactly one projects.changed event");
    assert_eq!(changed[0].payload["action"], "added");
    assert_eq!(changed[0].payload["name"], "beta");
    assert_eq!(changed[0].payload["selected"], "beta");
}

/// Run `fabricated --all-projects mcp` (no factory config) from `cwd`
/// with `FABRICATE_PROJECTS` set to `registry`, with the given stdin
/// lines, and return the parsed stdout lines. Dropping stdin closes it:
/// the server must exit 0 at EOF. A server that has not finished after
/// 30s is killed, the way `common::mcp` bounds a command that must not
/// block.
fn mcp_all_projects(cwd: &Path, registry: &Path, input: &[&str]) -> Vec<serde_json::Value> {
    let mut cmd = Command::new(BIN);
    cmd.arg("--all-projects");
    cmd.arg("mcp");
    cmd.current_dir(cwd);
    cmd.env("FABRICATE_PROJECTS", registry.as_os_str());
    cmd.stdin(Stdio::piped());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("spawn fabricated --all-projects mcp");
    {
        let mut stdin = child.stdin.take().expect("piped stdin");
        for line in input {
            stdin.write_all(line.as_bytes()).expect("write to stdin");
            stdin.write_all(b"\n").expect("write to stdin");
        }
        stdin.flush().expect("flush stdin");
    }
    let (tx, rx) = mpsc::channel();
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    let out = match rx.recv_timeout(Duration::from_secs(30)) {
        Ok(out) => out.expect("wait for the server"),
        Err(_) => {
            let _ = Command::new("kill").arg("-9").arg(pid.to_string()).status();
            panic!("fabricated --all-projects mcp blocked for 30s");
        }
    };
    assert!(
        out.status.success(),
        "fabricated --all-projects mcp failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .expect("stdout is utf-8")
        .lines()
        .map(json)
        .collect()
}

#[test]
fn f_all_projects_mcp_answers_initialize_and_routes_a_call() {
    let (dir, _cfg_a, _cfg_b, registry) = rig();
    let lines = mcp_all_projects(
        dir.path(),
        &registry,
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_config","arguments":{"project":"beta"}}}"#,
        ],
    );
    assert_eq!(lines.len(), 2);

    // initialize answers as the single-project server does.
    assert_eq!(lines[0]["result"]["serverInfo"]["name"], "fabricate");

    // The call routes to the named registered project's config: there is
    // no server config at all, so only the registry could answer.
    assert_eq!(lines[1]["result"]["isError"], false);
    assert_eq!(text(&lines, 1)["factory"]["name"], "beta-factory");
}
