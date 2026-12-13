//! The MCP server (s20): newline-delimited JSON-RPC 2.0 over stdio.
//! `handle_line` is driven directly; `serve` is driven with in-memory
//! streams. Temp dirs only.

use fabricate_core::config::Config;
use fabricate_core::control;
use fabricate_core::event::Event;
use fabricate_core::inbox::Inbox;
use fabricate_core::mcp;
use serde_json::{json, Value};

/// A tempdir factory: a minimal fabricate.toml whose state_root lives in
/// the tempdir, loaded and resolved the way the daemon loads it.
fn factory() -> (tempfile::TempDir, Config) {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("fabricate.toml");
    std::fs::write(
        &cfg_path,
        "[factory]\nname = \"mcp\"\nstate_root = \"state\"\n",
    )
    .unwrap();
    let mut cfg = Config::load(&cfg_path).unwrap();
    cfg.resolve_paths(dir.path());
    (dir, cfg)
}

fn ok_status() -> impl Fn(&Config) -> Result<Value, String> {
    |_: &Config| Ok(json!({ "factory": "t" }))
}

/// One JSON-RPC message in, the parsed response (or None) out.
fn rpc(cfg: &Config, status: mcp::StatusFn, line: &str) -> Option<Value> {
    mcp::handle_line(cfg, status, line)
        .map(|s| serde_json::from_str(&s).expect("the response is one JSON line"))
}

/// One `tools/call` with an id: always answered, result or error.
fn call(cfg: &Config, status: mcp::StatusFn, id: &str, name: &str, args: &str) -> Value {
    rpc(
        cfg,
        status,
        &format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{name}","arguments":{args}}}}}"#
        ),
    )
    .expect("a tools/call with an id is always answered")
}

