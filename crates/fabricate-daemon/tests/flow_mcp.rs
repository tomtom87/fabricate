//! Flow scenario S20: `fabricated mcp` speaks the Model Context Protocol
//! over stdio — newline-delimited JSON-RPC 2.0, one response per line,
//! nothing else on stdout, exit 0 at EOF on stdin.

mod common;

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use common::*;

const CONFIG: &str = r#"
[factory]
name = "flow-mcp"
state_root = "state"

[[lanes]]
name = "operator"
slots = 1

[[routes]]
kind = "demo.hello"
lane = "operator"
"#;

/// Run `fabricated mcp` with the given stdin lines and return the parsed
/// stdout lines. Dropping stdin closes it: the server must exit 0 at EOF.
/// A server that has not finished after 30s is killed, the way `run_raw`
/// bounds a command that must not block.
fn mcp(cfg: &Path, input: &[&str]) -> Vec<serde_json::Value> {
    let mut child = Command::new(BIN)
        .arg("--config")
        .arg(cfg)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn fabricated mcp");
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
            panic!("fabricated mcp blocked for 30s");
        }
    };
    assert!(
        out.status.success(),
        "fabricated mcp failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .expect("stdout is utf-8")
        .lines()
        .map(json)
        .collect()
}

#[test]
fn f_mcp_initialize_list_and_status() {
    let (_dir, cfg) = common::factory(CONFIG);
    let lines = mcp(
        &cfg,
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"factory_status"}}"#,
        ],
    );
    assert_eq!(lines.len(), 3);
    for l in &lines {
        assert_eq!(l["jsonrpc"], "2.0");
    }
    let names: Vec<&str> = lines[1]["result"]["tools"]
        .as_array()
        .expect("a tools array")
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "factory_status",
            "get_metrics",
            "tail_logs",
            "emit_event",
            "open_ticket",
            "close_ticket",
            "list_tickets",
            "get_ticket",
            "pm_decide",
            "resolve_gate",
            "get_config",
            "project_status",
            "code_graph",
            "set_config",
            "list_plugins",
            "add_plugin",
            "remove_plugin"
        ]
    );

    // factory_status is exactly what `fabricated state` prints.
    let text = lines[2]["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(json(text), json(&run(&cfg, &["state"])));
}

#[cfg(unix)]
#[test]
fn f_mcp_emits_over_the_running_control_socket() {
    let (_dir, cfg) = common::factory(CONFIG);
    let d = Running::start_with(&cfg, &["control"]);
    d.next_where(&|l| l["status"] == "listening");

    let lines = mcp(
        &cfg,
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"emit_event","arguments":{"kind":"demo.hello"}}}"#,
        ],
    );
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["result"]["isError"], false);

    let out = run(&cfg, &["log", "--kind", "demo.hello"]);
    let events: Vec<serde_json::Value> = out.lines().map(json).collect();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["source"], "mcp");
}

#[test]
fn f_mcp_without_control_socket_is_a_tool_error() {
    let (_dir, cfg) = common::factory(CONFIG);
    let lines = mcp(
        &cfg,
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"open_ticket","arguments":{"ticket":"T-1"}}}"#,
        ],
    );
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["result"]["isError"], true);
    assert!(lines[0]["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("not running"));
}

#[test]
fn f_mcp_lists_tickets_and_reads_resources() {
    let (_dir, cfg) = common::factory(CONFIG);
    // The one ticket the list must show, opened the way the CLI opens it.
    run(&cfg, &["open", "T-1"]);

    let lines = mcp(
        &cfg,
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_tickets"}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"resources/list"}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"resources/read","params":{"uri":"fabricate://state"}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"resources/read","params":{"uri":"fabricate://bogus"}}"#,
        ],
    );
    assert_eq!(lines.len(), 4);

    // Exactly the opened ticket, by name.
    let list = json(lines[0]["result"]["content"][0]["text"].as_str().unwrap());
    let tickets = list.as_array().expect("a tickets array");
    assert_eq!(tickets.len(), 1);
    assert_eq!(tickets[0]["ticket"], "T-1");

    // The eight resources, in table order.
    let uris: Vec<&str> = lines[1]["result"]["resources"]
        .as_array()
        .expect("a resources array")
        .iter()
        .map(|r| r["uri"].as_str().unwrap())
        .collect();
    assert_eq!(
        uris,
        [
            "fabricate://state",
            "fabricate://metrics",
            "fabricate://logs/recent",
            "fabricate://tickets",
            "fabricate://config",
            "fabricate://project",
            "fabricate://graph",
            "fabricate://plugins"
        ]
    );

    // The state resource is exactly what `fabricated state` prints.
    let text = lines[2]["result"]["contents"][0]["text"].as_str().unwrap();
    assert_eq!(json(text), json(&run(&cfg, &["state"])));

    // An unknown uri is an invalid-params error.
    assert_eq!(lines[3]["error"]["code"], -32602);
}

#[test]
fn f_mcp_resolve_gate_without_control_is_a_tool_error() {
    let (_dir, cfg) = common::factory(CONFIG);
    let lines = mcp(
        &cfg,
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"resolve_gate","arguments":{"ticket":"T-1","decision":"pass"}}}"#,
        ],
    );
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["result"]["isError"], true);
    assert!(lines[0]["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("not running"));
}

#[test]
fn f_graph_cli_matches_the_mcp_code_graph() {
    let (_dir, cfg) = common::factory(CONFIG);

    // `fabricated graph` exits 0 and prints one JSON object. This config
    // has no [repo], so the graph is a structured error, not a CLI error.
    let cli = json(&run(&cfg, &["graph"]));
    assert_eq!(cli["ok"], false);
    assert_eq!(cli["error"], "no repo checkout is configured");

    // It is exactly the text the MCP `code_graph` tool returns.
    let lines = mcp(
        &cfg,
        &[r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"code_graph"}}"#],
    );
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["result"]["isError"], false);
    let text = lines[0]["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(json(text), cli);
}

#[test]
fn f_graph_rejects_extra_args_with_usage() {
    let (_dir, cfg) = common::factory(CONFIG);
    let out = run_raw(&cfg, &["graph", "extra"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("usage:"), "{stderr}");
}
