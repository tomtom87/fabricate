//! The coder harness (docs/coder.md).
//!
//! A `plan.approved` job codes the plan's ticket in the ticket's worktree:
//!
//! 1. **Briefing.** `.fabricate/brief.md` in the worktree (kept out of git)
//!    gets the spec, the plan, the acceptance test, what went wrong on
//!    earlier attempts, and the output of the `[hooks] briefing` commands.
//! 2. **Test first.** The coder runs with `FABRICATE_PHASE=test` and may
//!    only touch tests. The acceptance test must then fail. That red proof
//!    is needed once per ticket and is kept: the test phase runs only until
//!    the red proof is kept, and a retry with `red_proven` goes straight to
//!    the code phase.
//! 3. **Code.** The coder runs with `FABRICATE_PHASE=code`.
//! 4. **End of task.** The `[hooks] end_of_task` commands (fast local lint)
//!    must pass, then the acceptance test must pass (the TDD hook).
//!
//! The result is `code.done`, or `code.failed` with the stage, reason and
//! output kept. `code.failed` and `code.rejected` (from review) route back
//! to the coder, which revises in place: the worktree is never reset.
//! After `max_attempts` failures the ticket is `code.escalated` for
//! re-spec, and stays `code.blocked` until its spec changes. No retry
//! spiral.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::atomic::write_json_atomic;
use crate::config::{CoderConfig, HooksConfig};
use crate::event::Event;
use crate::grill::{hash, header, plan_history, repo_path};
use crate::spec::{is_test_path, Spec};
use crate::tickets::TicketReader;

/// The checks a done ticket passed, in order.
pub const CHECKS: [&str; 5] = ["briefing", "test-first", "coder", "end-of-task", "tdd"];

/// Output kept per failure: enough to see why, small enough for a brief.
const TAIL_BYTES: usize = 3000;

/// The window kept around the script's own error line when the first
/// failure line is a test panic.
const WINDOW_BYTES: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CodeStatus {
    Coding,
    Done,
    Failed,
    Escalated,
}

/// One coder run, or one review rejection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Attempt {
    pub attempt: u32,
    pub event_id: String,
    /// `code.done`, `code.failed` or `code.rejected`.
    pub result: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tail: Option<String>,
}

/// `state/code/<ticket>.json`: every attempt on the ticket, kept.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CodeRecord {
    pub ticket: String,
    pub plan: String,
    pub spec: String,
    pub spec_hash: String,
    pub status: CodeStatus,
    /// The acceptance test was seen to fail before any code changed.
    pub red_proven: bool,
    /// Attempts before this index were against an earlier spec.
    #[serde(default)]
    pub epoch_start: usize,
    pub attempts: Vec<Attempt>,
}

impl CodeRecord {
    fn failures(&self) -> Vec<&Attempt> {
        self.attempts[self.epoch_start..]
            .iter()
            .filter(|a| a.result != "code.done")
            .collect()
    }
    fn runs(&self) -> u32 {
        self.attempts
            .iter()
            .filter(|a| a.result != "code.rejected")
            .count() as u32
    }
}

fn code_dir(state_root: &Path) -> PathBuf {
    state_root.join("state").join("code")
}

/// Lock-free reads of the code records.
pub struct CodeReader {
    dir: PathBuf,
}