#[test]
fn initialize_returns_server_info_and_tools_capability() {
    let (_dir, cfg) = factory();
    let status = ok_status();

    let r = rpc(
        &cfg,
        &status,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#,
    )
    .expect("answered");
    assert_eq!(r["jsonrpc"], "2.0");
    assert_eq!(r["id"], 1);
    assert_eq!(r["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(r["result"]["capabilities"]["tools"], json!({}));
    assert_eq!(r["result"]["serverInfo"]["name"], "fabricate");
    assert_eq!(
        r["result"]["serverInfo"]["version"],
        env!("CARGO_PKG_VERSION")
    );

    // An unknown version falls back to the server's own.
    let r = rpc(
        &cfg,
        &status,
        r#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}"#,
    )
    .expect("answered");
    assert_eq!(r["result"]["protocolVersion"], mcp::PROTOCOL_VERSION);

    // A string id is echoed exactly.
    let r = rpc(
        &cfg,
        &status,
        r#"{"jsonrpc":"2.0","id":"a","method":"initialize","params":{}}"#,
    )
    .expect("answered");
    assert_eq!(r["id"], "a");
}

#[test]
fn notifications_get_no_response() {
    let (_dir, cfg) = factory();
    let status = ok_status();
    assert!(mcp::handle_line(
        &cfg,
        &status,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#
    )
    .is_none());
    assert!(mcp::handle_line(&cfg, &status, r#"{"jsonrpc":"2.0","method":"nope"}"#).is_none());
}

#[test]
fn ping_returns_empty_object() {
    let (_dir, cfg) = factory();
    let status = ok_status();
    let r = rpc(&cfg, &status, r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#).expect("answered");
    assert_eq!(r["result"], json!({}));
}

#[test]
fn tools_list_names_exact_and_schemas_are_objects() {
    let (_dir, cfg) = factory();
    let status = ok_status();
    let r = rpc(
        &cfg,
        &status,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    )
    .expect("answered");
    let tools = r["result"]["tools"].as_array().expect("a tools array");
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        [
            "factory_status",
            "get_metrics",
            "tail_logs",
            "emit_event",
            "open_ticket",
            "close_ticket"
        ]
    );
    for t in tools {
        assert_eq!(t["inputSchema"]["type"], "object");
    }
    let by_name = |n: &str| tools.iter().find(|t| t["name"] == n).unwrap();
    assert_eq!(
        by_name("emit_event")["inputSchema"]["required"],
        json!(["kind"])
    );
    assert_eq!(
        by_name("open_ticket")["inputSchema"]["required"],
        json!(["ticket"])
    );
    assert_eq!(
        by_name("close_ticket")["inputSchema"]["required"],
        json!(["ticket"])
    );
}

#[test]
fn factory_status_returns_status_closure_json() {
    let (_dir, cfg) = factory();
    let status = ok_status();
    let r = call(&cfg, &status, "1", "factory_status", r#"{}"#);
    assert_eq!(r["result"]["isError"], false);
    let content = &r["result"]["content"][0];
    assert_eq!(content["type"], "text");
    let text: Value =
        serde_json::from_str(content["text"].as_str().unwrap()).expect("the text is JSON");
    assert_eq!(text, json!({ "factory": "t" }));

    // A failing status closure is a tool error, not a JSON-RPC error.
    let boom = |_: &Config| Err("boom".to_owned());
    let r = call(&cfg, &boom, "2", "factory_status", r#"{}"#);
    assert_eq!(r["result"]["isError"], true);
    assert!(r["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("boom"));
}

#[test]
fn get_metrics_and_tail_logs_read_the_inbox() {
    let (_dir, cfg) = factory();
    let status = ok_status();
    let inbox = Inbox::open(&cfg.factory.state_root).unwrap();
    for kind in ["gate.passed", "gate.passed", "gate.failed"] {
        inbox
            .emit(&Event::new(kind, "t", json!({})).unwrap())
            .unwrap();
    }

    let r = call(&cfg, &status, "1", "get_metrics", r#"{}"#);
    let m: Value =
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(m["gate"]["passed"], 2);
    assert_eq!(m["gate"]["failed"], 1);

    // since_ms past every emitted_at_ms counts nothing.
    let since = m["last_ms"].as_u64().unwrap() + 1;
    let r = call(
        &cfg,
        &status,
        "2",
        "get_metrics",
        &format!(r#"{{"since_ms":{since}}}"#),
    );
    let m: Value =
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(m["events"], 0);

    // tail_logs {last:2}: the last two events, oldest first.
    let r = call(&cfg, &status, "3", "tail_logs", r#"{"last":2}"#);
    let ev: Vec<Value> =
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(ev.len(), 2);
    assert_eq!(ev[0]["kind"], "gate.passed");
    assert_eq!(ev[1]["kind"], "gate.failed");

    // A kind filter keeps only the matching kinds.
    let r = call(&cfg, &status, "4", "tail_logs", r#"{"kind":"gate.*"}"#);
    let ev: Vec<Value> =
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(ev.len(), 3);
    for e in &ev {
        assert!(e["kind"].as_str().unwrap().starts_with("gate."));
    }
}

#[test]
fn invalid_params_and_unknown_methods() {
    let (_dir, cfg) = factory();
    let status = ok_status();

    let r = call(&cfg, &status, "1", "nope", r#"{}"#);
    assert_eq!(r["error"]["code"], -32602);

    let r = call(&cfg, &status, "2", "get_metrics", r#"{"since_ms":"x"}"#);
    assert_eq!(r["error"]["code"], -32602);

    let r = call(&cfg, &status, "3", "open_ticket", r#"{}"#);
    assert_eq!(r["error"]["code"], -32602);

    let r = call(&cfg, &status, "4", "tail_logs", r#"{"bogus":1}"#);
    assert_eq!(r["error"]["code"], -32602);

    let r = rpc(&cfg, &status, r#"{"jsonrpc":"2.0","id":5,"method":"nope"}"#).expect("answered");
    assert_eq!(r["error"]["code"], -32601);
    assert!(r["error"]["message"].as_str().unwrap().contains("nope"));

    let r = rpc(&cfg, &status, "not json").expect("answered");
    assert_eq!(r["error"]["code"], -32700);
    assert!(r["id"].is_null());

    let r = rpc(&cfg, &status, "[1,2]").expect("answered");
    assert_eq!(r["error"]["code"], -32600);
}

#[cfg(unix)]
#[test]
fn control_tools_report_daemon_not_running_as_tool_error() {
    let (_dir, cfg) = factory();
    let status = ok_status();

    let r = call(&cfg, &status, "1", "emit_event", r#"{"kind":"demo.hello"}"#);
    assert_eq!(r["result"]["isError"], true);
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("not running"), "{text}");

    // Nothing was emitted: the inbox history is unchanged.
    let inbox = Inbox::open(&cfg.factory.state_root).unwrap();
    assert!(inbox.history().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn control_tools_go_over_the_socket() {
    use std::io::{BufRead, Write};
    use std::os::unix::net::UnixListener;

    let (_dir, cfg) = factory();
    let status = ok_status();

    // A stand-in for `fabricated control`: it binds the real socket path
    // and answers each connection with the real control handler, one
    // connection per call.
    let sock = control::socket_path(&cfg.factory.state_root);
    std::fs::create_dir_all(sock.parent().unwrap()).unwrap();
    let listener = UnixListener::bind(&sock).unwrap();
    let server_cfg = cfg.clone();
    let server = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            std::io::BufReader::new(&stream)
                .read_line(&mut line)
                .unwrap();
            let reply = control::handle_line(&server_cfg, line.trim());
            stream.write_all(format!("{reply}\n").as_bytes()).unwrap();
        }
    });

    let r = call(
        &cfg,
        &status,
        "1",
        "emit_event",
        r#"{"kind":"demo.hello","payload":{"x":1}}"#,
    );
    assert_eq!(r["result"]["isError"], false);
    let reply: Value =
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(reply["ok"], true);
    assert_eq!(reply["kind"], "demo.hello");

    // The event landed in the inbox with the MCP source and payload.
    let inbox = Inbox::open(&cfg.factory.state_root).unwrap();
    let ev = inbox
        .history()
        .unwrap()
        .into_iter()
        .find(|e| e.kind == "demo.hello")
        .expect("the emitted event is in the history");
    assert_eq!(ev.source, "mcp");
    assert_eq!(ev.payload, json!({ "x": 1 }));

    // A dispatcher-owned kind is refused by the control channel itself.
    let r = call(
        &cfg,
        &status,
        "2",
        "emit_event",
        r#"{"kind":"job.claimed"}"#,
    );
    assert_eq!(r["result"]["isError"], true);
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("dispatcher-owned"), "{text}");

    server.join().unwrap();
}

#[test]
fn serve_answers_each_line_and_returns_at_eof() {
    let (_dir, cfg) = factory();
    let status = ok_status();
    let input = "\
{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}
{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}

{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}
{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/list\"}
";
    let mut output = Vec::new();
    mcp::serve(
        &cfg,
        &status,
        std::io::BufReader::new(input.as_bytes()),
        &mut output,
    )
    .expect("serve returns Ok at EOF");

    let output = String::from_utf8(output).expect("the output is utf-8");
    let lines: Vec<Value> = output
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["id"], 1);
    assert_eq!(lines[1]["id"], 2);
    assert_eq!(lines[2]["id"], 3);
}
