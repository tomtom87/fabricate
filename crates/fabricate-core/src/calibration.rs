//! The sbak-assurance calibration set and its deterministic scorer.
//!
//! A calibration set (`recipes/sbak-assurance/calibration.json`) is a list of
//! fixtures (a name and a content) and a list of labels (a fixture and a
//! class, a defect class or `clean`), sealed with a SHA-256 over its contents
//! so an edited set is refused. Three things work on one:
//!
//! - [`check_set`] loads a set file, verifies its seal, and checks the
//!   bindings: every label resolves to a fixture, every fixture is claimed by
//!   exactly one label, and no fixture leaks its own answer — the content
//!   carries none of the answer tokens (`expected:`, `must-flag`) nor, when
//!   seeded, its class name, and the name carries no class token. Every error
//!   is reported at once.
//! - [`score`] compares one verdict line per fixture (`<fixture>: <class or
//!   clean>`) against the sealed labels, reporting the seed and clean counts,
//!   the names of the missed seeds and the false alarms (each sorted), and
//!   the false-negative rate. A verdict whose class is neither `clean` nor a
//!   class the set labels is an error that names the class. It is
//!   deterministic: it walks the fixtures in set order, with no clock, no
//!   timers, no polling.
//! - [`calibrate`] runs the configured `[grill]` reviewer once, blind, over
//!   the set: [`blind_prompt`] lists every fixture by name and content in set
//!   order plus the allowed answers (`clean` and each labelled class, each
//!   once, sorted) and never the labels, the seal or any fixture's class;
//!   [`run_reviewer`] feeds the prompt on stdin to the reviewer argv and
//!   returns its stdout; [`verdict_lines`] keeps only the
//!   `<name>: <answer>` lines; and [`score`] scores them.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::sha256::sha256_hex;