impl CodeReader {
    pub fn new(state_root: &Path) -> Self {
        CodeReader {
            dir: code_dir(state_root),
        }
    }
    pub fn get(&self, ticket: &str) -> std::io::Result<Option<CodeRecord>> {
        match fs::read_to_string(self.dir.join(format!("{ticket}.json"))) {
            Ok(t) => serde_json::from_str(&t)
                .map(Some)
                .map_err(std::io::Error::other),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
    pub fn list(&self) -> std::io::Result<Vec<CodeRecord>> {
        let mut out = Vec::new();
        let entries = match fs::read_dir(&self.dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
            Err(e) => return Err(e),
        };
        for e in entries.filter_map(Result::ok) {
            let name = e.file_name().to_string_lossy().into_owned();
            if let Some(t) = name.strip_suffix(".json") {
                if !t.starts_with('.') {
                    out.extend(self.get(t)?);
                }
            }
        }
        out.sort_by(|a, b| a.ticket.cmp(&b.ticket));
        Ok(out)
    }
}

pub struct CodeInput<'a> {
    pub checkout: &'a Path,
    pub state_root: &'a Path,
    pub job: &'a Event,
    pub coder: &'a CoderConfig,
    pub hooks: &'a HooksConfig,
}

struct Fail {
    stage: &'static str,
    reason: String,
    tail: String,
}

fn fail(stage: &'static str, reason: impl Into<String>, tail: &str) -> Fail {
    Fail {
        stage,
        reason: reason.into(),
        tail: tail_of(tail),
    }
}

pub(crate) fn tail_of(s: &str) -> String {
    if s.len() <= TAIL_BYTES {
        return s.to_owned();
    }
    let mut i = s.len() - TAIL_BYTES;
    while !s.is_char_boundary(i) {
        i += 1;
    }
    s[i..].to_owned()
}

/// What a gate check keeps of a failing command's output. At most
/// `TAIL_BYTES` is kept whole; longer output keeps the context around the
/// first failure line (or the start, if no line looks like a failure) and
/// the end, with the gap between them marked. When the first failure line
/// is a test panic or the `failures:` header, a short window around the
/// first later line that looks like the script's own error is kept between
/// the panic and the end, so the output says why the script failed, not
/// only that a test panicked. The result is at most `TAIL_BYTES` bytes,
/// cut on char boundaries and, where that costs little, on line boundaries.
pub(crate) fn failure_excerpt(s: &str) -> String {
    if s.len() <= TAIL_BYTES {
        return tail_of(s);
    }
    match first_failure_line(s) {
        // A failure line already inside the plain tail: the plain tail.
        Some(f) if f >= s.len() - TAIL_BYTES => tail_of(s),
        Some(f) => {
            // A test panic or the `failures:` header: if a later line
            // looks like the script's own error, keep a window around it,
            // between the panic and the end.
            if is_test_panic(s, f) {
                if let Some(e) = first_script_error_line(s, line_end(s, f)) {
                    return excerpt_with_window(s, f, e);
                }
            }
            excerpt(s, f)
        }
        None => excerpt(s, 0),
    }
}

/// The head from `start` (about half the budget), a marker line for the
/// gap, and the end (the rest of the budget).
fn excerpt(s: &str, start: usize) -> String {
    let head_end = cut_after_line(s, start, TAIL_BYTES / 2);
    let head = &s[start..head_end];
    let head_nl = usize::from(!head.ends_with('\n'));
    // The marker's length depends on the omitted byte count, which depends
    // on the marker's length; a few passes settle both.
    let c = s.len() - TAIL_BYTES - start + head_nl + 1;
    let (mut n, mut m) = (c + 1, 0);
    for _ in 0..8 {
        m = 24 + n.to_string().len();
        n = c + m;
    }
    let tail_len = TAIL_BYTES - head.len() - head_nl - m - 1;
    let tail_start = cut_before_line(s, s.len() - tail_len, tail_len);
    let tail = &s[tail_start..];
    let omitted = tail_start - head_end;
    let mut out = String::with_capacity(TAIL_BYTES);
    out.push_str(head);
    if head_nl == 1 {
        out.push('\n');
    }
    out.push_str(&format!("... ({omitted} bytes omitted) ...\n"));
    out.push_str(tail);
    out
}

/// The head from `start` (about half the budget), a marker, a short window
/// around the line at `window` (the first later script or tool error line),
/// a second marker, and the end (the rest of the budget). When the window
/// would overlap the head or the end, the plain excerpt, which already
/// keeps the line.
fn excerpt_with_window(s: &str, start: usize, window: usize) -> String {
    let head_end = cut_after_line(s, start, TAIL_BYTES / 2);
    let w_start = line_start(s, window);
    // The line is already in the head: the plain excerpt.
    if w_start < head_end {
        return excerpt(s, start);
    }
    let w_end = cut_after_line(s, window, WINDOW_BYTES);
    let head = &s[start..head_end];
    let window = &s[w_start..w_end];
    let head_nl = usize::from(!head.ends_with('\n'));
    let window_nl = usize::from(!window.ends_with('\n'));
    let n1 = w_start - head_end;
    let m1 = 24 + n1.to_string().len();
    // Each marker is one byte longer than its `24 + digits` budget (the
    // `+ 2` below), and the second marker's length depends on the omitted
    // byte count, which depends on the marker's length; a few passes settle
    // it.
    let (mut n2, mut m2) = (0usize, 0usize);
    for _ in 0..8 {
        m2 = 24 + n2.to_string().len();
        let tail_len = TAIL_BYTES
            .saturating_sub(head.len() + head_nl + m1 + window.len() + window_nl + m2 + 2);
        let tail_start = cut_before_line(s, s.len() - tail_len, tail_len);
        if tail_start <= w_end {
            // The end would overlap the window; the plain excerpt's end
            // already keeps the line.
            return excerpt(s, start);
        }
        n2 = tail_start - w_end;
    }
    let tail_len = TAIL_BYTES - head.len() - head_nl - m1 - window.len() - window_nl - m2 - 2;
    let tail_start = cut_before_line(s, s.len() - tail_len, tail_len);
    let n2 = tail_start - w_end;
    let tail = &s[tail_start..];
    let mut out = String::with_capacity(TAIL_BYTES);
    out.push_str(head);
    if head_nl == 1 {
        out.push('\n');
    }
    out.push_str(&format!("... ({n1} bytes omitted) ...\n"));
    out.push_str(window);
    if window_nl == 1 {
        out.push('\n');
    }
    out.push_str(&format!("... ({n2} bytes omitted) ...\n"));
    out.push_str(tail);
    out
}

/// The byte offset of the first line that looks like a failure, if any.
fn first_failure_line(s: &str) -> Option<usize> {
    const MARKERS: [&str; 8] = [
        "FAILED",
        "failures:",
        "assertion",
        "panicked",
        "error:",
        "error[",
        "Diff in",
        "Mismatch",
    ];
    let is_failure = |line: &str| {
        MARKERS.iter().any(|m| line.contains(*m)) || line.trim_start().starts_with("error")
    };
    let mut start = 0;
    for (i, c) in s.char_indices() {
        if c != '\n' {
            continue;
        }
        if is_failure(&s[start..i]) {
            return Some(start);
        }
        start = i + 1;
    }
    (start < s.len() && is_failure(&s[start..])).then_some(start)
}

/// The start of the line containing byte `i`.
fn line_start(s: &str, i: usize) -> usize {
    s[..i].rfind('\n').map(|j| j + 1).unwrap_or(0)
}

/// Just past the end of the line containing byte `i` (its newline, or the
/// end of the output).
fn line_end(s: &str, i: usize) -> usize {
    match s[i..].find('\n') {
        Some(j) => i + j + 1,
        None => s.len(),
    }
}

/// The line at `f` is a test panic or the `failures:` header: what a test
/// runner prints when a test fails, not the script's own error message.
fn is_test_panic(s: &str, f: usize) -> bool {
    let line = &s[f..line_end(s, f)];
    line.contains("panicked") || line.contains("failures:")
}

/// A line that looks like a script or tool error message: it says what was
/// expected, it is of the form `<tool>: ...`, or it says `error` or
/// `FAILED`.
fn is_script_error(line: &str) -> bool {
    if line.contains("expected") || line.contains("error") || line.contains("FAILED") {
        return true;
    }
    match line.trim_start().split_once(": ") {
        Some((tool, _)) => {
            !tool.is_empty()
                && tool
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        }
        None => false,
    }
}

/// The byte offset of the first line at or after `from` that looks like a
/// script or tool error message, if any.
fn first_script_error_line(s: &str, from: usize) -> Option<usize> {
    let rest = &s[from..];
    let mut start = 0;
    for (i, c) in rest.char_indices() {
        if c != '\n' {
            continue;
        }
        if is_script_error(&rest[start..i]) {
            return Some(from + start);
        }
        start = i + 1;
    }
    (start < rest.len() && is_script_error(&rest[start..])).then_some(from + start)
}

/// The head's end: up to `budget` bytes from `start`, ending at a line end
/// when the line running through the cut is not too long.
fn cut_after_line(s: &str, start: usize, budget: usize) -> usize {
    let limit = boundary_before(s, (start + budget).min(s.len()));
    if let Some(nl) = s[start..limit].rfind('\n') {
        let at = start + nl + 1;
        if limit - at <= (limit - start) / 2 {
            return at;
        }
    }
    limit
}

/// The tail's start: `budget` bytes from the end, starting at a line start
/// when the line running through the cut is not too long.
fn cut_before_line(s: &str, raw: usize, budget: usize) -> usize {
    let i = boundary_after(s, raw);
    if let Some(nl) = s[i..].find('\n') {
        let at = i + nl + 1;
        if at - i <= budget / 2 {
            return at;
        }
    }
    i
}

/// The nearest char boundary at or before `i`.
fn boundary_before(s: &str, i: usize) -> usize {
    let mut i = i;
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// The nearest char boundary at or after `i`.
fn boundary_after(s: &str, i: usize) -> usize {
    let mut i = i;
    while !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

/// Run a command in `dir` with the worker's own environment; returns
/// (success, stdout then stderr).
pub(crate) fn run(
    cmd: &[String],
    dir: &Path,
    stdin: &str,
    env: &[(&str, String)],
) -> (bool, String) {
    let Some((prog, args)) = cmd.split_first() else {
        return (false, "empty command".into());
    };
    let mut c = Command::new(prog);
    c.args(args).current_dir(dir);
    for (k, v) in env {
        c.env(k, v);
    }
    spawn(c, prog, stdin)
}

/// Run a command in `dir` in a defined environment: the worker's own
/// environment is cleared first, and only `PATH`, `HOME`, `CARGO_HOME` and
/// the worker's `FABRICATE_*` variables are passed to the child, then the
/// given pairs, which win. The gate's checks run this way, so a variable
/// the operator set for their own tooling cannot change how the repo's
/// checks behave; returns (success, stdout then stderr).
pub(crate) fn run_clean(
    cmd: &[String],
    dir: &Path,
    stdin: &str,
    env: &[(&str, String)],
) -> (bool, String) {
    let Some((prog, args)) = cmd.split_first() else {
        return (false, "empty command".into());
    };
    let mut c = Command::new(prog);
    c.args(args).current_dir(dir).env_clear();
    for k in ["PATH", "HOME", "CARGO_HOME"] {
        if let Some(v) = std::env::var_os(k) {
            c.env(k, v);
        }
    }
    for (k, v) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("FABRICATE_") {
            c.env(k, v);
        }
    }
    for (k, v) in env {
        c.env(k, v);
    }
    spawn(c, prog, stdin)
}

/// Spawn `c`, feed it `stdin` and collect its output; returns
/// (success, stdout then stderr).
fn spawn(mut c: Command, prog: &str, stdin: &str) -> (bool, String) {
    c.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match c.spawn() {
        Ok(ch) => ch,
        Err(e) => return (false, format!("cannot run `{prog}`: {e}")),
    };
    // Feed stdin from a thread so a chatty child cannot deadlock us.
    let feeder = child.stdin.take().map(|mut w| {
        let input = stdin.to_owned();
        std::thread::spawn(move || {
            let _ = w.write_all(input.as_bytes());
        })
    });
    let out = child.wait_with_output();
    if let Some(f) = feeder {
        let _ = f.join();
    }
    match out {
        Ok(o) => {
            let mut text = String::from_utf8_lossy(&o.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&o.stderr));
            (o.status.success(), text)
        }
        Err(e) => (false, format!("`{prog}` failed: {e}")),
    }
}

/// Paths git sees as changed (tracked or new), without `.fabricate/`.
pub(crate) fn changed_paths(wt: &Path) -> Result<Vec<String>, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(wt)
        .args(["status", "--porcelain", "-uall", "-z"])
        .output()
        .map_err(|e| format!("cannot run git status: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git status failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut paths = Vec::new();
    let mut fields = text.split('\0');
    while let Some(f) = fields.next() {
        if f.len() < 4 {
            continue;
        }
        let (xy, p) = f.split_at(3);
        // A rename or copy is followed by its source path.
        if xy.starts_with('R') || xy.starts_with('C') {
            fields.next();
        }
        if !p.starts_with(".fabricate/") {
            paths.push(p.to_owned());
        }
    }
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// Changed paths and their content now, to tell what a phase touched.
fn snapshot(wt: &Path) -> Result<BTreeMap<String, String>, String> {
    Ok(changed_paths(wt)?
        .into_iter()
        .map(|p| {
            let h = fs::read(wt.join(&p))
                .map(|b| hash(&String::from_utf8_lossy(&b)))
                .unwrap_or_else(|_| "deleted".into());
            (p, h)
        })
        .collect())
}

pub(crate) fn test_command(template: &[String], file: &str, test: &str) -> Vec<String> {
    let stem = Path::new(file)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    template
        .iter()
        .map(|a| {
            a.replace("{file}", file)
                .replace("{test}", test)
                .replace("{stem}", &stem)
        })
        .collect()
}

/// A failure's kept output, fenced, skipped when blank.
fn tail_fenced(s: &mut String, tail: Option<&str>) {
    if let Some(t) = tail.filter(|t| !t.trim().is_empty()) {
        s.push_str(&format!("```\n{}\n```\n", t.trim_end()));
    }
}

fn previous(record: &CodeRecord) -> String {
    let mut s = String::new();
    for a in record.failures() {
        match a.result.as_str() {
            "code.rejected" if a.stage.as_deref() == Some("gate") => {
                s.push_str(&format!(
                    "- attempt {} failed at the gate: {}\n",
                    a.attempt,
                    a.reason.as_deref().unwrap_or("")
                ));
                tail_fenced(&mut s, a.tail.as_deref());
            }
            "code.rejected" if a.stage.as_deref() == Some("plant-manager") => s.push_str(&format!(
                "- attempt {} was sent back by the plant manager: {}\n",
                a.attempt,
                a.reason.as_deref().unwrap_or("")
            )),
            "code.rejected" => s.push_str(&format!(
                "- attempt {} was rejected in review: {}\n",
                a.attempt,
                a.reason.as_deref().unwrap_or("")
            )),
            _ => {
                s.push_str(&format!(
                    "- attempt {} failed at {}: {}\n",
                    a.attempt,
                    a.stage.as_deref().unwrap_or("?"),
                    a.reason.as_deref().unwrap_or("")
                ));
                tail_fenced(&mut s, a.tail.as_deref());
            }
        }
    }
    s
}

/// What a `gate.failed` rejection keeps of the failing checks' output:
/// one `## <name>` block per failing check with a non-blank tail, in
/// payload order, bounded by `failure_excerpt`.
fn gate_tail(job: &Event) -> Option<String> {
    let checks = job.payload.get("checks")?.as_array()?;
    let mut blocks = Vec::new();
    for c in checks {
        if c.get("status").and_then(Value::as_str) != Some("fail") {
            continue;
        }
        let Some(t) = c.get("tail").and_then(Value::as_str) else {
            continue;
        };
        if t.trim().is_empty() {
            continue;
        }
        let name = c.get("name").and_then(Value::as_str).unwrap_or("?");
        blocks.push(format!("## {name}\n{}", t.trim_end()));
    }
    (!blocks.is_empty()).then(|| failure_excerpt(&blocks.join("\n\n")))
}

struct Job<'a> {
    ticket: String,
    plan_rel: String,
    spec_rel: String,
    spec: Spec,
    plan_body: String,
    acceptance: String,
    test_cmd: Vec<String>,
    worktree: PathBuf,
    input: &'a CodeInput<'a>,
}

impl Job<'_> {
    fn env(&self, phase: &str, attempt: u32, brief: &Path) -> Vec<(&'static str, String)> {
        vec![
            ("FABRICATE_PHASE", phase.to_owned()),
            ("FABRICATE_TICKET", self.ticket.clone()),
            ("FABRICATE_ATTEMPT", attempt.to_string()),
            ("FABRICATE_BRIEF", brief.to_string_lossy().into_owned()),
            ("FABRICATE_ACCEPTANCE", self.acceptance.clone()),
            (
                "FABRICATE_WORKTREE",
                self.worktree.to_string_lossy().into_owned(),
            ),
        ]
    }

    fn acceptance_passes(&self) -> (bool, String) {
        run(&self.test_cmd, &self.worktree, "", &[])
    }

    /// The briefing, test-first, coder, end-of-task and TDD checks.
    fn attempt(&self, record: &mut CodeRecord, attempt: u32) -> Result<Vec<String>, Fail> {
        let wt = &self.worktree;
        let dot = wt.join(".fabricate");
        fs::create_dir_all(&dot).map_err(|e| fail("briefing", e.to_string(), ""))?;
        fs::write(dot.join(".gitignore"), "*\n")
            .map_err(|e| fail("briefing", e.to_string(), ""))?;
        let brief_path = dot.join("brief.md");

        // 1. Briefing.
        let mut brief = format!(
            "# Brief: {ticket}, attempt {attempt}\n\nYou are coding ticket {ticket} in its \
             worktree. Work test first: in phase `test` write only the acceptance test \
             `{acc}`, which must fail; in phase `code` make it pass. Change nothing outside \
             the spec's files.\n\n## Spec ({spec})\n\n{spec_text}\n\n## Plan ({plan})\n\n{plan_body}\n",
            ticket = self.ticket,
            acc = self.acceptance,
            spec = self.spec_rel,
            spec_text = self.spec.text.trim_end(),
            plan = self.plan_rel,
            plan_body = self.plan_body.trim_end(),
        );
        let prev = previous(record);
        if !prev.is_empty() {
            brief.push_str(&format!(
                "\n## Earlier attempts (fix these; the worktree still has that work)\n\n{prev}"
            ));
        }
        for hook in &self.input.hooks.briefing {
            let (ok, out) = run(hook, wt, "", &self.env("briefing", attempt, &brief_path));
            if !ok {
                return Err(fail(
                    "briefing",
                    format!("briefing hook `{}` failed", hook.join(" ")),
                    &out,
                ));
            }
            brief.push_str(&format!(
                "\n## `{}`\n\n{}\n",
                hook.join(" "),
                out.trim_end()
            ));
        }
        fs::write(&brief_path, &brief).map_err(|e| fail("briefing", e.to_string(), ""))?;

        // 2. Test first, until the red proof is kept.
        let coder = &self.input.coder.command;
        if !record.red_proven {
            let before = snapshot(wt).map_err(|e| fail("test-first", e, ""))?;
            let (ok, out) = run(
                coder,
                wt,
                &format!("{brief}\nphase: test\n"),
                &self.env("test", attempt, &brief_path),
            );
            if !ok {
                return Err(fail("coder", "the coder failed in the test phase", &out));
            }
            let after = snapshot(wt).map_err(|e| fail("test-first", e, ""))?;
            let touched: Vec<&str> = before
                .keys()
                .chain(after.keys())
                .filter(|p| !is_test_path(p) && before.get(*p) != after.get(*p))
                .map(String::as_str)
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            if !touched.is_empty() {
                return Err(fail(
                    "test-first",
                    format!(
                        "the test phase changed code before the test failed: {}",
                        touched.join(", ")
                    ),
                    &out,
                ));
            }
            let (passes, test_out) = self.acceptance_passes();
            if passes {
                return Err(fail(
                    "test-first",
                    format!(
                        "acceptance test {} passes before coding; it must fail first",
                        self.acceptance
                    ),
                    &test_out,
                ));
            }
            record.red_proven = true;
        }

        // 3. Code.
        let (ok, out) = run(
            coder,
            wt,
            &format!("{brief}\nphase: code\n"),
            &self.env("code", attempt, &brief_path),
        );
        if !ok {
            return Err(fail("coder", "the coder failed in the code phase", &out));
        }

        // 4. End-of-task hooks, then TDD.
        for hook in &self.input.hooks.end_of_task {
            let (ok, out) = run(hook, wt, "", &self.env("end-of-task", attempt, &brief_path));
            if !ok {
                return Err(fail(
                    "end-of-task",
                    format!("end-of-task hook `{}` failed", hook.join(" ")),
                    &out,
                ));
            }
        }
        let (passes, test_out) = self.acceptance_passes();
        if !passes {
            return Err(fail(
                "tdd",
                format!(
                    "acceptance test {} still fails after coding",
                    self.acceptance
                ),
                &test_out,
            ));
        }
        changed_paths(wt).map_err(|e| fail("tdd", e, ""))
    }
}

/// Code one job. `Err` is a request that cannot be worked (no ticket, no
/// coder configured); the worker finishes the job failed with the reason.
pub fn code(input: &CodeInput) -> Result<(&'static str, Value), String> {
    let job = input.job;
    let plan_rel = job
        .payload
        .get("plan")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("`{}` payload needs `plan`", job.kind))?
        .to_owned();
    if input.coder.command.is_empty() || input.coder.test.is_empty() {
        return Err("`[coder] command` and `[coder] test` must be configured".into());
    }
    let plan_text = fs::read_to_string(repo_path(input.checkout, &plan_rel)?)
        .map_err(|e| format!("cannot read plan {plan_rel}: {e}"))?;
    let (plan_body, _) = plan_history(&plan_text);
    let ticket = header(plan_body, "Ticket")
        .filter(|t| !t.is_empty())
        .ok_or_else(|| format!("plan {plan_rel} names no `Ticket:`"))?
        .to_owned();
    let spec_rel = header(plan_body, "Spec")
        .ok_or_else(|| format!("plan {plan_rel} names no `Spec:`"))?
        .to_owned();
    let spec_text = fs::read_to_string(repo_path(input.checkout, &spec_rel)?)
        .map_err(|e| format!("cannot read spec {spec_rel}: {e}"))?;
    let spec = Spec::parse(&spec_text);
    let acc = spec
        .acceptance
        .clone()
        .ok_or_else(|| format!("spec {spec_rel} has no `Acceptance: file::test`"))?;
    let ticket_rec = TicketReader::new(input.state_root)
        .get(&ticket)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("ticket {ticket} has no open worktree (emit ticket.opened)"))?;

    // Two workers on one ticket take turns; the OS drops the lock if one dies.
    let dir = code_dir(input.state_root);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(format!(".{ticket}.lock")))
        .map_err(|e| e.to_string())?;
    lock.lock().map_err(|e| e.to_string())?;

    let spec_hash = hash(&spec_text);
    let mut record = CodeReader::new(input.state_root)
        .get(&ticket)
        .map_err(|e| e.to_string())?
        .unwrap_or(CodeRecord {
            ticket: ticket.clone(),
            plan: plan_rel.clone(),
            spec: spec_rel.clone(),
            spec_hash: spec_hash.clone(),
            status: CodeStatus::Coding,
            red_proven: false,
            epoch_start: 0,
            attempts: Vec::new(),
        });
    if record.spec_hash != spec_hash {
        // A re-spec: a fresh budget, with the old attempts kept.
        record.spec_hash = spec_hash;
        record.epoch_start = record.attempts.len();
        record.status = CodeStatus::Coding;
        record.red_proven = false;
    }
    record.plan = plan_rel.clone();
    record.spec = spec_rel.clone();
    let save = |r: &CodeRecord| {
        write_json_atomic(&dir.join(format!("{ticket}.json")), r).map_err(|e| e.to_string())
    };
    let base = json!({
        "ticket": ticket, "plan": plan_rel, "spec": spec_rel,
        "worktree": ticket_rec.path, "acceptance": format!("{}::{}", acc.file, acc.test),
    });
    let with = |extra: Value| {
        let mut p = base.clone();
        if let (Some(p), Some(e)) = (p.as_object_mut(), extra.as_object()) {
            p.extend(e.clone());
        }
        p
    };
    if record.attempts.iter().any(|a| a.event_id == job.id) {
        return Err(format!("job {} was already coded (a replay)", job.id));
    }
    if record.status == CodeStatus::Escalated {
        return Ok((
            "code.blocked",
            with(json!({"reason": "escalated for re-spec; change the spec to unblock"})),
        ));
    }
    let max = input.coder.max_attempts();
    let escalate = |record: &mut CodeRecord, attempt: u32| {
        record.status = CodeStatus::Escalated;
        let failures: Vec<Value> = record
            .failures()
            .iter()
            .map(|a| json!({"attempt": a.attempt, "result": a.result, "stage": a.stage, "reason": a.reason}))
            .collect();
        with(json!({
            "attempt": attempt,
            "failures": failures,
            "reason": format!("{} failed attempts; back for re-spec", failures.len()),
        }))
    };
    // A failed gate goes back like a rejected review, with its reasons.
    // So does a plant manager's `revise`, with the operator's note.
    if matches!(
        job.kind.as_str(),
        "code.rejected" | "gate.failed" | "pm.revise"
    ) {
        let (stage, default) = match job.kind.as_str() {
            "gate.failed" => ("gate", "failed at the gate"),
            "pm.revise" => ("plant-manager", "sent back by the plant manager"),
            _ => ("review", "rejected in review"),
        };
        let reason = ["reason", "note"]
            .iter()
            .find_map(|k| job.payload.get(*k).and_then(Value::as_str))
            .filter(|r| !r.trim().is_empty())
            .unwrap_or(default)
            .to_owned();
        let tail = (job.kind == "gate.failed")
            .then(|| gate_tail(job))
            .flatten();
        record.attempts.push(Attempt {
            attempt: record.runs(),
            event_id: job.id.clone(),
            result: "code.rejected".into(),
            stage: Some(stage.into()),
            reason: Some(reason),
            tail,
        });
        if record.failures().len() as u32 >= max {
            let runs = record.runs();
            let payload = escalate(&mut record, runs);
            save(&record)?;
            return Ok(("code.escalated", payload));
        }
    }

    let attempt = record.runs() + 1;
    let work = Job {
        ticket: ticket.clone(),
        plan_rel: plan_rel.clone(),
        spec_rel: spec_rel.clone(),
        plan_body: plan_body.to_owned(),
        acceptance: format!("{}::{}", acc.file, acc.test),
        test_cmd: test_command(&input.coder.test, &acc.file, &acc.test),
        worktree: ticket_rec.path.clone(),
        spec,
        input,
    };
    record.status = CodeStatus::Coding;
    let result = work.attempt(&mut record, attempt);
    match result {
        Ok(changed) => {
            record.attempts.push(Attempt {
                attempt,
                event_id: job.id.clone(),
                result: "code.done".into(),
                stage: None,
                reason: None,
                tail: None,
            });
            record.status = CodeStatus::Done;
            save(&record)?;
            Ok((
                "code.done",
                with(json!({"attempt": attempt, "checks": CHECKS, "changed": changed})),
            ))
        }
        Err(f) => {
            record.attempts.push(Attempt {
                attempt,
                event_id: job.id.clone(),
                result: "code.failed".into(),
                stage: Some(f.stage.into()),
                reason: Some(f.reason.clone()),
                tail: Some(f.tail.clone()),
            });
            let failures = record.failures().len() as u32;
            if failures >= max {
                let payload = escalate(&mut record, attempt);
                save(&record)?;
                return Ok(("code.escalated", payload));
            }
            record.status = CodeStatus::Failed;
            save(&record)?;
            Ok((
                "code.failed",
                with(json!({
                    "attempt": attempt, "stage": f.stage, "reason": f.reason,
                    "tail": f.tail, "attempts_left": max - failures,
                })),
            ))
        }
    }
}
