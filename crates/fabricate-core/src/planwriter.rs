//! The plan writer (docs/specs.md): any command that turns a linted spec
//! into a plan. Fabricate binds to no vendor.
//!
//! `write_plan` runs the `[plan_writer] command` in the repo checkout with
//! the prompt on stdin: the spec, the plan format, the ticket and the
//! author, and — on a retry — the previous output and the findings under
//! `## Fix these`, so the plan writer revises its own plan in place and
//! never starts over. What the command prints is checked; a clean plan is
//! saved to `<checkout>/<[specs] plans_dir>/<name>.md` and an existing file
//! is never overwritten. When `max_attempts` (default 2) run out, nothing
//! is written and the findings escalate.

use std::fs;
use std::path::{Path, PathBuf};

use crate::atomic::write_bytes_atomic;
use crate::config::Config;
use crate::grill::{header, plan_history, static_objections};
use crate::planner::{factory_brief, retry_prompt, run, strip_fence};
use crate::spec::Spec;

/// The plan format the prompt hands to the plan writer: the template from
/// docs/specs.md "Plan format" and the key limits in one paragraph.
pub const PLAN_FORMAT: &str = "\
## Plan format

```markdown
# Plan: close-ticket
Spec: specs/close-ticket.md
Ticket: 1071
Author: plan-writer

## Steps
1. Write tests/tickets.rs::closing_removes_the_worktree; it fails first.
2. Add remove_worktree to src/worktree.rs; the test passes.
```

