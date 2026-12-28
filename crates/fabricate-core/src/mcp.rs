//! The MCP server (s20): the Model Context Protocol over stdio —
//! newline-delimited JSON-RPC 2.0, one message per line on stdin, one
//! response per line on stdout, nothing else on stdout (diagnostics go to
//! stderr). `handle_line` never panics; `serve` returns at EOF on stdin.
//!
//! Reads reuse the existing helpers (the status closure, `metrics`);
//! changes to the factory go over the existing control socket, so the
//! control channel's invariants (dispatcher-owned kinds refused, ticket
//! name checks) stay the single source of truth. The intake tools
//! (`land_submit`, `land_status`) work directly on the state root —
//! `land_submit` calls `qa::submit` and `land_status` reads the record
//! file — so they never touch the control socket and work with no
//! running daemon. No timers, no threads, no network sockets: stdio
//! only (docs/RULES.md §1).

use std::borrow::Cow;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::config::Config;
use crate::control;
use crate::inbox::Inbox;
use crate::metrics;
use crate::projects;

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
        "resources/list" => result_response(id, resources_list()),
        "resources/templates/list" => result_response(id, resource_templates_list()),
        "resources/read" => resources_read_response(cfg, status, id, params),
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

/// The multiplexed [`handle_line`]: no factory config of its own, every
/// registered project served from the `FABRICATE_PROJECTS` registry,
/// re-read on every call. Same framing and never-panics guarantee as
/// [`handle_line`]; the status closure is applied to the resolved
/// project's config.
pub fn handle_line_all_projects(status: StatusFn, line: &str) -> Option<String> {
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
        "tools/list" => result_response(id, json!({ "tools": tools_list_all_projects() })),
        "tools/call" => call_response_all_projects(status, id, params),
        "resources/list" => result_response(id, resources_list()),
        "resources/templates/list" => result_response(id, resource_templates_list()),
        "resources/read" => resources_read_response_all_projects(status, id, params),
        other => error_response(id, -32601, format!("Method not found: {other}")),
    })
}

