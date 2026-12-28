//! `fabricated`: the headless Fabricate plant daemon.
//!
//! ```text
//! fabricated --config fabricate.toml emit <kind> [--source S] [--payload JSON]
//! fabricated --config fabricate.toml finish <lane> <event_id> [--status ok|failed]
//! fabricated --config fabricate.toml open <ticket> [--base REF]
//! fabricated --config fabricate.toml close <ticket>
//! fabricated --config fabricate.toml issue <number> [--ticket T] [--no-open]
//! fabricated --config fabricate.toml drain
//! fabricated --config fabricate.toml state
//! fabricated --config fabricate.toml tickets
//! fabricated --config fabricate.toml ticket <id>
//! fabricated --config fabricate.toml config
//! fabricated --config fabricate.toml config set <key> <json-value> [--dry-run]
//! fabricated --config fabricate.toml plugins [list [--kind K]]
//! fabricated --config fabricate.toml plugins add <name> <kind> <source> [--version V] [--disabled] [--dry-run]
//! fabricated --config fabricate.toml plugins remove <name> [--dry-run]
//! fabricated --config fabricate.toml plugins enable <name> [--dry-run]
//! fabricated --config fabricate.toml plugins disable <name> [--dry-run]
//! fabricated --config fabricate.toml metrics [--since-ms MS]
//! fabricated --config fabricate.toml project-status
//! fabricated --config fabricate.toml graph
//! fabricated --config fabricate.toml log [--last N] [--kind K]
//! fabricated --config fabricate.toml probe [--lan] [--targets <spec>]
//! fabricated --config fabricate.toml lint <spec.md>
//! fabricated --config fabricate.toml work <lane> [--drain]
//! fabricated --config fabricate.toml webhook
//! fabricated --config fabricate.toml control
//! fabricated control --http <addr> --token-env <VAR>
//! fabricated remotes [list | add <name> <url> --token-env <VAR> | remove <name> | test <name>]
//! fabricated --remote <name> <call <method> [<json-params>] | projects [list] | project-status | tickets | ticket <id> | config | plugins [list] | graph | probe [--lan] [--targets <spec>] | wizard | state>
//! fabricated --config fabricate.toml mcp
//! fabricated --config fabricate.toml wizard
//! fabricated --config fabricate.toml calibrate [--set <file>]
//! fabricated --config fabricate.toml resolve <ticket> pass|fail [--reason R] [--by NAME]
//! fabricated --config fabricate.toml run
//! fabricated --all-projects run
//! fabricated --all-projects control
//! fabricated --all-projects webhook [--listen <addr>]
//! fabricated --config fabricate.toml pm decide <ticket> approve|revise|respec [--note N] [--by NAME]
//! fabricated --config fabricate.toml pm brief <ticket> [--shareable]
//! fabricated pm template
//! fabricated --config fabricate.toml watchdog [--requeue] [--max-age SECS] [--pending-grace SECS]
//! fabricated recipe check <recipe>
//! fabricated recipe run <recipe> [--out FILE] [--work DIR] [--keep] [--config FILE]
//! fabricated recipe verify <recipe> <report.json>
//! fabricated --config fabricate.toml land [<ref>] [--ref <ref>] [--patch <patch>] [--mode land|check] [--job <name>]... [--target <name>]...
//! fabricated --config fabricate.toml onboard [<path>] [--pr] [--branch <name>]
//! fabricated --config fabricate.toml qa status <request_id>
//! fabricated qa init [<path>]
//! ```
//!
//! Only one process writes lane state: `run` and `drain` take the
//! single-writer lock and a second one is refused at once. `emit`, `finish`
//! and `state` never take it, so they are safe next to a running daemon.
//!
//! `metrics` summarizes the inbox audit trail (events, rejected, per-kind
//! counts, per-lane claims and durations, gate and code outcomes) as one
//! JSON object; `log` prints the last N events (default 20) as one JSON
//! line each, optionally filtered by kind (`gate.*` is a prefix match).
//! Both are read-only: they take no lock and write nothing, so they are
//! safe next to a running daemon, like `state`.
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
//! it takes no lock and creates nothing. With `--lan` and/or
//! `--targets <spec>` it probes the network for reachable services instead
//! (s51): the named targets and, with `--lan`, the detected LAN interfaces
//! (wide subnets clamped to the host's own /24).
//!
//! A lane with a built-in `stage` (`spec-lint`, `grill`, `code`, `merge`, `readiness`, `wizard`, `gate`, `recipe`, `plant-manager`) hands each
//! claimed job to its workers as a work order. `work <lane>` is a worker: a
//! separate process that claims orders, does them, and reports by events,
//! so a slow reviewer or coder never holds the daemon. It takes no lock and
//! wakes on filesystem events. `--drain` does what is waiting and exits.
//! `lint` checks one spec file by hand, read-only.
//!
//! `webhook` is the forge webhook listener: it runs the webhook server on
//! the `[webhook] listen` address and blocks until killed, like a worker.
//! It listens on loopback only (put a reverse proxy in front otherwise),
//! verifies each delivery with the `[webhook] secret` and lands it in the
//! inbox; the running daemon (or the next `drain`) routes it like any
//! other event. It takes no lock.
//!
//! `--all-projects webhook [--listen <addr>]` is the multiplexed listener:
//! one server for every registered project, routing each delivery to the
//! project named in the URL path (`/webhook/<project>`, default address
//! `127.0.0.1:8787`). It re-reads the registry on every request, so
//! additions and removals in the registry take effect immediately; a
//! project without a usable `[webhook] secret` answers 503 for its path.
//! It listens on loopback only and takes no lock.
//!
//! `control` is the local control socket (Unix only): it listens on
//! `<state_root>/control/control.sock` and answers each line with
//! `control::handle_line` — `emit`, `open` and `close` emit events into the
//! inbox the same way `fabricated emit` does, and `metrics` summarizes it
//! read-only; the running daemon (or the next `drain`) routes them like any
//! other event. It is a long-running process: it blocks in `accept()` with
//! a thread per connection, takes no lock, and changes no state except by
//! emitting events.
//!
//! `--all-projects control` is the multiplexed control socket (Unix
//! only): no factory config of its own, it listens on the registry
//! file's directory joined with `control-all.sock` and serves every
//! project in the `FABRICATE_PROJECTS` registry, re-read on every
//! command line, so projects added or removed while the listener runs
//! are seen. Each line carries an optional top-level `project` field:
//! a name routes the command to that project, an omitted one follows
//! the 1C rule (the sole registered project, an error listing the
//! names when several, an error naming the registry path when none),
//! and `"*"` applies the command to every registered project and
//! replies one line with each project's own reply. The command itself
//! runs through `control::handle_line` on the resolved project's
//! config, so replies and per-project inbox isolation are exactly the
//! single-project ones. It blocks in `accept()` with a thread per
//! connection, takes no lock, and changes no state except by emitting
//! events.
//!
//! `control --http <addr> --token-env <VAR>` is the remote HTTP control
//! listener (s48a): it answers `POST /api/v1/call` with the `gui_api`
//! methods, authenticated with the bearer token read from the environment
//! variable named by `--token-env` (the token value is never printed). It
//! needs no factory config, prints one JSON line with the bound address,
//! then blocks in `accept()` with a thread per connection, like `control`.
//!
//! `remotes` manages the remote registry (`remotes.toml` beside
//! `projects.toml`, s48a): `list`, `add <name> <url> --token-env <VAR>`,
//! `remove <name>` and `test <name>`. A remote stores only its name, URL
//! and the name of the environment variable that holds its bearer token;
//! the token value never lands on disk. It needs no factory config.
//!
//! `--remote <name>` runs the read-only commands (`call`, `projects`,
//! `project-status`, `tickets`, `ticket`, `config`, `plugins`, `graph`,
//! `probe`, `wizard`, `state`) against the named remote over HTTP instead
//! of a local factory: each answer is one JSON-RPC call to the remote's
//! control API. It needs no local `fabricate.toml` and cannot be combined
//! with `--config` or `--all-projects`; `--project` names the remote
//! project for the project-scoped commands.
//!
//! `mcp` speaks the Model Context Protocol over stdio (newline-delimited
//! JSON-RPC 2.0): one message per line on stdin, one response per line on
//! stdout, nothing else on stdout (diagnostics go to stderr), and it exits
//! 0 at EOF on stdin. It exposes the factory as MCP tools —
//! `factory_status` (the same JSON as `state`), `get_metrics` and
//! `tail_logs` read the inbox like `metrics` and `log`, and `emit_event`,
//! `open_ticket` and `close_ticket` go over the existing control socket, so
//! its invariants stay the single source of truth. It takes no lock, like
//! `state`.
//!
//! `resolve` releases (`pass`) or fails a change held at the gate
//! (docs/gates.md): it emits `gate.resolve`, which the gate stage handles
//! like any other event. It takes no lock.
//!
//! `land` submits a land or check request: it builds a QA request —
//! `project` from the global `--project` flag or the factory name — and
//! calls `qa::submit` directly, never through the control socket, so it
//! works with no running daemon. It persists the queued record and wakes
//! the factory with one inbox event, and prints
//! `{"request_id": "<id>"}`. `qa status <request_id>` prints the stored
//! record as JSON. Neither takes the writer lock.
//!
//! `qa init [<path>]` is the zero-factory drop-in: it writes
//! `qa::init_config(root)` to `<root>/fabricate.toml` (`root` is
//! `<path>` when given, else the current directory) without loading or
//! requiring an existing factory config, refuses to overwrite an existing
//! config (a non-zero exit naming the file, left unchanged), refuses a
//! `<path>` that is not an existing directory, writes the file atomically,
//! and prints `{"config": "<path written>", "mode": "qa-only"}`.
//!
//! `onboard` runs the onboarding probe on the git repo at `<path>`
//! (the `[repo] checkout` when set, else the current directory): it
//! writes the Onboarding Report to `<state_root>/onboarding/report.md`
//! and the proposed config to `<state_root>/onboarding/fabricate.toml`
//! (the probe also writes `baseline.json` there) and prints a JSON
//! summary. With `--pr` (and `--branch <name>`, default
//! `fabricate/onboarding`) it opens the Onboarding PR: the report and
//! the proposed config are committed on the new branch in a scratch
//! worktree, only that branch is pushed, and the PR is opened against
//! the base branch through the forge (an already open one from the
//! branch is reused) — never mutating the repo's working tree, current
//! branch, HEAD or the base branch. It calls the library directly,
//! never through the control socket, so it works with no running
//! daemon, and takes no lock.
//!
//! `wizard` is the hardware wizard (docs/wizard.md), CLI only: it emits
//! `wizard.requested`, then runs the dispatcher and the `wizard` lane's
//! worker until the events have run their course (`wizard.profiled`, then
//! `wizard.verified`), prints each stage and a summary, and exits non-zero
//! when the stability report is a fail. It takes the writer lock like
//! `drain`; next to a running daemon, `emit wizard.requested` and a
//! `work wizard` process do the same by events.
//!
//! `calibrate` (docs/recipes.md) runs the configured `[grill]` reviewer
//! once, blind, over the sealed calibration set (the default
//! `recipes/sbak-assurance/calibration.json`, relative to the working
//! directory, which is the checkout; `--set <file>` names another): the
//! prompt lists every fixture by name and content in set order plus the
//! allowed answers — `clean` and each labelled class, each once, sorted —
//! and never the labels, the seal or any fixture's class. The reply is kept
//! to its `<fixture>: <class or clean>` lines and scored against the sealed
//! set; the command prints one JSON object with the verdict lines and the
//! score. It is read-only and deterministic: no event, no lock, no clock or
//! polling.
//!
//! `pm` is the Plant Manager (docs/plant-manager.md). The `plant-manager`
//! stage writes a review packet and a briefing per ticket; `pm brief`
//! prints the briefing for the operator to hand to their own CLI (Fabricate
//! runs none; `--shareable` takes the local absolute paths out first), `pm decide` records the decision once per review and emits
//! `pm.approved`, `pm.revise` or `pm.respec`, and `pm template` prints the
//! built-in briefing template. None of them take the writer lock.
//!
//! `watchdog` (docs/watchdog.md) is the outside check for stuck work, for an
//! external health check (systemd timer, cron) to run. The core has no
//! timers; this is the allowed exception (RULES §1). It reports work orders
//! whose worker process died, and orders active longer than `--max-age`
//! seconds (default `[watchdog] max_active_secs`, 7200), and lanes whose pending
//! orders have waited `--pending-grace` seconds (default 300) with no worker
//! running (report only), writes
//! `state/watchdog/report.json` and announces `watchdog.stuck`. With
//! `--requeue` it puts a dead worker's order back; it never kills a process
//! and never requeues an order whose worker is alive. Exits non-zero while
//! something stuck remains. No writer lock.
//!
//! `recipe` (docs/recipes.md) works on a recipe, a pinned, machine-verifiable
//! setup with a benchmark and canary. `check` confirms the schema and every
//! pin and lists the commands the recipe would run. `run` runs it in a
//! scratch work directory (`--work`, else a temporary one, removed unless
//! `--keep`) through the `recipe` stage, writes a sealed result report to
//! `--out` (default `<name>.result.json`) and exits non-zero on a fail.
//! `verify` checks a report against its recipe (seal, recipe hash, pins,
//! verdict). None of them need a factory config of your own; `run` uses the
//! one the recipe pins. Next to a running daemon, `emit recipe.requested`
//! with a `recipe` payload and a `work recipe` process do the same by events.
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

