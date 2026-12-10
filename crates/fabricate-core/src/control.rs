//! The control channel: one JSON command per line in, one single-line JSON
//! reply per line out. `handle_line` never panics and never returns an
//! empty string: every line gets either
//! `{"ok":true,"event_id":"...","kind":"..."}` or `{"ok":false,"error":"..."}`.
//!
//! Commands only emit events into the inbox, the same contract `fabricated
//! emit` uses. Kinds the dispatcher owns (`job.*`, `ticket.worktree.*`) are
//! refused: the control channel must not make scheduler or worktree
//! decisions. Nothing here reads state or changes a lane directly, and there
//! are no timers (docs/RULES.md §1).

use serde::Deserialize;
use serde_json::{json, Value};

use crate::config::Config;
use crate::event::Event;
use crate::inbox::Inbox;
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
    let event = match cmd {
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
            Event::new(&kind, source.as_deref().unwrap_or("control"), payload)
                .map_err(|e| e.to_string())?
        }
        Command::Open { ticket, base } => {
            worktree::ticket_branch(&ticket).map_err(|e| e.to_string())?;
            Event::ticket_opened(&ticket, base.as_deref())
        }
        Command::Close { ticket } => {
            worktree::ticket_branch(&ticket).map_err(|e| e.to_string())?;
            Event::ticket_closed(&ticket)
        }
    };
    let inbox = Inbox::open(&cfg.factory.state_root).map_err(|e| e.to_string())?;
    inbox.emit(&event).map_err(|e| e.to_string())?;
    Ok(json!({
        "ok": true,
        "event_id": event.id,
        "kind": event.kind,
    })
    .to_string())
}
