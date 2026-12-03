//! The hardware wizard (docs/wizard.md), CLI side.
//!
//! Two steps, each a job on a `wizard` lane, each announced by an event:
//!
//! 1. `wizard.requested` is profiled: CPU, RAM, disk and GPU are measured,
//!    a tier is assigned, and both go into `state/machine.json` beside the
//!    git and copy-on-write probe. `wizard.profiled` carries the same, and
//!    says whether coworktree savings apply here.
//! 2. `wizard.profiled` is verified: the flow check (a ticket lifecycle,
//!    repeated) and a canary (a scratch ticket through the real worktree
//!    backend, the coder harness, the merge hooks and a dry-run forge).
//!    `wizard.verified` carries a pass or fail stability report, which is
//!    also kept in `state/wizard/report.json`.
//!
//! The flow check and canary run in a scratch factory (its own state root,
//! checkout and remote) under the worktrees root, so copy-on-write applies
//! exactly as it will for real tickets, and nothing real is touched. They
//! run outside the dispatcher's writer lock, next to a running daemon.
//! Durations are measured with the stopwatch in [`crate::bench`]; nothing
//! waits on a clock.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::atomic::write_json_atomic;
use crate::bench::measure;
use crate::coder;
use crate::config::{CoderConfig, Config, HooksConfig, MergeConfig, RepoConfig};
use crate::dispatcher::{probe_machine, Dispatcher};
use crate::event::Event;
use crate::forge::{DryRunForge, PullRequest};
use crate::hardware::{assign_tier, measure_hardware, Tier};
use crate::probe::{Backend, MachineProfile};
use crate::tickets::TicketReader;

/// Reports kept in the history.
const KEEP: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Pass,
    Fail,
}

