//! The MCP server (s20): the Model Context Protocol over stdio —
//! newline-delimited JSON-RPC 2.0, one message per line on stdin, one
//! response per line on stdout, nothing else on stdout (diagnostics go to
//! stderr). `handle_line` never panics; `serve` returns at EOF on stdin.
//!
//! Reads reuse the existing helpers (the status closure, `metrics`);
//! changes to the factory go over the existing control socket, so the
//! control channel's invariants (dispatcher-owned kinds refused, ticket
//! name checks) stay the single source of truth. No timers, no threads,
//! no network sockets: stdio only (docs/RULES.md §1).

use std::io::{self, BufRead, Write};

use serde_json::{json, Map, Value};

use crate::config::Config;
use crate::control;
use crate::inbox::Inbox;
use crate::metrics;

/// The protocol version this server speaks.
pub const PROTOCOL_VERSION: &str = "2025-06-18";
/// The client protocol versions this server accepts.
pub const SUPPORTED_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

/// The factory-state provider: the same JSON `fabricated state` prints.
pub type StatusFn<'a> = &'a dyn Fn(&Config) -> Result<Value, String>;

/// One JSON-RPC message in, `Some(one single-line JSON response)` or
/// `None` for notifications. Never panics.
pub fn handle_line(cfg: &Config, status: StatusFn, line: &str) -> Option<String> {
    let msg: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(_) => {
            return Some(error_response(
                Value::Null,
                -32700,
                "Parse error".to_owned(),
            ))
        }
    };
    let id = msg.get("id").cloned().unwrap_or(Value::Null);
    let method = match msg.get("method").and_then(|m| m.as_str()) {
        Some(m) => m,
        None => return Some(error_response(id, -32600, "Invalid Request".to_owned())),
    };
    // A message with no "id" member is a notification: never answered,
    // whatever its method.
    msg.get("id")?;
    let params = msg.get("params");
    Some(match method {
        "initialize" => result_response(id, initialize_result(params)),
        "ping" => result_response(id, json!({})),
        "tools/list" => result_response(id, json!({ "tools": tools_list() })),
        "tools/call" => call_response(cfg, status, id, params),
        other => error_response(id, -32601, format!("Method not found: {other}")),
    })
}

/// Serve lines of JSON-RPC until EOF: write each response (if any) and a
/// newline, flushed, and return `Ok(())` at EOF.
pub fn serve<R: BufRead, W: Write>(
    cfg: &Config,
    status: StatusFn,
    input: R,
    mut output: W,
) -> io::Result<()> {
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = handle_line(cfg, status, &line) {
            writeln!(output, "{reply}")?;
            output.flush()?;
        }
    }
    Ok(())
}

/// The one tool table: `tools/list` renders it and `tools/call` dispatches
/// it, so the names, schemas and handlers cannot drift apart.
struct Tool {
    name: &'static str,
    description: &'static str,
    args: &'static [Arg],
}

/// One argument of a tool's input schema; the schema and the validation
/// rules both come from it.
struct Arg {
    name: &'static str,
    /// The JSON type: "string", "integer" or "object".
    ty: &'static str,
    /// "minimum" for integers.
    min: Option<u64>,
    required: bool,
    /// The value used when the argument is absent (optional arguments only).
    default: Option<ArgDefault>,
}