/// The multiplexed [`serve`]: serve lines of JSON-RPC until EOF, the way
/// [`serve`] does, but answering from every registered project.
pub fn serve_all_projects<R: BufRead, W: Write>(
    status: StatusFn,
    input: R,
    mut output: W,
) -> io::Result<()> {
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = handle_line_all_projects(status, &line) {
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
#[derive(Clone, Copy)]
struct Arg {
    name: &'static str,
    /// The JSON type: "string", "integer", "boolean", "object",
    /// "string_array" (an array of strings) or "any" (no type in the
    /// schema; any JSON value).
    ty: &'static str,
    /// "minimum" for integers.
    min: Option<u64>,
    required: bool,
    /// The value used when the argument is absent (optional arguments only).
    default: Option<ArgDefault>,
    /// When set, the argument must be one of these values; rendered as
    /// "enum" in the schema.
    choices: Option<&'static [&'static str]>,
}

#[derive(Clone, Copy)]
enum ArgDefault {
    Int(u64),
    Str(&'static str),
    Bool(bool),
}

impl ArgDefault {
    fn value(&self) -> Value {
        match self {
            ArgDefault::Int(n) => json!(n),
            ArgDefault::Str(s) => json!(s),
            ArgDefault::Bool(b) => json!(b),
        }
    }
}

impl Arg {
    /// A string argument, required or optional.
    const fn str(name: &'static str, required: bool) -> Arg {
        Arg {
            name,
            ty: "string",
            min: None,
            required,
            default: None,
            choices: None,
        }
    }
    /// An optional string argument with a default.
    const fn str_default(name: &'static str, default: &'static str) -> Arg {
        Arg {
            name,
            ty: "string",
            min: None,
            required: false,
            default: Some(ArgDefault::Str(default)),
            choices: None,
        }
    }
    /// A required string argument that must be one of `choices`.
    const fn str_enum(name: &'static str, choices: &'static [&'static str]) -> Arg {
        Arg {
            name,
            ty: "string",
            min: None,
            required: true,
            default: None,
            choices: Some(choices),
        }
    }
    /// An optional string argument that must be one of `choices`,
    /// defaulting to `default` when absent.
    const fn str_enum_default(
        name: &'static str,
        choices: &'static [&'static str],
        default: &'static str,
    ) -> Arg {
        Arg {
            name,
            ty: "string",
            min: None,
            required: false,
            default: Some(ArgDefault::Str(default)),
            choices: Some(choices),
        }
    }
    /// An optional string-array argument: an array of strings, rendered
    /// as `{"type": "array", "items": {"type": "string"}}`.
    const fn string_array(name: &'static str) -> Arg {
        Arg {
            name,
            ty: "string_array",
            min: None,
            required: false,
            default: None,
            choices: None,
        }
    }
    /// An optional non-negative integer argument.
    const fn int(name: &'static str, default: Option<u64>) -> Arg {
        Arg {
            name,
            ty: "integer",
            min: Some(0),
            required: false,
            default: match default {
                Some(n) => Some(ArgDefault::Int(n)),
                None => None,
            },
            choices: None,
        }
    }
    /// An optional object argument.
    const fn obj(name: &'static str) -> Arg {
        Arg {
            name,
            ty: "object",
            min: None,
            required: false,
            default: None,
            choices: None,
        }
    }
    /// A required argument of any JSON type.
    const fn any(name: &'static str) -> Arg {
        Arg {
            name,
            ty: "any",
            min: None,
            required: true,
            default: None,
            choices: None,
        }
    }
    /// An optional boolean argument with a default.
    const fn bool_default(name: &'static str, default: bool) -> Arg {
        Arg {
            name,
            ty: "boolean",
            min: None,
            required: false,
            default: Some(ArgDefault::Bool(default)),
            choices: None,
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
        args: &[Arg::int("since_ms", None)],
    },
    Tool {
        name: "tail_logs",
        description: "The last events of the inbox audit trail, oldest first, optionally filtered by kind (`gate.*` is a prefix match).",
        args: &[Arg::int("last", Some(20)), Arg::str("kind", false)],
    },
    Tool {
        name: "emit_event",
        description: "Emit an event of a caller-chosen kind into the inbox through the control socket; dispatcher-owned kinds are refused.",
        args: &[
            Arg::str("kind", true),
            Arg::obj("payload"),
            Arg::str_default("source", "mcp"),
        ],
    },
    Tool {
        name: "open_ticket",
        description: "Open a ticket: emit `ticket.opened` through the control socket; the daemon (or the next drain) creates its worktree.",
        args: &[Arg::str("ticket", true), Arg::str("base", false)],
    },
    Tool {
        name: "close_ticket",
        description: "Close a ticket: emit `ticket.closed` through the control socket; the daemon (or the next drain) removes its worktree.",
        args: &[Arg::str("ticket", true)],
    },
    Tool {
        name: "list_tickets",
        description: "Every tracked ticket with its context: title, stage, plan, code, gate, plant-manager and pull-request status, and the jobs running for it.",
        args: &[],
    },
    Tool {
        name: "get_ticket",
        description: "The full view of one ticket: its ticket, plan, code, gate, plant-manager and merge records, the spec text, and its recent events.",
        args: &[Arg::str("ticket", true)],
    },
    Tool {
        name: "pm_decide",
        description: "Record the plant manager's decision on a ticket's latest review (approve, revise or respec) through the control socket, posting it when configured.",
        args: &[
            Arg::str("ticket", true),
            Arg::str_enum("decision", &["approve", "revise", "respec"]),
            Arg::str("note", false),
            Arg::str_default("by", "mcp"),
        ],
    },
    Tool {
        name: "resolve_gate",
        description: "Resolve a gate held on a ticket (pass or fail) through the control socket; refused when the ticket's gate is not held.",
        args: &[
            Arg::str("ticket", true),
            Arg::str_enum("decision", &["pass", "fail"]),
            Arg::str("reason", false),
            Arg::str_default("by", "mcp"),
        ],
    },
    Tool {
        name: "get_config",
        description: "The factory's configuration: workers, coders, gates/CI, System 1, webhook, plant manager and repo/paths, with no secret values (the same JSON as `fabricated config`); with `project`, the named registered project's config instead.",
        args: &[Arg::str("project", false)],
    },
    Tool {
        name: "project_status",
        description: "The project's status: version, repo, ticket counts, gate pass rate and everything waiting on a human (the same JSON as `fabricated project-status`); with `project`, the named registered project's status instead.",
        args: &[Arg::str("project", false)],
    },
    Tool {
        name: "code_graph",
        description: "The managed repo's code dependency graph across Rust, Python, JavaScript/TypeScript and Go in one graph, at a chosen level: \"crate\" (the default) is the Rust crates and the other languages' packages as nodes with the dependency/import edges between them as edges; \"module\" adds the modules as nodes with their contains and imports/uses edges (the same JSON as `fabricated graph [--modules]`); with `project`, the named registered project's repo instead.",
        args: &[Arg::str("level", false), Arg::str("project", false)],
    },
    Tool {
        name: "set_config",
        description: "Change one factory setting in fabricate.toml by its get_config key. Comments and formatting are preserved, the result is re-validated before writing, and a successful write is audited as a config.changed event. Secret keys are refused; dry_run validates without writing.",
        args: &[
            Arg::str("key", true),
            Arg::any("value"),
            Arg::bool_default("dry_run", false),
        ],
    },
    Tool {
        name: "list_plugins",
        description: "The plugin/source registry in fabricate.toml: every entry with its kind, source, version and enabled state, optionally filtered by kind, with the counts of the list and the kinds table.",
        args: &[Arg::str("kind", false)],
    },
    Tool {
        name: "add_plugin",
        description: "Add one plugin or source to the registry in fabricate.toml: validate the name, kind, version and source, append a [[plugins]] entry, re-validate the file, write atomically and audit it as a config.changed event. dry_run validates without writing.",
        args: &[
            Arg::str("name", true),
            Arg::str("kind", true),
            Arg::str("source", true),
            Arg::str("version", false),
            Arg::bool_default("enabled", true),
            Arg::bool_default("dry_run", false),
        ],
    },
    Tool {
        name: "remove_plugin",
        description: "Remove one plugin or source from the registry in fabricate.toml by name, re-validating the file, writing atomically and auditing it as a config.changed event. dry_run validates without writing.",
        args: &[Arg::str("name", true), Arg::bool_default("dry_run", false)],
    },
    Tool {
        name: "enable_plugin",
        description: "Enable one plugin or source in the registry in fabricate.toml by name, re-validating the file, writing atomically and auditing it as a config.changed event. A no-op when the plugin is already enabled. dry_run validates without writing.",
        args: &[Arg::str("name", true), Arg::bool_default("dry_run", false)],
    },
    Tool {
        name: "disable_plugin",
        description: "Disable one plugin or source in the registry in fabricate.toml by name, re-validating the file, writing atomically and auditing it as a config.changed event. A no-op when the plugin is already disabled. dry_run validates without writing.",
        args: &[Arg::str("name", true), Arg::bool_default("dry_run", false)],
    },
    Tool {
        name: "list_projects",
        description: "The registered projects of this install with their config paths and the selected one; with include_status, each project's compact status, or its error when the config does not load.",
        args: &[Arg::bool_default("include_status", false)],
    },
    Tool {
        name: "add_project",
        description: "Add a project to the user-level project registry: the name is validated, the config (an absolute path to a fabricate.toml) is canonicalized and loaded, and the entry is appended, re-validating the registry, writing atomically and auditing a projects.changed event in the project's own inbox. The first project added to an empty registry becomes the selected one. dry_run validates without writing.",
        args: &[
            Arg::str("name", true),
            Arg::str("config", true),
            Arg::bool_default("dry_run", false),
        ],
    },
    Tool {
        name: "remove_project",
        description: "Remove a project from the user-level project registry by name, re-validating the registry, writing atomically and auditing a projects.changed event in the project's own inbox. Removing the selected project clears the selection. dry_run validates without writing.",
        args: &[Arg::str("name", true), Arg::bool_default("dry_run", false)],
    },
    Tool {
        name: "use_project",
        description: "Select a project in the user-level project registry, re-validating the registry, writing atomically and auditing a projects.changed event in the project's own inbox. dry_run validates without writing.",
        args: &[Arg::str("name", true), Arg::bool_default("dry_run", false)],
    },
    Tool {
        name: "land_submit",
        description: "Submit a land or check request: validate it, persist the queued QA record at <state_root>/state/qa/<request_id>.json, and wake the factory with one land.requested (mode land) or qa.requested (mode check) inbox event. It calls qa::submit directly, never through the control socket, so it works with no running daemon. project names the request's project (the factory name when absent). Returns {\"request_id\": \"<id>\"}.",
        args: &[
            Arg::str("ref", false),
            Arg::str("patch", false),
            Arg::str_enum_default("mode", &["land", "check"], "land"),
            Arg::string_array("jobs"),
            Arg::string_array("targets"),
            Arg::str("project", false),
        ],
    },
    Tool {
        name: "land_status",
        description: "The stored QA record for a request id, read as JSON from <state_root>/state/qa/<request_id>.json. The id must be non-empty and contain no /, \\ or ..; a missing or unreadable record is a tool error.",
        args: &[Arg::str("request_id", true)],
    },
];

/// The registry tools: registry-wide, they take no `project` argument and
/// ignore routing in the multiplexed server.
static REGISTRY_TOOLS: &[&str] = &[
    "list_projects",
    "add_project",
    "remove_project",
    "use_project",
];

/// Whether `name` is one of the registry tools.
fn is_registry_tool(name: &str) -> bool {
    REGISTRY_TOOLS.contains(&name)
}

/// One MCP resource: a fixed read of one tool. The one table drives both
/// `resources/list` and `resources/read`, and the read goes through the
/// same [`run_tool`] as `tools/call`, so there is no second
/// implementation.
struct Resource {
    uri: &'static str,
    name: &'static str,
    description: &'static str,
    /// The tool the resource reads.
    tool: &'static str,
    /// The fixed arguments the tool is called with.
    args: &'static [(&'static str, ArgDefault)],
}

static RESOURCES: &[Resource] = &[
    Resource {
        uri: "fabricate://state",
        name: "factory state",
        description: "The factory's current state (the factory_status tool).",
        tool: "factory_status",
        args: &[],
    },
    Resource {
        uri: "fabricate://metrics",
        name: "metrics",
        description: "The inbox audit trail summarized (the get_metrics tool).",
        tool: "get_metrics",
        args: &[],
    },
    Resource {
        uri: "fabricate://logs/recent",
        name: "recent logs",
        description: "The last 20 inbox events (the tail_logs tool).",
        tool: "tail_logs",
        args: &[("last", ArgDefault::Int(20))],
    },
    Resource {
        uri: "fabricate://tickets",
        name: "tickets",
        description: "Every tracked ticket with its context (the list_tickets tool).",
        tool: "list_tickets",
        args: &[],
    },
    Resource {
        uri: "fabricate://config",
        name: "config",
        description: "The factory's configuration (the get_config tool).",
        tool: "get_config",
        args: &[],
    },
    Resource {
        uri: "fabricate://project",
        name: "project status",
        description: "The project's status (the project_status tool).",
        tool: "project_status",
        args: &[],
    },
    Resource {
        uri: "fabricate://graph",
        name: "code graph",
        description: "The managed repo's code dependency graph across Rust, Python, JavaScript/TypeScript and Go (the code_graph tool).",
        tool: "code_graph",
        args: &[],
    },
    Resource {
        uri: "fabricate://plugins",
        name: "plugins",
        description: "The plugin/source registry in fabricate.toml (the list_plugins tool).",
        tool: "list_plugins",
        args: &[],
    },
];

impl Tool {
    /// The JSON Schema for the tool's own arguments.
    fn schema(&self) -> Value {
        schema_for(self.args)
    }

    /// Check `arguments` against the tool's own schema and fill in the
    /// defaults.
    fn validate(&self, args: &Value) -> Result<Value, String> {
        validate_for(self.args, args)
    }

    /// The multiplexed argument list: the tool's own arguments plus the
    /// optional routing `project` argument, which every non-registry tool
    /// gains (a tool that already declares `project` keeps its own).
    fn effective_args_all_projects(&self) -> Vec<Arg> {
        let mut args: Vec<Arg> = self.args.to_vec();
        if !args.iter().any(|a| a.name == "project") {
            args.push(Arg::str("project", false));
        }
        args
    }

    /// The `tools/list` input schema in the multiplexed server: every
    /// non-registry tool advertises the optional `project` routing
    /// argument; the registry tools keep their own schemas.
    fn schema_all_projects(&self) -> Value {
        if is_registry_tool(self.name) {
            self.schema()
        } else {
            schema_for(&self.effective_args_all_projects())
        }
    }

    /// `validate` in the multiplexed server: the registry tools validate
    /// their own arguments (a `project` argument is an unknown argument);
    /// every other tool also accepts the optional `project`.
    fn validate_all_projects(&self, args: &Value) -> Result<Value, String> {
        if is_registry_tool(self.name) {
            self.validate(args)
        } else {
            validate_for(&self.effective_args_all_projects(), args)
        }
    }
}

/// The JSON Schema for an argument list. An "any" argument has no type:
/// any JSON value is accepted. A "string_array" argument renders as
/// `{"type": "array", "items": {"type": "string"}}`.
fn schema_for(args: &[Arg]) -> Value {
    let mut props = Map::new();
    for a in args {
        let mut p = match a.ty {
            "any" => json!({}),
            "string_array" => json!({ "type": "array", "items": { "type": "string" } }),
            other => json!({ "type": other }),
        };
        if let Some(min) = a.min {
            p["minimum"] = json!(min);
        }
        if let Some(choices) = a.choices {
            p["enum"] = json!(choices);
        }
        props.insert(a.name.to_owned(), p);
    }
    let mut s = json!({
        "type": "object",
        "properties": props,
        "additionalProperties": false,
    });
    let required: Vec<&str> = args.iter().filter(|a| a.required).map(|a| a.name).collect();
    if !required.is_empty() {
        s["required"] = json!(required);
    }
    s
}

/// Check `arguments` against an argument list's schema and fill in the
/// defaults.
fn validate_for(args: &[Arg], value: &Value) -> Result<Value, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "arguments must be an object".to_owned())?;
    let mut out = Map::new();
    for a in args {
        match obj.get(a.name) {
            Some(v) => {
                if !valid_value(v, a.ty, a.min) {
                    return Err(if a.ty == "string_array" {
                        format!("`{}` must be an array of strings", a.name)
                    } else {
                        format!("`{}` must be a {}", a.name, a.ty)
                    });
                }
                if let Some(choices) = a.choices {
                    if !v.as_str().is_some_and(|s| choices.contains(&s)) {
                        return Err(format!(
                            "`{}` must be one of {}",
                            a.name,
                            choices.join(", ")
                        ));
                    }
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
        if !args.iter().any(|a| a.name == *k) {
            return Err(format!("unknown argument `{k}`"));
        }
    }
    Ok(Value::Object(out))
}

fn valid_value(v: &Value, ty: &str, min: Option<u64>) -> bool {
    match ty {
        "any" => true,
        "string" => v.is_string(),
        "boolean" => v.is_boolean(),
        "object" => v.is_object(),
        "string_array" => v.as_array().is_some_and(|a| a.iter().all(Value::is_string)),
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

/// The multiplexed `tools/list`: every non-registry tool advertises the
/// optional `project` routing argument; the registry tools are unchanged.
fn tools_list_all_projects() -> Vec<Value> {
    TOOLS
        .iter()
        .map(|t| {
            json!({
                "name": t.name,
                "description": t.description,
                "inputSchema": t.schema_all_projects(),
            })
        })
        .collect()
}

/// The resources, in table order.
fn resources_list() -> Value {
    let resources = RESOURCES
        .iter()
        .map(|r| {
            json!({
                "uri": r.uri,
                "name": r.name,
                "description": r.description,
                "mimeType": "application/json",
            })
        })
        .collect::<Vec<_>>();
    json!({ "resources": resources })
}

/// The resource templates: one per resource in the same table, in table
/// order, each advertising the optional `?project=` query that
/// `resources/read` accepts.
fn resource_templates_list() -> Value {
    let templates = RESOURCES
        .iter()
        .map(|r| {
            json!({
                "uriTemplate": format!("{}{{?project}}", r.uri),
                "name": format!("{} (per project)", r.name),
                "description": format!(
                    "{} Add ?project=<name> to read a registered project instead.",
                    r.description
                ),
                "mimeType": "application/json",
            })
        })
        .collect::<Vec<_>>();
    json!({ "resourceTemplates": templates })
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
        "capabilities": { "tools": {}, "resources": {} },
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
        Err(e) => {
            let mut result = json!({
                "content": [{ "type": "text", "text": e.message }],
                "isError": true,
            });
            if let Some(d) = e.data {
                result["data"] = d;
            }
            result_response(id, result)
        }
    }
}

/// The multiplexed `tools/call`: validate against the all-projects schema
/// (every non-registry tool accepts the optional `project` routing
/// argument) and dispatch through [`run_tool_all_projects`].
fn call_response_all_projects(status: StatusFn, id: Value, params: Option<&Value>) -> String {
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
    let args = match tool.validate_all_projects(&args) {
        Ok(a) => a,
        Err(detail) => return error_response(id, -32602, format!("Invalid params: {detail}")),
    };
    match run_tool_all_projects(status, tool, &args) {
        Ok(v) => result_response(
            id,
            json!({
                "content": [{ "type": "text", "text": v.to_string() }],
                "isError": false,
            }),
        ),
        Err(e) => {
            let mut result = json!({
                "content": [{ "type": "text", "text": e.message }],
                "isError": true,
            });
            if let Some(d) = e.data {
                result["data"] = d;
            }
            result_response(id, result)
        }
    }
}

/// `resources/read`: look the uri up in the one table and run the tool it
/// names through the same [`run_tool`] as `tools/call`. The uri may carry
/// one optional query, `?project=<name>`, which selects the named
/// registered project's config for the read; without it the read is
/// byte-for-byte the server's own. A missing or non-string uri, a
/// malformed query, an unknown uri, and an unresolvable project are
/// -32602; a tool that fails at run time is -32603.
fn resources_read_response(
    cfg: &Config,
    status: StatusFn,
    id: Value,
    params: Option<&Value>,
) -> String {
    let uri = match params.and_then(|p| p.get("uri")) {
        Some(u) if u.is_string() => u.as_str().unwrap(),
        _ => {
            return error_response(
                id,
                -32602,
                "Invalid params: params.uri must be a string".to_owned(),
            )
        }
    };
    let (base, project) = match split_resource_uri(uri) {
        Ok(sp) => sp,
        Err(detail) => {
            return error_response_data(
                id,
                -32602,
                format!("Invalid params: {detail}"),
                Some(project_error_data(Some(uri), "bad_query", None)),
            )
        }
    };
    let resource = match RESOURCES.iter().find(|r| r.uri == base) {
        Some(r) => r,
        None => {
            return error_response_data(
                id,
                -32602,
                format!("Resource not found: {uri}"),
                Some(json!({ "uri": uri })),
            )
        }
    };
    let cfg = match project_config(cfg, project.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            return error_response_data(
                id,
                -32602,
                format!("Invalid params: {}", e.message),
                Some(project_error_data(
                    Some(uri),
                    e.reason.unwrap_or(projects::REASON_CONFIG_UNLOADABLE),
                    e.project.as_deref().or(project.as_deref()),
                )),
            )
        }
    };
    let tool = TOOLS
        .iter()
        .find(|t| t.name == resource.tool)
        .expect("the resource table names real tools");
    let mut args = Map::new();
    for (name, value) in resource.args {
        args.insert((*name).to_owned(), value.value());
    }
    match run_tool(&cfg, status, tool, &Value::Object(args)) {
        Ok(v) => result_response(
            id,
            json!({
                "contents": [{
                    "uri": uri,
                    "mimeType": "application/json",
                    "text": v.to_string(),
                }],
            }),
        ),
        Err(e) => error_response(id, -32603, format!("Internal error: {}", e.message)),
    }
}

/// The multiplexed `resources/read`: the `?project=` query resolves like
/// the tool's `project` argument, and a uri without the query applies the
/// same omitted-project rule. An unresolvable project is a -32602
/// carrying the uri, the reason and the name; a tool that fails at run
/// time is -32603.
fn resources_read_response_all_projects(
    status: StatusFn,
    id: Value,
    params: Option<&Value>,
) -> String {
    let uri = match params.and_then(|p| p.get("uri")) {
        Some(u) if u.is_string() => u.as_str().unwrap(),
        _ => {
            return error_response(
                id,
                -32602,
                "Invalid params: params.uri must be a string".to_owned(),
            )
        }
    };
    let (base, project) = match split_resource_uri(uri) {
        Ok(sp) => sp,
        Err(detail) => {
            return error_response_data(
                id,
                -32602,
                format!("Invalid params: {detail}"),
                Some(project_error_data(Some(uri), "bad_query", None)),
            )
        }
    };
    let resource = match RESOURCES.iter().find(|r| r.uri == base) {
        Some(r) => r,
        None => {
            return error_response_data(
                id,
                -32602,
                format!("Resource not found: {uri}"),
                Some(json!({ "uri": uri })),
            )
        }
    };
    let resolved = match resolve_all_projects(project.as_deref()) {
        Ok(r) => r,
        Err(e) => {
            return error_response_data(
                id,
                -32602,
                format!("Invalid params: {}", e.message),
                Some(resolution_error_data(uri, &e)),
            )
        }
    };
    let tool = TOOLS
        .iter()
        .find(|t| t.name == resource.tool)
        .expect("the resource table names real tools");
    let mut args = Map::new();
    for (arg_name, value) in resource.args {
        args.insert((*arg_name).to_owned(), value.value());
    }
    match run_tool_inner(
        &resolved.cfg,
        status,
        tool,
        &Value::Object(args),
        Some(resolved.name.as_str()),
    ) {
        Ok(v) => result_response(
            id,
            json!({
                "contents": [{
                    "uri": uri,
                    "mimeType": "application/json",
                    "text": v.to_string(),
                }],
            }),
        ),
        Err(e) => error_response(id, -32603, format!("Internal error: {e}")),
    }
}

/// Split a resource uri at the first `?`: the base uri (looked up in the
/// table) and the optional, percent-decoded project name. The query may
/// contain only one key, `project`, with a non-empty value that must be
/// valid percent-encoding; project names are `[a-z0-9-_]` by
/// `projects::validate_name`.
fn split_resource_uri(uri: &str) -> Result<(&str, Option<String>), String> {
    let Some((base, query)) = uri.split_once('?') else {
        return Ok((uri, None));
    };
    let mut project: Option<String> = None;
    for pair in query.split('&') {
        let (key, value) = pair
            .split_once('=')
            .ok_or_else(|| format!("the query of {uri} must be key=value pairs"))?;
        if key != "project" {
            return Err(format!(
                "unknown query key `{key}` (only `project` is accepted)"
            ));
        }
        if value.is_empty() {
            return Err("the `project` query value must not be empty".to_owned());
        }
        if project.is_some() {
            return Err("the `project` query key is repeated".to_owned());
        }
        let decoded = percent_decode(value)
            .ok_or_else(|| "the project query value is not valid percent-encoding".to_owned())?;
        project = Some(decoded);
    }
    Ok((base, project))
}

/// Percent-decode one query value: `%HH` (two hex digits, either case)
/// becomes that byte, every other byte is copied, and `+` stays a
/// literal plus. `None` when the encoding is malformed (a trailing `%`,
/// one hex digit, a non-hex digit) or the decoded bytes are not valid
/// UTF-8. Shared with the multiplexed webhook router, which decodes the
/// project segment of `/webhook/<project>`.
pub fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = hex_val(bytes.get(i + 1)?)?;
            let lo = hex_val(bytes.get(i + 2)?)?;
            out.push(hi * 16 + lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The value of one hex digit, in either case.
fn hex_val(b: &u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// One tool failure: the message is the tool error text and `data` the
/// optional machine-readable detail (the project errors'
/// [`project_error_data`]).
struct ToolError {
    message: String,
    data: Option<Value>,
}

impl From<String> for ToolError {
    fn from(message: String) -> Self {
        Self {
            message,
            data: None,
        }
    }
}

/// A project-selection failure: the message is the tool error text,
/// `reason` names the failure class ("unknown_project",
/// "registry_unreadable" or "config_unloadable") and `project` the
/// requested name, when known.
pub struct ProjectError {
    pub message: String,
    pub reason: Option<&'static str>,
    pub project: Option<String>,
}

impl From<String> for ProjectError {
    fn from(message: String) -> Self {
        Self {
            message,
            reason: None,
            project: None,
        }
    }
}

/// The shared `data` object of the project-related -32602 errors of
/// `resources/read`: the requested uri (when known), the reason
/// ("unknown_project", "registry_unreadable", "config_unloadable" or
/// "bad_query") and the requested project name (when known).
fn project_error_data(uri: Option<&str>, reason: &str, project: Option<&str>) -> Value {
    let mut data = json!({ "reason": reason });
    if let Some(u) = uri {
        data["uri"] = json!(u);
    }
    if let Some(p) = project {
        data["project"] = json!(p);
    }
    data
}

/// A project-selection failure as a tool error: the same message text and
/// the shared [`project_error_data`] (no uri, the tools carry none).
fn project_tool_error(e: ProjectError) -> ToolError {
    ToolError {
        message: e.message,
        data: Some(project_error_data(
            None,
            e.reason.unwrap_or(projects::REASON_CONFIG_UNLOADABLE),
            e.project.as_deref(),
        )),
    }
}

/// The named registered project's config (or the registry's selected
/// project's when `project` is `None`), loaded and resolved the way the
/// daemon loads it, with the resolved project name. An unreadable
/// registry, an unknown project (or no selection) or an unloadable
/// config is a [`ProjectError`].
pub fn load_project_config(
    registry: &Path,
    project: Option<&str>,
) -> Result<(String, Config), ProjectError> {
    let name = project.map(str::to_owned);
    let unreadable = |message: String| ProjectError {
        message,
        reason: Some("registry_unreadable"),
        project: name.clone(),
    };
    let unloadable = |message: String| ProjectError {
        message,
        reason: Some(projects::REASON_CONFIG_UNLOADABLE),
        project: name.clone(),
    };
    let reg = projects::load_checked(registry).map_err(|e| unreadable(e.to_string()))?;
    let cfg_path = projects::resolve_checked(&reg, project).map_err(|e| match e {
        projects::ResolveError::Unknown(m) => ProjectError {
            message: m,
            reason: Some("unknown_project"),
            project: name.clone(),
        },
        projects::ResolveError::RegistryUnreadable(m) => unreadable(m),
        projects::ResolveError::Other(m) => unloadable(m),
    })?;
    let resolved = reg
        .projects
        .iter()
        .find(|p| p.config == cfg_path)
        .expect("resolve_checked only returns listed configs")
        .name
        .clone();
    let cfg = Config::load_resolved(&cfg_path).map_err(|e| unloadable(e.to_string()))?;
    Ok((resolved, cfg))
}

/// The config a tool's optional `project` argument selects: absent, the
/// server's own config (byte-for-byte unchanged); present, the named
/// registered project's config through [`load_project_config`].
fn project_config<'a>(
    cfg: &'a Config,
    project: Option<&str>,
) -> Result<Cow<'a, Config>, ProjectError> {
    let Some(name) = project else {
        return Ok(Cow::Borrowed(cfg));
    };
    let name = name.to_owned();
    let path = projects::registry_path_from_env().map_err(|message| ProjectError {
        message,
        reason: Some("registry_unreadable"),
        project: Some(name.clone()),
    })?;
    let (_, cfg) = load_project_config(&path, Some(&name))?;
    Ok(Cow::Owned(cfg))
}

/// One registered project resolved for a multiplexed call: its registry
/// name and its loaded config.
struct ResolvedProject {
    name: String,
    cfg: Config,
}

/// Resolve the target of a multiplexed call: a given `project` loads that
/// registered project's config; an omitted one uses the sole registered
/// project, is a `project_required` error listing the names when several
/// are registered, and an error naming the registry path when none are.
/// The registry is re-read on every call, so projects added or removed
/// while the server runs are seen.
fn resolve_all_projects(project: Option<&str>) -> Result<ResolvedProject, ProjectError> {
    let path = projects::registry_path_from_env().map_err(|message| ProjectError {
        message,
        reason: Some("registry_unreadable"),
        project: project.map(str::to_owned),
    })?;
    let name = match project {
        Some(n) => n.to_owned(),
        None => {
            let reg = projects::load_checked(&path).map_err(|e| ProjectError {
                message: e.to_string(),
                reason: Some("registry_unreadable"),
                project: None,
            })?;
            match reg.projects.len() {
                0 => {
                    return Err(ProjectError {
                        message: format!(
                            "no projects are registered at {}; add one with the add_project tool",
                            path.display()
                        ),
                        reason: None,
                        project: None,
                    })
                }
                1 => reg.projects[0].name.clone(),
                _ => {
                    let names: Vec<&str> = reg.projects.iter().map(|p| p.name.as_str()).collect();
                    return Err(ProjectError {
                        message: format!(
                            "`project` is required: several projects are registered ({})",
                            names.join(", ")
                        ),
                        reason: Some("project_required"),
                        project: None,
                    });
                }
            }
        }
    };
    let (name, cfg) = load_project_config(&path, Some(name.as_str()))?;
    Ok(ResolvedProject { name, cfg })
}

/// A multiplexed resolution failure as a tool error: the message and,
/// when the failure has a reason, the shared project `data` (no uri, the
/// tools carry none). A failure without a reason (no projects registered)
/// carries no `data`.
fn all_projects_tool_error(e: ProjectError) -> ToolError {
    match e.reason {
        Some(reason) => ToolError {
            message: e.message,
            data: Some(project_error_data(None, reason, e.project.as_deref())),
        },
        None => ToolError {
            message: e.message,
            data: None,
        },
    }
}

/// The `data` of the multiplexed `resources/read` -32602 for an
/// unresolvable project: the requested uri, the reason (when the failure
/// has one) and the requested project name (when known).
fn resolution_error_data(uri: &str, e: &ProjectError) -> Value {
    let mut data = json!({ "uri": uri });
    if let Some(reason) = e.reason {
        data["reason"] = json!(reason);
    }
    if let Some(p) = &e.project {
        data["project"] = json!(p);
    }
    data
}

/// The user-level project registry path and the `dry_run` flag, shared by
/// the project-editing tools.
fn registry_and_dry_run(args: &Value) -> Result<(PathBuf, bool), String> {
    Ok((
        projects::registry_path_from_env()?,
        args.get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    ))
}

/// Run one validated tool. A runtime failure is a tool error (`isError`
/// true), not a JSON-RPC error.
fn run_tool(cfg: &Config, status: StatusFn, tool: &Tool, args: &Value) -> Result<Value, ToolError> {
    if is_registry_tool(tool.name) {
        return run_registry_tool(tool, args).map_err(ToolError::from);
    }
    // The project-aware tools run against the named project's config
    // instead of the server's own. `land_submit` takes a `project`
    // argument too, but it names the request's project, not a config to
    // load: it always runs on the server's own config.
    let cfg: Cow<'_, Config> = match tool.name {
        "get_config" | "project_status" | "code_graph" => {
            project_config(cfg, args.get("project").and_then(Value::as_str))
                .map_err(project_tool_error)?
        }
        _ => Cow::Borrowed(cfg),
    };
    run_tool_inner(&cfg, status, tool, args, None).map_err(ToolError::from)
}

/// The multiplexed dispatch: the registry tools run registry-wide, every
/// other tool resolves its target project and runs on the resolved config
/// with the resolved name as the `land_submit` request label.
fn run_tool_all_projects(status: StatusFn, tool: &Tool, args: &Value) -> Result<Value, ToolError> {
    if is_registry_tool(tool.name) {
        return run_registry_tool(tool, args).map_err(ToolError::from);
    }
    let resolved = resolve_all_projects(args.get("project").and_then(Value::as_str))
        .map_err(all_projects_tool_error)?;
    run_tool_inner(
        &resolved.cfg,
        status,
        tool,
        args,
        Some(resolved.name.as_str()),
    )
    .map_err(ToolError::from)
}

/// The registry tools' dispatch: registry-wide, they take no `project`
/// argument and ignore routing.
fn run_registry_tool(tool: &Tool, args: &Value) -> Result<Value, String> {
    match tool.name {
        "list_projects" => {
            let path = projects::registry_path_from_env()?;
            if args
                .get("include_status")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                projects::list_projects_status(&path)
            } else {
                projects::list_projects(&path)
            }
        }
        "add_project" => {
            let (path, dry_run) = registry_and_dry_run(args)?;
            projects::add_project(
                &path,
                args["name"].as_str().unwrap(),
                Path::new(args["config"].as_str().unwrap()),
                dry_run,
            )
        }
        "remove_project" => {
            let (path, dry_run) = registry_and_dry_run(args)?;
            projects::remove_project(&path, args["name"].as_str().unwrap(), dry_run)
        }
        "use_project" => {
            let (path, dry_run) = registry_and_dry_run(args)?;
            projects::use_project(&path, args["name"].as_str().unwrap(), dry_run)
        }
        _ => unreachable!("the registry tools are the only callers"),
    }
}

