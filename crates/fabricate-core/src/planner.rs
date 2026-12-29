//! The spec planner (docs/specs.md): any command that turns an issue into
//! a spec. Fabricate binds to no vendor.
//!
//! `plan_spec` runs the `[planner] command` in the repo checkout with the
//! prompt on stdin: the issue, the spec format, and — on a retry — the
//! previous output and the lint findings under `## Fix these`, so the
//! planner revises its own spec in place and never starts over. What the
//! command prints is linted with the `[specs] limits` (timers included),
//! and a guard entry that is marked (new) or is not in the checkout is a
//! finding too: a guard is an existing test that must keep passing. A
//! clean spec is saved to `<checkout>/<[specs] dir>/<name>.md` and an
//! existing file is never overwritten. When `max_attempts` (default 2) run
//! out, nothing is written and the findings escalate.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::atomic::write_bytes_atomic;
use crate::config::Config;
use crate::grill::repo_path;
use crate::readiness;
use crate::spec::{lint, Finding, Spec};

/// The spec format the prompt hands to the planner: the template from
/// docs/specs.md "Spec format" and the key limits in one paragraph.
pub const SPEC_FORMAT: &str = "\
## Spec format

```markdown
# close-ticket: Remove a ticket's worktree when it closes
Behaviour: a `ticket.closed` event removes the ticket's worktree.
Wiring: the `ticket.closed` route, owned by this spec
Kind: wiring            (optional: only for a wiring spec)
Depends: none           (or: open-ticket, probe-git)
Files:
- src/worktree.rs
- src/close.rs (new)
- tests/tickets.rs
Guard: tests/worktree.rs

## Tests
Acceptance: tests/tickets.rs::closing_removes_the_worktree
New: tests/tickets.rs::closing_removes_the_worktree
Update: none
```

One behaviour per spec, with exactly one `Acceptance: file::test` that
fails first. At most 2 code files and 7 listed files (guard tests not
counted); a `Kind: wiring` spec is at most 1 code file and 3 listed files.
The factory is event-driven: no timers, no sleeps, no polling (RULES.md
§1, §5).
";

