//! A read-only, human-oriented view of the factory's tracked tickets (s21).
//!
//! An MCP client (or any reader) sees bare ticket names in the state
//! object; this module gathers, per ticket, the context a person or a
//! model needs to act on it: the spec's title, which stage it is at, the
//! plan/code/gate/plant-manager status, the open pull request, and the
//! jobs currently running for it. It reuses the existing lock-free readers
//! ([`TicketReader`], [`PlanReader`], [`CodeReader`], [`GateReader`],
//! [`PmReader`], [`MergeReader`], [`LaneReader`]) and the inbox audit
//! trail; a Plant Manager decision rejected for having no route counts as
//! one of the ticket's events, in emit order. It takes no lock and writes
//! nothing.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{json, Value};

use crate::coder::{CodeReader, CodeRecord};
use crate::config::Config;
use crate::event::Event;
use crate::gate::{GateReader, GateRecord};
use crate::grill::{plan_name, repo_path, PlanReader, PlanRecord};
use crate::inbox::Inbox;
use crate::lanes::{LaneReader, LaneState};
use crate::merge::{MergeReader, MergeRecord};
use crate::pm::{PmReader, PmRecord};
use crate::tickets::{TicketReader, TicketRecord};
use crate::worktree;

/// How much of a spec a detail view keeps.
const SPEC_BYTES: usize = 16_000;
/// How many of a ticket's events a detail view keeps.
const KEEP_EVENTS: usize = 20;

/// What both [`list`] and [`detail`] read once per call: the inbox history
/// — `events/` and `processed/`, plus the Plant Manager decisions that
/// were rejected for having no route — and the lane snapshot. Everything
/// per-ticket is derived from these plus the individual record files.
struct Ctx<'a> {
    cfg: &'a Config,
    history: Vec<Event>,
    lanes: Vec<LaneState>,
}

impl<'a> Ctx<'a> {
    fn load(cfg: &'a Config) -> Result<Self, String> {
        let inbox = Inbox::attach(&cfg.factory.state_root);
        let mut history = inbox.history().map_err(|e| e.to_string())?;
        // A Plant Manager decision with no route is rejected to
        // `inbox/rejected/` with its reason and no job is queued, but the
        // view still counts it as one of the ticket's events; rejected
        // events of any other kind stay out.
        if let Ok(rd) = fs::read_dir(inbox.rejected_dir()) {
            for entry in rd.filter_map(Result::ok) {
                let path = entry.path();
                if !path.is_file() || !Inbox::is_event_file(&path) {
                    continue;
                }
                let Ok(event) = inbox.read(&path) else {
                    continue;
                };
                if matches!(
                    event.kind.as_str(),
                    "pm.approved" | "pm.revise" | "pm.respec"
                ) {
                    history.push(event);
                }
            }
        }
        history.sort_by(|a, b| a.id.cmp(&b.id));
        let lanes = LaneReader::new(&cfg.factory.state_root, &cfg.lanes)
            .snapshot()
            .map_err(|e| e.to_string())?;
        Ok(Ctx {
            cfg,
            history,
            lanes,
        })
    }

    /// Every history event whose payload names `ticket`, in emit order.
    fn events_of(&self, ticket: &str) -> Vec<&Event> {
        self.history
            .iter()
            .filter(|e| e.payload.get("ticket").and_then(Value::as_str) == Some(ticket))
            .collect()
    }

    /// The facts both the summary and the detail derive for one ticket,
    /// read once: its events, the latest spec and plan they name, and the
    /// ticket, plan, code, gate, plant-manager and merge records.
    fn facts(&self, ticket: &str) -> Result<Facts<'_>, String> {
        let root = &self.cfg.factory.state_root;
        let events = self.events_of(ticket);
        let latest = |key: &str| {
            events
                .iter()
                .rev()
                .find_map(|e| e.payload.get(key).and_then(Value::as_str))
                .map(str::to_owned)
        };
        let spec_rel = latest("spec");
        let plan_rel = latest("plan");
        let plan = plan_rel
            .as_deref()
            .and_then(|rel| plan_name(rel).ok())
            .as_deref()
            .and_then(|n| PlanReader::new(root).get(n).ok().flatten());
        Ok(Facts {
            events,
            spec_rel,
            plan,
            ticket: TicketReader::new(root).get(ticket).ok().flatten(),
            code: CodeReader::new(root).get(ticket).ok().flatten(),
            gate: GateReader::new(root).get(ticket).ok().flatten(),
            pm: PmReader::new(root).get(ticket).ok().flatten(),
            merge: MergeReader::new(root).get(ticket).ok().flatten(),
        })
    }

    /// The tracked tickets: every ticket record plus every event payload
    /// that names a ticket, ordered by first appearance (the earliest of
    /// the record's `event_id` and the ticket's first event id, ascending).
    fn tracked(&self) -> Result<Vec<String>, String> {
        let root = &self.cfg.factory.state_root;
        let records = TicketReader::new(root).list().map_err(|e| e.to_string())?;
        // ticket name -> earliest id that names it.
        let mut first: HashMap<String, String> = HashMap::new();
        let earlier = |f: &mut String, id: &str| {
            if id < f.as_str() {
                *f = id.to_owned();
            }
        };
        for rec in &records {
            match first.get_mut(&rec.ticket) {
                Some(f) => earlier(f, &rec.event_id),
                None => {
                    first.insert(rec.ticket.clone(), rec.event_id.clone());
                }
            }
        }
        for e in &self.history {
            if let Some(t) = e.payload.get("ticket").and_then(Value::as_str) {
                match first.get_mut(t) {
                    Some(f) => earlier(f, &e.id),
                    None => {
                        first.insert(t.to_owned(), e.id.clone());
                    }
                }
            }
        }
        let mut pairs: Vec<(String, String)> = first.into_iter().collect();
        pairs.sort_by(|a, b| a.1.cmp(&b.1));
        Ok(pairs.into_iter().map(|(name, _)| name).collect())
    }
}

