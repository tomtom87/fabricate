//! The control channel: one JSON command per line in, one single-line JSON
//! reply per line out. `handle_line` never panics and never returns an
//! empty string: every line gets either
//! `{"ok":true,"event_id":"...","kind":"..."}` or `{"ok":false,"error":"..."}`.
//!
//! The `emit`, `open` and `close` commands emit events into the inbox, the
//! same contract `fabricated emit` uses. `decide` records a plant-manager
//! decision (and posts it when configured); `resolve` resolves a held gate.
//! Kinds the dispatcher owns (`job.*`, `ticket.worktree.*`) are refused:
//! the control channel must not make scheduler or worktree decisions.
//! `metrics` is read-only: it summarizes the inbox audit trail and emits
//! nothing. Nothing here changes a lane directly, and there are no timers
//! (docs/RULES.md §1).

use std::path::Path;

#[cfg(unix)]
use std::path::PathBuf;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::config::Config;
use crate::event::Event;
use crate::inbox::Inbox;
use crate::mcp;
use crate::projects;
use crate::worktree;

/// One control command, tagged by its `cmd` field.
#[derive(Debug, Deserialize)]
#[serde(tag = "cmd")]
enum Command {
    /// Emit an event of a caller-chosen kind.
    #[serde(rename = "emit")]
    Emit {
        kind: String,
        #[serde(default = "empty_object")]
        payload: Value,
        #[serde(default)]
        source: Option<String>,
    },
    /// Open a ticket: emit `ticket.opened`.
    #[serde(rename = "open")]
    Open {
        ticket: String,
        #[serde(default)]
        base: Option<String>,
    },
    /// Close a ticket: emit `ticket.closed`.
    #[serde(rename = "close")]
    Close { ticket: String },
    /// Record a plant-manager decision and post it when configured.
    #[serde(rename = "decide")]
    Decide {
        ticket: String,
        decision: String,
        #[serde(default)]
        note: Option<String>,
        #[serde(default)]
        by: Option<String>,
    },
    /// Resolve a held gate: emit `gate.resolve`.
    #[serde(rename = "resolve")]
    Resolve {
        ticket: String,
        decision: String,
        #[serde(default)]
        reason: Option<String>,
        #[serde(default)]
        by: Option<String>,
    },
    /// Summarize the inbox audit trail. Read-only: emits nothing.
    #[serde(rename = "metrics")]
    Metrics {
        #[serde(default)]
        since_ms: Option<u64>,
    },
}

fn empty_object() -> Value {
    Value::Object(serde_json::Map::new())
}

/// Kinds the dispatcher owns: scheduler jobs and worktree bookkeeping.
fn dispatcher_owned(kind: &str) -> bool {
    kind.starts_with("job.") || kind.starts_with("ticket.worktree.")
}

/// Handle one line of the control protocol. Never panics, never returns an
/// empty string.
pub fn handle_line(cfg: &Config, line: &str) -> String {
    match handle(cfg, line) {
        Ok(reply) => reply,
        Err(error) => json!({ "ok": false, "error": error }).to_string(),
    }
}

fn handle(cfg: &Config, line: &str) -> Result<String, String> {
    let cmd: Command = serde_json::from_str(line).map_err(|e| format!("bad command: {e}"))?;
    match cmd {
        Command::Metrics { since_ms } => metrics_reply(cfg, since_ms),
        Command::Emit {
            kind,
            payload,
            source,
        } => {
            if dispatcher_owned(&kind) {
                return Err(format!(
                    "kind `{kind}` is dispatcher-owned; the control channel may not emit it"
                ));
            }
            emit(
                cfg,
                &Event::new(&kind, source.as_deref().unwrap_or("control"), payload)
                    .map_err(|e| e.to_string())?,
            )
        }
        Command::Open { ticket, base } => {
            worktree::ticket_branch(&ticket).map_err(|e| e.to_string())?;
            emit(cfg, &Event::ticket_opened(&ticket, base.as_deref()))
        }
        Command::Close { ticket } => {
            worktree::ticket_branch(&ticket).map_err(|e| e.to_string())?;
            emit(cfg, &Event::ticket_closed(&ticket))
        }
        Command::Decide {
            ticket,
            decision,
            note,
            by,
        } => decide_reply(cfg, &ticket, &decision, note.as_deref(), by.as_deref()),
        Command::Resolve {
            ticket,
            decision,
            reason,
            by,
        } => resolve_reply(cfg, &ticket, &decision, reason.as_deref(), by.as_deref()),
    }
}

