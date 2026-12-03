//! `fabricated`: the headless Fabricate plant daemon.
//!
//! ```text
//! fabricated --config fabricate.toml emit <kind> [--source S] [--payload JSON]
//! fabricated --config fabricate.toml finish <lane> <event_id> [--status ok|failed]
//! fabricated --config fabricate.toml open <ticket> [--base REF]
//! fabricated --config fabricate.toml close <ticket>
//! fabricated --config fabricate.toml drain
//! fabricated --config fabricate.toml state
//! fabricated --config fabricate.toml probe
//! fabricated --config fabricate.toml lint <spec.md>
//! fabricated --config fabricate.toml work <lane> [--drain]
//! fabricated --config fabricate.toml wizard
//! fabricated --config fabricate.toml resolve <ticket> pass|fail [--reason R] [--by NAME]
//! fabricated --config fabricate.toml run
//! ```
//!
//! Only one process writes lane state: `run` and `drain` take the
//! single-writer lock and a second one is refused at once. `emit`, `finish`
//! and `state` never take it, so they are safe next to a running daemon.
//!
//! `finish` is how a worker reports a job ended: it emits `job.finished`,
//! and the running daemon (or the next `drain`) frees the slot and claims
//! the next waiting job.
//!
//! `open` emits `ticket.opened`; the daemon (or the next `drain`) probes the
//! machine, picks git-coworktree or plain `git worktree add`, creates the
//! worktree and records the backend in `state/tickets/` and `state/machine.json`.
//! `close` emits `ticket.closed`; the daemon removes the worktree with the
//! same backend and drops the ticket record. A dirty worktree is refused
//! and the branch is left in the repository.
//! `probe` prints what this machine supports and what backend would be used;
//! it takes no lock and creates nothing.
//!
//! A lane with a built-in `stage` (`spec-lint`, `grill`, `code`, `merge`, `readiness`, `wizard`, `gate`) hands each
//! claimed job to its workers as a work order. `work <lane>` is a worker: a
//! separate process that claims orders, does them, and reports by events,
//! so a slow reviewer or coder never holds the daemon. It takes no lock and
//! wakes on filesystem events. `--drain` does what is waiting and exits.
//! `lint` checks one spec file by hand, read-only.
//!
//! `resolve` releases (`pass`) or fails a change held at the gate
//! (docs/gates.md): it emits `gate.resolve`, which the gate stage handles
//! like any other event. It takes no lock.
//!
//! `wizard` is the hardware wizard (docs/wizard.md), CLI only: it emits
//! `wizard.requested`, then runs the dispatcher and the `wizard` lane's
//! worker until the events have run their course (`wizard.profiled`, then
//! `wizard.verified`), prints each stage and a summary, and exits non-zero
//! when the stability report is a fail. It takes the writer lock like
//! `drain`; next to a running daemon, `emit wizard.requested` and a
//! `work wizard` process do the same by events.
//!
//! `run` wakes lanes with waiting jobs, drains any backlog, then reacts to filesystem events on
//! `inbox/events/` (inotify, FSEvents or ReadDirectoryChangesW via
//! `notify`). It does not poll, sleep or use timers (docs/RULES.md §1).
//! Every command writes one JSON object per line to stdout.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc;

use fabricate_core::config::Config;
use fabricate_core::dispatcher::{probe_machine, Claim, Dispatcher, Outcome};
use fabricate_core::event::Event;
use fabricate_core::inbox::Inbox;
use fabricate_core::lanes::{FinishStatus, LaneReader};
use fabricate_core::probe::MachineProfile;
use fabricate_core::tickets::TicketReader;
use notify::{EventKind, RecursiveMode, Watcher};
use serde_json::{json, Value};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

const USAGE: &str = "usage: fabricated --config <fabricate.toml> <emit <kind> [--source S] [--payload JSON] | finish <lane> <event_id> [--status ok|failed] | open <ticket> [--base REF] | close <ticket> | drain | state | probe | lint <spec.md> | work <lane> [--drain] | wizard | resolve <ticket> pass|fail [--reason R] [--by NAME] | run>";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match real_main(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("fabricated: {e}");
            ExitCode::FAILURE
        }
    }
}