/// One ticket's facts, read once per call: the summary and the detail both
/// derive from it, so neither re-reads or re-derives anything.
struct Facts<'a> {
    /// The ticket's history events, in emit order.
    events: Vec<&'a Event>,
    /// The latest spec the events name, as a repo-relative path.
    spec_rel: Option<String>,
    /// The records, or `None` when the ticket has none.
    plan: Option<PlanRecord>,
    ticket: Option<TicketRecord>,
    code: Option<CodeRecord>,
    gate: Option<GateRecord>,
    pm: Option<PmRecord>,
    merge: Option<MergeRecord>,
}

/// The spec a ticket's events name, resolved once against the configured
/// checkout: the repo-relative path and the absolute path. `None` when the
/// ticket names no spec, no checkout is configured, or the path escapes
/// the repo.
fn spec_path(cfg: &Config, spec_rel: Option<&str>) -> Option<(String, PathBuf)> {
    let rel = spec_rel?;
    let checkout = cfg.repo.as_ref()?.checkout.as_deref()?;
    let path = repo_path(checkout, rel).ok()?;
    Some((rel.to_owned(), path))
}

/// The GitHub repo URL for the configured `[repo]`: `Some` when the forge
/// is GitHub (case-insensitive) and both `owner` and `name` are non-empty.
pub fn github_repo_url(cfg: &Config) -> Option<String> {
    let repo = cfg.repo.as_ref()?;
    if !repo.forge.eq_ignore_ascii_case("github") {
        return None;
    }
    if repo.owner.is_empty() || repo.name.is_empty() {
        return None;
    }
    Some(format!("https://github.com/{}/{}", repo.owner, repo.name))
}

/// The issue number a ticket names: the latest `issue.fetched` payload's
/// `number` (or `issue`) as a whole number or a numeric string, else the
/// digits of a `GH-<n>` or `#<n>` ticket name.
fn issue_number(f: &Facts, ticket: &str) -> Option<u64> {
    f.events
        .iter()
        .rev()
        .find(|e| e.kind == "issue.fetched")
        .and_then(|e| {
            e.payload
                .get("number")
                .or_else(|| e.payload.get("issue"))
                .and_then(|v| {
                    v.as_u64()
                        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                })
        })
        .or_else(|| {
            for marker in ["GH-", "#"] {
                if let Some(rest) = ticket.strip_prefix(marker) {
                    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
                    if !digits.is_empty() {
                        return digits.parse().ok();
                    }
                }
            }
            None
        })
}

/// The first markdown heading of a spec file, if it can be read.
fn spec_heading(path: Option<&Path>) -> Option<String> {
    let text = fs::read_to_string(path?).ok()?;
    text.lines().find_map(|l| {
        let t = l.trim_start();
        let hashes = t.chars().take_while(|c| *c == '#').count();
        (hashes > 0)
            .then(|| t[hashes..].trim().to_owned())
            .filter(|s| !s.is_empty())
    })
}

/// The spec a detail view keeps: `{"path","text","truncated"}`, the text
/// being the first [`SPEC_BYTES`] bytes cut on a char boundary. Null when
/// the file cannot be read.
fn spec_text(rel: &str, path: &Path) -> Value {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(_) => return Value::Null,
    };
    let text_full = String::from_utf8_lossy(&bytes).into_owned();
    let truncated = text_full.len() > SPEC_BYTES;
    let text = if truncated {
        let mut end = SPEC_BYTES;
        while !text_full.is_char_boundary(end) {
            end += 1;
        }
        text_full[..end].to_owned()
    } else {
        text_full
    };
    json!({ "path": rel, "text": text, "truncated": truncated })
}