mod multiplex;

pub type Res<T> = Result<T, Box<dyn std::error::Error>>;

const USAGE: &str = "usage: fabricated [--config <fabricate.toml> | --project <name> | --all-projects | --remote <name>] <emit <kind> [--source S] [--payload JSON] | finish <lane> <event_id> [--status ok|failed] | open <ticket> [--base REF] | close <ticket> | issue <number> [--ticket T] [--no-open] | drain | state | tickets | ticket <id> | config [set <key> <json-value> [--dry-run]] | plugins [list [--kind K] | add <name> <kind> <source> [--version V] [--disabled] [--dry-run] | remove <name> [--dry-run] | enable <name> [--dry-run] | disable <name> [--dry-run]] | projects [list | add <name> <config> [--dry-run] | remove <name> [--dry-run] | use <name> [--dry-run] | status [--json]] | remotes [list | add <name> <url> --token-env <VAR> | remove <name> | test <name>] | metrics [--since-ms MS] | project-status | graph [--modules] | log [--last N] [--kind K] | probe [--lan] [--targets <spec>] | lint <spec.md> | work <lane> [--drain] | webhook | control [--http <addr> --token-env <VAR>] | mcp | wizard | calibrate [--set <file>] | recipe <check <recipe> | run <recipe> [--out FILE] [--work DIR] [--keep] | verify <recipe> <report>> | resolve <ticket> pass|fail [--reason R] [--by NAME] | watchdog [--requeue] [--max-age SECS] [--pending-grace SECS] | pm <decide <ticket> approve|revise|respec [--note N] [--by NAME] | brief <ticket> [--shareable] | template> | call <method> [<json-params>] | land [<ref>] [--ref <ref>] [--patch <patch>] [--mode land|check] [--job <name>]... [--target <name>]... | onboard [<path>] [--pr] [--branch <name>] | qa init [<path>] | qa status <request_id> | run | --all-projects run | --all-projects mcp | --all-projects control | --all-projects webhook [--listen <addr>]>";

/// The `fabricated` entry point: run the command named by `args` (the
/// process arguments without the program name). Errors are printed as
/// `fabricated: <error>` on stderr and mapped to a failure exit code.
pub fn run_cli(args: Vec<String>) -> ExitCode {
    match real_main(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("fabricated: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The watchdog command shared by `fabricated watchdog` and the
/// `fabricate-watchdog` binary. It parses the watchdog flags first, so an
/// unknown option is rejected with a usage error even when no
/// `fabricate.toml` exists in the current directory; then it resolves the
/// config exactly the way `fabricated` does (`--config` wins, then
/// `--project`, then the local `fabricate.toml`), loads it, and runs the
/// one-shot watchdog check, which prints its report and returns the exit
/// status.
pub fn run_watchdog(config: Option<PathBuf>, project: Option<String>, args: &[String]) -> Res<()> {
    parse_watchdog_args(args)?;
    let config = choose_config_path(config, project.as_deref())?;
    let cfg = load_config(&config)?;
    watchdog(&cfg, args)
}

/// Parse the watchdog flags: `--requeue`, `--max-age SECS` and
/// `--pending-grace SECS`. A `None` seconds value means "use the config
/// default"; any other argument is an unknown option.
fn parse_watchdog_args(args: &[String]) -> Res<(bool, Option<u64>, Option<u64>)> {
    let (mut requeue, mut max_age, mut pending_grace) = (false, None, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--requeue" => requeue = true,
            "--max-age" => {
                max_age =
                    Some(it.next().and_then(|v| v.parse().ok()).ok_or(
                        "--max-age needs a number of seconds (0 turns the age check off)",
                    )?);
            }
            "--pending-grace" => {
                pending_grace = Some(it.next().and_then(|v| v.parse().ok()).ok_or(
                    "--pending-grace needs a number of seconds (0 turns the pending check off)",
                )?);
            }
            _ => return Err(format!("unknown option: {a}\n{USAGE}").into()),
        }
    }
    Ok((requeue, max_age, pending_grace))
}

fn real_main(args: &[String]) -> Res<()> {
    let mut config: Option<PathBuf> = None;
    let mut project: Option<String> = None;
    let mut remote: Option<String> = None;
    let mut all_projects = false;
    let mut rest = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--config" => config = Some(it.next().ok_or(USAGE)?.into()),
            "--project" => project = Some(it.next().ok_or(USAGE)?.into()),
            "--remote" => remote = Some(it.next().ok_or(USAGE)?.into()),
            "--all-projects" => all_projects = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            _ => rest.push(a.clone()),
        }
    }
    if all_projects {
        // Every registered project in one process: `run` or the
        // multiplexed `webhook` listener, no other global flag.
        if config.is_some() || project.is_some() || remote.is_some() {
            return Err(
                "--all-projects cannot be combined with --config, --project or --remote".into(),
            );
        }
        let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
        match rest.as_slice() {
            ["run"] => return run_all_projects(),
            ["mcp"] => return mcp_all_projects(),
            #[cfg(unix)]
            ["control"] => return control_all_projects(),
            ["webhook"] => return webhook_all_projects(None),
            ["webhook", "--listen", addr] => return webhook_all_projects(Some(addr)),
            _ => return Err(USAGE.into()),
        }
    }
    if remote.is_some() && config.is_some() {
        return Err("--remote cannot be combined with --config".into());
    }
    let (cmd, tail) = rest.split_first().ok_or(USAGE)?;
    if cmd == "pm" && tail.first().map(String::as_str) == Some("template") {
        print!("{}", fabricate_core::pm::DEFAULT_TEMPLATE);
        return Ok(());
    }
    if let Some(remote_name) = remote.as_deref() {
        // A remote daemon needs no local factory config: handled first.
        return remote_cmd(remote_name, project.as_deref(), cmd, tail);
    }
    if cmd == "projects" {
        // The project registry needs no factory config: handled first.
        if project.is_some() {
            return Err(USAGE.into());
        }
        return projects_cmd(tail);
    }
    if cmd == "remotes" {
        // The remote registry needs no factory config: handled first.
        return remotes_cmd(tail);
    }
    if cmd == "control" && tail.iter().any(|a| a == "--http") {
        // The remote HTTP control listener needs no factory config.
        return control_http(tail);
    }
    if cmd == "recipe" {
        // A recipe needs no factory config of your own: handled first.
        return recipe(tail, config.as_deref());
    }
    if cmd == "qa" && tail.first().map(String::as_str) == Some("init") {
        // The zero-factory drop-in: it must work with no `--config` and no
        // existing `fabricate.toml`, so it is handled before the config is
        // chosen or loaded.
        return qa_init(&tail[1..]);
    }
    let config = choose_config_path(config, project.as_deref())?;
    let cfg = load_config(&config)?;
    match cmd.as_str() {
        "emit" => emit(&cfg, tail),
        "finish" => finish(&cfg, tail),
        "open" => open(&cfg, tail),
        "close" => close(&cfg, tail),
        "issue" => issue(&cfg, tail),
        "drain" => drain(&cfg),
        "state" => state(&cfg),
        "tickets" => tickets(&cfg, tail),
        "ticket" => ticket(&cfg, tail),
        "config" => config_cmd(&cfg, tail),
        "plugins" => plugins_cmd(&cfg, &config, tail),
        "metrics" => metrics(&cfg, tail),
        "project-status" => project_status_cmd(&cfg, tail),
        "graph" => graph_cmd(&cfg, tail),
        "log" => log(&cfg, tail),
        "probe" => probe(&cfg, tail),
        "lint" => lint_spec(&cfg, tail),
        "work" => work(&cfg, tail),
        "webhook" => webhook(&cfg),
        #[cfg(unix)]
        "control" => control(&cfg),
        "mcp" => mcp(&cfg),
        "wizard" => wizard(&cfg),
        "calibrate" => calibrate(&cfg, tail),
        "resolve" => resolve(&cfg, tail),
        "pm" => plant_manager(&cfg, tail),
        "watchdog" => watchdog(&cfg, tail),
        "land" => land(&cfg, project.as_deref(), tail),
        "onboard" => onboard(&cfg, tail),
        "qa" => qa_cmd(&cfg, tail),
        "run" => run(&cfg),
        _ => Err(USAGE.into()),
    }
}