fn real_main(args: &[String]) -> Res<()> {
    let mut config: Option<PathBuf> = None;
    let mut rest = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--config" => config = Some(it.next().ok_or(USAGE)?.into()),
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            _ => rest.push(a.clone()),
        }
    }
    let config = config.unwrap_or_else(|| PathBuf::from("fabricate.toml"));
    let cfg = load_config(&config)?;
    let (cmd, tail) = rest.split_first().ok_or(USAGE)?;
    match cmd.as_str() {
        "emit" => emit(&cfg, tail),
        "finish" => finish(&cfg, tail),
        "open" => open(&cfg, tail),
        "close" => close(&cfg, tail),
        "drain" => drain(&cfg),
        "state" => state(&cfg),
        "probe" => probe(&cfg),
        "lint" => lint_spec(&cfg, tail),
        "work" => work(&cfg, tail),
        "wizard" => wizard(&cfg),
        "resolve" => resolve(&cfg, tail),
        "run" => run(&cfg),
        _ => Err(USAGE.into()),
    }
}

/// Load config; relative `state_root`, `repo.checkout` and `worktrees.root`
/// are relative to the config file.
fn load_config(path: &Path) -> Res<Config> {
    let mut cfg = Config::load(path)?;
    let base = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    cfg.resolve_paths(base);
    Ok(cfg)
}

fn print(v: &Value) -> Res<()> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{v}")?;
    out.flush()?;
    Ok(())
}

fn outcome_json(o: &Outcome) -> Option<Value> {
    match o {
        Outcome::Routed {
            event_id,
            lane,
            new_job,
        } => Some(json!({
            "outcome": "routed", "event_id": event_id, "lane": lane, "new_job": new_job
        })),
        Outcome::Rejected { file, reason } => Some(json!({
            "outcome": "rejected", "file": file, "reason": reason
        })),
        Outcome::Scheduled { lane, claimed } => Some(json!({
            "outcome": "scheduled", "lane": lane, "claimed": claims_json(claimed)
        })),
        Outcome::Finished {
            lane,
            event_id,
            status,
            claimed,
        } => Some(json!({
            "outcome": "finished", "lane": lane, "event_id": event_id,
            "status": status, "claimed": claims_json(claimed)
        })),
        Outcome::TicketOpened {
            ticket,
            path,
            branch,
            backend,
            reason,
            created,
        } => Some(json!({
            "outcome": "ticket_opened", "ticket": ticket, "path": path, "branch": branch,
            "backend": backend, "reason": reason, "created": created
        })),
        Outcome::TicketClosed {
            ticket,
            path,
            branch,
            backend,
            removed,
        } => Some(json!({
            "outcome": "ticket_closed", "ticket": ticket, "path": path, "branch": branch,
            "backend": backend, "removed": removed
        })),
        Outcome::Dispatched {
            lane,
            event_id,
            stage,
            new,
        } => Some(json!({
            "outcome": "dispatched", "lane": lane, "event_id": event_id, "stage": stage, "new": new
        })),
        Outcome::Announced { kind } => Some(json!({ "outcome": "announced", "kind": kind })),
        Outcome::Gone => None,
    }
}

fn claims_json(claims: &[Claim]) -> Value {
    claims
        .iter()
        .map(|c| json!({ "event_id": c.event_id, "slot": c.slot }))
        .collect()
}

fn emit(cfg: &Config, args: &[String]) -> Res<()> {
    let (kind, flags) = args.split_first().ok_or(USAGE)?;
    let mut source = "cli".to_owned();
    let mut payload = json!({});
    let mut it = flags.iter();
    while let Some(f) = it.next() {
        match f.as_str() {
            "--source" => source = it.next().ok_or(USAGE)?.clone(),
            "--payload" => payload = serde_json::from_str(it.next().ok_or(USAGE)?)?,
            _ => return Err(USAGE.into()),
        }
    }
    let event = Event::new(kind, &source, payload)?;
    let inbox = Inbox::open(&cfg.factory.state_root)?;
    let path = inbox.emit(&event)?;
    print(&json!({ "event_id": event.id, "kind": event.kind, "file": path }))
}