/// A record as JSON: the record, or null.
fn rec_value<T: Serialize>(r: &Option<T>) -> Value {
    serde_json::to_value(r).unwrap_or(Value::Null)
}

/// The summary object for one ticket: the keys [`list`] returns and the
/// base [`detail`] builds on.
fn summary(ctx: &Ctx, ticket: &str, f: &Facts, spec: Option<&(String, PathBuf)>) -> Value {
    let last = f.events.last();

    let title = spec_heading(spec.map(|(_, p)| p.as_path())).or_else(|| {
        f.events
            .iter()
            .rev()
            .find(|e| e.kind == "issue.fetched")
            .and_then(|e| e.payload.get("title").and_then(Value::as_str))
            .map(str::to_owned)
    });

    let stage = last
        .and_then(|e| e.kind.split('.').next())
        .map(str::to_owned);
    let status = last.map(|e| e.kind.clone());
    let last_event = last.map(|e| {
        json!({
            "id": e.id, "kind": e.kind, "source": e.source, "at_ms": e.emitted_at_ms,
        })
    });
    let number = issue_number(f, ticket);
    let github_url =
        number.and_then(|n| github_repo_url(ctx.cfg).map(|base| format!("{base}/issues/{n}")));

    // Every running job (all lanes, config order) whose event is one of
    // this ticket's history events.
    let our_ids: std::collections::HashSet<&str> = f.events.iter().map(|e| e.id.as_str()).collect();
    let mut active = Vec::new();
    for lane in &ctx.lanes {
        for run in &lane.running {
            if our_ids.contains(run.job.event_id.as_str()) {
                active.push(json!({
                    "lane": lane.lane,
                    "slot": run.slot,
                    "kind": run.job.kind,
                    "event_id": run.job.event_id,
                }));
            }
        }
    }

    json!({
        "ticket": ticket,
        "title": title,
        "issue_number": number,
        "github_url": github_url,
        "open": f.ticket.is_some(),
        "branch": f.ticket.as_ref().map(|r| r.branch.clone()),
        "stage": stage,
        "status": status,
        "last_event": last_event,
        "plan": f.plan.as_ref().map(|r| r.status),
        "code": f.code.as_ref().map(|r| r.status),
        "gate": f.gate.as_ref().map(|r| r.status),
        "pm": f.pm.as_ref().map(|r| r.status),
        "pr": f.merge.as_ref().and_then(|r| r.pr.clone()),
        "active": active,
    })
}

/// Every tracked ticket as a summary object, in first-appearance order.
pub fn list(cfg: &Config) -> Result<Vec<Value>, String> {
    let ctx = Ctx::load(cfg)?;
    let names = ctx.tracked()?;
    let mut out = Vec::with_capacity(names.len());
    for name in names {
        let f = ctx.facts(&name)?;
        let spec = spec_path(ctx.cfg, f.spec_rel.as_deref());
        out.push(summary(&ctx, &name, &f, spec.as_ref()));
    }
    Ok(out)
}

/// The full view of one ticket: the summary keys plus the underlying
/// records and the ticket's recent events. An invalid ticket name is an
/// error; a ticket that is not tracked is an error naming it.
pub fn detail(cfg: &Config, ticket: &str) -> Result<Value, String> {
    worktree::ticket_branch(ticket).map_err(|e| e.to_string())?;
    let ctx = Ctx::load(cfg)?;
    let tracked = ctx.tracked()?;
    if !tracked.iter().any(|t| t == ticket) {
        return Err(format!("unknown ticket {ticket}"));
    }

    let f = ctx.facts(ticket)?;
    let spec = spec_path(ctx.cfg, f.spec_rel.as_deref());
    let mut v = summary(&ctx, ticket, &f, spec.as_ref());
    v["record"] = rec_value(&f.ticket);
    v["spec"] = match &spec {
        Some((rel, path)) => spec_text(rel, path),
        None => Value::Null,
    };
    v["plan_record"] = rec_value(&f.plan);
    v["code_record"] = rec_value(&f.code);
    v["gate_record"] = rec_value(&f.gate);
    v["pm_record"] = rec_value(&f.pm);
    v["merge_record"] = rec_value(&f.merge);
    // The last [`KEEP_EVENTS`] of the ticket's events, oldest first.
    let events_json: Vec<Value> = f
        .events
        .iter()
        .rev()
        .take(KEEP_EVENTS)
        .rev()
        .map(|e| serde_json::to_value(e).unwrap_or(Value::Null))
        .collect();
    v["events"] = json!(events_json);
    Ok(v)
}