#[derive(Clone, Copy)]
enum ArgDefault {
    Int(u64),
    Str(&'static str),
}

impl ArgDefault {
    fn value(&self) -> Value {
        match self {
            ArgDefault::Int(n) => json!(n),
            ArgDefault::Str(s) => json!(s),
        }
    }
}

static TOOLS: &[Tool] = &[
    Tool {
        name: "factory_status",
        description: "The factory's current state: lanes, tickets, plans, gates and work queues (the same JSON as `fabricated state`).",
        args: &[],
    },
    Tool {
        name: "get_metrics",
        description: "Summarize the inbox audit trail: event counts per kind, per-lane job counts and durations, gate and code outcomes.",
        args: &[Arg {
            name: "since_ms",
            ty: "integer",
            min: Some(0),
            required: false,
            default: None,
        }],
    },
    Tool {
        name: "tail_logs",
        description: "The last events of the inbox audit trail, oldest first, optionally filtered by kind (`gate.*` is a prefix match).",
        args: &[
            Arg {
                name: "last",
                ty: "integer",
                min: Some(0),
                required: false,
                default: Some(ArgDefault::Int(20)),
            },
            Arg {
                name: "kind",
                ty: "string",
                min: None,
                required: false,
                default: None,
            },
        ],
    },
    Tool {
        name: "emit_event",
        description: "Emit an event of a caller-chosen kind into the inbox through the control socket; dispatcher-owned kinds are refused.",
        args: &[
            Arg {
                name: "kind",
                ty: "string",
                min: None,
                required: true,
                default: None,
            },
            Arg {
                name: "payload",
                ty: "object",
                min: None,
                required: false,
                default: None,
            },
            Arg {
                name: "source",
                ty: "string",
                min: None,
                required: false,
                default: Some(ArgDefault::Str("mcp")),
            },
        ],
    },
    Tool {
        name: "open_ticket",
        description: "Open a ticket: emit `ticket.opened` through the control socket; the daemon (or the next drain) creates its worktree.",
        args: &[
            Arg {
                name: "ticket",
                ty: "string",
                min: None,
                required: true,
                default: None,
            },
            Arg {
                name: "base",
                ty: "string",
                min: None,
                required: false,
                default: None,
            },
        ],
    },
    Tool {
        name: "close_ticket",
        description: "Close a ticket: emit `ticket.closed` through the control socket; the daemon (or the next drain) removes its worktree.",
        args: &[Arg {
            name: "ticket",
            ty: "string",
            min: None,
            required: true,
            default: None,
        }],
    },
];

impl Tool {
    /// The JSON Schema for the arguments.
    fn schema(&self) -> Value {
        let mut props = Map::new();
        for a in self.args {
            let mut p = json!({ "type": a.ty });
            if let Some(min) = a.min {
                p["minimum"] = json!(min);
            }
            props.insert(a.name.to_owned(), p);
        }
        let mut s = json!({
            "type": "object",
            "properties": props,
            "additionalProperties": false,
        });
        let required: Vec<&str> = self
            .args
            .iter()
            .filter(|a| a.required)
            .map(|a| a.name)
            .collect();
        if !required.is_empty() {
            s["required"] = json!(required);
        }
        s
    }

    /// Check `arguments` against the schema and fill in the defaults.
    fn validate(&self, args: &Value) -> Result<Value, String> {
        let obj = args
            .as_object()
            .ok_or_else(|| "arguments must be an object".to_owned())?;
        let mut out = Map::new();
        for a in self.args {
            match obj.get(a.name) {
                Some(v) => {
                    if !valid_value(v, a.ty, a.min) {
                        return Err(format!("`{}` must be a {}", a.name, a.ty));
                    }
                    out.insert(a.name.to_owned(), v.clone());
                }
                None => {
                    if a.required {
                        return Err(format!("missing required argument `{}`", a.name));
                    }
                    if let Some(d) = a.default {
                        out.insert(a.name.to_owned(), d.value());
                    }
                }
            }
        }
        for k in obj.keys() {
            if !self.args.iter().any(|a| a.name == *k) {
                return Err(format!("unknown argument `{k}`"));
            }
        }
        Ok(Value::Object(out))
    }
}

fn valid_value(v: &Value, ty: &str, min: Option<u64>) -> bool {
    match ty {
        "string" => v.is_string(),
        "object" => v.is_object(),
        "integer" => v.as_u64().is_some_and(|n| min.is_none_or(|m| n >= m)),
        _ => false,
    }
}

fn tools_list() -> Vec<Value> {
    TOOLS
        .iter()
        .map(|t| {
            json!({
                "name": t.name,
                "description": t.description,
                "inputSchema": t.schema(),
            })
        })
        .collect()
}

fn initialize_result(params: Option<&Value>) -> Value {
    let pv = params
        .and_then(|p| p.get("protocolVersion"))
        .and_then(|v| v.as_str());
    let version = match pv {
        Some(v) if SUPPORTED_VERSIONS.contains(&v) => v,
        _ => PROTOCOL_VERSION,
    };
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": {} },
        "serverInfo": { "name": "fabricate", "version": env!("CARGO_PKG_VERSION") },
    })
}