/// Load config; relative `state_root`, `repo.checkout` and `worktrees.root`
/// are relative to the config file.
fn load_config(path: &Path) -> Res<Config> {
    Ok(Config::load_resolved(path)?)
}

/// The config path for this run: `--config` wins, then `--project`, then
/// `./fabricate.toml` (when it exists), then the selected project; when
/// nothing applies, `./fabricate.toml` anyway, so the old load error stands.
fn choose_config(
    config: Option<PathBuf>,
    project: Option<&str>,
    default_exists: bool,
    reg: &fabricate_core::projects::Registry,
) -> Result<PathBuf, String> {
    match (config, project) {
        (Some(_), Some(_)) => Err("use either --config or --project".to_owned()),
        (Some(c), None) => Ok(c),
        (None, Some(name)) => fabricate_core::projects::resolve(reg, Some(name)),
        (None, None) if default_exists => Ok(PathBuf::from("fabricate.toml")),
        (None, None) => match reg.selected {
            Some(_) => fabricate_core::projects::resolve(reg, None),
            None => Ok(PathBuf::from("fabricate.toml")),
        },
    }
}

/// `choose_config` against the real registry: it is consulted only when it
/// can decide — no `--config`, and either a `--project` or no local
/// `fabricate.toml` — so a missing or unreadable registry never changes
/// the old behaviour.
fn choose_config_path(config: Option<PathBuf>, project: Option<&str>) -> Res<PathBuf> {
    let default_exists = Path::new("fabricate.toml").exists();
    let reg = if config.is_none() && (project.is_some() || !default_exists) {
        match fabricate_core::projects::registry_path_from_env() {
            Ok(p) => fabricate_core::projects::load(&p)?,
            Err(_) => fabricate_core::projects::Registry::default(),
        }
    } else {
        fabricate_core::projects::Registry::default()
    };
    Ok(choose_config(config, project, default_exists, &reg)?)
}

/// The project registry (s31): `projects [list | add <name> <config>
/// [--dry-run] | remove <name> [--dry-run] | use <name> [--dry-run] |
/// status [--json]]`. Needs no factory config; the registry path is
/// `FABRICATE_PROJECTS` (else the XDG/HOME default).
fn projects_cmd(args: &[String]) -> Res<()> {
    use fabricate_core::projects;
    let usage = "usage: fabricated projects [list | add <name> <config> [--dry-run] | remove <name> [--dry-run] | use <name> [--dry-run] | status [--json]]";
    let path = projects::registry_path_from_env()?;
    let (sub, rest) = match args.split_first() {
        None => return print(&projects::list_projects(&path)?),
        Some((sub, rest)) => (sub, rest),
    };
    match sub.as_str() {
        "list" => {
            if !rest.is_empty() {
                return Err(usage.into());
            }
            print(&projects::list_projects(&path)?)
        }
        "add" => {
            let [name, config, flags @ ..] = rest else {
                return Err(usage.into());
            };
            // A relative config joins with the current directory; nothing
            // is canonicalized.
            let config = if Path::new(config).is_absolute() {
                PathBuf::from(config)
            } else {
                std::env::current_dir()?.join(config)
            };
            print(&projects::add_project(
                &path,
                name,
                &config,
                dry_run_flag(flags)?,
            )?)
        }
        "remove" => {
            let [name, flags @ ..] = rest else {
                return Err(usage.into());
            };
            print(&projects::remove_project(
                &path,
                name,
                dry_run_flag(flags)?,
            )?)
        }
        "use" => {
            let [name, flags @ ..] = rest else {
                return Err(usage.into());
            };
            print(&projects::use_project(&path, name, dry_run_flag(flags)?)?)
        }
        "status" => {
            let json = match rest {
                [] => false,
                [flag] if flag == "--json" => true,
                _ => return Err(usage.into()),
            };
            let v = projects::list_projects_status(&path)?;
            if json {
                return print(&v);
            }
            // The table already ends with a newline: write!, not writeln!.
            let mut out = std::io::stdout().lock();
            out.write_all(projects::render_status_table(&v).as_bytes())?;
            out.flush()?;
            Ok(())
        }
        _ => Err(usage.into()),
    }
}

/// The only flag the `projects` subcommands take: `--dry-run`.
fn dry_run_flag(flags: &[String]) -> Res<bool> {
    let mut dry_run = false;
    for f in flags {
        if f != "--dry-run" {
            return Err(USAGE.into());
        }
        dry_run = true;
    }
    Ok(dry_run)
}

/// The remote registry (s48a): `remotes [list | add <name> <url>
/// --token-env <VAR> | remove <name> | test <name>]`. Needs no factory
/// config; the registry path is `FABRICATE_PROJECTS` (else the XDG/HOME
/// default) and `remotes.toml` sits beside it. The token value is never
/// read here except by `test`, which resolves it from the environment.
fn remotes_cmd(args: &[String]) -> Res<()> {
    use fabricate_core::gui_api;
    let usage = "usage: fabricated remotes [list | add <name> <url> --token-env <VAR> | remove <name> | test <name>]";
    let registry = fabricate_core::projects::registry_path_from_env()?;
    let (sub, rest) = match args.split_first() {
        None => return print(&gui_api::list_remotes(&registry)?),
        Some((sub, rest)) => (sub, rest),
    };
    match sub.as_str() {
        "list" => {
            if !rest.is_empty() {
                return Err(usage.into());
            }
            print(&gui_api::list_remotes(&registry)?)
        }
        "add" => {
            let (name, rest) = rest.split_first().ok_or(usage)?;
            let (url, rest) = rest.split_first().ok_or(usage)?;
            let mut token_env: Option<&str> = None;
            let mut it = rest.iter();
            while let Some(f) = it.next() {
                if f == "--token-env" {
                    token_env = Some(it.next().map(String::as_str).ok_or(usage)?);
                } else {
                    return Err(usage.into());
                }
            }
            let token_env = token_env.ok_or(usage)?;
            print(&gui_api::add_remote(&registry, name, url, token_env)?)
        }
        "remove" => {
            let [name] = rest else {
                return Err(usage.into());
            };
            print(&gui_api::remove_remote(&registry, name)?)
        }
        "test" => {
            let [name] = rest else {
                return Err(usage.into());
            };
            print(&gui_api::test_remote(&registry, name)?)
        }
        _ => Err(usage.into()),
    }
}

/// `control --http <addr> --token-env <VAR>` (s48a): the remote HTTP
/// control listener. It answers `POST /api/v1/call` with the `gui_api`
/// methods, authenticated with the bearer token read from the environment
/// variable named by `--token-env`. Needs no factory config. It prints one
/// JSON line with the bound address, then blocks in `accept()` with a
/// thread per connection.
fn control_http(args: &[String]) -> Res<()> {
    use fabricate_core::remote_api;
    use fabricate_core::remotes;
    let usage = "usage: fabricated control --http <addr> --token-env <VAR>";
    let (mut http, mut token_env) = (None, None);
    let mut it = args.iter();
    while let Some(f) = it.next() {
        match f.as_str() {
            "--http" => http = Some(it.next().ok_or(usage)?.as_str()),
            "--token-env" => token_env = Some(it.next().ok_or(usage)?.as_str()),
            _ => return Err(usage.into()),
        }
    }
    let http = http.ok_or(usage)?;
    let token_env = token_env.ok_or(usage)?;
    remotes::validate_token_env(token_env).map_err(|e| format!("--token-env: {e}"))?;
    // The token value is read from the environment and never printed.
    let token = std::env::var(token_env)
        .map_err(|_| format!("--token-env {token_env}: the environment variable is not set"))?;
    if token.is_empty() {
        return Err(format!("--token-env {token_env}: the environment variable is empty").into());
    }
    let registry = fabricate_core::projects::registry_path_from_env()?;
    let listener = std::net::TcpListener::bind(http)?;
    print(&json!({
        "listening": listener.local_addr()?.to_string(),
        "mode": "http",
        "endpoint": "/api/v1/call",
    }))?;
    let broadcaster = std::sync::Arc::new(remote_api::EventBroadcaster::new());
    // Best-effort push (GH-137, pillar 2): a watcher on every registered
    // project's inbox event directories wakes the SSE streams when a
    // file lands. A failure only loses the push; the streams still
    // replay the history on demand.
    arm_stream_notifier(&registry, &broadcaster);
    remote_api::serve_http_with_broadcaster(
        listener,
        registry,
        token,
        remote_api::DEFAULT_READ_TIMEOUT,
        broadcaster,
    );
    Ok(())
}

