//! The MCP server (s20): newline-delimited JSON-RPC 2.0 over stdio.
//! `handle_line` is driven directly; `serve` is driven with in-memory
//! streams. Temp dirs only.

use fabricate_core::config::Config;
use fabricate_core::control;
use fabricate_core::event::Event;
use fabricate_core::gate::{GateRecord, GateStatus};
use fabricate_core::inbox::Inbox;
use fabricate_core::lanes::{Job, LaneState, RunningJob};
use fabricate_core::mcp;
use fabricate_core::pm::{PmReader, PmRecord, PmStatus};
use fabricate_core::probe::Backend;
use fabricate_core::tickets::TicketRecord;
use serde::Serialize;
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

/// A factory whose config names two secrets by reference, so the config
/// view's no-leak guarantee can be checked end to end.
fn leaky_factory() -> (tempfile::TempDir, Config) {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("fabricate.toml");
    std::fs::write(
        &cfg_path,
        "[factory]\nname = \"mcp\"\nstate_root = \"state\"\n\n\
         [webhook]\nsecret = \"hook\"\n\n\
         [merge]\ntoken = \"tok\"\n\n\
         [secrets.hook]\nenv = \"SUPERSECRET_ENV_MARKER\"\n\n\
         [secrets.tok]\nfile = \"/tmp/SUPERSECRET_FILE_MARKER\"\n",
    )
    .unwrap();
    let mut cfg = Config::load(&cfg_path).unwrap();
    cfg.resolve_paths(dir.path());
    (dir, cfg)
}

/// A factory with a repo checkout and one lane, so the ticket view can
/// resolve spec paths against the checkout and read lane state.
fn factory_with_repo() -> (tempfile::TempDir, Config) {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("fabricate.toml");
    std::fs::write(
        &cfg_path,
        "[factory]\nname = \"mcp\"\nstate_root = \"state\"\n\n\
         [repo]\nforge = \"github\"\nowner = \"o\"\nname = \"r\"\ncheckout = \"repo\"\n\n\
         [[lanes]]\nname = \"coder\"\nslots = 1\n",
    )
    .unwrap();
    let mut cfg = Config::load(&cfg_path).unwrap();
    cfg.resolve_paths(dir.path());
    (dir, cfg)
}