fn call_response(cfg: &Config, status: StatusFn, id: Value, params: Option<&Value>) -> String {
    let name = match params.and_then(|p| p.get("name")).and_then(|n| n.as_str()) {
        Some(n) => n,
        None => {
            return error_response(
                id,
                -32602,
                "Invalid params: params.name must be a string".to_owned(),
            )
        }
    };
    let tool = match TOOLS.iter().find(|t| t.name == name) {
        Some(t) => t,
        None => {
            return error_response(id, -32602, format!("Invalid params: unknown tool `{name}`"))
        }
    };
    let args = match params.and_then(|p| p.get("arguments")) {
        None => Value::Object(Map::new()),
        Some(a) if a.is_object() => a.clone(),
        Some(_) => {
            return error_response(
                id,
                -32602,
                "Invalid params: arguments must be an object".to_owned(),
            )
        }
    };
    let args = match tool.validate(&args) {
        Ok(a) => a,
        Err(detail) => return error_response(id, -32602, format!("Invalid params: {detail}")),
    };
    match run_tool(cfg, status, tool, &args) {
        Ok(v) => result_response(
            id,
            json!({
                "content": [{ "type": "text", "text": v.to_string() }],
                "isError": false,
            }),
        ),
        Err(e) => result_response(
            id,
            json!({
                "content": [{ "type": "text", "text": e }],
                "isError": true,
            }),
        ),
    }
}

/// Run one validated tool. A runtime failure is a tool error (`isError`
/// true), not a JSON-RPC error.
fn run_tool(cfg: &Config, status: StatusFn, tool: &Tool, args: &Value) -> Result<Value, String> {
    match tool.name {
        "factory_status" => status(cfg),
        "get_metrics" => {
            let inbox = Inbox::open(&cfg.factory.state_root).map_err(|e| e.to_string())?;
            let since = args.get("since_ms").and_then(|v| v.as_u64());
            let m = metrics::collect(&inbox, since).map_err(|e| e.to_string())?;
            serde_json::to_value(m).map_err(|e| e.to_string())
        }
        "tail_logs" => {
            let inbox = Inbox::open(&cfg.factory.state_root).map_err(|e| e.to_string())?;
            let last = args.get("last").and_then(|v| v.as_u64()).unwrap_or(20) as usize;
            let kind = args.get("kind").and_then(|v| v.as_str());
            let events = metrics::tail(&inbox, last, kind).map_err(|e| e.to_string())?;
            serde_json::to_value(&events).map_err(|e| e.to_string())
        }
        "emit_event" => {
            let mut cmd = json!({
                "cmd": "emit",
                "kind": args["kind"],
                "source": args["source"],
            });
            if args.get("payload").is_some() {
                cmd["payload"] = args["payload"].clone();
            }
            control_call(cfg, &cmd.to_string())
        }
        "open_ticket" => {
            let mut cmd = json!({ "cmd": "open", "ticket": args["ticket"] });
            if args.get("base").is_some() {
                cmd["base"] = args["base"].clone();
            }
            control_call(cfg, &cmd.to_string())
        }
        "close_ticket" => control_call(
            cfg,
            &json!({ "cmd": "close", "ticket": args["ticket"] }).to_string(),
        ),
        _ => unreachable!("the tool table is the only definition"),
    }
}

/// One control line over the local socket; a reply with "ok": false is a
/// tool error carrying the reply's error.
#[cfg(unix)]
fn control_call(cfg: &Config, line: &str) -> Result<Value, String> {
    let reply = control::send(&cfg.factory.state_root, line)?;
    if reply.get("ok") == Some(&json!(false)) {
        return Err(reply
            .get("error")
            .and_then(|e| e.as_str())
            .unwrap_or("the control channel refused the command")
            .to_owned());
    }
    Ok(reply)
}

#[cfg(not(unix))]
fn control_call(_cfg: &Config, _line: &str) -> Result<Value, String> {
    Err("the control channel is Unix only".to_owned())
}

fn result_response(id: Value, result: Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string()
}

fn error_response(id: Value, code: i64, message: String) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message },
    })
    .to_string()
}