/// Arm the SSE stream notifier (GH-137, pillar 2): a `notify` watcher on
/// every registered project's `inbox/events/` and `inbox/processed/`
/// (created when missing), owned by a dedicated thread that blocks on
/// the watcher's channel and bumps the broadcaster's generation on every
/// event. A failure at any step logs to stderr and serving continues.
fn arm_stream_notifier(
    registry: &Path,
    broadcaster: &std::sync::Arc<fabricate_core::remote_api::EventBroadcaster>,
) {
    let reg = match fabricate_core::projects::load(registry) {
        Ok(reg) => reg,
        Err(e) => {
            eprintln!("fabricated: cannot arm the stream notifier: {e}");
            return;
        }
    };
    let mut dirs = Vec::new();
    for p in &reg.projects {
        let Ok(cfg) = fabricate_core::config::Config::load_resolved(&p.config) else {
            continue;
        };
        for sub in ["events", "processed"] {
            let dir = cfg.factory.state_root.join("inbox").join(sub);
            if std::fs::create_dir_all(&dir).is_ok() {
                dirs.push(dir);
            }
        }
    }
    if dirs.is_empty() {
        return;
    }
    let (tx, rx) = mpsc::channel::<notify::Result<notify::Event>>();
    let mut watcher = match notify::recommended_watcher(tx) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("fabricated: cannot arm the stream notifier: {e}");
            return;
        }
    };
    for dir in &dirs {
        if let Err(e) = watcher.watch(dir, RecursiveMode::NonRecursive) {
            eprintln!("fabricated: cannot watch {}: {e}", dir.display());
        }
    }
    let broadcaster = broadcaster.clone();
    std::thread::spawn(move || {
        // The watcher must stay alive for as long as the channel is read.
        let _watcher = watcher;
        for res in rx {
            if res.is_ok() {
                broadcaster.notify();
            }
        }
    });
}

/// `--remote <name> <cmd>` (s48a): the read-only commands against the
/// named remote over HTTP instead of a local factory. Each answer is one
/// JSON-RPC call to the remote's control API via `gui_api::remote_call`.
/// Needs no local `fabricate.toml`; `project` (from `--project`) names the
/// remote project for the project-scoped commands.
fn remote_cmd(remote_name: &str, project: Option<&str>, cmd: &str, tail: &[String]) -> Res<()> {
    use fabricate_core::gui_api;
    let registry = fabricate_core::projects::registry_path_from_env()?;
    let call = |method: &str, params: Value| -> Res<()> {
        print(&gui_api::remote_call(
            &registry,
            remote_name,
            method,
            params,
        )?)
    };
    let proj = |method: &str| -> Res<()> { call(method, json!({ "project": project })) };
    match cmd {
        "call" => {
            let (method, rest) = tail.split_first().ok_or(USAGE)?;
            let params = match rest.split_first() {
                Some((p, [])) => serde_json::from_str(p)?,
                None => json!({}),
                _ => return Err(USAGE.into()),
            };
            call(method, params)
        }
        "projects" => {
            let tail: Vec<&str> = tail.iter().map(String::as_str).collect();
            match tail.as_slice() {
                [] | ["list"] => call("list_projects", json!({})),
                _ => Err(USAGE.into()),
            }
        }
        "project-status" => {
            if !tail.is_empty() {
                return Err(USAGE.into());
            }
            proj("project_status")
        }
        "tickets" => {
            if !tail.is_empty() {
                return Err(USAGE.into());
            }
            proj("list_tickets")
        }
        "ticket" => {
            let [id] = tail else {
                return Err(USAGE.into());
            };
            call("get_ticket", json!({ "project": project, "ticket": id }))
        }
        "config" => {
            if !tail.is_empty() {
                return Err(USAGE.into());
            }
            proj("get_config")
        }
        "plugins" => {
            let tail: Vec<&str> = tail.iter().map(String::as_str).collect();
            match tail.as_slice() {
                [] | ["list"] => proj("list_plugins"),
                _ => Err(USAGE.into()),
            }
        }
        "graph" => {
            if !tail.is_empty() {
                return Err(USAGE.into());
            }
            call(
                "code_graph",
                json!({ "project": project, "level": "crate" }),
            )
        }
        "probe" => {
            let (lan, targets) = probe_flags(tail)?;
            if lan || targets.is_some() {
                call(
                    "probe_network",
                    json!({ "targets": targets, "include_lan": lan }),
                )
            } else {
                call("probe_hardware", json!({}))
            }
        }
        "wizard" => {
            if !tail.is_empty() {
                return Err(USAGE.into());
            }
            proj("wizard_check")
        }
        "state" => {
            if !tail.is_empty() {
                return Err(USAGE.into());
            }
            proj("project_status")
        }
        _ => Err(USAGE.into()),
    }
}

fn print(v: &Value) -> Res<()> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{v}")?;
    out.flush()?;
    Ok(())
}