/// The tool table's dispatch, on the resolved config. `project_label` is
/// the request label `land_submit` stores when the call was routed to a
/// named project (the multiplexed server); `None` keeps the single-project
/// meaning, where the `project` argument (or the factory name) labels the
/// request.
fn run_tool_inner(
    cfg: &Config,
    status: StatusFn,
    tool: &Tool,
    args: &Value,
    project_label: Option<&str>,
) -> Result<Value, String> {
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
        "list_tickets" => Ok(json!(crate::ticket_view::list(cfg)?)),
        "get_ticket" => crate::ticket_view::detail(cfg, args["ticket"].as_str().unwrap()),
        "pm_decide" => control_call(cfg, &decide_command("decide", args, "note")),
        "resolve_gate" => control_call(cfg, &decide_command("resolve", args, "reason")),
        "get_config" => Ok(crate::config_view::config_view(cfg)),
        "project_status" => crate::project_view::project_status(cfg),
        "code_graph" => crate::code_graph::graph_at_level(
            cfg,
            args.get("level").and_then(Value::as_str).unwrap_or("crate"),
        ),
        "land_submit" => {
            let mode = match args["mode"].as_str().unwrap() {
                "check" => crate::qa::QaMode::Check,
                _ => crate::qa::QaMode::Land,
            };
            let list = |key: &str| -> Vec<String> {
                args.get(key)
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let request = crate::qa::QaRequest {
                mode,
                r#ref: args.get("ref").and_then(Value::as_str).map(str::to_owned),
                patch: args.get("patch").and_then(Value::as_str).map(str::to_owned),
                jobs: list("jobs"),
                targets: list("targets"),
                project: project_label
                    .map(str::to_owned)
                    .or_else(|| {
                        args.get("project")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    })
                    .unwrap_or_else(|| cfg.factory.name.clone()),
            };
            // Directly on the state root, never through the control
            // socket: it works with no running daemon.
            let request_id =
                crate::qa::submit(&cfg.factory.state_root, &request).map_err(|e| e.to_string())?;
            Ok(json!({ "request_id": request_id }))
        }
        "land_status" => {
            let record = read_qa_record(
                &cfg.factory.state_root,
                args["request_id"].as_str().unwrap(),
            )?;
            serde_json::to_value(record).map_err(|e| e.to_string())
        }
        "set_config" => {
            let path = cfg.source_file()?;
            crate::config_edit::set_config(
                path,
                args["key"].as_str().unwrap(),
                &args["value"],
                args.get("dry_run")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            )
        }
        "list_plugins" => {
            crate::plugins::list_plugins(cfg, args.get("kind").and_then(Value::as_str))
        }
        "add_plugin" => {
            let path = cfg.source_file()?;
            crate::plugins::add_plugin(
                path,
                args["name"].as_str().unwrap(),
                args["kind"].as_str().unwrap(),
                args["source"].as_str().unwrap(),
                args.get("version").and_then(Value::as_str),
                args.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                args.get("dry_run")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            )
        }
        "remove_plugin" => {
            let path = cfg.source_file()?;
            crate::plugins::remove_plugin(
                path,
                args["name"].as_str().unwrap(),
                args.get("dry_run")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            )
        }
        "enable_plugin" => toggle_plugin(cfg, args, true),
        "disable_plugin" => toggle_plugin(cfg, args, false),
        _ => unreachable!("the tool table is the only definition"),
    }
}