/// The set file format this build reads.
pub const SCHEMA: u32 = 1;
/// The label that means "no defect".
pub const CLEAN: &str = "clean";
/// The default calibration set, relative to the working directory (the
/// checkout for `fabricated calibrate`, the scratch worktree for the qa
/// eval job).
pub const DEFAULT_SET: &str = "recipes/sbak-assurance/calibration.json";
/// Tokens a fixture's content must not carry: they would give away the label.
const ANSWER_TOKENS: &[&str] = &["expected:", "must-flag"];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SetFile {
    schema: u32,
    name: String,
    seal: String,
    fixtures: Vec<FixtureFile>,
    labels: Vec<LabelFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureFile {
    name: String,
    content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LabelFile {
    fixture: String,
    class: String,
}

/// A checked calibration set: every fixture carries its sealed label.
#[derive(Debug, Clone)]
pub struct Set {
    pub name: String,
    pub fixtures: Vec<Fixture>,
}

/// One fixture with its sealed class (a defect class or [`CLEAN`]).
#[derive(Debug, Clone)]
pub struct Fixture {
    pub name: String,
    pub content: String,
    pub class: String,
}

/// The seal of a set: SHA-256 of its compact JSON (keys sorted) without the
/// `seal` field, so any edit to the fixtures or labels breaks it.
fn seal_of(file: &SetFile) -> String {
    let mut v = serde_json::to_value(file).expect("a parsed set serializes");
    if let Some(o) = v.as_object_mut() {
        o.remove("seal");
    }
    sha256_hex(v.to_string().as_bytes())
}

/// Load a calibration set file, verify its seal, and check the bindings.
/// Every error is reported, not just the first.
pub fn check_set(path: &Path) -> Result<Set, Vec<String>> {
    let display = path.display().to_string();
    let bytes =
        fs::read(path).map_err(|e| vec![format!("cannot read calibration set {display}: {e}")])?;
    let text = String::from_utf8(bytes).map_err(|_| vec![format!("{display} is not UTF-8")])?;
    let file: SetFile = match serde_json::from_str(&text) {
        Ok(f) => f,
        Err(e) => return Err(vec![format!("{display}: {e}")]),
    };
    let mut errs = Vec::new();
    if file.schema != SCHEMA {
        errs.push(format!("schema must be {SCHEMA}, not {}", file.schema));
    }
    if file.seal != seal_of(&file) {
        errs.push("seal does not match the set: it was edited after sealing".into());
    }
    check_bindings(&file, &mut errs);
    if errs.is_empty() {
        let fixtures = file
            .fixtures
            .iter()
            .map(|f| {
                // check_bindings guarantees exactly one label per fixture.
                let class = file
                    .labels
                    .iter()
                    .find(|l| l.fixture == f.name)
                    .expect("one label per fixture")
                    .class
                    .clone();
                Fixture {
                    name: f.name.clone(),
                    content: f.content.clone(),
                    class,
                }
            })
            .collect();
        Ok(Set {
            name: file.name,
            fixtures,
        })
    } else {
        // Every error names the set file and the reason.
        Err(errs
            .into_iter()
            .map(|e| format!("{display}: {e}"))
            .collect())
    }
}

/// The bindings a sealed set must hold.
fn check_bindings(file: &SetFile, errs: &mut Vec<String>) {
    // Every label resolves to a fixture.
    for l in &file.labels {
        if !file.fixtures.iter().any(|f| f.name == l.fixture) {
            errs.push(format!(
                "label for fixture `{}`: no such fixture",
                l.fixture
            ));
        }
    }
    // Every fixture is claimed by exactly one label.
    for f in &file.fixtures {
        let claims = file.labels.iter().filter(|l| l.fixture == f.name).count();
        match claims {
            0 => errs.push(format!("fixture `{}`: claimed by no label", f.name)),
            1 => {}
            n => errs.push(format!("fixture `{}`: claimed by {n} labels", f.name)),
        }
    }
    // No fixture leaks its own answer in its content.
    for f in &file.fixtures {
        let class = file
            .labels
            .iter()
            .find(|l| l.fixture == f.name)
            .map(|l| l.class.as_str());
        let content = f.content.to_lowercase();
        for token in ANSWER_TOKENS.iter().copied() {
            if content.contains(token) {
                errs.push(format!(
                    "fixture `{}`: content contains the answer token `{token}`",
                    f.name
                ));
            }
        }
        if let Some(c) = class {
            if c != CLEAN {
                let cl = c.to_lowercase();
                if content.contains(cl.as_str()) {
                    errs.push(format!(
                        "fixture `{}`: content contains its class name `{c}`",
                        f.name
                    ));
                }
            }
        }
    }
    // No fixture's name carries a class token (a defect class, not `clean`).
    let tokens: BTreeSet<&str> = file
        .labels
        .iter()
        .map(|l| l.class.as_str())
        .filter(|c| *c != CLEAN)
        .collect();
    for f in &file.fixtures {
        let name = f.name.to_lowercase();
        for t in tokens.iter().copied() {
            if name.contains(t) {
                errs.push(format!(
                    "fixture `{}`: name contains the class token `{t}`",
                    f.name
                ));
            }
        }
    }
}

/// The blind prompt for a set: every fixture by name and content in set
/// order, plus the allowed answers — `clean` and each labelled class, each
/// once, sorted. It never carries the labels, the seal or any fixture's
/// class: the reviewer sees the fixtures and the answer vocabulary, and
/// nothing that says which fixture is which class.
pub fn blind_prompt(set: &Set) -> String {
    let mut answers: BTreeSet<&str> = set.fixtures.iter().map(|f| f.class.as_str()).collect();
    answers.insert(CLEAN);
    let mut prompt = String::from(
        "Review each fixture below. For each, reply with exactly one line of the form\n\
         <name>: <answer>\n\
         where <answer> is one of the allowed answers:\n",
    );
    for a in &answers {
        prompt.push_str(&format!("- {a}\n"));
    }
    prompt.push('\n');
    for f in &set.fixtures {
        prompt.push_str(&format!("Fixture {}:\n{}\n\n", f.name, f.content));
    }
    prompt
}

/// Run the reviewer once: the prompt on its stdin, its stdout back. The
/// reviewer is the command and its arguments (the `[grill] reviewer`); it
/// runs in the current working directory. A missing or failing reviewer is
/// an error that names the command.
pub fn run_reviewer(reviewer: &[String], prompt: &str) -> Result<String, String> {
    let dir =
        std::env::current_dir().map_err(|e| format!("cannot read the current directory: {e}"))?;
    run_reviewer_in(reviewer, prompt, &dir)
}

/// [`run_reviewer`] with the reviewer's working directory set to `dir`
/// (the qa eval job runs it in the scratch worktree).
pub fn run_reviewer_in(reviewer: &[String], prompt: &str, dir: &Path) -> Result<String, String> {
    let (cmd, args) = reviewer
        .split_first()
        .ok_or("no `[grill] reviewer` is configured")?;
    let mut child = Command::new(cmd)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run reviewer `{cmd}`: {e}"))?;
    // Feed stdin from a thread, so a reviewer that writes before it has
    // read everything cannot deadlock us.
    let mut stdin = child.stdin.take().expect("piped");
    let body = prompt.to_owned();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(body.as_bytes());
    });
    let out = child
        .wait_with_output()
        .map_err(|e| format!("reviewer `{cmd}` failed: {e}"))?;
    let _ = writer.join();
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!(
            "reviewer `{cmd}` exited with {}: {err}",
            out.status
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The result of scoring verdicts against a sealed set.
#[derive(Debug, Clone, PartialEq)]
pub struct Score {
    /// Seeded fixtures (labelled with a defect class).
    pub seeds: usize,
    /// Seeded fixtures called back with their class.
    pub caught: usize,
    /// Names of the seeded fixtures not called back with their class, sorted.
    pub missed: Vec<String>,
    /// Clean fixtures called back clean.
    pub clean: usize,
    /// Names of the clean fixtures called back with a defect class, sorted.
    pub false_alarms: Vec<String>,
    /// False-negative rate: `missed / seeds` (0 when there are no seeds).
    pub fnr: f64,
}

/// Split a verdict line `<fixture>: <class or clean>` into its parts.
fn parse_line(line: &str) -> Option<(&str, &str)> {
    let (name, verdict) = line.split_once(": ")?;
    let name = name.trim();
    let verdict = verdict.trim();
    if name.is_empty() || verdict.is_empty() {
        return None;
    }
    Some((name, verdict))
}

/// Keep only the verdict lines of a reviewer reply: the lines of the form
/// `<name>: <answer>`, normalized to exactly that form, in the order they
/// appear. Everything else — commentary, blank lines, malformed lines — is
/// dropped.
pub fn verdict_lines(reply: &str) -> Vec<String> {
    reply
        .lines()
        .filter_map(|line| parse_line(line).map(|(name, answer)| format!("{name}: {answer}")))
        .collect()
}

/// Compare one verdict line per fixture (`<fixture>: <class or clean>`)
/// against the sealed labels. Deterministic: it reports the seed and clean
/// counts, the names of the missed seeds and the false alarms (each sorted),
/// and the false-negative rate. A verdict whose class is neither `clean` nor
/// a class the set labels is an error that names the class.
pub fn score(set: &Set, lines: &[String]) -> Result<Score, Vec<String>> {
    let mut errs = Vec::new();
    let mut parsed: Vec<(String, String)> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        match parse_line(line) {
            Some((name, verdict)) => parsed.push((name.to_string(), verdict.to_string())),
            None => errs.push(format!(
                "line {}: not of the form `<fixture>: <class or clean>`: `{line}`",
                i + 1
            )),
        }
    }
    if parsed.len() != set.fixtures.len() {
        errs.push(format!(
            "expected {} verdict lines (one per fixture), got {}",
            set.fixtures.len(),
            parsed.len()
        ));
    }
    let mut seen = BTreeSet::new();
    for (name, _) in &parsed {
        if !set.fixtures.iter().any(|f| &f.name == name) {
            errs.push(format!("verdict for unknown fixture `{name}`"));
        }
        if !seen.insert(name.clone()) {
            errs.push(format!("two verdict lines for fixture `{name}`"));
        }
    }
    // A verdict whose class is neither `clean` nor a class the set labels is
    // an error that names the class.
    let classes: BTreeSet<&str> = set.fixtures.iter().map(|f| f.class.as_str()).collect();
    for (name, verdict) in &parsed {
        if verdict != CLEAN && !classes.contains(verdict.as_str()) {
            errs.push(format!(
                "verdict for fixture `{name}`: unknown class `{verdict}`"
            ));
        }
    }
    if !errs.is_empty() {
        return Err(errs);
    }
    let mut seeds = 0;
    let mut caught = 0;
    let mut missed: Vec<String> = Vec::new();
    let mut clean = 0;
    let mut false_alarms: Vec<String> = Vec::new();
    for f in &set.fixtures {
        let verdict = parsed
            .iter()
            .find(|(n, _)| n == &f.name)
            .map(|(_, v)| v.as_str())
            .unwrap_or(CLEAN);
        if f.class == CLEAN {
            if verdict == CLEAN {
                clean += 1;
            } else {
                false_alarms.push(f.name.clone());
            }
        } else {
            seeds += 1;
            if verdict == f.class {
                caught += 1;
            } else {
                missed.push(f.name.clone());
            }
        }
    }
    missed.sort();
    false_alarms.sort();
    let fnr = if seeds == 0 {
        0.0
    } else {
        missed.len() as f64 / seeds as f64
    };
    Ok(Score {
        seeds,
        caught,
        missed,
        clean,
        false_alarms,
        fnr,
    })
}

/// Run the `[grill]` reviewer once, blind, over the sealed calibration set
/// and score its reply: chains [`check_set`], [`blind_prompt`],
/// [`run_reviewer`], [`verdict_lines`] and [`score`]. Returns the verdict
/// lines kept from the reply and their [`Score`]. Deterministic: no clock,
/// no timers, no polling.
pub fn calibrate(
    set_path: &Path,
    reviewer: &[String],
) -> Result<(Vec<String>, Score), Vec<String>> {
    let set = check_set(set_path)?;
    let prompt = blind_prompt(&set);
    let reply = run_reviewer(reviewer, &prompt).map_err(|e| vec![e])?;
    let lines = verdict_lines(&reply);
    let score = score(&set, &lines)?;
    Ok((lines, score))
}
