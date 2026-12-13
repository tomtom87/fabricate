//! Fetching one issue into the state root, shared by `fabricated issue` and
//! the webhook-started fetch, so both write the identical file.

use std::path::{Path, PathBuf};

use serde_json::json;

use crate::atomic::write_bytes_atomic;
use crate::config::Config;
use crate::event::Event;
use crate::forge::{forge_for, RepoRef};
use crate::inbox::Inbox;

/// Read issue `number` of the configured `[repo]` through the forge and
/// write it to `<state_root>/issues/<number>.md`. Returns the file path and
/// the issue title. The `String` error is the message `fabricated issue`
/// prints; a forge error writes nothing.
pub fn fetch_issue_file(
    cfg: &Config,
    number: u64,
    ticket: &str,
) -> Result<(PathBuf, String), String> {
    let ref_ = RepoRef::from_config(cfg).ok_or("no [repo] is configured".to_owned())?;
    let forge = forge_for(cfg).map_err(|e| e.to_string())?;
    let got = forge.issue(&ref_, number).map_err(|e| e.to_string())?;
    let dir = cfg.factory.state_root.join("issues");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = dir.join(format!("{number}.md"));
    let labels = if got.labels.is_empty() {
        "none".to_owned()
    } else {
        got.labels.join(", ")
    };
    let text = format!(
        "# {}\n\nIssue: {number}\nTicket: {ticket}\nLabels: {labels}\n\n{}\n",
        got.title, got.body
    );
    write_bytes_atomic(&file, text.as_bytes()).map_err(|e| e.to_string())?;
    Ok((file, got.title))
}

/// Announce a fetched issue in the crash-safe order: emit
/// `ticket.opened` first (when `open` is true), and return the
/// `issue.fetched` event WITHOUT emitting it — the caller emits it, so it
/// is the last event of the announce and its commit marker. A crash in
/// between leaves at most a `ticket.opened` (harmless: the dispatcher
/// treats a replayed `ticket.opened` as `created=false`), and a re-run
/// completes with exactly one `issue.fetched`.
pub fn open_and_announce(
    inbox: &Inbox,
    ticket: &str,
    number: u64,
    title: &str,
    file: &Path,
    open: bool,
) -> Result<Event, String> {
    if open {
        inbox
            .emit(&Event::ticket_opened(ticket, None))
            .map_err(|e| e.to_string())?;
    }
    Ok(Event::issue_fetched(ticket, number, title, file))
}

/// The `issue-source` stage: turn a `forge.issue.opened` delivery into what
/// `fabricated issue <n>` does — the issue file, `ticket.opened`, and the
/// `issue.fetched` the planner lane picks up. Other `forge.issue.*` kinds
/// are not routed to this stage, so they never reach it. No timers, no
/// polling: one delivery, one fetch.
///
/// A redelivery finishes what a crash left undone: when the issue file
/// exists but no `issue.fetched` for it is in the inbox, the run completes
/// the fetch — the missing `ticket.opened` and `issue.fetched` only, with
/// no forge call.
pub fn run(cfg: &Config, job: &Event) -> Result<(&'static str, serde_json::Value), String> {
    if job.kind != "forge.issue.opened" {
        return Err(format!(
            "the issue source runs on `forge.issue.opened`, not `{}`",
            job.kind
        ));
    }
    let number = job
        .payload
        .get("number")
        .and_then(|v| v.as_u64())
        .ok_or("`forge.issue.opened` payload needs `number`")?;

    // A delivery for another repo is not this factory's issue: skip it
    // without a forge call. A null repo is accepted.
    let configured = cfg.repo.as_ref().map(|r| format!("{}/{}", r.owner, r.name));
    if let (Some(repo), Some(configured)) = (
        job.payload.get("repo").and_then(|v| v.as_str()),
        configured.as_deref(),
    ) {
        if !repo.eq_ignore_ascii_case(configured) {
            return Ok((
                "issue.skipped",
                json!({ "reason": "other-repo", "repo": repo, "number": number }),
            ));
        }
    }

    let file = cfg
        .factory
        .state_root
        .join("issues")
        .join(format!("{number}.md"));
    if file.exists() {
        let inbox = Inbox::open(&cfg.factory.state_root).map_err(|e| e.to_string())?;
        // A manual `fabricated issue` or an earlier delivery got here first
        // and announced the fetch: no second fetch and no second ticket.
        if inbox_has(&inbox, "issue.fetched", "issue", &json!(number)) {
            return Ok((
                "issue.skipped",
                json!({ "reason": "already-fetched", "number": number, "file": file }),
            ));
        }
        // A crash left the fetch half done: the file is there but the
        // announce never happened. Complete it — the missing pieces only.
        let ticket = format!("GH-{number}");
        let text = std::fs::read_to_string(&file).map_err(|e| e.to_string())?;
        let first_line = text.lines().next().unwrap_or_default();
        let title = first_line
            .strip_prefix("# ")
            .unwrap_or(first_line)
            .to_owned();
        // The ticket may already be open (the crash came after it): then the
        // missing piece is the `issue.fetched` alone.
        let open = !inbox_has(&inbox, "ticket.opened", "ticket", &json!(ticket));
        let event = open_and_announce(&inbox, &ticket, number, &title, &file, open)?;
        return Ok(("issue.fetched", event.payload));
    }

    let ticket = format!("GH-{number}");
    let (file, title) = fetch_issue_file(cfg, number, &ticket)?;
    // The way `fabricated issue` announces it: `ticket.opened` first, and
    // the `issue.fetched` this run returns last, so the next drain gives
    // the ticket its worktree.
    let inbox = Inbox::open(&cfg.factory.state_root).map_err(|e| e.to_string())?;
    let event = open_and_announce(&inbox, &ticket, number, &title, &file, true)?;
    Ok(("issue.fetched", event.payload))
}

/// Whether the inbox — pending in `events/` or archived in `processed/` —
/// holds an event of `kind` whose payload `key` equals `value`. Unreadable
/// event files are skipped.
fn inbox_has(inbox: &Inbox, kind: &str, key: &str, value: &serde_json::Value) -> bool {
    for dir in [inbox.events_dir(), inbox.processed_dir()] {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.filter_map(Result::ok) {
            let path = entry.path();
            if !Inbox::is_event_file(&path) {
                continue;
            }
            let Ok(event) = inbox.read(&path) else {
                continue;
            };
            if event.kind == kind && event.payload.get(key) == Some(value) {
                return true;
            }
        }
    }
    false
}