/// What planning an issue came out to.
#[derive(Debug, PartialEq)]
pub enum PlannerOutcome {
    /// The spec passed the lint and was saved.
    Saved {
        /// The spec file, relative to the checkout.
        spec: String,
        name: String,
        attempts: u32,
    },
    /// Every attempt failed the lint; nothing was written.
    Escalated {
        attempts: u32,
        /// The findings of each attempt, in order, as `<rule>: <message>`.
        findings: Vec<Vec<String>>,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum PlannerError {
    #[error("no [planner] command is configured")]
    NoCommand,
    #[error("spec `{0}` already exists")]
    AlreadyExists(String),
    #[error("{0}")]
    Failed(String),
    #[error("cannot read issue {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

pub(crate) struct Run {
    pub ok: bool,
    pub code: Option<i32>,
    pub stdout: String,
}

/// Run a command in `dir` with `stdin` on its stdin and the env var `env`
/// set to `1`. The error is a message; the caller wraps it in its own type.
pub(crate) fn run(cmd: &[String], dir: &Path, stdin: &str, env: &str) -> Result<Run, String> {
    let Some((prog, args)) = cmd.split_first() else {
        return Err("empty command".into());
    };
    let mut c = Command::new(prog);
    c.args(args)
        .current_dir(dir)
        .env(env, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = c.spawn().map_err(|e| format!("cannot run `{prog}`: {e}"))?;
    // Feed stdin from a thread so a chatty child cannot deadlock us.
    let feeder = child.stdin.take().map(|mut w| {
        let input = stdin.to_owned();
        std::thread::spawn(move || {
            let _ = w.write_all(input.as_bytes());
        })
    });
    let out = child
        .wait_with_output()
        .map_err(|e| format!("`{prog}` failed: {e}"))?;
    if let Some(f) = feeder {
        let _ = f.join();
    }
    Ok(Run {
        ok: out.status.success(),
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
    })
}

/// Strip a wrapping ``` fence, if the output has one.
pub(crate) fn strip_fence(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() >= 2
        && lines.first().is_some_and(|l| l.trim().starts_with("```"))
        && lines.last().is_some_and(|l| l.trim() == "```")
    {
        lines[1..lines.len() - 1].join("\n")
    } else {
        text.trim().to_owned()
    }
}

/// The factory's test runner, told to the planner and the plan writer in
/// the first prompt: the repo's detected language and the configured
/// `[coder] test` command, so a spec's `Acceptance: file::test` is one
/// the factory's runner can run.
pub(crate) fn factory_brief(cfg: &Config, checkout: &Path) -> String {
    let language = readiness::detect(checkout, &cfg.readiness)
        .language
        .unwrap_or_else(|| "unknown".to_owned());
    let test = if cfg.coder.test.is_empty() {
        "not configured".to_owned()
    } else {
        cfg.coder.test.join(" ")
    };
    format!(
        "## Factory\n\
         Language: {language}\n\
         Test command: {test}\n\
         The spec's `Acceptance: file::test` fills the command's `{{file}}`, `{{test}}` and \
         `{{stem}}` placeholders.\n"
    )
}

/// The first prompt: the issue, the spec format, and the factory's test
/// runner.
fn first_prompt(issue: &str, cfg: &Config, checkout: &Path) -> String {
    format!("{issue}\n\n{SPEC_FORMAT}\n{}", factory_brief(cfg, checkout))
}

/// The retry prompt: the first prompt, plus the previous output and the
/// findings under `## Fix these`. The previous attempt is never discarded.
pub(crate) fn retry_prompt(first: &str, previous: &str, findings: &[String]) -> String {
    let mut p = format!("{first}\n## Fix these\n\n{previous}\n\n");
    for f in findings {
        p.push_str(&format!("- {f}\n"));
    }
    p
}

/// Guard entries the checkout cannot satisfy: a guard is an existing test
/// that must keep passing, so it may not be marked (new), and its file
/// must exist in the checkout. A `file::test` guard names the file part.
/// The pure lint is repository-independent, so this check lives here.
fn guard_findings(checkout: &Path, spec: &Spec) -> Vec<Finding> {
    let mut out = Vec::new();
    for f in spec.files.iter().filter(|f| f.guard) {
        if f.new {
            out.push(Finding {
                rule: "guard",
                message: format!(
                    "{} is marked (new): a guard is an existing test that must keep passing, \
                     not a new file",
                    f.path
                ),
            });
            continue;
        }
        let file = f
            .path
            .split_once("::")
            .map_or(f.path.as_str(), |(file, _)| file)
            .trim_end_matches('/');
        let path = match repo_path(checkout, file) {
            Ok(p) => p,
            Err(e) => {
                out.push(Finding {
                    rule: "guard",
                    message: e,
                });
                continue;
            }
        };
        if !path.exists() {
            out.push(Finding {
                rule: "guard",
                message: format!(
                    "{} does not exist in the checkout: a guard is an existing test that must \
                     keep passing",
                    f.path
                ),
            });
        }
    }
    out
}

/// Turn `issue_file` into a spec: run the `[planner] command`, lint what it
/// prints, retry with the findings, and save a clean spec.
pub fn plan_spec(cfg: &Config, issue_file: &Path) -> Result<PlannerOutcome, PlannerError> {
    let cmd = cfg.planner.command.clone();
    if cmd.is_empty() {
        return Err(PlannerError::NoCommand);
    }
    let checkout = cfg
        .repo
        .as_ref()
        .and_then(|r| r.checkout.as_deref())
        .ok_or_else(|| PlannerError::Failed("no [repo] checkout is configured".into()))?;
    let issue = fs::read_to_string(issue_file).map_err(|source| PlannerError::Io {
        path: issue_file.to_path_buf(),
        source,
    })?;
    let limits = cfg.specs.limits();
    let specs_dir = cfg.specs.dir();
    let max = cfg.planner.max_attempts();

    let first = first_prompt(&issue, cfg, checkout);
    let mut prompt = first.clone();
    let mut findings = Vec::new();
    for attempt in 1..=max {
        let run =
            run(&cmd, checkout, &prompt, "FABRICATE_PLANNER").map_err(PlannerError::Failed)?;
        let text = strip_fence(&run.stdout);
        if !run.ok || text.is_empty() {
            let f = format!(
                "planner: planner printed nothing / exited {}",
                run.code.unwrap_or(-1)
            );
            findings.push(vec![f.clone()]);
            prompt = retry_prompt(&first, &run.stdout, &[f]);
            continue;
        }
        let spec = Spec::parse(&text);
        let mut bad = lint(&spec, &limits);
        bad.extend(guard_findings(checkout, &spec));
        if bad.is_empty() {
            // The `title` rule guarantees a name when the lint is clean.
            let name = spec.name.expect("a clean spec has a name");
            let rel = specs_dir
                .join(format!("{name}.md"))
                .to_string_lossy()
                .into_owned();
            let path = checkout.join(&rel);
            if path.exists() {
                return Err(PlannerError::AlreadyExists(rel));
            }
            fs::create_dir_all(path.parent().unwrap()).map_err(|source| PlannerError::Io {
                path: path.clone(),
                source,
            })?;
            write_bytes_atomic(&path, text.as_bytes())
                .map_err(|source| PlannerError::Io { path, source })?;
            return Ok(PlannerOutcome::Saved {
                spec: rel,
                name,
                attempts: attempt,
            });
        }
        let lines: Vec<String> = bad
            .iter()
            .map(|f| format!("{}: {}", f.rule, f.message))
            .collect();
        findings.push(lines.clone());
        prompt = retry_prompt(&first, &text, &lines);
    }
    Ok(PlannerOutcome::Escalated {
        attempts: max,
        findings,
    })
}