/// The multiplexed [`handle_line`]: no factory config of its own, every
/// registered project served from the `FABRICATE_PROJECTS` registry,
/// re-read on every line, so projects added or removed while a listener
/// runs are seen. Same contract as [`handle_line`]: one single-line JSON
/// reply, never panics, never returns an empty string.
///
/// The optional top-level `project` field routes the command: a name
/// loads that registered project's config (an unknown name is an error
/// reply naming the project), an omitted one follows the 1C rule (the
/// sole registered project when exactly one is registered, an error
/// reply listing the registered names when several, an error reply
/// naming the registry path when none are registered or the registry is
/// unreadable), and `"*"` applies the command to every registered
/// project in registry order and replies one line
/// `{"ok":<all ok>,"projects":{"<name>":<that project's reply>,...}}`.
/// The command itself runs through [`handle_line`] on the resolved
/// project's config, so replies and command semantics are exactly the
/// single-project ones and the event lands only in that project's inbox.
pub fn handle_line_all_projects(line: &str) -> String {
    let value: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return json!({ "ok": false, "error": format!("bad command: {e}") }).to_string(),
    };
    match route_all_projects(&value, line) {
        Ok(reply) => reply,
        Err(error) => json!({ "ok": false, "error": error }).to_string(),
    }
}

/// The routing of [`handle_line_all_projects`]: read the optional
/// top-level `project` field (a non-string is an error reply) and
/// resolve the target project(s).
fn route_all_projects(value: &Value, line: &str) -> Result<String, String> {
    let name = match value.get("project") {
        None => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(v) => {
            return Err(format!(
                "the `project` field must be a string, got {}",
                json_type(v)
            ))
        }
    };
    let path = projects::registry_path_from_env()?;
    match name {
        Some("*") => star_reply(&path, line),
        Some(n) => {
            let (_, cfg) = mcp::load_project_config(&path, Some(n)).map_err(|e| e.message)?;
            Ok(handle_line(&cfg, line))
        }
        None => {
            let reg = projects::load_checked(&path).map_err(|e| e.to_string())?;
            match reg.projects.len() {
                0 => Err(format!(
                    "no projects are registered at {}; add one with `fabricated projects add`",
                    path.display()
                )),
                1 => {
                    let name = &reg.projects[0].name;
                    let (_, cfg) =
                        mcp::load_project_config(&path, Some(name)).map_err(|e| e.message)?;
                    Ok(handle_line(&cfg, line))
                }
                _ => {
                    let names: Vec<&str> = reg.projects.iter().map(|p| p.name.as_str()).collect();
                    Err(format!(
                        "`project` is required: several projects are registered ({})",
                        names.join(", ")
                    ))
                }
            }
        }
    }
}

/// `"*"`: apply the command to every registered project in registry
/// order and reply one line with each project's own reply; `ok` is true
/// only when every project's reply is ok. A project whose config does
/// not load gets an error reply of its own and keeps the others going.
fn star_reply(path: &Path, line: &str) -> Result<String, String> {
    let reg = projects::load_checked(path).map_err(|e| e.to_string())?;
    if reg.projects.is_empty() {
        return Err(format!(
            "no projects are registered at {}; add one with `fabricated projects add`",
            path.display()
        ));
    }
    let mut replies = serde_json::Map::new();
    let mut all_ok = true;
    for p in &reg.projects {
        let reply = match mcp::load_project_config(path, Some(&p.name)) {
            Ok((_, cfg)) => handle_line(&cfg, line),
            Err(e) => json!({ "ok": false, "error": e.message }).to_string(),
        };
        let v: Value = serde_json::from_str(&reply).unwrap_or(Value::Null);
        if v.get("ok").and_then(Value::as_bool) != Some(true) {
            all_ok = false;
        }
        replies.insert(p.name.clone(), v);
    }
    Ok(json!({ "ok": all_ok, "projects": replies }).to_string())
}

/// The JSON type of a value, for the `project` field's error reply.
fn json_type(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
        Value::String(_) => "a string",
    }
}