The first line is `# Plan: <spec name>`, then `Spec: <spec path>`,
`Ticket: <ticket>` and `Author: <author>` (the author you are told; never
the grill's reviewer). `## Steps` lists the work: each step names the test
or file it touches and starts with a number. The factory is event-driven:
no timers, no sleeps, no polling (RULES.md §1, §5).
";

/// What writing a plan came out to.
#[derive(Debug, PartialEq)]
pub enum PlanWriterOutcome {
    /// The plan passed the checks and was saved.
    Saved {
        /// The plan file, relative to the checkout.
        plan: String,
        name: String,
        attempts: u32,
    },
    /// Every attempt failed the checks; nothing was written.
    Escalated {
        attempts: u32,
        /// The findings of each attempt, in order.
        findings: Vec<Vec<String>>,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum PlanWriterError {
    #[error("no [plan_writer] command is configured")]
    NoCommand,
    #[error("plan `{0}` already exists")]
    AlreadyExists(String),
    #[error("{0}")]
    Failed(String),
    #[error("cannot read spec {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// The first prompt: the spec, the plan format, the factory's test runner,
/// the ticket and the author.
fn first_prompt(spec: &str, ticket: &str, author: &str, cfg: &Config, checkout: &Path) -> String {
    format!(
        "{spec}\n\n{PLAN_FORMAT}\n\n{}\nTicket: {ticket}\nAuthor: {author}\n",
        factory_brief(cfg, checkout)
    )
}

/// The first revise prompt: the spec, the plan format, the factory's test
/// runner, the current plan and the reviewer's objections under
/// `## Fix these`. The revision is in place: the current plan is handed
/// back to the plan writer, never discarded.
fn revise_prompt(
    spec: &str,
    plan_body: &str,
    objections: &[String],
    cfg: &Config,
    checkout: &Path,
) -> String {
    let mut p = format!(
        "{spec}\n\n{PLAN_FORMAT}\n\n{}\n\n## Current plan\n{plan_body}\n\n## Fix these\n",
        factory_brief(cfg, checkout)
    );
    for o in objections {
        p.push_str(&format!("- {o}\n"));
    }
    p
}

/// The checks on what the plan writer printed, before the static
/// objections. Findings are strings; empty means clean.
fn check_plan(
    text: &str,
    spec_name: &str,
    spec_rel: &str,
    ticket: &str,
    author: &str,
) -> Vec<String> {
    let mut findings = Vec::new();
    let first_line = text.lines().next().unwrap_or("");
    if first_line != format!("# Plan: {spec_name}") {
        findings.push(format!(
            "the first line must be `# Plan: {spec_name}`, not `{first_line}`"
        ));
    }
    match header(text, "Spec") {
        None => findings.push("no `Spec:` line".into()),
        Some(s) if s != spec_rel => {
            findings.push(format!("`Spec:` is `{s}`, must be `{spec_rel}`"))
        }
        Some(_) => {}
    }
    match header(text, "Ticket") {
        None => findings.push("no `Ticket:` line".into()),
        Some(t) if t != ticket => findings.push(format!("`Ticket:` is `{t}`, must be `{ticket}`")),
        Some(_) => {}
    }
    match header(text, "Author") {
        None => findings.push("no `Author:` line".into()),
        Some(a) if a != author => findings.push(format!("`Author:` is `{a}`, must be `{author}`")),
        Some(_) => {}
    }
    let has_steps = text.lines().any(|l| l.trim() == "## Steps");
    let has_first = text.lines().any(|l| l.trim_start().starts_with("1."));
    if !has_steps || !has_first {
        findings.push("no `## Steps` section with a step starting `1.`".into());
    }
    findings
}

/// The checks on a revised plan, before the static objections. A revision
/// keeps the plan's identity — its `Author:` and `Ticket:`, when the plan
/// had them — and its structure; it must not change them. Findings are
/// strings; empty means clean.
fn check_revised(
    text: &str,
    spec_name: &str,
    spec_rel: &str,
    author: Option<&str>,
    ticket: Option<&str>,
) -> Vec<String> {
    let mut findings = Vec::new();
    let first_line = text.lines().next().unwrap_or("");
    if first_line != format!("# Plan: {spec_name}") {
        findings.push(format!(
            "the first line must be `# Plan: {spec_name}`, not `{first_line}`"
        ));
    }
    match header(text, "Spec") {
        None => findings.push("no `Spec:` line".into()),
        Some(s) if s != spec_rel => {
            findings.push(format!("`Spec:` is `{s}`, must be `{spec_rel}`"))
        }
        Some(_) => {}
    }
    for (key, kept) in [("Author", author), ("Ticket", ticket)] {
        if let Some(kept) = kept {
            match header(text, key) {
                None => findings.push(format!("the `{key}:` line must stay `{kept}`")),
                Some(x) if x != kept => {
                    findings.push(format!("`{key}:` is `{x}`, must stay `{kept}`"))
                }
                Some(_) => {}
            }
        }
    }
    let has_steps = text.lines().any(|l| l.trim() == "## Steps");
    let has_first = text.lines().any(|l| l.trim_start().starts_with("1."));
    if !has_steps || !has_first {
        findings.push("no `## Steps` section with a step starting `1.`".into());
    }
    findings
}

/// Turn the spec at `spec_rel` into a plan: run the `[plan_writer] command`,
/// check what it prints, retry with the findings, and save a clean plan.
pub fn write_plan(
    cfg: &Config,
    spec_rel: &str,
    ticket: &str,
) -> Result<PlanWriterOutcome, PlanWriterError> {
    let cmd = cfg.plan_writer.command.clone();
    if cmd.is_empty() {
        return Err(PlanWriterError::NoCommand);
    }
    let checkout = cfg
        .repo
        .as_ref()
        .and_then(|r| r.checkout.as_deref())
        .ok_or_else(|| PlanWriterError::Failed("no [repo] checkout is configured".into()))?;
    let spec_path = checkout.join(spec_rel);
    let spec_text = fs::read_to_string(&spec_path).map_err(|source| PlanWriterError::Io {
        path: spec_path.clone(),
        source,
    })?;
    let spec = Spec::parse(&spec_text);
    // A linted spec has a name; it names the plan file and the first line.
    let name = spec
        .name
        .clone()
        .ok_or_else(|| PlanWriterError::Failed(format!("spec {spec_rel} has no name")))?;
    let limits = cfg.specs.limits();
    let specs_dir = cfg.specs.dir();
    let plans_dir = cfg.specs.plans_dir();
    let author = cfg.plan_writer.author();
    let max = cfg.plan_writer.max_attempts();

    let first = first_prompt(&spec_text, ticket, author, cfg, checkout);
    let mut prompt = first.clone();
    let mut findings = Vec::new();
    for attempt in 1..=max {
        let res = run(&cmd, checkout, &prompt, "FABRICATE_PLAN_WRITER")
            .map_err(PlanWriterError::Failed)?;
        let text = strip_fence(&res.stdout);
        if !res.ok || text.is_empty() {
            let f = format!(
                "plan writer: plan writer printed nothing / exited {}",
                res.code.unwrap_or(-1)
            );
            findings.push(vec![f.clone()]);
            prompt = retry_prompt(&first, &res.stdout, &[f]);
            continue;
        }
        let mut bad = check_plan(&text, &name, spec_rel, ticket, author);
        bad.extend(static_objections(
            checkout, &specs_dir, &spec, &text, &limits, &cfg.grill,
        ));
        if bad.is_empty() {
            let rel = plans_dir
                .join(format!("{name}.md"))
                .to_string_lossy()
                .into_owned();
            let path = checkout.join(&rel);
            if path.exists() {
                return Err(PlanWriterError::AlreadyExists(rel));
            }
            fs::create_dir_all(path.parent().unwrap()).map_err(|source| PlanWriterError::Io {
                path: path.clone(),
                source,
            })?;
            write_bytes_atomic(&path, text.as_bytes())
                .map_err(|source| PlanWriterError::Io { path, source })?;
            return Ok(PlanWriterOutcome::Saved {
                plan: rel,
                name,
                attempts: attempt,
            });
        }
        findings.push(bad.clone());
        prompt = retry_prompt(&first, &text, &bad);
    }
    Ok(PlanWriterOutcome::Escalated {
        attempts: max,
        findings,
    })
}

/// Revise the plan at `plan_rel` in place (GH-15): run the
/// `[plan_writer] command` with the spec, the current plan and the
/// reviewer's objections, check what it prints, retry with the findings,
/// and overwrite the plan file — keeping its `## Grill history`. A clean
/// revision is re-saved as the plan; when `max_attempts` (default 2) run
/// out, nothing is written and the findings escalate.
pub fn revise_plan(
    cfg: &Config,
    plan_rel: &str,
    objections: &[String],
) -> Result<PlanWriterOutcome, PlanWriterError> {
    let cmd = cfg.plan_writer.command.clone();
    if cmd.is_empty() {
        return Err(PlanWriterError::NoCommand);
    }
    let checkout = cfg
        .repo
        .as_ref()
        .and_then(|r| r.checkout.as_deref())
        .ok_or_else(|| PlanWriterError::Failed("no [repo] checkout is configured".into()))?;
    let plan_path = checkout.join(plan_rel);
    let plan_text = fs::read_to_string(&plan_path).map_err(|source| PlanWriterError::Io {
        path: plan_path.clone(),
        source,
    })?;
    // The body a reviewer sees and the grill history Fabricate keeps; the
    // revision replaces the body and keeps the history.
    let (body, history) = plan_history(&plan_text);
    let spec_rel = header(body, "Spec")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| PlanWriterError::Failed(format!("plan {plan_rel} has no `Spec:` line")))?
        .to_owned();
    let spec_path = checkout.join(&spec_rel);
    let spec_text = fs::read_to_string(&spec_path).map_err(|source| PlanWriterError::Io {
        path: spec_path.clone(),
        source,
    })?;
    let spec = Spec::parse(&spec_text);
    let name = spec
        .name
        .clone()
        .ok_or_else(|| PlanWriterError::Failed(format!("spec {spec_rel} has no name")))?;
    // The revision keeps the plan's identity: its author and ticket, if any.
    let author = header(body, "Author").map(str::to_owned);
    let ticket = header(body, "Ticket").map(str::to_owned);
    let limits = cfg.specs.limits();
    let specs_dir = cfg.specs.dir();
    let max = cfg.plan_writer.max_attempts();

    let first = revise_prompt(&spec_text, body, objections, cfg, checkout);
    let mut prompt = first.clone();
    let mut findings = Vec::new();
    for attempt in 1..=max {
        let res = run(&cmd, checkout, &prompt, "FABRICATE_PLAN_WRITER")
            .map_err(PlanWriterError::Failed)?;
        let text = strip_fence(&res.stdout);
        if !res.ok || text.is_empty() {
            let f = format!(
                "plan writer: plan writer printed nothing / exited {}",
                res.code.unwrap_or(-1)
            );
            findings.push(vec![f.clone()]);
            prompt = retry_prompt(&first, &res.stdout, &[f]);
            continue;
        }
        let mut bad = check_revised(
            &text,
            &name,
            &spec_rel,
            author.as_deref(),
            ticket.as_deref(),
        );
        bad.extend(static_objections(
            checkout, &specs_dir, &spec, &text, &limits, &cfg.grill,
        ));
        if bad.is_empty() {
            // The revision replaces the body and keeps the grill history.
            let mut out = text;
            if !out.ends_with('\n') {
                out.push('\n');
            }
            if let Some(h) = history {
                out.push('\n');
                out.push_str(h);
            }
            write_bytes_atomic(&plan_path, out.as_bytes()).map_err(|source| {
                PlanWriterError::Io {
                    path: plan_path.clone(),
                    source,
                }
            })?;
            return Ok(PlanWriterOutcome::Saved {
                plan: plan_rel.to_owned(),
                name,
                attempts: attempt,
            });
        }
        findings.push(bad.clone());
        prompt = retry_prompt(&first, &text, &bad);
    }
    Ok(PlanWriterOutcome::Escalated {
        attempts: max,
        findings,
    })
}