/// Write one state file as JSON, creating its parent directories.
fn write_json(path: &std::path::Path, value: &impl Serialize) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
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
    assert_eq!(r["result"]["capabilities"]["resources"], json!({}));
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
    assert_eq!(names.len(), 25);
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
            "remove_plugin",
            "enable_plugin",
            "disable_plugin",
            "list_projects",
            "add_project",
            "remove_project",
            "use_project",
            "land_submit",
            "land_status"
        ]
    );
    for t in tools {
        assert_eq!(t["inputSchema"]["type"], "object");
    }
    let by_name = |n: &str| tools.iter().find(|t| t["name"] == n).unwrap();
    // The project-aware tools take only the optional project; the code
    // graph also the optional level; list_projects only the optional
    // include_status.
    for n in ["get_config", "project_status"] {
        assert!(by_name(n)["inputSchema"].get("required").is_none(), "{n}");
        assert_eq!(
            by_name(n)["inputSchema"]["properties"],
            json!({ "project": { "type": "string" } }),
            "{n}"
        );
    }
    assert!(by_name("code_graph")["inputSchema"]
        .get("required")
        .is_none());
    assert_eq!(
        by_name("code_graph")["inputSchema"]["properties"],
        json!({ "level": { "type": "string" }, "project": { "type": "string" } })
    );
    assert!(by_name("list_projects")["inputSchema"]
        .get("required")
        .is_none());
    assert_eq!(
        by_name("list_projects")["inputSchema"]["properties"],
        json!({ "include_status": { "type": "boolean" } })
    );
    // The project argument exists on exactly the four tools that take
    // it: the three project-aware tools and land_submit (whose project
    // names the request's project, not a config to load).
    for t in tools {
        let has_project = t["inputSchema"]["properties"].get("project").is_some();
        let expected = matches!(
            t["name"].as_str(),
            Some("get_config" | "project_status" | "code_graph" | "land_submit")
        );
        assert_eq!(has_project, expected, "{}", t["name"]);
    }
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
    assert_eq!(
        by_name("get_ticket")["inputSchema"]["required"],
        json!(["ticket"])
    );
    assert_eq!(
        by_name("pm_decide")["inputSchema"]["required"],
        json!(["ticket", "decision"])
    );
    assert_eq!(
        by_name("pm_decide")["inputSchema"]["properties"]["decision"]["enum"],
        json!(["approve", "revise", "respec"])
    );
    assert_eq!(
        by_name("resolve_gate")["inputSchema"]["required"],
        json!(["ticket", "decision"])
    );
    assert_eq!(
        by_name("resolve_gate")["inputSchema"]["properties"]["decision"]["enum"],
        json!(["pass", "fail"])
    );
    assert_eq!(
        by_name("set_config")["inputSchema"]["required"],
        json!(["key", "value"])
    );
    assert_eq!(
        by_name("set_config")["inputSchema"]["properties"]["key"]["type"],
        "string"
    );
    assert_eq!(
        by_name("set_config")["inputSchema"]["properties"]["dry_run"]["type"],
        "boolean"
    );
    assert!(
        by_name("list_plugins")["inputSchema"]
            .get("required")
            .is_none(),
        "list_plugins"
    );
    assert_eq!(
        by_name("list_plugins")["inputSchema"]["properties"]["kind"]["type"],
        "string"
    );
    assert_eq!(
        by_name("add_plugin")["inputSchema"]["required"],
        json!(["name", "kind", "source"])
    );
    assert_eq!(
        by_name("add_plugin")["inputSchema"]["properties"]["version"]["type"],
        "string"
    );
    assert_eq!(
        by_name("add_plugin")["inputSchema"]["properties"]["enabled"]["type"],
        "boolean"
    );
    assert_eq!(
        by_name("add_plugin")["inputSchema"]["properties"]["dry_run"]["type"],
        "boolean"
    );
    assert_eq!(
        by_name("remove_plugin")["inputSchema"]["required"],
        json!(["name"])
    );
    assert_eq!(
        by_name("remove_plugin")["inputSchema"]["properties"]["dry_run"]["type"],
        "boolean"
    );
    for n in ["enable_plugin", "disable_plugin"] {
        assert_eq!(
            by_name(n)["inputSchema"]["required"],
            json!(["name"]),
            "{n}"
        );
        assert_eq!(
            by_name(n)["inputSchema"]["properties"]["dry_run"]["type"],
            "boolean",
            "{n}"
        );
    }
    assert_eq!(
        by_name("add_project")["inputSchema"]["required"],
        json!(["name", "config"])
    );
    assert_eq!(
        by_name("add_project")["inputSchema"]["properties"]["config"]["type"],
        "string"
    );
    assert_eq!(
        by_name("add_project")["inputSchema"]["properties"]["dry_run"]["type"],
        "boolean"
    );
    assert_eq!(
        by_name("remove_project")["inputSchema"]["required"],
        json!(["name"])
    );
    assert_eq!(
        by_name("remove_project")["inputSchema"]["properties"]["dry_run"]["type"],
        "boolean"
    );
    assert_eq!(
        by_name("use_project")["inputSchema"]["required"],
        json!(["name"])
    );
    assert_eq!(
        by_name("use_project")["inputSchema"]["properties"]["dry_run"]["type"],
        "boolean"
    );
    // land_submit: every argument is optional; jobs and targets are
    // string arrays; mode is the land|check enum.
    assert!(
        by_name("land_submit")["inputSchema"]
            .get("required")
            .is_none(),
        "land_submit"
    );
    for n in ["jobs", "targets"] {
        assert_eq!(
            by_name("land_submit")["inputSchema"]["properties"][n],
            json!({ "type": "array", "items": { "type": "string" } }),
            "{n}"
        );
    }
    assert_eq!(
        by_name("land_submit")["inputSchema"]["properties"]["mode"]["enum"],
        json!(["land", "check"])
    );
    assert_eq!(
        by_name("land_status")["inputSchema"]["required"],
        json!(["request_id"])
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

/// A stand-in for `fabricated control`: it binds the real socket path and
/// answers each of the next `connections` connections with the real
/// control handler, one line per connection.
#[cfg(unix)]
fn control_server(cfg: &Config, connections: usize) -> std::thread::JoinHandle<()> {
    use std::io::{BufRead, Write};
    use std::os::unix::net::UnixListener;

    let sock = control::socket_path(&cfg.factory.state_root);
    std::fs::create_dir_all(sock.parent().unwrap()).unwrap();
    let listener = UnixListener::bind(&sock).unwrap();
    let server_cfg = cfg.clone();
    std::thread::spawn(move || {
        for _ in 0..connections {
            let (mut stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            std::io::BufReader::new(&stream)
                .read_line(&mut line)
                .unwrap();
            let reply = control::handle_line(&server_cfg, line.trim());
            stream.write_all(format!("{reply}\n").as_bytes()).unwrap();
        }
    })
}

#[cfg(unix)]
#[test]
fn control_tools_go_over_the_socket() {
    let (_dir, cfg) = factory();
    let status = ok_status();
    let server = control_server(&cfg, 2);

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

#[cfg(unix)]
#[test]
fn pm_decide_and_resolve_gate_go_over_the_socket() {
    let (_dir, cfg) = factory();
    let status = ok_status();

    write_json(
        &cfg.factory
            .state_root
            .join("state/plant-manager/GH-7/record.json"),
        &PmRecord {
            ticket: "GH-7".into(),
            status: PmStatus::Awaiting,
            revision: 1,
            refs: json!({ "ticket": "GH-7" }),
            reviews: vec![],
            decisions: vec![],
        },
    );
    write_json(
        &cfg.factory.state_root.join("state/gates/GH-7.json"),
        &GateRecord {
            ticket: "GH-7".into(),
            spec_hash: "0".into(),
            failures: 0,
            status: GateStatus::Held,
            refs: json!({}),
            history: vec![],
        },
    );

    // Four socket calls: two pm_decide, two resolve_gate.
    let server = control_server(&cfg, 4);

    let r = call(
        &cfg,
        &status,
        "1",
        "pm_decide",
        r#"{"ticket":"GH-7","decision":"approve","note":"lgtm"}"#,
    );
    assert_eq!(r["result"]["isError"], false);
    let reply: Value =
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(reply["ok"], true);
    assert_eq!(reply["kind"], "pm.approved");

    // The decision stands: the record is approved, the event is in the
    // history with the MCP source's by.
    let rec = PmReader::new(&cfg.factory.state_root)
        .get("GH-7")
        .unwrap()
        .unwrap();
    assert_eq!(rec.status, PmStatus::Approved);
    let inbox = Inbox::open(&cfg.factory.state_root).unwrap();
    let ev = inbox
        .history()
        .unwrap()
        .into_iter()
        .find(|e| e.kind == "pm.approved")
        .expect("pm.approved is in the history");
    assert_eq!(ev.payload["decision"], "approve");
    assert_eq!(ev.payload["by"], "mcp");

    // A second decision is refused: one decision per review.
    let r = call(
        &cfg,
        &status,
        "2",
        "pm_decide",
        r#"{"ticket":"GH-7","decision":"approve"}"#,
    );
    assert_eq!(r["result"]["isError"], true);
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("already decided"), "{text}");

    // A held gate resolves over the socket.
    let r = call(
        &cfg,
        &status,
        "3",
        "resolve_gate",
        r#"{"ticket":"GH-7","decision":"pass","reason":"ok"}"#,
    );
    assert_eq!(r["result"]["isError"], false);
    let reply: Value =
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(reply["ok"], true);
    assert_eq!(reply["kind"], "gate.resolve");
    let inbox = Inbox::open(&cfg.factory.state_root).unwrap();
    let ev = inbox
        .history()
        .unwrap()
        .into_iter()
        .find(|e| e.kind == "gate.resolve")
        .expect("gate.resolve is in the history");
    assert_eq!(
        ev.payload,
        json!({ "ticket": "GH-7", "decision": "pass", "reason": "ok", "by": "mcp" })
    );

    // A ticket that was never gated cannot be resolved.
    let r = call(
        &cfg,
        &status,
        "4",
        "resolve_gate",
        r#"{"ticket":"GH-8","decision":"pass"}"#,
    );
    assert_eq!(r["result"]["isError"], true);
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("never been gated"), "{text}");

    // An unknown decision word is refused before the socket is touched.
    let r = call(
        &cfg,
        &status,
        "5",
        "pm_decide",
        r#"{"ticket":"GH-7","decision":"ship"}"#,
    );
    assert_eq!(r["error"]["code"], -32602);

    server.join().unwrap();
}

#[test]
fn list_tickets_gives_human_context() {
    let (dir, cfg) = factory_with_repo();
    let status = ok_status();

    // The spec the events name, in the configured checkout.
    let specs = dir.path().join("repo/specs");
    std::fs::create_dir_all(&specs).unwrap();
    std::fs::write(specs.join("s.md"), "# Add widget export\n").unwrap();

    let inbox = Inbox::open(&cfg.factory.state_root).unwrap();
    let fetched7 = Event::new(
        "issue.fetched",
        "cli",
        json!({ "ticket": "GH-7", "title": "Widget export" }),
    )
    .unwrap();
    let saved = Event::new(
        "plan.saved",
        "cli",
        json!({ "ticket": "GH-7", "plan": "plans/p.md", "spec": "specs/s.md" }),
    )
    .unwrap();
    let done = Event::new("code.done", "cli", json!({ "ticket": "GH-7" })).unwrap();
    let fetched8 = Event::new(
        "issue.fetched",
        "cli",
        json!({ "ticket": "GH-8", "title": "Second thing" }),
    )
    .unwrap();
    for e in [&fetched7, &saved, &done, &fetched8] {
        inbox.emit(e).unwrap();
    }

    write_json(
        &cfg.factory.state_root.join("state/tickets/GH-7.json"),
        &TicketRecord {
            ticket: "GH-7".into(),
            branch: "fabricate/GH-7".into(),
            path: dir.path().join("worktrees/GH-7"),
            backend: Backend::Plain,
            reason: "test".into(),
            base: None,
            event_id: fetched7.id.clone(),
        },
    );
    write_json(
        &cfg.factory.state_root.join("state/lanes/coder.json"),
        &LaneState {
            lane: "coder".into(),
            slots: 1,
            queued: vec![],
            running: vec![RunningJob {
                job: Job {
                    event_id: done.id.clone(),
                    kind: done.kind.clone(),
                    source: done.source.clone(),
                },
                slot: 0,
            }],
        },
    );

    let r = call(&cfg, &status, "1", "list_tickets", r#"{}"#);
    assert_eq!(r["result"]["isError"], false);
    let list: Vec<Value> =
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["ticket"], "GH-7");
    assert_eq!(list[1]["ticket"], "GH-8");

    // GH-7: the spec's heading, its record, and the job running for it.
    let gh7 = &list[0];
    assert_eq!(gh7["title"], "Add widget export");
    assert_eq!(gh7["open"], true);
    assert_eq!(gh7["branch"], "fabricate/GH-7");
    assert_eq!(gh7["stage"], "code");
    assert_eq!(gh7["status"], "code.done");
    assert_eq!(
        gh7["active"],
        json!([{ "lane": "coder", "slot": 0, "kind": "code.done", "event_id": done.id }])
    );

    // GH-8: the issue's title, no record, nothing running.
    let gh8 = &list[1];
    assert_eq!(gh8["title"], "Second thing");
    assert_eq!(gh8["open"], false);
    assert_eq!(gh8["active"], json!([]));
    assert!(gh8["code"].is_null());
    assert!(gh8["gate"].is_null());
    assert!(gh8["pm"].is_null());
    assert!(gh8["pr"].is_null());
}

#[test]
fn get_ticket_details() {
    let (dir, cfg) = factory_with_repo();
    let status = ok_status();

    let specs = dir.path().join("repo/specs");
    std::fs::create_dir_all(&specs).unwrap();
    std::fs::write(specs.join("s.md"), "# Add widget export\n").unwrap();

    let inbox = Inbox::open(&cfg.factory.state_root).unwrap();
    let fetched = Event::new(
        "issue.fetched",
        "cli",
        json!({ "ticket": "GH-7", "title": "Widget export" }),
    )
    .unwrap();
    let saved = Event::new(
        "plan.saved",
        "cli",
        json!({ "ticket": "GH-7", "plan": "plans/p.md", "spec": "specs/s.md" }),
    )
    .unwrap();
    let done = Event::new("code.done", "cli", json!({ "ticket": "GH-7" })).unwrap();
    for e in [&fetched, &saved, &done] {
        inbox.emit(e).unwrap();
    }

    write_json(
        &cfg.factory.state_root.join("state/tickets/GH-7.json"),
        &TicketRecord {
            ticket: "GH-7".into(),
            branch: "fabricate/GH-7".into(),
            path: dir.path().join("worktrees/GH-7"),
            backend: Backend::Plain,
            reason: "test".into(),
            base: None,
            event_id: fetched.id.clone(),
        },
    );
    write_json(
        &cfg.factory.state_root.join("state/gates/GH-7.json"),
        &GateRecord {
            ticket: "GH-7".into(),
            spec_hash: "0".into(),
            failures: 0,
            status: GateStatus::Held,
            refs: json!({}),
            history: vec![],
        },
    );
    write_json(
        &cfg.factory
            .state_root
            .join("state/plant-manager/GH-7/record.json"),
        &PmRecord {
            ticket: "GH-7".into(),
            status: PmStatus::Awaiting,
            revision: 1,
            refs: json!({ "ticket": "GH-7" }),
            reviews: vec![],
            decisions: vec![],
        },
    );

    let r = call(&cfg, &status, "1", "get_ticket", r#"{"ticket":"GH-7"}"#);
    assert_eq!(r["result"]["isError"], false);
    let d: Value =
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(d["gate"], "held");
    assert_eq!(d["pm"], "awaiting");
    assert!(d["spec"]["text"]
        .as_str()
        .unwrap()
        .starts_with("# Add widget export"));
    let kinds: Vec<&str> = d["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["issue.fetched", "plan.saved", "code.done"]);

    // A ticket that is not tracked is a tool error naming it.
    let r = call(&cfg, &status, "2", "get_ticket", r#"{"ticket":"GH-99"}"#);
    assert_eq!(r["result"]["isError"], true);
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("unknown ticket"), "{text}");

    // A missing required argument is a JSON-RPC error.
    let r = call(&cfg, &status, "3", "get_ticket", r#"{}"#);
    assert_eq!(r["error"]["code"], -32602);
}

#[test]
fn resources_list_and_read() {
    let (_dir, cfg) = factory();
    let status = ok_status();

    // The eight resources, in table order.
    let r = rpc(
        &cfg,
        &status,
        r#"{"jsonrpc":"2.0","id":1,"method":"resources/list"}"#,
    )
    .expect("answered");
    let resources = r["result"]["resources"]
        .as_array()
        .expect("a resources array");
    let uris: Vec<&str> = resources
        .iter()
        .map(|x| x["uri"].as_str().unwrap())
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
    for x in resources {
        assert_eq!(x["mimeType"], "application/json");
    }

    // A read goes through the same run_tool as tools/call.
    let r = rpc(
        &cfg,
        &status,
        r#"{"jsonrpc":"2.0","id":2,"method":"resources/read","params":{"uri":"fabricate://state"}}"#,
    )
    .expect("answered");
    let text = r["result"]["contents"][0]["text"].as_str().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(text).expect("the text is JSON"),
        json!({ "factory": "t" })
    );
    let tool = call(&cfg, &status, "3", "factory_status", r#"{}"#);
    assert_eq!(text, tool["result"]["content"][0]["text"].as_str().unwrap());

    // The recent-logs resource is the last 20 of the 25 emitted events.
    let inbox = Inbox::open(&cfg.factory.state_root).unwrap();
    for i in 0..25 {
        inbox
            .emit(&Event::new("demo.seq", "t", json!({ "n": i })).unwrap())
            .unwrap();
    }
    let r = rpc(
        &cfg,
        &status,
        r#"{"jsonrpc":"2.0","id":4,"method":"resources/read","params":{"uri":"fabricate://logs/recent"}}"#,
    )
    .expect("answered");
    let ev: Vec<Value> =
        serde_json::from_str(r["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(ev.len(), 20);
    assert_eq!(ev[0]["payload"]["n"], 5);
    assert_eq!(ev[19]["payload"]["n"], 24);

    // The tickets resource is the list_tickets tool; the metrics resource,
    // the get_metrics tool.
    let r = rpc(
        &cfg,
        &status,
        r#"{"jsonrpc":"2.0","id":5,"method":"resources/read","params":{"uri":"fabricate://tickets"}}"#,
    )
    .expect("answered");
    let tool = call(&cfg, &status, "6", "list_tickets", r#"{}"#);
    assert_eq!(
        r["result"]["contents"][0]["text"],
        tool["result"]["content"][0]["text"]
    );

    let r = rpc(
        &cfg,
        &status,
        r#"{"jsonrpc":"2.0","id":7,"method":"resources/read","params":{"uri":"fabricate://metrics"}}"#,
    )
    .expect("answered");
    let tool = call(&cfg, &status, "8", "get_metrics", r#"{}"#);
    assert_eq!(
        r["result"]["contents"][0]["text"],
        tool["result"]["content"][0]["text"]
    );

    // The plugins resource is the list_plugins tool.
    let r = rpc(
        &cfg,
        &status,
        r#"{"jsonrpc":"2.0","id":12,"method":"resources/read","params":{"uri":"fabricate://plugins"}}"#,
    )
    .expect("answered");
    let tool = call(&cfg, &status, "13", "list_plugins", r#"{}"#);
    assert_eq!(
        r["result"]["contents"][0]["text"],
        tool["result"]["content"][0]["text"]
    );

    // An unknown uri is -32602 with the uri in data.
    let r = rpc(
        &cfg,
        &status,
        r#"{"jsonrpc":"2.0","id":9,"method":"resources/read","params":{"uri":"fabricate://nope"}}"#,
    )
    .expect("answered");
    assert_eq!(r["error"]["code"], -32602);
    assert_eq!(r["error"]["data"]["uri"], "fabricate://nope");

    // A missing uri is -32602.
    let r = rpc(
        &cfg,
        &status,
        r#"{"jsonrpc":"2.0","id":10,"method":"resources/read","params":{}}"#,
    )
    .expect("answered");
    assert_eq!(r["error"]["code"], -32602);

    // A tool that fails at run time is -32603.
    let boom = |_: &Config| Err("boom".to_owned());
    let r = rpc(
        &cfg,
        &boom,
        r#"{"jsonrpc":"2.0","id":11,"method":"resources/read","params":{"uri":"fabricate://state"}}"#,
    )
    .expect("answered");
    assert_eq!(r["error"]["code"], -32603);
    assert!(r["error"]["message"].as_str().unwrap().contains("boom"));
}

#[test]
fn resources_accept_an_optional_project_query() {
    let (_dir, cfg) = factory();
    let status = ok_status();

    // Every resource accepts ?project=<name>; an unregistered name is
    // -32602 naming the project, with the full uri in data.
    for base in [
        "fabricate://state",
        "fabricate://metrics",
        "fabricate://logs/recent",
        "fabricate://tickets",
        "fabricate://config",
        "fabricate://project",
        "fabricate://graph",
        "fabricate://plugins",
    ] {
        let uri = format!("{base}?project=no-such-project-xyz");
        let r = rpc(
            &cfg,
            &status,
            &format!(
                r#"{{"jsonrpc":"2.0","id":1,"method":"resources/read","params":{{"uri":"{uri}"}}}}"#
            ),
        )
        .expect("answered");
        assert_eq!(r["error"]["code"], -32602, "{uri}");
        let message = r["error"]["message"].as_str().unwrap();
        // The base uri is known, so this is the project-resolution error,
        // not a "Resource not found".
        assert!(message.contains("Invalid params"), "{uri}: {message}");
        assert!(message.contains("no-such-project-xyz"), "{uri}: {message}");
        assert_eq!(r["error"]["data"]["uri"], uri, "{uri}");
        assert_eq!(r["error"]["data"]["reason"], "unknown_project", "{uri}");
        assert_eq!(
            r["error"]["data"]["project"], "no-such-project-xyz",
            "{uri}"
        );
    }

    // A malformed query (unknown key, empty value, repeated key) is
    // -32602 with the full uri in data.
    for uri in [
        "fabricate://state?bogus=1",
        "fabricate://state?project=",
        "fabricate://state?project=a&project=b",
    ] {
        let r = rpc(
            &cfg,
            &status,
            &format!(
                r#"{{"jsonrpc":"2.0","id":2,"method":"resources/read","params":{{"uri":"{uri}"}}}}"#
            ),
        )
        .expect("answered");
        assert_eq!(r["error"]["code"], -32602, "{uri}");
        assert_eq!(r["error"]["data"]["uri"], uri, "{uri}");
        assert_eq!(r["error"]["data"]["reason"], "bad_query", "{uri}");
    }

    // An unknown base uri with a query is the same "Resource not found",
    // with the full requested uri.
    let r = rpc(
        &cfg,
        &status,
        r#"{"jsonrpc":"2.0","id":3,"method":"resources/read","params":{"uri":"fabricate://nope?project=x"}}"#,
    )
    .expect("answered");
    assert_eq!(r["error"]["code"], -32602);
    assert!(r["error"]["message"]
        .as_str()
        .unwrap()
        .contains("Resource not found"));
    assert_eq!(r["error"]["data"]["uri"], "fabricate://nope?project=x");
    assert!(
        r["error"]["data"].get("reason").is_none(),
        "an unknown base uri carries no reason"
    );

    // Reads without a query are unchanged: the state resource is the
    // factory_status tool, the config resource the get_config tool.
    let r = rpc(
        &cfg,
        &status,
        r#"{"jsonrpc":"2.0","id":4,"method":"resources/read","params":{"uri":"fabricate://state"}}"#,
    )
    .expect("answered");
    assert_eq!(r["result"]["contents"][0]["uri"], "fabricate://state");
    assert_eq!(
        serde_json::from_str::<Value>(r["result"]["contents"][0]["text"].as_str().unwrap())
            .expect("the text is JSON"),
        json!({ "factory": "t" })
    );
    let r = rpc(
        &cfg,
        &status,
        r#"{"jsonrpc":"2.0","id":5,"method":"resources/read","params":{"uri":"fabricate://config"}}"#,
    )
    .expect("answered");
    assert_eq!(r["result"]["contents"][0]["uri"], "fabricate://config");
    let tool = call(&cfg, &status, "6", "get_config", r#"{}"#);
    assert_eq!(
        r["result"]["contents"][0]["text"],
        tool["result"]["content"][0]["text"]
    );
}

#[test]
fn percent_encoded_project_query_is_decoded() {
    let (_dir, cfg) = factory();
    let status = ok_status();

    // A percent-encoded project name is decoded before lookup: an
    // unregistered decoded name is -32602 naming the decoded project,
    // with the full uri in data.
    for uri in [
        "fabricate://state?project=no%2Dsuch%2Dproject%2Dxyz",
        "fabricate://state?project=no%2dsuch%2dproject%2dxyz",
    ] {
        let r = rpc(
            &cfg,
            &status,
            &format!(
                r#"{{"jsonrpc":"2.0","id":1,"method":"resources/read","params":{{"uri":"{uri}"}}}}"#
            ),
        )
        .expect("answered");
        assert_eq!(r["error"]["code"], -32602, "{uri}");
        assert_eq!(r["error"]["data"]["reason"], "unknown_project", "{uri}");
        assert_eq!(
            r["error"]["data"]["project"], "no-such-project-xyz",
            "{uri}"
        );
        assert_eq!(r["error"]["data"]["uri"], uri, "{uri}");
    }

    // A malformed encoding (trailing %, one hex digit, non-hex digit,
    // invalid UTF-8) is -32602 with the full uri in data.
    for uri in [
        "fabricate://state?project=%",
        "fabricate://state?project=%2",
        "fabricate://state?project=%ZZ",
        "fabricate://state?project=a%2",
        "fabricate://state?project=%FF",
    ] {
        let r = rpc(
            &cfg,
            &status,
            &format!(
                r#"{{"jsonrpc":"2.0","id":2,"method":"resources/read","params":{{"uri":"{uri}"}}}}"#
            ),
        )
        .expect("answered");
        assert_eq!(r["error"]["code"], -32602, "{uri}");
        assert_eq!(r["error"]["data"]["reason"], "bad_query", "{uri}");
        assert_eq!(r["error"]["data"]["uri"], uri, "{uri}");
    }
}

#[test]
fn get_config_and_project_status_tools_and_resources() {
    let (_dir, cfg) = factory();
    let status = ok_status();

    // tools/call get_config: exactly the config view, serialized.
    let r = call(&cfg, &status, "1", "get_config", r#"{}"#);
    assert_eq!(r["result"]["isError"], false);
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(
        text,
        fabricate_core::config_view::config_view(&cfg).to_string()
    );

    // tools/call project_status: parses and has the top-level keys.
    let r = call(&cfg, &status, "2", "project_status", r#"{}"#);
    assert_eq!(r["result"]["isError"], false);
    let v: Value = serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap())
        .expect("the text is JSON");
    for k in [
        "version",
        "factory",
        "repo",
        "tickets",
        "gates",
        "code",
        "attention",
    ] {
        assert!(v.get(k).is_some(), "missing top-level key `{k}`");
    }

    // The resources read through the same tools.
    let r = rpc(
        &cfg,
        &status,
        r#"{"jsonrpc":"2.0","id":3,"method":"resources/read","params":{"uri":"fabricate://config"}}"#,
    )
    .expect("answered");
    let tool = call(&cfg, &status, "4", "get_config", r#"{}"#);
    assert_eq!(
        r["result"]["contents"][0]["text"],
        tool["result"]["content"][0]["text"]
    );

    let r = rpc(
        &cfg,
        &status,
        r#"{"jsonrpc":"2.0","id":5,"method":"resources/read","params":{"uri":"fabricate://project"}}"#,
    )
    .expect("answered");
    let tool = call(&cfg, &status, "6", "project_status", r#"{}"#);
    assert_eq!(
        r["result"]["contents"][0]["text"],
        tool["result"]["content"][0]["text"]
    );
}

#[test]
fn code_graph_tool_and_resource() {
    let (_dir, cfg) = factory();
    let status = ok_status();

    // tools/call code_graph: exactly the code graph, serialized. The
    // factory has no [repo], so the graph is a structured error — the
    // text must still equal the core function's output.
    let r = call(&cfg, &status, "1", "code_graph", r#"{}"#);
    assert_eq!(r["result"]["isError"], false);
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(
        text,
        fabricate_core::code_graph::code_graph(&cfg).to_string()
    );
    let v: Value = serde_json::from_str(text).expect("the text is JSON");
    assert_eq!(v["ok"], false);
    assert_eq!(v["error"], "no repo checkout is configured");

    // The graph resource reads through the same tool.
    let r = rpc(
        &cfg,
        &status,
        r#"{"jsonrpc":"2.0","id":2,"method":"resources/read","params":{"uri":"fabricate://graph"}}"#,
    )
    .expect("answered");
    assert_eq!(r["result"]["contents"][0]["uri"], "fabricate://graph");
    let tool = call(&cfg, &status, "3", "code_graph", r#"{}"#);
    assert_eq!(
        r["result"]["contents"][0]["text"],
        tool["result"]["content"][0]["text"]
    );
}

#[test]
fn code_graph_tool_level_argument() {
    let (_dir, cfg) = factory();
    let status = ok_status();

    // level "module": exactly the crate and module graph, serialized.
    // The factory has no [repo], so the graph is a structured error —
    // the text must still equal the core function's output.
    let r = call(&cfg, &status, "1", "code_graph", r#"{"level":"module"}"#);
    assert_eq!(r["result"]["isError"], false);
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(
        text,
        fabricate_core::code_graph::code_graph_modules(&cfg).to_string()
    );

    // level "crate" and no level: exactly the crate graph.
    for args in [r#"{"level":"crate"}"#, r#"{}"#] {
        let r = call(&cfg, &status, "2", "code_graph", args);
        assert_eq!(r["result"]["isError"], false);
        let text = r["result"]["content"][0]["text"].as_str().unwrap();
        assert_eq!(
            text,
            fabricate_core::code_graph::code_graph(&cfg).to_string()
        );
    }

    // An unknown level is a tool error naming the allowed values.
    let r = call(&cfg, &status, "3", "code_graph", r#"{"level":"x"}"#);
    assert_eq!(r["result"]["isError"], true);
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("crate"), "{text}");
    assert!(text.contains("module"), "{text}");

    // The tool description mentions the level argument.
    let r = rpc(
        &cfg,
        &status,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#,
    )
    .expect("answered");
    let desc = r["result"]["tools"]
        .as_array()
        .expect("a tools array")
        .iter()
        .find(|t| t["name"] == "code_graph")
        .expect("the code_graph tool")["description"]
        .as_str()
        .unwrap();
    assert!(desc.contains("level"), "{desc}");
}

#[test]
fn project_argument_and_list_projects_tool() {
    let (_dir, cfg) = factory();
    let status = ok_status();

    // list_projects reads the install's registry (this test does not
    // touch the environment): the shape, with the projects as an array
    // and the count matching. A missing registry file is an empty list.
    let r = call(&cfg, &status, "1", "list_projects", r#"{}"#);
    assert_eq!(r["result"]["isError"], false);
    let v: Value =
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(v.get("registry").is_some());
    assert!(v.get("selected").is_some());
    let projects = v["projects"].as_array().expect("a projects array");
    assert_eq!(v["counts"]["total"], projects.len() as u64);

    // A project name that is not registered is a tool error for all
    // three project-aware tools.
    for n in ["get_config", "project_status", "code_graph"] {
        let r = call(
            &cfg,
            &status,
            "2",
            n,
            r#"{"project":"no-such-project-xyz"}"#,
        );
        assert_eq!(r["result"]["isError"], true, "{n}");
    }

    // The project argument must be a string: a number is invalid params,
    // the way every other bad argument behaves.
    for n in ["get_config", "project_status", "code_graph"] {
        let r = call(&cfg, &status, "3", n, r#"{"project":42}"#);
        assert_eq!(r["error"]["code"], -32602, "{n}");
    }
}

#[test]
fn get_config_over_mcp_never_contains_secret_markers() {
    let (_dir, cfg) = leaky_factory();
    let status = ok_status();
    let r = call(&cfg, &status, "1", "get_config", r#"{}"#);
    assert_eq!(r["result"]["isError"], false);
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(!text.contains("SUPERSECRET_ENV_MARKER"), "{text}");
    assert!(!text.contains("SUPERSECRET_FILE_MARKER"), "{text}");
    assert_eq!(
        serde_json::from_str::<Value>(text).expect("the text is JSON")["secrets"]["count"],
        2
    );
}

#[test]
fn set_config_tool_changes_the_file_and_refuses_secrets() {
    let (dir, cfg) = factory();
    let status = ok_status();
    let cfg_path = dir.path().join("fabricate.toml");

    // A real change: the file is rewritten and the result carries old/new.
    let r = call(
        &cfg,
        &status,
        "1",
        "set_config",
        r#"{"key":"factory.name","value":"renamed"}"#,
    );
    assert_eq!(r["result"]["isError"], false);
    let v: Value =
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(v["key"], "factory.name");
    assert_eq!(v["old"], "mcp");
    assert_eq!(v["new"], "renamed");
    assert_eq!(v["restart_required"], false, "factory.name is hot");
    assert_eq!(v["dry_run"], false);
    let text = std::fs::read_to_string(&cfg_path).unwrap();
    assert!(text.contains("name = \"renamed\""), "{text}");

    // dry_run: the same validation, no write.
    let r = call(
        &cfg,
        &status,
        "2",
        "set_config",
        r#"{"key":"factory.name","value":"again","dry_run":true}"#,
    );
    assert_eq!(r["result"]["isError"], false);
    let v: Value =
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(v["dry_run"], true);
    assert_eq!(v["restart_required"], false, "factory.name is hot");
    assert_eq!(v["old"], "renamed");
    assert_eq!(v["new"], "again");
    let text = std::fs::read_to_string(&cfg_path).unwrap();
    assert!(text.contains("name = \"renamed\""), "{text}");

    // A refused secret key is a tool error, without echoing the value.
    let r = call(
        &cfg,
        &status,
        "3",
        "set_config",
        r#"{"key":"webhook.secret","value":"x"}"#,
    );
    assert_eq!(r["result"]["isError"], true);
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("secret"), "{text}");

    // An unknown key is a tool error naming it.
    let r = call(
        &cfg,
        &status,
        "4",
        "set_config",
        r#"{"key":"nope.nope","value":"x"}"#,
    );
    assert_eq!(r["result"]["isError"], true);
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("unknown config key nope.nope"), "{text}");
}

/// Reload a file-loaded config the way the daemon loads it, so the
/// in-memory registry tracks the file after an edit.
fn reload(cfg_path: &std::path::Path, base: &std::path::Path) -> Config {
    let mut cfg = Config::load(cfg_path).unwrap();
    cfg.resolve_paths(base);
    cfg
}

#[test]
fn plugin_tools_round_trip_on_a_file_loaded_config() {
    let (dir, cfg) = factory();
    let status = ok_status();
    let cfg_path = dir.path().join("fabricate.toml");

    // add_plugin writes the [[plugins]] entry to the file.
    let r = call(
        &cfg,
        &status,
        "1",
        "add_plugin",
        r#"{"name":"my-plugin","kind":"github","source":"owner/repo","version":"1.2.3"}"#,
    );
    assert_eq!(r["result"]["isError"], false);
    let v: Value =
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(v["action"], "added");
    assert_eq!(
        v["plugin"],
        json!({
            "name": "my-plugin",
            "kind": "github",
            "source": "owner/repo",
            "version": "1.2.3",
            "enabled": true
        })
    );
    assert_eq!(v["dry_run"], false);
    let text = std::fs::read_to_string(&cfg_path).unwrap();
    assert!(text.contains("my-plugin"), "{text}");

    // list_plugins on the reloaded config shows the entry, with the
    // counts and the kinds table; a kind filter narrows it.
    let cfg = reload(&cfg_path, dir.path());
    let r = call(&cfg, &status, "2", "list_plugins", r#"{}"#);
    assert_eq!(r["result"]["isError"], false);
    let v: Value =
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(v["counts"], json!({ "total": 1, "enabled": 1 }));
    assert_eq!(v["plugins"][0]["name"], "my-plugin");
    assert_eq!(v["plugins"][0]["version"], "1.2.3");
    assert!(v["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .any(|k| k["name"] == "github"));

    let r = call(&cfg, &status, "3", "list_plugins", r#"{"kind":"npm"}"#);
    assert_eq!(r["result"]["isError"], false);
    let v: Value =
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(v["counts"], json!({ "total": 0, "enabled": 0 }));

    // remove_plugin takes the entry out of the file.
    let r = call(
        &cfg,
        &status,
        "4",
        "remove_plugin",
        r#"{"name":"my-plugin"}"#,
    );
    assert_eq!(r["result"]["isError"], false);
    let v: Value =
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(v["action"], "removed");
    assert_eq!(v["plugin"]["name"], "my-plugin");

    let cfg = reload(&cfg_path, dir.path());
    let r = call(&cfg, &status, "5", "list_plugins", r#"{}"#);
    assert_eq!(r["result"]["isError"], false);
    let v: Value =
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(v["counts"]["total"], 0);
}

#[test]
fn plugin_enable_disable_round_trip_on_a_file_loaded_config() {
    let (dir, cfg) = factory();
    let status = ok_status();
    let cfg_path = dir.path().join("fabricate.toml");

    // add_plugin writes the [[plugins]] entry to the file.
    let r = call(
        &cfg,
        &status,
        "1",
        "add_plugin",
        r#"{"name":"my-plugin","kind":"github","source":"owner/repo"}"#,
    );
    assert_eq!(r["result"]["isError"], false);
    let cfg = reload(&cfg_path, dir.path());

    // disable_plugin turns the entry off in the file.
    let r = call(
        &cfg,
        &status,
        "2",
        "disable_plugin",
        r#"{"name":"my-plugin"}"#,
    );
    assert_eq!(r["result"]["isError"], false);
    let v: Value =
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(v["action"], "disabled");
    assert_eq!(v["plugin"]["enabled"], false);

    // The reloaded file shows the entry disabled, and the count follows.
    let cfg = reload(&cfg_path, dir.path());
    let r = call(&cfg, &status, "3", "list_plugins", r#"{}"#);
    assert_eq!(r["result"]["isError"], false);
    let v: Value =
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(v["counts"], json!({ "total": 1, "enabled": 0 }));
    assert_eq!(v["plugins"][0]["enabled"], false);

    // A toggle to the state the plugin already has is a no-op.
    let r = call(
        &cfg,
        &status,
        "4",
        "disable_plugin",
        r#"{"name":"my-plugin"}"#,
    );
    assert_eq!(r["result"]["isError"], false);
    let v: Value =
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(v["action"], "unchanged");

    // enable_plugin turns the entry back on.
    let r = call(
        &cfg,
        &status,
        "5",
        "enable_plugin",
        r#"{"name":"my-plugin"}"#,
    );
    assert_eq!(r["result"]["isError"], false);
    let v: Value =
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(v["action"], "enabled");
    assert_eq!(v["plugin"]["enabled"], true);

    // An unknown name is a tool error naming it.
    let r = call(&cfg, &status, "6", "enable_plugin", r#"{"name":"nope"}"#);
    assert_eq!(r["result"]["isError"], true);
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("unknown plugin nope"), "{text}");

    // The fabricate://plugins resource reflects the reloaded file.
    let cfg = reload(&cfg_path, dir.path());
    let r = rpc(
        &cfg,
        &status,
        r#"{"jsonrpc":"2.0","id":7,"method":"resources/read","params":{"uri":"fabricate://plugins"}}"#,
    )
    .expect("answered");
    let v: Value =
        serde_json::from_str(r["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(v["counts"], json!({ "total": 1, "enabled": 1 }));
    assert_eq!(v["plugins"][0]["enabled"], true);
}

#[test]
fn plugin_tools_refuse_an_unknown_kind() {
    let (_dir, cfg) = factory();
    let status = ok_status();

    let r = call(
        &cfg,
        &status,
        "1",
        "add_plugin",
        r#"{"name":"my-plugin","kind":"docker","source":"x"}"#,
    );
    assert_eq!(r["result"]["isError"], true);
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("unknown kind"), "{text}");

    let r = call(&cfg, &status, "2", "list_plugins", r#"{"kind":"docker"}"#);
    assert_eq!(r["result"]["isError"], true);
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("unknown plugin kind"), "{text}");
}

#[test]
fn add_plugin_dry_run_leaves_the_file() {
    let (dir, cfg) = factory();
    let status = ok_status();
    let cfg_path = dir.path().join("fabricate.toml");
    let before = std::fs::read_to_string(&cfg_path).unwrap();

    let r = call(
        &cfg,
        &status,
        "1",
        "add_plugin",
        r#"{"name":"my-plugin","kind":"github","source":"owner/repo","dry_run":true}"#,
    );
    assert_eq!(r["result"]["isError"], false);
    let v: Value =
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(v["action"], "added");
    assert_eq!(v["dry_run"], true);
    assert_eq!(std::fs::read_to_string(&cfg_path).unwrap(), before);
}

#[test]
fn resource_templates_list_has_one_template_per_resource() {
    let (_dir, cfg) = factory();
    let status = ok_status();

    let r = rpc(
        &cfg,
        &status,
        r#"{"jsonrpc":"2.0","id":1,"method":"resources/templates/list"}"#,
    )
    .expect("answered");
    let templates = r["result"]["resourceTemplates"]
        .as_array()
        .expect("a resourceTemplates array");
    assert_eq!(templates.len(), 8);

    // resources/list is unchanged: exactly the same eight uris in table
    // order, and each template is its uri plus the project query.
    let r = rpc(
        &cfg,
        &status,
        r#"{"jsonrpc":"2.0","id":2,"method":"resources/list"}"#,
    )
    .expect("answered");
    let resources = r["result"]["resources"]
        .as_array()
        .expect("a resources array");
    assert_eq!(resources.len(), 8);
    for (t, res) in templates.iter().zip(resources) {
        let uri = res["uri"].as_str().unwrap();
        assert_eq!(t["uriTemplate"], format!("{uri}{{?project}}"));
        assert_eq!(
            t["name"],
            format!("{} (per project)", res["name"].as_str().unwrap())
        );
        assert_eq!(
            t["description"],
            format!(
                "{} Add ?project=<name> to read a registered project instead.",
                res["description"].as_str().unwrap()
            )
        );
        assert_eq!(t["mimeType"], "application/json");
    }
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