/// The one emit path the emitting commands share: drop the event into the
/// inbox and reply with its id and kind.
fn emit(cfg: &Config, event: &Event) -> Result<String, String> {
    let inbox = Inbox::open(&cfg.factory.state_root).map_err(|e| e.to_string())?;
    inbox.emit(event).map_err(|e| e.to_string())?;
    Ok(json!({
        "ok": true,
        "event_id": event.id,
        "kind": event.kind,
    })
    .to_string())
}

/// Record a plant-manager decision (and post it when configured) and reply
/// with the event, its revision, the decision word and the posted number. A
/// comment failure never undoes the decision: `ok` stays `true` and the
/// failure comes back in `post_error`.
fn decide_reply(
    cfg: &Config,
    ticket: &str,
    decision: &str,
    note: Option<&str>,
    by: Option<&str>,
) -> Result<String, String> {
    worktree::ticket_branch(ticket).map_err(|e| e.to_string())?;
    let decision = crate::pm::Decision::parse(decision)
        .ok_or_else(|| format!("unknown decision `{decision}`; use approve, revise or respec"))?;
    let by = by.unwrap_or("control");
    let (ev, posted) = crate::pm::decide_and_post(cfg, ticket, decision, note, by)?;
    let mut reply = json!({
        "ok": true,
        "event_id": ev.id,
        "kind": ev.kind,
        "revision": ev.payload["revision"],
        "decision": ev.payload["decision"],
        "posted": posted.as_ref().ok().copied().flatten(),
    });
    if let Err(e) = posted {
        reply["post_error"] = json!(e);
    }
    Ok(reply.to_string())
}

/// Resolve a held gate: emit `gate.resolve`. Refused when the ticket has
/// never been gated or its gate is not held.
fn resolve_reply(
    cfg: &Config,
    ticket: &str,
    decision: &str,
    reason: Option<&str>,
    by: Option<&str>,
) -> Result<String, String> {
    worktree::ticket_branch(ticket).map_err(|e| e.to_string())?;
    if decision != "pass" && decision != "fail" {
        return Err(format!("unknown decision `{decision}`; use pass or fail"));
    }
    let root = &cfg.factory.state_root;
    let gate = crate::gate::GateReader::new(root)
        .get(ticket)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| {
            format!("no gate has ever been recorded for {ticket}; it has never been gated")
        })?;
    if gate.status != crate::gate::GateStatus::Held {
        // The status in its serde form: one source of truth.
        let status = serde_json::to_value(gate.status)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| "unknown".to_owned());
        return Err(format!(
            "{ticket}'s gate is {status}, not held; only a held gate can be resolved"
        ));
    }
    emit(
        cfg,
        &Event::gate_resolve(
            ticket,
            decision,
            reason.unwrap_or(""),
            by.unwrap_or("control"),
            "control",
        ),
    )
}

/// Read-only: summarize the inbox audit trail. Emits nothing.
fn metrics_reply(cfg: &Config, since_ms: Option<u64>) -> Result<String, String> {
    let inbox = Inbox::open(&cfg.factory.state_root).map_err(|e| e.to_string())?;
    let m = crate::metrics::collect(&inbox, since_ms).map_err(|e| e.to_string())?;
    Ok(json!({ "ok": true, "metrics": m }).to_string())
}

/// The control socket path: `<state_root>/control/control.sock`.
#[cfg(unix)]
pub fn socket_path(state_root: &Path) -> PathBuf {
    state_root.join("control").join("control.sock")
}

/// The client half of the control protocol: connect to the local socket,
/// send `line` + "\n", read one reply line, parse it as JSON. No timeouts:
/// a live `fabricated control` answers each line at once.
#[cfg(unix)]
pub fn send(state_root: &Path, line: &str) -> Result<Value, String> {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;

    let path = socket_path(state_root);
    let mut stream = UnixStream::connect(&path).map_err(|_| {
        format!(
            "fabricated control is not running (no control socket at {}); start it with `fabricated control`",
            path.display()
        )
    })?;
    stream
        .write_all(line.as_bytes())
        .and_then(|_| stream.write_all(b"\n"))
        .map_err(|e| e.to_string())?;
    let mut reply = String::new();
    BufReader::new(&stream)
        .read_line(&mut reply)
        .map_err(|e| e.to_string())?;
    serde_json::from_str(reply.trim()).map_err(|e| e.to_string())
}