/// Whether coworktree's savings apply on this machine, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Advice {
    pub applies: bool,
    pub backend: Backend,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CommandResult {
    pub command: String,
    pub ok: bool,
    pub ms: u64,
    /// The end of what it printed.
    pub tail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FlowCheck {
    pub scenario: String,
    pub runs: u32,
    pub failures: u32,
    pub first_failure: Option<String>,
    pub total_ms: u64,
    /// The configured `flow_commands`, in order.
    pub commands: Vec<CommandResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub name: String,
    pub ok: bool,
    pub ms: u64,
    pub detail: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Canary {
    pub ok: bool,
    pub skipped: bool,
    pub label: String,
    pub steps: Vec<Step>,
    pub pull_request: Option<PullRequest>,
    pub total_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// The `wizard.profiled` event this verified.
    pub event_id: String,
    pub verdict: Verdict,
    /// Why it failed; empty on a pass.
    pub reasons: Vec<String>,
    pub tier: Option<Tier>,
    pub coworktree: Option<Advice>,
    pub flow_check: FlowCheck,
    pub canary: Canary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WizardRecord {
    pub latest: Report,
    /// Every report kept, oldest first; `latest` is the last.
    pub history: Vec<Report>,
}

fn dir(state_root: &Path) -> PathBuf {
    state_root.join("state").join("wizard")
}

/// `<state_root>/state/wizard/report.json`
pub fn report_path(state_root: &Path) -> PathBuf {
    dir(state_root).join("report.json")
}

/// Read-only view of the wizard's report. Takes no lock.
#[derive(Debug, Clone)]
pub struct WizardReader {
    state_root: PathBuf,
}

impl WizardReader {
    pub fn new(state_root: &Path) -> Self {
        WizardReader {
            state_root: state_root.to_path_buf(),
        }
    }

    pub fn get(&self) -> std::io::Result<Option<WizardRecord>> {
        match fs::read_to_string(report_path(&self.state_root)) {
            Ok(t) => serde_json::from_str(&t)
                .map(Some)
                .map_err(std::io::Error::other),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
}

fn save(state_root: &Path, report: &Report) -> Result<(), String> {
    let d = dir(state_root);
    fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(d.join(".lock"))
        .map_err(|e| e.to_string())?;
    lock.lock().map_err(|e| e.to_string())?;
    let mut history = WizardReader::new(state_root)
        .get()
        .ok()
        .flatten()
        .map(|r| r.history)
        .unwrap_or_default();
    history.push(report.clone());
    if history.len() > KEEP {
        history.drain(..history.len() - KEEP);
    }
    let rec = WizardRecord {
        latest: report.clone(),
        history,
    };
    write_json_atomic(&d.join("report.json"), &rec).map_err(|e| e.to_string())
}

/// The wizard stage: `wizard.requested` profiles, `wizard.profiled`
/// verifies.
pub fn run(cfg: &Config, job: &Event) -> Result<(&'static str, Value), String> {
    match job.kind.as_str() {
        "wizard.requested" => profile(cfg, job),
        "wizard.profiled" => verify(cfg, job),
        other => Err(format!(
            "the wizard stage handles `wizard.requested` and `wizard.profiled`, not `{other}`"
        )),
    }
}

// ---- scratch ---------------------------------------------------------

/// A directory under the worktrees root, removed when it goes out of scope.
/// The worktrees root itself is removed too, if this made it and it is empty.
struct Scratch {
    dir: PathBuf,
    made_root: Option<PathBuf>,
}

impl Scratch {
    fn new(cfg: &Config, job: &Event) -> Result<Self, String> {
        let root = cfg.worktrees_root();
        let made_root = (!root.exists()).then(|| root.clone());
        let dir = root.join(format!(".wizard-{}", job.id));
        fs::create_dir_all(&dir)
            .map_err(|e| format!("cannot make a scratch directory in {}: {e}", root.display()))?;
        Ok(Scratch { dir, made_root })
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
        if let Some(root) = &self.made_root {
            let _ = fs::remove_dir(root);
        }
    }
}

// ---- profiling -------------------------------------------------------

fn advice_for(m: &MachineProfile) -> Advice {
    let facts = format!(
        "git {}, filesystem {}, reflinks: {}",
        m.git_version.as_deref().unwrap_or("not found"),
        m.fs_type.as_deref().unwrap_or("unknown"),
        match (m.reflink, &m.reflink_note) {
            (true, _) => "yes".to_owned(),
            (false, Some(n)) => format!("no ({n})"),
            (false, None) => "no".to_owned(),
        }
    );
    if m.backend == Backend::Coworktree {
        Advice {
            applies: true,
            backend: m.backend,
            message: format!(
                "coworktree savings apply: ticket worktrees are copy-on-write clones, so each \
                 shares disk blocks with the checkout until a file changes. {} ({facts})",
                m.reason
            ),
        }
    } else {
        Advice {
            applies: false,
            backend: m.backend,
            message: format!(
                "coworktree savings do not apply on this machine: {} ({facts})",
                m.reason
            ),
        }
    }
}

fn profile(cfg: &Config, job: &Event) -> Result<(&'static str, Value), String> {
    let scratch = Scratch::new(cfg, job)?;
    let hardware = measure_hardware(cfg, &scratch.dir.join("disk"))?;
    let tier = assign_tier(&hardware);
    let mut machine = probe_machine(cfg);
    machine.hardware = Some(hardware.clone());
    machine.tier = Some(tier.clone());
    machine
        .write_with_hardware(&cfg.factory.state_root)
        .map_err(|e| format!("cannot write machine.json: {e}"))?;
    let advice = advice_for(&machine);
    Ok((
        "wizard.profiled",
        json!({
            "hardware": hardware,
            "tier": tier,
            "coworktree": advice,
            "warnings": tier.warnings,
        }),
    ))
}

// ---- the scratch factory ---------------------------------------------

/// Run git for the scratch factory, with a fixed identity and no hooks.
fn git(cfg: &Config, dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new(cfg.tools.git())
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=Fabricate Wizard",
            "-c",
            "user.email=wizard@fabricate.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if out.status.success() {
        Ok(text)
    } else {
        Err(format!("git {}: {}", args.join(" "), text.trim()))
    }
}

const SPEC: &str = "\
# add: Add two numbers
Behaviour: `add 2 3` prints 5.
Wiring: none
Files:
- src/add.sh
- tests/add.sh

## Tests
Acceptance: tests/add.sh::adds
New: tests/add.sh::adds
Update: none
";

const PLAN: &str = "\
# Plan: add
Spec: specs/add.md
Ticket: T-1
Author: wizard

## Steps
1. Write tests/add.sh.
2. Fix add in src/add.sh.
";

/// A scripted coder: tests first, then the fix.
const CODER: &str = r#"
cat > /dev/null
mkdir -p tests src
if [ "$FABRICATE_PHASE" = test ]; then
  printf '. ./src/add.sh\n[ "$(add 2 3)" = 5 ]\n' > tests/add.sh
  exit 0
fi
echo 'add() { echo $(($1 + $2)); }' > src/add.sh
"#;

fn write(path: &Path, text: &str) -> Result<(), String> {
    if let Some(d) = path.parent() {
        fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    fs::write(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// A one-commit repo on `main`. With `canary`, it holds the spec, plan and
/// code the canary ticket works on.
fn make_repo(cfg: &Config, checkout: &Path, canary: bool) -> Result<(), String> {
    fs::create_dir_all(checkout).map_err(|e| e.to_string())?;
    git(cfg, checkout, &["init", "-q", "-b", "main"])?;
    write(&checkout.join("README.md"), "wizard scratch repo\n")?;
    if canary {
        write(&checkout.join("specs/add.md"), SPEC)?;
        write(&checkout.join("plans/add.md"), PLAN)?;
        write(&checkout.join("src/add.sh"), "add() { echo 0; }\n")?;
    }
    git(cfg, checkout, &["add", "."])?;
    git(cfg, checkout, &["commit", "-q", "-m", "scratch repo"])?;
    Ok(())
}

/// The config of the scratch factory under `base`.
fn scratch_cfg(cfg: &Config, base: &Path) -> Config {
    let mut c = cfg.clone();
    c.factory.state_root = base.join("state");
    c.repo = Some(RepoConfig {
        forge: "github".into(),
        owner: "fabricate".into(),
        name: "wizard-canary".into(),
        checkout: Some(base.join("checkout")),
    });
    c.worktrees.root = Some(base.join("worktrees"));
    c.readiness.require_ready = Some(false);
    c.wizard.require_verified = Some(false);
    c.coder = CoderConfig {
        command: vec!["sh".into(), base.join("coder.sh").display().to_string()],
        test: vec!["sh".into(), "{file}".into(), "{test}".into()],
        max_attempts: Some(1),
    };
    c.hooks = HooksConfig {
        briefing: Vec::new(),
        end_of_task: vec![vec!["sh".into(), "-c".into(), "test ! -e BAD".into()]],
    };
    c.merge = MergeConfig {
        remote: Some("origin".into()),
        base: Some("main".into()),
        token: None,
        author_name: Some("Fabricate Wizard".into()),
        author_email: Some("wizard@fabricate.invalid".into()),
    };
    c
}

/// Emit `events` into the scratch factory's inbox and drain it. What was
/// rejected comes back as one string, for the message if a ticket is missing.
fn drain(disp: &Dispatcher, events: &[Event]) -> Result<String, String> {
    for e in events {
        disp.inbox().emit(e).map_err(|e| e.to_string())?;
    }
    let outcomes = disp.drain().map_err(|e| e.to_string())?;
    Ok(outcomes
        .iter()
        .filter_map(|o| match o {
            crate::dispatcher::Outcome::Rejected { reason, .. } => Some(reason.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("; "))
}

fn open_tickets(
    disp: &Dispatcher,
    sc: &Config,
    tickets: &[&str],
) -> Result<Vec<crate::tickets::TicketRecord>, String> {
    let events: Vec<Event> = tickets
        .iter()
        .map(|t| Event::ticket_opened(t, None))
        .collect();
    let rejected = drain(disp, &events)?;
    let reader = TicketReader::new(&sc.factory.state_root);
    tickets
        .iter()
        .map(|t| match reader.get(t) {
            Ok(Some(r)) if r.path.is_dir() => Ok(r),
            Ok(_) => Err(format!("ticket {t} did not open: {rejected}")),
            Err(e) => Err(e.to_string()),
        })
        .collect()
}

fn close_tickets(
    disp: &Dispatcher,
    sc: &Config,
    open: &[crate::tickets::TicketRecord],
) -> Result<(), String> {
    let events: Vec<Event> = open
        .iter()
        .map(|r| Event::ticket_closed(&r.ticket))
        .collect();
    drain(disp, &events)?;
    let reader = TicketReader::new(&sc.factory.state_root);
    for r in open {
        if r.path.exists() {
            return Err(format!(
                "ticket {} closed but {} is still there",
                r.ticket,
                r.path.display()
            ));
        }
        if reader.get(&r.ticket).map_err(|e| e.to_string())?.is_some() {
            return Err(format!(
                "ticket {} closed but its record is still there",
                r.ticket
            ));
        }
    }
    Ok(())
}

// ---- the flow check --------------------------------------------------

const SCENARIO: &str = "ticket lifecycle: open two tickets (separate worktrees), edit one in \
     isolation, replay an open, close both";

/// One run of the built-in flow check in a scratch factory under `base`.
fn flow_run(cfg: &Config, base: &Path) -> Result<(), String> {
    make_repo(cfg, &base.join("checkout"), false)?;
    let sc = scratch_cfg(cfg, base);
    let disp = Dispatcher::open(&sc).map_err(|e| e.to_string())?;
    let open = open_tickets(&disp, &sc, &["F-1", "F-2"])?;
    let (a, b) = (&open[0], &open[1]);
    if a.path == b.path || a.branch == b.branch {
        return Err("two tickets share a worktree or branch".into());
    }
    for r in &open {
        if !r.path.join("README.md").is_file() {
            return Err(format!(
                "worktree {} has no checkout in it",
                r.path.display()
            ));
        }
    }
    write(&a.path.join("edit.txt"), "only in F-1\n")?;
    if b.path.join("edit.txt").exists() {
        return Err("an edit in one worktree showed up in another".into());
    }
    // A replayed open changes nothing.
    drain(&disp, &[Event::ticket_opened("F-1", None)])?;
    if !a.path.join("edit.txt").is_file() {
        return Err("replaying `ticket.opened` disturbed the worktree".into());
    }
    // A dirty worktree is not removed, so clean up the edit as a person would.
    fs::remove_file(a.path.join("edit.txt")).map_err(|e| e.to_string())?;
    close_tickets(&disp, &sc, &open)
}

fn flow_check(cfg: &Config, root: &Path) -> FlowCheck {
    let runs = cfg.wizard.flow_runs();
    let mut out = FlowCheck {
        scenario: SCENARIO.to_owned(),
        runs,
        ..FlowCheck::default()
    };
    let (_, total) = measure(|| {
        for i in 1..=runs {
            let base = root.join(format!("flow-{i}"));
            let r = flow_run(cfg, &base);
            let _ = fs::remove_dir_all(&base);
            if let Err(e) = r {
                out.failures += 1;
                out.first_failure.get_or_insert(format!("run {i}: {e}"));
            }
        }
        let dir = cfg
            .wizard
            .flow_dir
            .clone()
            .unwrap_or_else(|| PathBuf::from("."));
        for cmd in &cfg.wizard.flow_commands {
            let ((ok, text), ms) = measure(|| coder::run(cmd, &dir, "", &[]));
            out.commands.push(CommandResult {
                command: cmd.join(" "),
                ok,
                ms,
                tail: coder::tail_of(&text),
            });
        }
    });
    out.total_ms = total;
    out
}

// ---- the canary ------------------------------------------------------

const CANARY_LABEL: &str = "canary: one scratch ticket through the real worktree backend, a \
     scripted coder (test first), the merge hooks and a dry-run forge; nothing leaves the scratch \
     directory and no pull request is opened anywhere";

fn step(
    steps: &mut Vec<Step>,
    name: &str,
    f: impl FnOnce() -> Result<Value, (String, Value)>,
) -> bool {
    let (r, ms) = measure(f);
    let (ok, detail) = match r {
        Ok(d) => (true, d),
        Err((why, d)) => (false, json!({ "error": why, "detail": d })),
    };
    steps.push(Step {
        name: name.to_owned(),
        ok,
        ms,
        detail,
    });
    ok
}

fn plain(e: String) -> (String, Value) {
    (e, Value::Null)
}

fn canary_run(cfg: &Config, base: &Path, c: &mut Canary) {
    let setup = (|| {
        make_repo(cfg, &base.join("checkout"), true)?;
        write(&base.join("coder.sh"), CODER)?;
        let remote = base.join("remote.git");
        fs::create_dir_all(&remote).map_err(|e| e.to_string())?;
        git(cfg, &remote, &["init", "-q", "--bare", "-b", "main"])?;
        let remote_s = remote.display().to_string();
        git(
            cfg,
            &base.join("checkout"),
            &["remote", "add", "origin", &remote_s],
        )?;
        git(
            cfg,
            &base.join("checkout"),
            &["push", "-q", "origin", "main"],
        )?;
        Ok::<_, String>(remote)
    })();
    let remote = match setup {
        Ok(r) => r,
        Err(e) => {
            step(&mut c.steps, "scratch-repo", || Err(plain(e)));
            return;
        }
    };
    let sc = scratch_cfg(cfg, base);
    let disp = match Dispatcher::open(&sc) {
        Ok(d) => d,
        Err(e) => {
            step(&mut c.steps, "scratch-repo", || Err(plain(e.to_string())));
            return;
        }
    };
    let checkout = base.join("checkout");

    let mut opened = Vec::new();
    if !step(&mut c.steps, "open-ticket", || {
        let rec = open_tickets(&disp, &sc, &["T-1"]).map_err(plain)?;
        let r = rec[0].clone();
        let detail = json!({ "backend": r.backend, "reason": r.reason, "branch": r.branch });
        opened = rec;
        Ok(detail)
    }) {
        return;
    }

    if !step(&mut c.steps, "code-test-first", || {
        let job = Event::new("plan.approved", "wizard", json!({ "plan": "plans/add.md" }))
            .map_err(|e| plain(e.to_string()))?;
        match coder::code(&coder::CodeInput {
            checkout: &checkout,
            state_root: &sc.factory.state_root,
            job: &job,
            coder: &sc.coder,
            hooks: &sc.hooks,
        }) {
            Ok(("code.done", p)) => Ok(p),
            Ok((kind, p)) => Err((format!("the coder harness ended with {kind}"), p)),
            Err(e) => Err(plain(e)),
        }
    }) {
        return;
    }

    let forge = DryRunForge::default();
    let mut pr = None;
    if !step(&mut c.steps, "merge-hooks", || {
        let job = Event::new(
            "code.done",
            "wizard",
            json!({ "ticket": "T-1", "plan": "plans/add.md", "spec": "specs/add.md" }),
        )
        .map_err(|e| plain(e.to_string()))?;
        let (kind, p) = crate::merge::merge(&sc, &job, &forge).map_err(plain)?;
        if kind != "pr.opened" && kind != "pr.updated" {
            return Err((format!("the merge hooks ended with {kind}"), p));
        }
        let branch = crate::worktree::ticket_branch("T-1").map_err(|e| plain(e.to_string()))?;
        let pushed = git(
            cfg,
            &remote,
            &[
                "rev-parse",
                "--verify",
                "-q",
                &format!("refs/heads/{branch}"),
            ],
        )
        .is_ok();
        if !pushed {
            return Err((
                format!("branch {branch} did not reach the scratch remote"),
                p,
            ));
        }
        pr = Some((
            p["number"].as_u64(),
            p["url"].as_str().unwrap_or("").to_owned(),
        ));
        Ok(json!({ "kind": kind, "branch": branch, "pushed": true, "commit": p["commit"] }))
    }) {
        return;
    }
    if !step(&mut c.steps, "pull-request", || {
        let (number, url) = pr.clone().unwrap_or((None, String::new()));
        if number.is_none() || !url.starts_with("dry-run:") {
            return Err((
                format!("expected a dry-run pull request, got {url:?}"),
                Value::Null,
            ));
        }
        c.pull_request = Some(PullRequest {
            number,
            url: url.clone(),
        });
        Ok(json!({ "number": number, "url": url, "forge": "dry-run" }))
    }) {
        return;
    }
    step(&mut c.steps, "close-ticket", || {
        close_tickets(&disp, &sc, &opened)
            .map(|()| json!({ "closed": ["T-1"] }))
            .map_err(plain)
    });
}

fn canary(cfg: &Config, root: &Path) -> Canary {
    let mut c = Canary {
        label: CANARY_LABEL.to_owned(),
        ..Canary::default()
    };
    if !cfg.wizard.canary() {
        c.skipped = true;
        c.ok = true;
        c.label = format!("canary skipped: [wizard] canary = false. {CANARY_LABEL}");
        return c;
    }
    let base = root.join("canary");
    let (_, ms) = measure(|| canary_run(cfg, &base, &mut c));
    c.total_ms = ms;
    c.ok = !c.steps.is_empty() && c.steps.iter().all(|s| s.ok);
    c
}

// ---- verifying -------------------------------------------------------

fn verify(cfg: &Config, job: &Event) -> Result<(&'static str, Value), String> {
    let scratch = Scratch::new(cfg, job)?;
    let machine = MachineProfile::read(&cfg.factory.state_root)
        .ok()
        .flatten()
        .unwrap_or_else(|| probe_machine(cfg));
    let flow = flow_check(cfg, &scratch.dir);
    let canary = canary(cfg, &scratch.dir);

    let mut reasons = Vec::new();
    if flow.failures > 0 {
        reasons.push(format!(
            "flow check: {} of {} runs failed (first: {})",
            flow.failures,
            flow.runs,
            flow.first_failure.as_deref().unwrap_or("unknown")
        ));
    }
    for c in flow.commands.iter().filter(|c| !c.ok) {
        reasons.push(format!("flow command `{}` failed", c.command));
    }
    if !canary.ok {
        let bad = canary.steps.iter().find(|s| !s.ok);
        reasons.push(format!(
            "canary failed at {}",
            bad.map_or("setup", |s| s.name.as_str())
        ));
    }
    let report = Report {
        event_id: job.id.clone(),
        verdict: if reasons.is_empty() {
            Verdict::Pass
        } else {
            Verdict::Fail
        },
        reasons,
        tier: machine.tier.clone(),
        coworktree: Some(advice_for(&machine)),
        flow_check: flow,
        canary,
    };
    save(&cfg.factory.state_root, &report)?;
    Ok((
        "wizard.verified",
        serde_json::to_value(&report).map_err(|e| e.to_string())?,
    ))
}