fn finish(cfg: &Config, args: &[String]) -> Res<()> {
    let [lane, event_id, flags @ ..] = args else {
        return Err(USAGE.into());
    };
    let status = match flags {
        [] => FinishStatus::Ok,
        [flag, s] if flag == "--status" => match s.as_str() {
            "ok" => FinishStatus::Ok,
            "failed" => FinishStatus::Failed,
            _ => return Err(USAGE.into()),
        },
        _ => return Err(USAGE.into()),
    };
    let event = Event::job_finished(lane, event_id, status);
    let inbox = Inbox::open(&cfg.factory.state_root)?;
    let path = inbox.emit(&event)?;
    print(&json!({ "event_id": event.id, "kind": event.kind, "file": path }))
}

fn open(cfg: &Config, args: &[String]) -> Res<()> {
    let (ticket, flags) = args.split_first().ok_or(USAGE)?;
    let base = match flags {
        [] => None,
        [flag, r] if flag == "--base" => Some(r.as_str()),
        _ => return Err(USAGE.into()),
    };
    let event = Event::ticket_opened(ticket, base);
    let inbox = Inbox::open(&cfg.factory.state_root)?;
    let path = inbox.emit(&event)?;
    print(&json!({ "event_id": event.id, "kind": event.kind, "file": path }))
}

fn close(cfg: &Config, args: &[String]) -> Res<()> {
    let [ticket] = args else {
        return Err(USAGE.into());
    };
    let event = Event::ticket_closed(ticket);
    let inbox = Inbox::open(&cfg.factory.state_root)?;
    let path = inbox.emit(&event)?;
    print(&json!({ "event_id": event.id, "kind": event.kind, "file": path }))
}

fn drain(cfg: &Config) -> Res<()> {
    let d = Dispatcher::open(cfg)?;
    for o in d.drain()? {
        if let Some(v) = outcome_json(&o) {
            print(&v)?;
        }
    }
    Ok(())
}

/// Read-only: takes no lock and writes nothing, so it is safe next to the
/// running daemon. `machine` is what the daemon last recorded (null before).
fn state(cfg: &Config) -> Res<()> {
    let lanes = LaneReader::new(&cfg.factory.state_root, &cfg.lanes);
    let tickets = TicketReader::new(&cfg.factory.state_root).list()?;
    let machine = MachineProfile::read(&cfg.factory.state_root)?;
    let plans = fabricate_core::grill::PlanReader::new(&cfg.factory.state_root).list()?;
    let code = fabricate_core::coder::CodeReader::new(&cfg.factory.state_root).list()?;
    let merges = fabricate_core::merge::MergeReader::new(&cfg.factory.state_root).list()?;
    let readiness =
        fabricate_core::readiness::ReadinessReader::new(&cfg.factory.state_root).list()?;
    let wizard_state = fabricate_core::wizard::WizardReader::new(&cfg.factory.state_root)
        .get()?
        .map(|r| json!({ "latest": r.latest, "reports": r.history.len() }));
    let autonomy = match fabricate_core::readiness::autonomy(cfg) {
        fabricate_core::readiness::Autonomy::NotRequired => {
            json!({ "required": false, "state": "on" })
        }
        fabricate_core::readiness::Autonomy::On => json!({ "required": true, "state": "on" }),
        fabricate_core::readiness::Autonomy::Off { reason } => {
            json!({ "required": true, "state": "off", "reason": reason })
        }
    };
    let mut work = serde_json::Map::new();
    for l in cfg.lanes.iter().filter(|l| l.stage.is_some()) {
        let q = fabricate_core::worker::WorkQueue::new(&cfg.factory.state_root, &l.name);
        work.insert(
            l.name.clone(),
            json!({ "pending": q.pending()?.len(), "active": q.active()?.len(), "done": q.done()?.len() }),
        );
    }
    print(&json!({
        "factory": cfg.factory.name,
        "lanes": lanes.snapshot()?,
        "tickets": tickets,
        "machine": machine,
        "plans": plans,
        "code": code,
        "merges": merges,
        "readiness": readiness,
        "wizard": wizard_state,
        "gates": fabricate_core::gate::GateReader::new(&cfg.factory.state_root).list()?,
        "autonomy": autonomy,
        "work": work,
    }))
}

