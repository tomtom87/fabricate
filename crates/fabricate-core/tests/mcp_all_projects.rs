//! The multiplexed MCP server (mcp-all-projects-routing): one server over
//! stdio serving every project in the `FABRICATE_PROJECTS` registry, no
//! factory config of its own. `handle_line_all_projects` and
//! `serve_all_projects` are driven directly; the registry is set through
//! an `EnvGuard` so the tests serialize and never leak.

use std::path::{Path, PathBuf};

use fabricate_core::config::Config;
use fabricate_core::mcp;
use serde_json::{json, Value};

/// Restores `FABRICATE_PROJECTS` when dropped; holding the lock for the
/// guard's life keeps the registry tests from interleaving.
static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct EnvGuard {
    saved: Option<std::ffi::OsString>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl EnvGuard {
    /// Set `FABRICATE_PROJECTS` to `value` for the guard's life.
    fn registry(value: &Path) -> Self {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let saved = std::env::var_os("FABRICATE_PROJECTS");
        std::env::set_var("FABRICATE_PROJECTS", value);
        Self { saved, _lock }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match self.saved.take() {
            Some(v) => std::env::set_var("FABRICATE_PROJECTS", v),
            None => std::env::remove_var("FABRICATE_PROJECTS"),
        }
    }
}

/// A project config at `dir/<name>/fabricate.toml` with factory name
/// `proj-<name>` and state_root `state`.
fn project_config(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name).join("fabricate.toml");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(
        &p,
        format!("[factory]\nname = \"proj-{name}\"\nstate_root = \"state\"\n"),
    )
    .unwrap();
    p
}

/// A registry at `dir/projects.toml` listing the given (name, config)
/// entries.
fn write_registry(dir: &Path, entries: &[(&str, &Path)]) -> PathBuf {
    let mut text = String::new();
    for (name, config) in entries {
        text.push_str(&format!(
            "[[projects]]\nname = \"{name}\"\nconfig = \"{}\"\n\n",
            config.display()
        ));
    }
    let registry = dir.join("projects.toml");
    std::fs::write(&registry, text).unwrap();
    registry
}

/// A status closure that reports the resolved config's factory name, so a
/// test can tell which project the closure was applied to.
fn ok_status() -> impl Fn(&Config) -> Result<Value, String> {
    |cfg: &Config| Ok(json!({ "factory": cfg.factory.name }))
}

/// One JSON-RPC message in, the parsed response (or None) out.
fn rpc(status: mcp::StatusFn, line: &str) -> Option<Value> {
    mcp::handle_line_all_projects(status, line)
        .map(|s| serde_json::from_str(&s).expect("the response is one JSON line"))
}

/// One `tools/call` with an id: always answered, result or error.
fn call(status: mcp::StatusFn, id: &str, name: &str, args: &str) -> Value {
    rpc(
        status,
        &format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{name}","arguments":{args}}}}}"#
        ),
    )
    .expect("a tools/call with an id is always answered")
}

/// The parsed JSON of one tools/call result's text.
fn text(lines: &[Value], i: usize) -> Value {
    serde_json::from_str(lines[i]["result"]["content"][0]["text"].as_str().unwrap())
        .expect("the text is JSON")
}

/// Drive `serve_all_projects` with the given stdin lines and return the
/// parsed stdout lines.
fn serve(status: mcp::StatusFn, input: &[&str]) -> Vec<Value> {
    let input_text: String = input.iter().map(|l| format!("{l}\n")).collect();
    let mut output = Vec::new();
    mcp::serve_all_projects(
        status,
        std::io::BufReader::new(input_text.as_bytes()),
        &mut output,
    )
    .expect("serve_all_projects returns Ok at EOF");
    String::from_utf8(output)
        .expect("the output is utf-8")
        .lines()
        .map(|l| serde_json::from_str(l).expect("each line is one JSON response"))
        .collect()
}