/// The stored QA record for `request_id`, read from
/// `<state_root>/state/qa/<request_id>.json`. The id must be non-empty
/// and contain no `/`, `\` or `..`: it names a file, so a traversal
/// would read outside the qa directory. Shared by the `land_status`
/// tool and the CLI `qa status`.
pub fn read_qa_record(state_root: &Path, request_id: &str) -> Result<crate::qa::QaRecord, String> {
    if request_id.is_empty()
        || request_id.contains('/')
        || request_id.contains('\\')
        || request_id.contains("..")
    {
        return Err(format!(
            "`request_id` `{request_id}` is invalid: it must be non-empty and contain no `/`, `\\` or `..`"
        ));
    }
    let path = state_root
        .join("state")
        .join("qa")
        .join(format!("{request_id}.json"));
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("no QA record `{request_id}` at {}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| {
        format!(
            "the QA record at {} is not a QA record: {e}",
            path.display()
        )
    })
}

/// The enable/disable tools share one path: the config file path check of
/// the other plugin tools, then `set_plugin_enabled` with the fixed state.
fn toggle_plugin(cfg: &Config, args: &Value, enabled: bool) -> Result<Value, String> {
    let path = cfg.source_file()?;
    crate::plugins::set_plugin_enabled(
        path,
        args["name"].as_str().unwrap(),
        enabled,
        args.get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    )
}

/// The control line for the decision tools: the fixed fields plus the
/// optional note/reason, omitted when absent.
fn decide_command(cmd: &str, args: &Value, optional: &str) -> String {
    let mut c = json!({
        "cmd": cmd,
        "ticket": args["ticket"],
        "decision": args["decision"],
        "by": args["by"],
    });
    if args.get(optional).is_some() {
        c[optional] = args[optional].clone();
    }
    c.to_string()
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
    error_response_data(id, code, message, None)
}

/// An error response with an optional `data` member.
fn error_response_data(id: Value, code: i64, message: String, data: Option<Value>) -> String {
    let mut error = json!({ "code": code, "message": message });
    if let Some(d) = data {
        error["data"] = d;
    }
    json!({ "jsonrpc": "2.0", "id": id, "error": error }).to_string()
}