/// Read-only: lint one spec file with the configured limits. Prints each
/// finding as a JSON line; exits non-zero when there are any.
fn lint_spec(cfg: &Config, args: &[String]) -> Res<()> {
    let [path] = args else {
        return Err(USAGE.into());
    };
    let text = std::fs::read_to_string(path)?;
    let spec = fabricate_core::spec::Spec::parse(&text);
    let findings = fabricate_core::spec::lint(&spec, &cfg.specs.limits());
    for f in &findings {
        print(&json!({ "rule": f.rule, "message": f.message }))?;
    }
    if findings.is_empty() {
        print(&json!({ "spec": path, "clean": true }))
    } else {
        Err(format!("{path}: {} finding(s)", findings.len()).into())
    }
}

/// A worker for one staged lane.
fn work(cfg: &Config, args: &[String]) -> Res<()> {
    let (lane, once) = match args {
        [lane] => (lane, false),
        [lane, flag] if flag == "--drain" => (lane, true),
        _ => return Err(USAGE.into()),
    };
    if !cfg
        .lanes
        .iter()
        .any(|l| &l.name == lane && l.stage.is_some())
    {
        return Err(format!("lane `{lane}` has no stage to work").into());
    }
    let report = |r: &fabricate_core::worker::WorkReport| {
        print(&json!({
            "outcome": "stage", "lane": r.lane, "event_id": r.event_id,
            "stage": r.stage, "result": r.result, "detail": r.detail
        }))
    };
    let pending =
        fabricate_core::worker::WorkQueue::new(&cfg.factory.state_root, lane).pending_dir();
    std::fs::create_dir_all(&pending)?;
    // Arm the watcher before draining, so nothing lands in the gap.
    let (tx, rx) = mpsc::channel::<notify::Result<notify::Event>>();
    let mut watcher = notify::recommended_watcher(tx)?;
    watcher.watch(&pending, RecursiveMode::NonRecursive)?;
    for r in fabricate_core::worker::drain(cfg, lane)? {
        report(&r)?;
    }
    if once {
        return Ok(());
    }
    print(&json!({ "status": "working", "lane": lane, "watching": pending }))?;
    for res in rx {
        match res {
            Ok(ev) if matches!(ev.kind, EventKind::Create(_) | EventKind::Modify(_)) => {
                for r in fabricate_core::worker::drain(cfg, lane)? {
                    report(&r)?;
                }
            }
            Ok(_) => {}
            Err(e) => eprintln!("fabricated: watch error: {e}"),
        }
    }
    Ok(())
}

/// Resolve a change held at the gate, by an event. No lock.
fn resolve(cfg: &Config, args: &[String]) -> Res<()> {
    let (ticket, rest) = args.split_first().ok_or(USAGE)?;
    let (decision, mut rest) = rest.split_first().ok_or(USAGE)?;
    if decision != "pass" && decision != "fail" {
        return Err(USAGE.into());
    }
    let (mut reason, mut by) = (String::new(), "operator".to_owned());
    while let [flag, value, more @ ..] = rest {
        match flag.as_str() {
            "--reason" => reason = value.clone(),
            "--by" => by = value.clone(),
            _ => return Err(USAGE.into()),
        }
        rest = more;
    }
    if !rest.is_empty() {
        return Err(USAGE.into());
    }
    let event = Event::new(
        "gate.resolve",
        "cli",
        json!({ "ticket": ticket, "decision": decision, "reason": reason, "by": by }),
    )?;
    let path = Inbox::open(&cfg.factory.state_root)?.emit(&event)?;
    print(&json!({ "event_id": event.id, "kind": event.kind, "file": path }))
}