/// `v` with `"project": name` inserted when `project` is `Some` (the
/// `--all-projects` lines; single-project output is unchanged).
fn tagged(v: Value, project: Option<&str>) -> Value {
    match (v, project) {
        (mut v, Some(name)) if v.is_object() => {
            v.as_object_mut()
                .unwrap()
                .insert("project".to_owned(), json!(name));
            v
        }
        (v, _) => v,
    }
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

/// Fetch one issue from the configured `[repo]` forge into
/// `<state_root>/issues/<number>.md` through
/// [`fabricate_core::issue_source::fetch_issue_file`] — the same fetch a
/// webhook-started issue uses, so both write the identical file — and
/// announce it with the shared
/// [`fabricate_core::issue_source::open_and_announce`]: the ticket is
/// opened with `ticket.opened` (the same event `open` emits) first, and
/// `issue.fetched` is emitted last, so the fetched issue gets its worktree
/// on the next drain and a crash in between can be re-run safely.
/// `--no-open` keeps the old behaviour: only `issue.fetched`. The ticket
/// name is checked the way `open` checks it, and a forge error writes and
/// emits nothing.
fn issue(cfg: &Config, args: &[String]) -> Res<()> {
    let (number, flags) = args.split_first().ok_or(USAGE)?;
    let mut ticket: Option<&str> = None;
    let mut open = true;
    let mut it = flags.iter();
    while let Some(f) = it.next() {
        match f.as_str() {
            "--ticket" => ticket = Some(it.next().ok_or(USAGE)?.as_str()),
            "--no-open" => open = false,
            _ => return Err(USAGE.into()),
        }
    }
    let number: u64 = number
        .parse()
        .map_err(|_| format!("issue number `{number}` is not a whole number"))?;
    let default = format!("GH-{number}");
    let ticket = ticket.unwrap_or(&default);
    // The same ticket-name check `open` uses, before anything is written.
    fabricate_core::worktree::ticket_branch(ticket)?;
    let (file, title) = fabricate_core::issue_source::fetch_issue_file(cfg, number, ticket)?;
    let inbox = Inbox::open(&cfg.factory.state_root)?;
    // `ticket.opened` first, `issue.fetched` last, so a crash in between
    // can be re-run: the replayed `ticket.opened` is a no-op and the
    // re-run adds the missing `issue.fetched` only.
    let ev = fabricate_core::issue_source::open_and_announce(
        &inbox, ticket, number, &title, &file, open,
    )?;
    inbox.emit(&ev)?;
    print(&json!({
        "event_id": ev.id,
        "kind": ev.kind,
        "file": file,
        "ticket": ticket,
        "opened": open
    }))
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
    print(&state_json(cfg)?)
}

/// The state object: what `fabricated state` prints and what the MCP
/// `factory_status` tool returns. One implementation for both.
fn state_json(cfg: &Config) -> Res<Value> {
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
    Ok(json!({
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
        "watchdog": fabricate_watchdog::read_report(&cfg.factory.state_root)?,
        "plant_manager": fabricate_core::pm::PmReader::new(&cfg.factory.state_root).list()?,
        "autonomy": autonomy,
        "work": work,
    }))
}

/// Read-only: every tracked ticket as a JSON array, the same view the MCP
/// `list_tickets` tool returns. Takes no lock and writes nothing, so it is
/// safe next to the running daemon, like `state`.
fn tickets(cfg: &Config, args: &[String]) -> Res<()> {
    if !args.is_empty() {
        return Err(USAGE.into());
    }
    print(&json!(fabricate_core::ticket_view::list(cfg)?))
}

/// Read-only: the full view of one tracked ticket as a JSON object, the
/// same view the MCP `get_ticket` tool returns. Takes no lock and writes
/// nothing, so it is safe next to the running daemon, like `state`.
fn ticket(cfg: &Config, args: &[String]) -> Res<()> {
    let [id] = args else {
        return Err(USAGE.into());
    };
    print(&fabricate_core::ticket_view::detail(cfg, id)?)
}

/// The factory's configuration as one JSON object, with no secret
/// values. Takes no lock and writes nothing, so it is safe next to the
/// running daemon, like `state`.
///
/// `config set <key> <json-value> [--dry-run]` changes one setting in the
/// config file by its view key (comments and formatting survive); the
/// result is re-validated before it is written and audited as a
/// `config.changed` event. A json-value that is not valid JSON is a JSON
/// string.
fn config_cmd(cfg: &Config, args: &[String]) -> Res<()> {
    let (sub, rest) = match args.split_first() {
        None => return print(&fabricate_core::config_view::config_view(cfg)),
        Some((sub, rest)) => (sub, rest),
    };
    if sub != "set" {
        return Err(USAGE.into());
    }
    let [key, value, flags @ ..] = rest else {
        return Err(USAGE.into());
    };
    let mut dry_run = false;
    for f in flags {
        if f != "--dry-run" {
            return Err(USAGE.into());
        }
        dry_run = true;
    }
    let value: Value = serde_json::from_str(value).unwrap_or_else(|_| json!(value.as_str()));
    let path = cfg
        .source_path
        .clone()
        .ok_or_else(|| "config file path unknown".to_owned())?;
    let v = fabricate_core::config_edit::set_config(&path, key, &value, dry_run)?;
    print(&v)
}

/// The plugin/source registry (s27): `plugins [list [--kind K]]` lists the
/// `[[plugins]]` entries, `plugins add <name> <kind> <source> [--version V]
/// [--disabled] [--dry-run]` appends one, `plugins remove <name>
/// [--dry-run]` removes one, and `plugins enable|disable <name>
/// [--dry-run]` flips its `enabled` flag. The config file is edited the
/// way `config set` edits it: re-validated, written atomically, audited as
/// a config.changed event. `path` is the config path as given.
fn plugins_cmd(cfg: &Config, path: &Path, args: &[String]) -> Res<()> {
    let (sub, rest) = match args.split_first() {
        None => return print(&fabricate_core::plugins::list_plugins(cfg, None)?),
        Some((sub, rest)) => (sub, rest),
    };
    match sub.as_str() {
        "list" => {
            let kind = match rest {
                [] => None,
                [flag, k] if flag == "--kind" => Some(k.as_str()),
                _ => return Err(USAGE.into()),
            };
            print(&fabricate_core::plugins::list_plugins(cfg, kind)?)
        }
        "add" => {
            let [name, kind, source, flags @ ..] = rest else {
                return Err(USAGE.into());
            };
            let mut version: Option<&str> = None;
            let mut enabled = true;
            let mut dry_run = false;
            let mut it = flags.iter();
            while let Some(f) = it.next() {
                match f.as_str() {
                    "--version" => version = Some(it.next().ok_or(USAGE)?.as_str()),
                    "--disabled" => enabled = false,
                    "--dry-run" => dry_run = true,
                    _ => return Err(USAGE.into()),
                }
            }
            let v = fabricate_core::plugins::add_plugin(
                path, name, kind, source, version, enabled, dry_run,
            )?;
            print(&v)
        }
        "remove" => {
            let (name, dry_run) = plugin_name_and_dry_run(rest)?;
            let v = fabricate_core::plugins::remove_plugin(path, name, dry_run)?;
            print(&v)
        }
        "enable" | "disable" => {
            let (name, dry_run) = plugin_name_and_dry_run(rest)?;
            let v =
                fabricate_core::plugins::set_plugin_enabled(path, name, sub == "enable", dry_run)?;
            print(&v)
        }
        _ => Err(USAGE.into()),
    }
}

/// `<name> [--dry-run]`: the only flag the `plugins remove`, `enable` and
/// `disable` subcommands take.
fn plugin_name_and_dry_run(rest: &[String]) -> Res<(&str, bool)> {
    let [name, flags @ ..] = rest else {
        return Err(USAGE.into());
    };
    let mut dry_run = false;
    for f in flags {
        if f != "--dry-run" {
            return Err(USAGE.into());
        }
        dry_run = true;
    }
    Ok((name.as_str(), dry_run))
}

/// The MCP server: the Model Context Protocol over stdio —
/// newline-delimited JSON-RPC 2.0, one message per line on stdin, one
/// response per line on stdout, nothing else on stdout (diagnostics go to
/// stderr). It exits 0 at EOF on stdin. It takes no lock, like `state`;
/// changes to the factory go over the existing control socket.
fn mcp(cfg: &Config) -> Res<()> {
    fabricate_core::mcp::serve(
        cfg,
        &|c| state_json(c).map_err(|e| e.to_string()),
        std::io::stdin().lock(),
        std::io::stdout().lock(),
    )?;
    Ok(())
}

/// The multiplexed MCP server: one server over stdio serving every
/// registered project from the `FABRICATE_PROJECTS` registry, no factory
/// config of its own. Same framing as `mcp`: newline-delimited JSON-RPC
/// 2.0, one response per line on stdout, nothing else on stdout, exit 0
/// at EOF. The status closure is applied to the resolved project's
/// config.
fn mcp_all_projects() -> Res<()> {
    fabricate_core::mcp::serve_all_projects(
        &|c| state_json(c).map_err(|e| e.to_string()),
        std::io::stdin().lock(),
        std::io::stdout().lock(),
    )?;
    Ok(())
}

/// Read-only: summarize the inbox audit trail into one JSON object. Takes
/// no lock and writes nothing, so it is safe next to the running daemon,
/// like `state`.
fn metrics(cfg: &Config, args: &[String]) -> Res<()> {
    let mut since: Option<u64> = None;
    let mut it = args.iter();
    while let Some(f) = it.next() {
        if f != "--since-ms" {
            return Err(USAGE.into());
        }
        since = Some(
            it.next()
                .ok_or(USAGE)?
                .parse()
                .map_err(|_| USAGE.to_owned())?,
        );
    }
    let inbox = Inbox::open(&cfg.factory.state_root)?;
    let m = fabricate_core::metrics::collect(&inbox, since)?;
    print(&serde_json::to_value(m)?)
}

/// Read-only: the project's status as one JSON object. Takes no lock and
/// writes nothing, so it is safe next to the running daemon, like `state`.
fn project_status_cmd(cfg: &Config, args: &[String]) -> Res<()> {
    if !args.is_empty() {
        return Err(USAGE.into());
    }
    print(&fabricate_core::project_view::project_status(cfg)?)
}

/// Read-only: the managed repo's dependency graph as one JSON object:
/// the crate graph by default, the crate and module graph with
/// `--modules`. Takes no lock and writes nothing, so it is safe next to
/// the running daemon, like `state`. Exits 0 even when the graph is an
/// error: the structured error is in the JSON.
fn graph_cmd(cfg: &Config, args: &[String]) -> Res<()> {
    let mut modules = false;
    for a in args {
        if a != "--modules" {
            return Err(USAGE.into());
        }
        modules = true;
    }
    if modules {
        print(&fabricate_core::code_graph::code_graph_modules(cfg))
    } else {
        print(&fabricate_core::code_graph::code_graph(cfg))
    }
}

/// Read-only: print the last N events of the inbox audit trail, one JSON
/// line per event, oldest first. Takes no lock and writes nothing, so it
/// is safe next to the running daemon, like `state`.
fn log(cfg: &Config, args: &[String]) -> Res<()> {
    let mut last = 20usize;
    let mut kind: Option<String> = None;
    let mut it = args.iter();
    while let Some(f) = it.next() {
        match f.as_str() {
            "--last" => {
                last = it
                    .next()
                    .ok_or(USAGE)?
                    .parse()
                    .map_err(|_| USAGE.to_owned())?
            }
            "--kind" => kind = Some(it.next().ok_or(USAGE)?.clone()),
            _ => return Err(USAGE.into()),
        }
    }
    let inbox = Inbox::open(&cfg.factory.state_root)?;
    for e in fabricate_core::metrics::tail(&inbox, last, kind.as_deref())? {
        print(&serde_json::to_value(&e)?)?;
    }
    Ok(())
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
    let queue = fabricate_core::worker::WorkQueue::new(&cfg.factory.state_root, lane);
    // On record for as long as this process works, so the watchdog can tell
    // a lane nobody serves from one between orders.
    let _registered = queue.register_worker()?;
    let pending = queue.pending_dir();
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

/// The project's webhook secret: the `[webhook] secret` name, looked up
/// under `[secrets]`, resolved and exposed — the one resolution of the
/// single-project and the multiplexed listener.
fn webhook_secret(cfg: &Config) -> Result<String, String> {
    let name = cfg
        .webhook
        .secret
        .as_deref()
        .ok_or("no [webhook] secret is configured".to_owned())?;
    let ref_ = cfg.secrets.get(name).ok_or_else(|| {
        format!("`[webhook] secret` names secret `{name}`, which is not declared under [secrets]")
    })?;
    let secret = ref_.resolve().map_err(|e| e.to_string())?;
    Ok(secret.expose().to_owned())
}

/// The forge webhook listener: verify each signed delivery with the
/// `[webhook] secret` and land it in the inbox. It listens on loopback
/// only, prints one JSON line with the actual address, then blocks until
/// killed. It takes no lock, so it is safe next to a running daemon.
/// Accepted delivery ids are remembered under `<state_root>/webhook/seen`,
/// so a redelivered id makes no second event.
fn webhook(cfg: &Config) -> Res<()> {
    let secret = webhook_secret(cfg)?;
    let listen = cfg.webhook.listen();
    let addr: std::net::SocketAddr = listen.parse().map_err(|e| {
        format!("the [webhook] listen address `{listen}` is not a socket address: {e}")
    })?;
    if !addr.ip().is_loopback() {
        return Err("the webhook listens on loopback only; put a reverse proxy in front".into());
    }
    if cfg.webhook.read_timeout_ms == Some(0) {
        return Err("[webhook] read_timeout_ms must be at least 1".into());
    }
    if cfg.webhook.seen_limit == Some(0) {
        return Err("[webhook] seen_limit must be at least 1".into());
    }
    let listener = std::net::TcpListener::bind(listen)?;
    let inbox = Inbox::open(&cfg.factory.state_root)?;
    let seen_dir = cfg.factory.state_root.join("webhook").join("seen");
    print(&json!({
        "status": "listening",
        "addr": listener.local_addr()?,
        "path": cfg.webhook.path(),
    }))?;
    fabricate_core::webhook_server::serve(
        listener,
        secret,
        cfg.webhook.path().to_owned(),
        inbox,
        &seen_dir,
        cfg.webhook.seen_limit(),
        cfg.webhook.read_timeout(),
    );
    Ok(())
}

/// `--all-projects webhook [--listen <addr>]`: the multiplexed webhook
/// listener. It routes each delivery to the project named in the URL path
/// (`/webhook/<project>`), re-reading the registry on every request, so
/// additions and removals in the registry take effect immediately. It
/// listens on loopback only, prints one JSON line with the actual
/// address, then blocks until killed. It takes no lock, so it is safe
/// next to a running daemon. An unreadable or empty registry is not a
/// startup failure: its requests answer 503/404.
fn webhook_all_projects(listen: Option<&str>) -> Res<()> {
    let listen = listen.unwrap_or("127.0.0.1:8787");
    let addr: std::net::SocketAddr = listen.parse().map_err(|e| {
        format!("the [webhook] listen address `{listen}` is not a socket address: {e}")
    })?;
    if !addr.ip().is_loopback() {
        return Err("the webhook listens on loopback only; put a reverse proxy in front".into());
    }
    let registry = fabricate_core::projects::registry_path_from_env()?;
    let listener = std::net::TcpListener::bind(listen)?;
    print(&json!({
        "status": "listening",
        "addr": listener.local_addr()?,
        "path": "/webhook/<project>",
        "projects": registry,
    }))?;
    fabricate_core::webhook_server::serve_routed(
        listener,
        fabricate_core::webhook_server::DEFAULT_READ_TIMEOUT,
        move |_method, target| webhook_target(&registry, target),
    );
    Ok(())
}

/// The router of the multiplexed listener: parse `/webhook/<project>`
/// (percent-decoded, any query string ignored), re-read the registry, and
/// build the delivery target for the project — or a refusal reply. The
/// project's own `[webhook] path` and `[webhook] listen` are ignored: the
/// route is always `/webhook/<project>`.
fn webhook_target(
    registry: &Path,
    target: &str,
) -> Result<fabricate_core::webhook_server::Target, fabricate_core::webhook_server::Reply> {
    use fabricate_core::projects::{self, ResolveError};
    use fabricate_core::webhook_server::{reply_error, Target};

    // The query string is not part of the route; the segment must be the
    // whole rest of the path (no empty segment, no extra `/`).
    let segment = target
        .split('?')
        .next()
        .unwrap_or("")
        .strip_prefix("/webhook/")
        .filter(|s| !s.is_empty() && !s.contains('/'))
        .ok_or_else(|| reply_error(404, json!({ "error": "not found" })))?;
    let name = fabricate_core::mcp::percent_decode(segment)
        .ok_or_else(|| reply_error(404, json!({ "error": "not found" })))?;

    let reg = projects::load_checked(registry).map_err(|e| {
        reply_error(
            503,
            json!({ "error": e.to_string(), "reason": "registry_unreadable" }),
        )
    })?;
    let config = match projects::resolve_checked(&reg, Some(&name)) {
        Ok(config) => config,
        Err(ResolveError::Unknown(_)) => {
            return Err(reply_error(
                404,
                json!({ "error": "not found", "reason": "unknown_project", "project": name }),
            ))
        }
        Err(e) => {
            return Err(reply_error(
                503,
                json!({ "error": e.to_string(), "reason": "registry_unreadable" }),
            ))
        }
    };
    let cfg = Config::load_resolved(&config).map_err(|e| {
        reply_error(
            503,
            json!({ "error": e.to_string(), "reason": "config_unloadable", "project": name }),
        )
    })?;
    // The project's webhook secret: the same resolution `webhook` does.
    let secret = webhook_secret(&cfg).map_err(|e| {
        reply_error(
            503,
            json!({ "error": e, "reason": "webhook_unconfigured", "project": name }),
        )
    })?;
    if cfg.webhook.seen_limit() == 0 {
        return Err(reply_error(
            503,
            json!({ "error": "[webhook] seen_limit must be at least 1", "reason": "webhook_unconfigured", "project": name }),
        ));
    }
    let inbox = Inbox::open(&cfg.factory.state_root)
        .map_err(|_| reply_error(500, json!({ "error": "internal server error" })))?;
    let seen_dir = cfg.factory.state_root.join("webhook").join("seen");
    Ok(Target {
        secret,
        inbox,
        seen_dir,
        seen_limit: cfg.webhook.seen_limit(),
    })
}

/// The local control socket (Unix only): listen on
/// `<state_root>/control/control.sock` and answer each line with
/// [`fabricate_core::control::handle_line`]. Commands only emit events into
/// the inbox, the same contract `fabricated emit` uses; the running daemon
/// (or the next `drain`) routes them like any other event. It takes no lock
/// and blocks in `accept()` with a thread per connection, no timers.
#[cfg(unix)]
fn control(cfg: &Config) -> Res<()> {
    use std::io::BufRead;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};

    // The directory is private even before the socket's own mode is set.
    let sock = fabricate_core::control::socket_path(&cfg.factory.state_root);
    let dir = sock
        .parent()
        .expect("the socket path has a parent directory");
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    if sock.exists() {
        match UnixStream::connect(&sock) {
            Ok(_) => {
                return Err(
                    format!("a control socket is already in use at {}", sock.display()).into(),
                )
            }
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
                // A dead listener's file: replace it.
                std::fs::remove_file(&sock)?;
            }
            Err(e) => return Err(e.into()),
        }
    }
    let listener = UnixListener::bind(&sock)?;
    std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600))?;
    print(&json!({ "status": "listening", "socket": sock }))?;
    for stream in listener.incoming() {
        let stream = match stream {
            Ok(s) => s,
            Err(e) => {
                eprintln!("fabricated: accept: {e}");
                continue;
            }
        };
        let cfg = cfg.clone();
        std::thread::spawn(move || {
            let writer = match stream.try_clone() {
                Ok(w) => w,
                Err(e) => {
                    eprintln!("fabricated: {e}");
                    return;
                }
            };
            let conn = std::io::BufReader::new(stream);
            // Unbuffered: each reply must reach the client before the next
            // line is read.
            let mut out = writer;
            for line in conn.lines() {
                let line = match line {
                    Ok(l) => l,
                    Err(_) => break,
                };
                let reply = fabricate_core::control::handle_line(&cfg, &line);
                if writeln!(out, "{reply}").is_err() {
                    break;
                }
            }
        });
    }
    Ok(())
}