#[test]
fn one_multiplexed_server_queries_and_mutates_two_projects_via_the_project_argument() {
    let dir = tempfile::tempdir().unwrap();
    let alpha = project_config(dir.path(), "alpha");
    let beta = project_config(dir.path(), "beta");
    let registry = write_registry(dir.path(), &[("alpha", &alpha), ("beta", &beta)]);
    let _env = EnvGuard::registry(&registry);
    let status = ok_status();

    // One multiplexed server, no factory config: initialize, then query
    // and mutate two projects purely via the project argument.
    let lines = serve(
        &status,
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_config","arguments":{"project":"alpha"}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"factory_status","arguments":{"project":"alpha"}}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"get_config","arguments":{"project":"beta"}}}"#,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"factory_status","arguments":{"project":"beta"}}}"#,
            r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"set_config","arguments":{"project":"alpha","key":"factory.name","value":"alpha-renamed"}}}"#,
            r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"get_config","arguments":{"project":"alpha"}}}"#,
            r#"{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"set_config","arguments":{"project":"beta","key":"factory.name","value":"beta-renamed"}}}"#,
            r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"get_config","arguments":{"project":"beta"}}}"#,
        ],
    );
    assert_eq!(lines.len(), 9);

    // initialize answers as today.
    assert_eq!(lines[0]["result"]["serverInfo"]["name"], "fabricate");

    // get_config and factory_status route to the named project purely via
    // the project argument; the status closure is applied to the resolved
    // project's config.
    assert_eq!(lines[1]["result"]["isError"], false);
    assert_eq!(text(&lines, 1)["factory"]["name"], "proj-alpha");
    assert_eq!(lines[2]["result"]["isError"], false);
    assert_eq!(text(&lines, 2)["factory"], "proj-alpha");
    assert_eq!(lines[3]["result"]["isError"], false);
    assert_eq!(text(&lines, 3)["factory"]["name"], "proj-beta");
    assert_eq!(lines[4]["result"]["isError"], false);
    assert_eq!(text(&lines, 4)["factory"], "proj-beta");

    // set_config mutates the named project's config file; a subsequent
    // get_config re-reads it from disk.
    assert_eq!(lines[5]["result"]["isError"], false);
    assert_eq!(text(&lines, 6)["factory"]["name"], "alpha-renamed");
    assert_eq!(lines[7]["result"]["isError"], false);
    assert_eq!(text(&lines, 8)["factory"]["name"], "beta-renamed");

    // The registry is re-read on every call: a project added after the
    // first batch of calls is seen by the next call.
    let gamma = project_config(dir.path(), "gamma");
    write_registry(
        dir.path(),
        &[("alpha", &alpha), ("beta", &beta), ("gamma", &gamma)],
    );
    let lines = serve(
        &status,
        &[
            r#"{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"get_config","arguments":{"project":"gamma"}}}"#,
        ],
    );
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["result"]["isError"], false);
    assert_eq!(text(&lines, 0)["factory"]["name"], "proj-gamma");
}

#[test]
fn omitted_project_with_several_registered_is_a_tool_error_listing_them() {
    let dir = tempfile::tempdir().unwrap();
    let alpha = project_config(dir.path(), "alpha");
    let beta = project_config(dir.path(), "beta");
    let registry = write_registry(dir.path(), &[("alpha", &alpha), ("beta", &beta)]);
    let _env = EnvGuard::registry(&registry);
    let status = ok_status();

    // Omitted project with several registered: a tool error carrying the
    // project_required reason and listing the registered names.
    let r = call(&status, "1", "get_config", r#"{}"#);
    assert_eq!(r["result"]["isError"], true);
    let msg = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(msg.contains("alpha"), "{msg}");
    assert!(msg.contains("beta"), "{msg}");
    assert_eq!(r["result"]["data"]["reason"], "project_required");
}

#[test]
fn unknown_project_is_a_tool_error_with_reason() {
    let dir = tempfile::tempdir().unwrap();
    let alpha = project_config(dir.path(), "alpha");
    let registry = write_registry(dir.path(), &[("alpha", &alpha)]);
    let _env = EnvGuard::registry(&registry);
    let status = ok_status();

    // A given project that is not registered: a tool error carrying the
    // unknown_project reason and the requested name.
    let r = call(&status, "1", "get_config", r#"{"project":"nope"}"#);
    assert_eq!(r["result"]["isError"], true);
    assert!(r["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("unknown project"));
    assert_eq!(r["result"]["data"]["reason"], "unknown_project");
    assert_eq!(r["result"]["data"]["project"], "nope");
}

#[test]
fn omitted_project_with_one_registered_routes_to_it() {
    let dir = tempfile::tempdir().unwrap();
    let alpha = project_config(dir.path(), "alpha");
    let registry = write_registry(dir.path(), &[("alpha", &alpha)]);
    let _env = EnvGuard::registry(&registry);
    let status = ok_status();

    // Omitted project with exactly one registered: it routes to that
    // project, and the status closure is applied to its config.
    let r = call(&status, "1", "get_config", r#"{}"#);
    assert_eq!(r["result"]["isError"], false);
    assert_eq!(
        text(std::slice::from_ref(&r), 0)["factory"]["name"],
        "proj-alpha"
    );

    let r = call(&status, "2", "factory_status", r#"{}"#);
    assert_eq!(r["result"]["isError"], false);
    assert_eq!(text(&[r], 0)["factory"], "proj-alpha");
}

#[test]
fn tools_list_advertises_the_optional_project_argument() {
    let dir = tempfile::tempdir().unwrap();
    let alpha = project_config(dir.path(), "alpha");
    let registry = write_registry(dir.path(), &[("alpha", &alpha)]);
    let _env = EnvGuard::registry(&registry);
    let status = ok_status();

    let r = rpc(&status, r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#).expect("answered");
    let tools = r["result"]["tools"].as_array().expect("a tools array");
    let registry_tools = [
        "list_projects",
        "add_project",
        "remove_project",
        "use_project",
    ];
    for t in tools {
        let name = t["name"].as_str().unwrap();
        let project = t["inputSchema"]["properties"].get("project");
        if registry_tools.contains(&name) {
            // The registry tools gain no project property.
            assert!(project.is_none(), "{name} must not advertise project");
        } else {
            // Every other tool advertises the optional string project.
            assert_eq!(
                project,
                Some(&json!({ "type": "string" })),
                "{name} must advertise the optional project"
            );
            let required = t["inputSchema"].get("required");
            assert!(
                required.is_none()
                    || !required
                        .unwrap()
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|x| x == "project"),
                "{name} must not require project"
            );
        }
    }
}