/// The hardware wizard, run by hand: emit `wizard.requested`, then let the
/// dispatcher and the `wizard` lane's worker take it through
/// `wizard.profiled` to `wizard.verified`. Event driven all the way; the
/// loop ends when the worker has nothing left, not on a clock.
fn wizard(cfg: &Config) -> Res<()> {
    use fabricate_core::config::Stage;
    let lane = cfg
        .lanes
        .iter()
        .find(|l| l.stage == Some(Stage::Wizard))
        .ok_or("no lane has `stage = \"wizard\"`; see examples/single-host/fabricate.toml")?
        .name
        .clone();
    for kind in ["wizard.requested", "wizard.profiled"] {
        if !cfg.routes.iter().any(|r| r.kind == kind && r.lane == lane) {
            return Err(
                format!("route `{kind}` to lane `{lane}` first; see docs/wizard.md").into(),
            );
        }
    }
    let d = Dispatcher::open(cfg).map_err(|e| {
        format!("{e} (next to a running daemon, emit `wizard.requested` and run `work {lane}`)")
    })?;
    d.inbox()
        .emit(&Event::new("wizard.requested", "cli", json!({}))?)?;
    loop {
        for o in d.drain()? {
            if let Some(v) = outcome_json(&o) {
                print(&v)?;
            }
        }
        let ran = fabricate_core::worker::drain(cfg, &lane)?;
        if ran.is_empty() {
            break;
        }
        for r in ran {
            print(&json!({
                "outcome": "stage", "lane": r.lane, "event_id": r.event_id,
                "stage": r.stage, "result": r.result, "detail": r.detail
            }))?;
        }
    }
    let rec = fabricate_core::wizard::WizardReader::new(&cfg.factory.state_root)
        .get()?
        .ok_or("the wizard did not reach `wizard.verified`; see the stage lines above")?;
    let machine = MachineProfile::read(&cfg.factory.state_root)?;
    let r = &rec.latest;
    let pass = r.verdict == fabricate_core::wizard::Verdict::Pass;
    print(&json!({
        "wizard": if pass { "pass" } else { "fail" },
        "tier": r.tier.as_ref().map(|t| &t.name),
        "coworktree": r.coworktree,
        "gpu": machine.as_ref().and_then(|m| m.hardware.as_ref()).map(|h| &h.gpu.note),
        "reasons": r.reasons,
        "report": fabricate_core::wizard::report_path(&cfg.factory.state_root),
    }))?;
    if pass {
        Ok(())
    } else {
        Err(format!("the stability report is a fail: {}", r.reasons.join("; ")).into())
    }
}

/// Read-only: probes this machine now. No lock, no files created.
fn probe(cfg: &Config) -> Res<()> {
    print(&serde_json::to_value(probe_machine(cfg))?)
}

fn run(cfg: &Config) -> Res<()> {
    let d = Dispatcher::open(cfg)?;
    let events_dir = d.inbox().events_dir();

    // Arm the watcher before draining, so nothing lands in the gap.
    let (tx, rx) = mpsc::channel::<notify::Result<notify::Event>>();
    let mut watcher = notify::recommended_watcher(tx)?;
    watcher.watch(&events_dir, RecursiveMode::NonRecursive)?;

    // Record what this machine can do before taking work.
    let profile = d.record_machine_profile()?;
    print(&json!({
        "status": "probed", "backend": profile.backend, "reason": profile.reason,
        "git_version": profile.git_version
    }))?;

    // Starting is an event: lanes whose jobs were left waiting get woken.
    d.reconcile()?;
    for o in d.drain()? {
        if let Some(v) = outcome_json(&o) {
            print(&v)?;
        }
    }
    print(&json!({ "status": "ready", "factory": cfg.factory.name, "watching": events_dir }))?;

    // Block on the next filesystem event. No timeouts, no polling.
    for res in rx {
        let ev = match res {
            Ok(ev) => ev,
            Err(e) => {
                eprintln!("fabricated: watch error: {e}");
                continue;
            }
        };
        if !matches!(ev.kind, EventKind::Create(_) | EventKind::Modify(_)) {
            continue;
        }
        for path in ev
            .paths
            .iter()
            .filter(|p| p.parent() == Some(events_dir.as_path()))
        {
            if !Inbox::is_event_file(path) {
                continue;
            }
            match d.handle(path) {
                Ok(o) => {
                    if let Some(v) = outcome_json(&o) {
                        print(&v)?;
                    }
                }
                Err(e) => eprintln!("fabricated: {}: {e}", path.display()),
            }
        }
    }
    Ok(())
}