/// `--all-projects control` (Unix only): the multiplexed control socket.
/// No factory config of its own: it listens on the registry file's
/// directory joined with `control-all.sock` and serves every project in
/// the `FABRICATE_PROJECTS` registry, re-read on every command line, so
/// projects added or removed while the listener runs are seen. It
/// creates the socket's directory with mode 0700, refuses a live
/// socket, replaces a stale one, sets the socket mode 0600, prints the
/// same `{"status":"listening","socket":...}` line as `control`, then
/// answers each line with
/// [`fabricate_core::control::handle_line_all_projects`] — a thread per
/// connection, blocking in `accept()`, no timers.
#[cfg(unix)]
fn control_all_projects() -> Res<()> {
    use std::io::BufRead;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};

    let registry = fabricate_core::projects::registry_path_from_env()?;
    // The registry's directory; a bare registry file name sits in the
    // current directory.
    let dir = match registry.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let sock = dir.join("control-all.sock");
    // The directory is private even before the socket's own mode is set.
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    if sock.exists() {
        match UnixStream::connect(&sock) {
            Ok(_) => {
                return Err(
                    format!("a control socket is already in use at {}", sock.display()).into(),
                )
            }
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
                // A dead listener's file: replace it.
                std::fs::remove_file(&sock)?;
            }
            Err(e) => return Err(e.into()),
        }
    }
    let listener = UnixListener::bind(&sock)?;
    std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600))?;
    print(&json!({ "status": "listening", "socket": sock }))?;
    for stream in listener.incoming() {
        let stream = match stream {
            Ok(s) => s,
            Err(e) => {
                eprintln!("fabricated: accept: {e}");
                continue;
            }
        };
        std::thread::spawn(move || {
            let writer = match stream.try_clone() {
                Ok(w) => w,
                Err(e) => {
                    eprintln!("fabricated: {e}");
                    return;
                }
            };
            let conn = std::io::BufReader::new(stream);
            // Unbuffered: each reply must reach the client before the next
            // line is read.
            let mut out = writer;
            for line in conn.lines() {
                let line = match line {
                    Ok(l) => l,
                    Err(_) => break,
                };
                let reply = fabricate_core::control::handle_line_all_projects(&line);
                if writeln!(out, "{reply}").is_err() {
                    break;
                }
            }
        });
    }
    Ok(())
}

/// Resolve a change held at the gate, by an event.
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
    let v = fabricate_core::gate::resolve_record(cfg, ticket, decision, &reason, &by, "cli")?;
    print(&v)
}

/// `land [<ref>] [--ref <ref>] [--patch <patch>] [--mode land|check]
/// [--job <name>]... [--target <name>]...`: submit a land or check
/// request. It builds a QA request — `project` from the global
/// `--project` flag or the factory name — and calls `qa::submit`
/// directly, never through the control socket, so it works with no
/// running daemon. It persists the queued record and wakes the factory
/// with one inbox event, and prints `{"request_id": "<id>"}`. A submit
/// validation failure (for example neither `ref` nor `patch`) is a
/// non-zero exit.
fn land(cfg: &Config, project: Option<&str>, args: &[String]) -> Res<()> {
    let usage = "usage: fabricated land [<ref>] [--ref <ref>] [--patch <patch>] [--mode land|check] [--job <name>]... [--target <name>]...";
    let (mut ref_, mut patch) = (None, None);
    let mut mode = "land".to_owned();
    let (mut jobs, mut targets) = (Vec::new(), Vec::new());
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--ref" => {
                if ref_.is_some() {
                    return Err("only one ref: use either the positional ref or --ref".into());
                }
                ref_ = Some(it.next().ok_or(usage)?.clone());
            }
            "--patch" => patch = Some(it.next().ok_or(usage)?.clone()),
            "--mode" => mode = it.next().ok_or(usage)?.clone(),
            "--job" => jobs.push(it.next().ok_or(usage)?.clone()),
            "--target" => targets.push(it.next().ok_or(usage)?.clone()),
            f if !f.starts_with('-') => {
                if ref_.is_some() {
                    return Err(usage.into());
                }
                ref_ = Some(f.to_owned());
            }
            _ => return Err(usage.into()),
        }
    }
    if !matches!(mode.as_str(), "land" | "check") {
        return Err(usage.into());
    }
    let request = fabricate_core::qa::QaRequest {
        mode: if mode == "check" {
            fabricate_core::qa::QaMode::Check
        } else {
            fabricate_core::qa::QaMode::Land
        },
        r#ref: ref_,
        patch,
        jobs,
        targets,
        project: project.unwrap_or(cfg.factory.name.as_str()).to_owned(),
    };
    let request_id =
        fabricate_core::qa::submit(&cfg.factory.state_root, &request).map_err(|e| e.to_string())?;
    print(&json!({ "request_id": request_id }))
}

/// `onboard [<path>] [--pr] [--branch <name>]`: run the onboarding
/// probe on the git repo at `<path>` (the `[repo] checkout` when set,
/// else the current directory), write the Onboarding Report to
/// `<state_root>/onboarding/report.md` and the proposed config to
/// `<state_root>/onboarding/fabricate.toml` atomically, and print a
/// JSON summary. With `--pr`, commit them on a new branch (`--branch`,
/// default `fabricate/onboarding`, only meaningful with `--pr`), push
/// only that branch, and open the Onboarding PR through the forge.
/// Direct library calls, never through the control socket, so it works
/// with no running daemon. A probe failure (for example a path that is
/// not a git repository) prints the error and exits non-zero, writing
/// nothing.
fn onboard(cfg: &Config, args: &[String]) -> Res<()> {
    let usage = "usage: fabricated onboard [<path>] [--pr] [--branch <name>]";
    let (mut path, mut pr) = (None, false);
    let mut branch = "fabricate/onboarding".to_owned();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--pr" => pr = true,
            "--branch" => branch = it.next().ok_or(usage)?.clone(),
            f if !f.starts_with('-') => {
                if path.is_some() {
                    return Err(usage.into());
                }
                path = Some(PathBuf::from(f));
            }
            _ => return Err(usage.into()),
        }
    }
    // The repo to probe: the given path, the `[repo] checkout` when
    // set, else the current directory.
    let root = path.unwrap_or_else(|| {
        cfg.repo
            .as_ref()
            .and_then(|r| r.checkout.clone())
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
    });
    let probe = fabricate_core::qa::probe_onboarding(cfg, &root)?;
    // The proposal the probe used: the profile and the proposed
    // `fabricate.toml` text.
    let proposal = fabricate_core::qa::propose_onboarding(&root, cfg);
    let onboarding = cfg.factory.state_root.join("onboarding");
    std::fs::create_dir_all(&onboarding)?;
    let report = onboarding.join("report.md");
    fabricate_core::atomic::write_bytes_atomic(&report, probe.report.as_bytes())?;
    let proposed = onboarding.join("fabricate.toml");
    fabricate_core::atomic::write_bytes_atomic(&proposed, proposal.toml_text.as_bytes())?;
    let pr_result = if pr {
        Some(fabricate_core::qa::open_onboarding_pr(
            cfg,
            &root,
            &probe,
            &proposal.toml_text,
            &branch,
        )?)
    } else {
        None
    };
    let mut checks = Vec::new();
    for c in &probe.checks {
        checks.push(json!({ "name": c.name, "status": c.status }));
    }
    let pr = pr_result.as_ref().map(|p| {
        json!({
            "branch": p.branch,
            "url": p.url,
            "number": p.number,
            "reused": p.reused,
        })
    });
    print(&json!({
        "commit": probe.commit,
        "profile": proposal.profile,
        "checks": checks,
        "baseline": onboarding.join("baseline.json").display().to_string(),
        "report": report.display().to_string(),
        "proposed_config": proposed.display().to_string(),
        "pr": pr,
    }))
}

/// `qa init [<path>]` (specs/qa-init-cli.md, GH-121, L13b): the
/// zero-factory drop-in. It writes `qa::init_config(root)` to
/// `<root>/fabricate.toml` — `root` is `<path>` when given, else the
/// current directory — without loading or requiring an existing factory
/// config, and without `--config`. A `<path>` that is not an existing
/// directory is a non-zero exit that writes nothing; an existing
/// `<root>/fabricate.toml` is a non-zero exit naming that file (it is
/// never overwritten). On success it writes the file atomically and
/// prints one JSON line `{"config": "<path written>", "mode":
/// "qa-only"}`. It writes nothing else, does not commit, and does not
/// open a pull request.
fn qa_init(args: &[String]) -> Res<()> {
    let usage = "usage: fabricated qa init [<path>]";
    let mut path: Option<PathBuf> = None;
    for a in args {
        if a.starts_with('-') || path.is_some() {
            return Err(usage.into());
        }
        path = Some(PathBuf::from(a));
    }
    let root = match path {
        Some(p) if !p.is_dir() => {
            return Err(format!("qa init: {} is not an existing directory", p.display()).into());
        }
        Some(p) => p,
        None => std::env::current_dir()?,
    };
    let config_path = root.join("fabricate.toml");
    if config_path.exists() {
        return Err(format!(
            "qa init: {} already exists (it is never overwritten)",
            config_path.display()
        )
        .into());
    }
    let text = fabricate_core::qa::init_config(&root);
    fabricate_core::atomic::write_bytes_atomic(&config_path, text.as_bytes())?;
    print(&json!({
        "config": config_path.display().to_string(),
        "mode": "qa-only",
    }))
}

/// `qa status <request_id>`: print the stored QA record as JSON, read
/// from `<state_root>/state/qa/<request_id>.json` directly — never
/// through the control socket — so it works with no running daemon. The
/// id must be non-empty and contain no `/`, `\` or `..`; an invalid,
/// missing or non-`status` argument is a non-zero exit.
fn qa_cmd(cfg: &Config, args: &[String]) -> Res<()> {
    let [sub, request_id] = args else {
        return Err(USAGE.into());
    };
    if sub != "status" {
        return Err(USAGE.into());
    }
    let record = fabricate_core::mcp::read_qa_record(&cfg.factory.state_root, request_id)?;
    print(&serde_json::to_value(record)?)
}

/// The outside watchdog (docs/watchdog.md): one check, then exit.
fn watchdog(cfg: &Config, args: &[String]) -> Res<()> {
    let (requeue, max_age, pending_grace) = parse_watchdog_args(args)?;
    let report = fabricate_watchdog::check(
        &cfg.factory.state_root,
        &fabricate_watchdog::Options {
            max_active_secs: Some(max_age.unwrap_or_else(|| cfg.watchdog.max_active_secs())),
            pending_grace_secs: Some(
                pending_grace.unwrap_or_else(|| cfg.watchdog.pending_grace_secs()),
            ),
            requeue,
            now: std::time::SystemTime::now(),
        },
    )?;
    for s in &report.stuck {
        print(&serde_json::to_value(s)?)?;
    }
    for u in &report.unserved {
        print(&json!({ "unserved": u }))?;
    }
    let left = report.stuck.iter().filter(|s| !s.requeued).count() + report.unserved.len();
    print(&json!({
        "watchdog": if left == 0 { "ok" } else { "stuck" },
        "active": report.active, "stuck": report.stuck.len(),
        "unserved": report.unserved.len(),
        "requeued": report.requeued, "announced": report.announced,
        "report": fabricate_watchdog::report_path(&cfg.factory.state_root),
    }))?;
    if left == 0 {
        Ok(())
    } else {
        Err(
            format!("{left} problem(s) found (stuck orders or unattended lanes); see the report")
                .into(),
        )
    }
}

/// The Plant Manager's CLI end: print a briefing, record a decision. No lock.
fn plant_manager(cfg: &Config, args: &[String]) -> Res<()> {
    use fabricate_core::pm;
    let usage = "usage: fabricated pm <decide <ticket> approve|revise|respec [--note N] [--by NAME] | brief <ticket> [--shareable] | template>";
    let (sub, rest) = args.split_first().ok_or(usage)?;
    let (ticket, rest) = rest.split_first().ok_or(usage)?;
    match sub.as_str() {
        "brief" => {
            let shareable = match rest {
                [] => false,
                [f] if f == "--shareable" => true,
                _ => return Err(usage.into()),
            };
            let text = pm::briefing(cfg, ticket, shareable)?;
            print!("{text}");
            Ok(())
        }
        "decide" => {
            let (word, mut rest) = rest.split_first().ok_or(usage)?;
            let decision = pm::Decision::parse(word)
                .ok_or_else(|| format!("`{word}` is not a decision; use approve|revise|respec"))?;
            let (mut note, mut by) = (None, "operator".to_owned());
            while let [flag, value, more @ ..] = rest {
                match flag.as_str() {
                    "--note" => note = Some(value.clone()),
                    "--by" => by = value.clone(),
                    _ => return Err(usage.into()),
                }
                rest = more;
            }
            if !rest.is_empty() {
                return Err(usage.into());
            }
            let mut v = pm::decide_record(cfg, ticket, decision, note.as_deref(), &by)?;
            // The decision is already recorded and announced; a comment that
            // cannot be posted is reported and the command still succeeds.
            if let Some(e) = v.get("post_error").and_then(Value::as_str) {
                eprintln!(
                    "fabricated: the decision was recorded but the GitHub comment failed: {e}"
                );
            }
            v.as_object_mut().unwrap().remove("post_error");
            print(&v)
        }
        _ => Err(usage.into()),
    }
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

/// `calibrate [--set <file>]` (docs/recipes.md): run the configured `[grill]`
/// reviewer once, blind, over the sealed calibration set (the default
/// `recipes/sbak-assurance/calibration.json`, relative to the working
/// directory, which is the checkout) and print one JSON object with the
/// verdict lines and the score. No event, no lock, no clock or polling.
fn calibrate(cfg: &Config, args: &[String]) -> Res<()> {
    let usage = "usage: fabricated calibrate [--set <file>]";
    let mut set = PathBuf::from("recipes/sbak-assurance/calibration.json");
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--set" => set = it.next().ok_or(usage)?.into(),
            _ => return Err(usage.into()),
        }
    }
    let (verdicts, score) = fabricate_core::calibration::calibrate(&set, &cfg.grill.reviewer)
        .map_err(|errors| errors.join("; "))?;
    print(&json!({
        "verdicts": verdicts,
        "score": {
            "seeds": score.seeds,
            "caught": score.caught,
            "missed": score.missed,
            "clean": score.clean,
            "false_alarms": score.false_alarms,
            "fnr": score.fnr,
        }
    }))
}

/// `recipe check|run|verify` (docs/recipes.md).
fn recipe(args: &[String], config: Option<&Path>) -> Res<()> {
    use fabricate_core::recipe as rc;
    let usage = "usage: fabricated recipe <check <recipe> | run <recipe> [--out FILE] [--work DIR] [--keep] [--config FILE] | verify <recipe> <report.json>>";
    let (sub, tail) = args.split_first().ok_or(usage)?;
    let (target, mut opts) = tail.split_first().ok_or(usage)?;
    let load = |p: &str| {
        rc::Recipe::load(Path::new(p)).map_err(|errs| {
            let _ = print(&json!({ "recipe": "invalid", "errors": errs }));
            format!("{p} is not a valid recipe: {} problem(s)", errs.len())
        })
    };
    match sub.as_str() {
        "check" => {
            let r = load(target)?;
            let pins = rc::check_pins(&r);
            for p in &pins {
                print(&json!({
                    "pin": p.kind, "name": p.name, "want": p.want, "found": p.found,
                    "ok": p.ok, "note": p.note
                }))?;
            }
            let bad = pins.iter().filter(|p| !p.ok).count();
            print(&json!({
                "recipe": if bad == 0 { "ok" } else { "fail" },
                "name": r.name(), "tier": r.tier(), "sha256": r.sha256,
                "fabricate": rc::VERSION, "pins": pins.len(), "pins_failed": bad,
                "flow_commands": r.flow_commands(),
            }))?;
            if bad == 0 {
                Ok(())
            } else {
                Err(format!("{bad} pin(s) do not hold").into())
            }
        }
        "verify" => {
            let (report, _) = opts.split_first().ok_or(usage)?;
            let r = load(target)?;
            let text = std::fs::read_to_string(report)
                .map_err(|e| format!("cannot read report {report}: {e}"))?;
            let rep: rc::Report = serde_json::from_str(&text)
                .map_err(|e| format!("{report} is not a recipe result report: {e}"))?;
            let problems = rc::verify(&r, &rep);
            print(&json!({
                "verify": if problems.is_empty() { "ok" } else { "fail" },
                "problems": problems, "verdict": rep.verdict, "reasons": rep.reasons,
                "tier": rep.machine.as_ref().map(|m| &m.tier.name),
            }))?;
            if !problems.is_empty() {
                return Err(format!("the report does not verify: {}", problems.join("; ")).into());
            }
            if rep.verdict != fabricate_core::wizard::Verdict::Pass {
                return Err("the report is consistent, and it is a fail".into());
            }
            Ok(())
        }
        "run" => {
            let (mut out, mut work, mut keep, mut cfg_path) = (None, None, false, None);
            while let Some((o, rest)) = opts.split_first() {
                opts = rest;
                match o.as_str() {
                    "--keep" => keep = true,
                    "--out" | "--work" | "--config" => {
                        let (v, rest) = opts.split_first().ok_or(usage)?;
                        opts = rest;
                        match o.as_str() {
                            "--out" => out = Some(PathBuf::from(v)),
                            "--work" => work = Some(PathBuf::from(v)),
                            _ => cfg_path = Some(PathBuf::from(v)),
                        }
                    }
                    _ => return Err(usage.into()),
                }
            }
            let r = load(target)?;
            recipe_run(&r, out, work, keep, cfg_path.as_deref().or(config))
        }
        _ => Err(usage.into()),
    }
}

fn absolute(p: &Path) -> Res<PathBuf> {
    Ok(std::path::absolute(p)?)
}

/// Run a recipe through the `recipe` stage in a scratch work directory.
fn recipe_run(
    r: &fabricate_core::recipe::Recipe,
    out: Option<PathBuf>,
    work: Option<PathBuf>,
    keep: bool,
    config: Option<&Path>,
) -> Res<()> {
    use fabricate_core::config::Stage;
    let cfg_path = r
        .run_config()
        .or_else(|| config.map(Path::to_path_buf))
        .ok_or("the recipe names no `[run] config`; pass `--config <fabricate.toml>`")?;
    let mut cfg = load_config(&cfg_path)?;
    let (work, temp) = match work {
        Some(w) => (absolute(&w)?, false),
        None => {
            let base = std::env::temp_dir();
            let mut n = 0u32;
            loop {
                let d = base.join(format!("fabricate-recipe-{}-{n}", std::process::id()));
                match std::fs::create_dir(&d) {
                    Ok(()) => break (d, true),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && n < 1000 => n += 1,
                    Err(e) => return Err(format!("cannot make a work directory: {e}").into()),
                }
            }
        }
    };
    cfg.factory.state_root = work.join("root");
    cfg.worktrees.root = Some(work.join("worktrees"));
    let lane = cfg
        .lanes
        .iter()
        .find(|l| l.stage == Some(Stage::Recipe))
        .ok_or("the recipe's config has no lane with `stage = \"recipe\"`; see recipes/README.md")?
        .name
        .clone();
    if !cfg
        .routes
        .iter()
        .any(|x| x.kind == "recipe.requested" && x.lane == lane)
    {
        return Err(format!("route `recipe.requested` to lane `{lane}` first").into());
    }
    let out = absolute(&out.unwrap_or_else(|| PathBuf::from(format!("{}.result.json", r.name()))))?;
    let result = (|| -> Res<()> {
        let d = Dispatcher::open(&cfg)?;
        d.inbox().emit(&Event::new(
            "recipe.requested",
            "cli",
            json!({ "recipe": absolute(&r.file)?, "out": out }),
        )?)?;
        loop {
            for o in d.drain()? {
                if let Some(v) = outcome_json(&o) {
                    print(&v)?;
                }
            }
            let ran = fabricate_core::worker::drain(&cfg, &lane)?;
            if ran.is_empty() {
                break;
            }
            for x in ran {
                print(&json!({
                    "outcome": "stage", "lane": x.lane, "event_id": x.event_id,
                    "stage": x.stage, "result": x.result,
                    "detail": if x.result == "error" { x.detail.clone() } else { Value::Null }
                }))?;
            }
        }
        Ok(())
    })();
    if temp && !keep {
        let _ = std::fs::remove_dir_all(&work);
    }
    result?;
    let text = std::fs::read_to_string(&out)
        .map_err(|_| "the recipe stage wrote no report; see the stage lines above")?;
    let rep: fabricate_core::recipe::Report = serde_json::from_str(&text)?;
    let pass = rep.verdict == fabricate_core::wizard::Verdict::Pass;
    print(&json!({
        "recipe": if pass { "pass" } else { "fail" },
        "name": rep.recipe.name,
        "tier": rep.machine.as_ref().map(|m| &m.tier.name),
        "reasons": rep.reasons,
        "timings": rep.timings,
        "digest": rep.digest,
        "report": out,
    }))?;
    if pass {
        Ok(())
    } else {
        Err(format!("the recipe did not pass: {}", rep.reasons.join("; ")).into())
    }
}

/// The `probe` network flags (s51): `--lan` and `--targets <spec>`.
fn probe_flags(tail: &[String]) -> Res<(bool, Option<String>)> {
    let (mut lan, mut targets) = (false, None);
    let mut it = tail.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--lan" => lan = true,
            "--targets" => targets = Some(it.next().ok_or(USAGE)?.clone()),
            _ => return Err(USAGE.into()),
        }
    }
    Ok((lan, targets))
}

/// Read-only: probes this machine now. No lock, no files created. With
/// `--lan` and/or `--targets <spec>` it probes the network for reachable
/// services instead (s51).
fn probe(cfg: &Config, tail: &[String]) -> Res<()> {
    let (lan, targets) = probe_flags(tail)?;
    if !lan && targets.is_none() {
        return print(&serde_json::to_value(probe_machine(cfg))?);
    }
    print(&fabricate_core::gui_api::probe_network(
        targets.as_deref(),
        lan,
    )?)
}

/// One event file the watcher reported: a `config.changed` is applied to
/// the running dispatcher in place, everything else is dispatched as
/// before. A file that cannot be read (already handled) falls through to
/// the dispatcher, which reports it gone.
fn handle_event(d: &mut Dispatcher, path: &Path, project: Option<&str>) -> Res<()> {
    if d.inbox()
        .read(path)
        .is_ok_and(|e| e.kind == "config.changed")
    {
        return match d.apply_config_changed(path) {
            Ok(Some(v)) => print(&tagged(v, project)),
            Ok(None) => Ok(()),
            Err(e) => {
                print(&tagged(
                    json!({ "status": "reload_failed", "error": e }),
                    project,
                ))?;
                eprintln!("fabricated: config reload failed: {e}");
                Ok(())
            }
        };
    }
    match d.handle(path) {
        Ok(o) => {
            if let Some(v) = outcome_json(&o) {
                print(&tagged(v, project))?;
            }
        }
        Err(e) => eprintln!("fabricated: {}: {e}", path.display()),
    }
    Ok(())
}

fn run(cfg: &Config) -> Res<()> {
    let mut d = Dispatcher::open(cfg)?;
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
            handle_event(&mut d, path, None)?;
        }
    }
    Ok(())
}

/// `--all-projects run`: every registered project in one daemon process.
/// Every line a project produces carries `"project": <name>`; the final
/// line carries `"projects": [names]`.
fn run_all_projects() -> Res<()> {
    let (registry, projects) = multiplex::registered_projects()?;
    multiplex::run_all(
        &registry,
        projects,
        |cfg| Ok(Dispatcher::open(cfg)?),
        |name, d, path| handle_event(d, path, Some(name)),
        |v| print(&v),
        |name, o| {
            if let Some(v) = outcome_json(o) {
                print(&tagged(v, Some(name)))?;
            }
            Ok(())
        },
    )
}

#[cfg(test)]
mod tests {
    use super::choose_config;
    use fabricate_core::projects::{ProjectEntry, Registry};
    use std::path::PathBuf;

    fn reg(selected: Option<&str>) -> Registry {
        Registry {
            selected: selected.map(str::to_owned),
            projects: vec![
                ProjectEntry {
                    name: "alpha".to_owned(),
                    config: PathBuf::from("/a/fabricate.toml"),
                },
                ProjectEntry {
                    name: "beta".to_owned(),
                    config: PathBuf::from("/b/fabricate.toml"),
                },
            ],
        }
    }

    #[test]
    fn f_choose_config_precedence() {
        // Both flags are refused; `--config` alone wins.
        assert_eq!(
            choose_config(
                Some(PathBuf::from("x.toml")),
                Some("beta"),
                false,
                &reg(None)
            ),
            Err("use either --config or --project".to_owned())
        );
        assert_eq!(
            choose_config(Some(PathBuf::from("x.toml")), None, false, &reg(None)),
            Ok(PathBuf::from("x.toml"))
        );
        // `--project` resolves against the registry.
        assert_eq!(
            choose_config(None, Some("beta"), false, &reg(None)),
            Ok(PathBuf::from("/b/fabricate.toml"))
        );
        assert_eq!(
            choose_config(None, Some("nope"), false, &reg(None)),
            Err("unknown project nope".to_owned())
        );
        // A local fabricate.toml wins over the selected project.
        assert_eq!(
            choose_config(None, None, true, &reg(Some("beta"))),
            Ok(PathBuf::from("fabricate.toml"))
        );
        // Without it, the selected project's config is used.
        assert_eq!(
            choose_config(None, None, false, &reg(Some("beta"))),
            Ok(PathBuf::from("/b/fabricate.toml"))
        );
        // And with neither, the old load error stands.
        assert_eq!(
            choose_config(None, None, false, &reg(None)),
            Ok(PathBuf::from("fabricate.toml"))
        );
    }
}
