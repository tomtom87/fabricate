//! Recipes (docs/recipes.md): a machine-verifiable setup.
//!
//! A recipe (`recipes/<name>/recipe.toml`) pins what it was made with
//! (Fabricate, tools, models, config files), names the hardware tier it
//! targets, and names a benchmark and canary it must pass (the wizard's flow
//! check and canary, [`crate::wizard`]). Three things work on one:
//!
//! - [`Recipe::load`] and [`check_pins`] confirm the schema and the pins.
//! - [`execute`] (the `recipe` stage, event `recipe.requested`) checks the
//!   pins, runs the benchmark, and builds a [`Report`]: pass or fail, the
//!   pins as found, the machine profile and tier, timings. It is sealed with
//!   a SHA-256 over its own contents.
//! - [`verify`] checks a report against its recipe: the seal, the recipe it
//!   was made for, the pins, and that the verdict follows from the recorded
//!   numbers. That makes a report tamper-evident and self-consistent. It
//!   does not prove the numbers were measured honestly: that is what
//!   re-running the recipe is for.
//!
//! The report carries no paths, host names or user names, and nothing is
//! sent anywhere: sharing a report is the operator's own act. No model is
//! bundled; a model pin is the hash of a file the operator already has.
//! Event driven, no timers: durations are measured with the stopwatch in
//! [`crate::bench`].

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::atomic::write_json_atomic;
use crate::bench::measure;
use crate::config::Config;
use crate::event::Event;
use crate::hardware::{tier_level, Hardware, Tier};
use crate::probe::{Backend, MachineProfile};
use crate::sha256::{sha256_file, sha256_hex};
use crate::wizard::{self, Verdict};

/// The version of Fabricate a recipe's `fabricate` pin is checked against.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The recipe file format this build reads.
pub const SCHEMA: u32 = 1;
/// The result report format this build writes and reads.
pub const RESULT_SCHEMA: &str = "fabricate.recipe-result.v1";
/// Reports kept? One per recipe: the latest, in `state/recipes/`.
const FILE: &str = "recipe.toml";

// ---- versions ----------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version(Vec<u64>);

impl Version {
    /// `2`, `2.47.3`, `10.2`: dot-separated numbers.
    pub fn parse(s: &str) -> Option<Version> {
        let parts: Option<Vec<u64>> = s.split('.').map(|p| p.parse().ok()).collect();
        parts.filter(|p| !p.is_empty()).map(Version)
    }

    /// The first version in a tool's `--version` output.
    pub fn from_output(text: &str) -> Option<Version> {
        let chars: Vec<char> = text.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let start_ok = chars[i].is_ascii_digit()
                && (i == 0 || !chars[i - 1].is_alphanumeric() || chars[i - 1] == 'v');
            if start_ok {
                let mut j = i;
                while j < chars.len() && (chars[j].is_ascii_digit() || chars[j] == '.') {
                    j += 1;
                }
                let tok: String = chars[i..j].iter().collect();
                // Output needs at least `X.Y`: a lone number is not a version.
                if let Some(v) =
                    Version::parse(tok.trim_end_matches('.')).filter(|v| v.0.len() >= 2)
                {
                    return Some(v);
                }
                i = j;
            } else {
                i += 1;
            }
        }
        None
    }

    fn at(&self, i: usize) -> u64 {
        self.0.get(i).copied().unwrap_or(0)
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}

impl Ord for Version {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        let n = self.0.len().max(o.0.len());
        (0..n)
            .map(|i| self.at(i).cmp(&o.at(i)))
            .find(|c| c.is_ne())
            .unwrap_or(std::cmp::Ordering::Equal)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s: Vec<String> = self.0.iter().map(u64::to_string).collect();
        write!(f, "{}", s.join("."))
    }
}

/// A version requirement: `>=2.30` or `=2.47.3` or a bare `2.47`, which pins
/// the components it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Req {
    AtLeast(Version),
    Prefix(Version),
}

impl Req {
    pub fn parse(s: &str) -> Result<Req, String> {
        let t = s.trim();
        let bad =
            || format!("`{s}` is not a version requirement (use `>=2.30`, `=2.47.3` or `2.47`)");
        if let Some(v) = t.strip_prefix(">=") {
            return Version::parse(v.trim()).map(Req::AtLeast).ok_or_else(bad);
        }
        let v = t.strip_prefix('=').unwrap_or(t);
        Version::parse(v.trim()).map(Req::Prefix).ok_or_else(bad)
    }

    pub fn matches(&self, v: &Version) -> bool {
        match self {
            Req::AtLeast(m) => v >= m,
            Req::Prefix(p) => (0..p.0.len()).all(|i| v.at(i) == p.at(i)),
        }
    }
}

// ---- the file ----------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecipeFile {
    schema: u32,
    name: String,
    description: String,
    tier: String,
    pins: PinsFile,
    #[serde(default)]
    run: Option<RunFile>,
    benchmark: BenchFile,
    #[serde(default)]
    expect: ExpectFile,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct PinsFile {
    fabricate: String,
    #[serde(default)]
    tools: BTreeMap<String, ToolPin>,
    #[serde(default)]
    models: Vec<ModelPin>,
    #[serde(default)]
    configs: Vec<ConfigPin>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
enum ToolPin {
    Version(String),
    Table {
        version: String,
        #[serde(default)]
        program: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelPin {
    name: String,
    #[serde(default)]
    path: Option<String>,
    sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigPin {
    path: String,
    sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct RunFile {
    /// The factory config `fabricated recipe run` uses; must be pinned.
    config: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct BenchFile {
    kind: String,
    #[serde(default)]
    cpu_work_millions: Option<u64>,
    #[serde(default)]
    ram_buffer_mb: Option<u64>,
    #[serde(default)]
    disk_bench_mb: Option<u64>,
    #[serde(default)]
    small_files: Option<u64>,
    #[serde(default)]
    flow_runs: Option<u32>,
    #[serde(default)]
    canary: Option<bool>,
    #[serde(default)]
    flow_commands: Vec<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExpectFile {
    #[serde(default)]
    min_single_mops: Option<u64>,
    #[serde(default)]
    min_multi_mops: Option<u64>,
    #[serde(default)]
    min_copy_mb_s: Option<u64>,
    #[serde(default)]
    min_write_mb_s: Option<u64>,
    #[serde(default)]
    min_small_files_per_s: Option<u64>,
}

/// A loaded, schema-checked recipe.
#[derive(Debug, Clone)]
pub struct Recipe {
    /// The directory the recipe lives in; pinned paths are relative to it.
    pub dir: PathBuf,
    pub file: PathBuf,
    /// SHA-256 of the recipe file's bytes.
    pub sha256: String,
    spec: RecipeFile,
}

fn is_hex64(s: &str) -> bool {
    s.len() == 64
        && s.chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

fn safe_rel(p: &str) -> bool {
    let path = Path::new(p);
    !p.is_empty()
        && path.is_relative()
        && path.components().all(|c| matches!(c, Component::Normal(_)))
}

fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 64
        && n.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !n.starts_with('-')
}

impl Recipe {
    /// Load a recipe from its directory or its `recipe.toml`. Every schema
    /// error is reported, not just the first.
    pub fn load(path: &Path) -> Result<Recipe, Vec<String>> {
        let file = if path.is_dir() {
            path.join(FILE)
        } else {
            path.to_path_buf()
        };
        let bytes = fs::read(&file)
            .map_err(|e| vec![format!("cannot read recipe {}: {e}", file.display())])?;
        let text = String::from_utf8(bytes.clone())
            .map_err(|_| vec![format!("{} is not UTF-8", file.display())])?;
        let mut errs = Vec::new();
        if let Ok(v) = text.parse::<toml::Table>() {
            match v.get("schema").and_then(toml::Value::as_integer) {
                Some(n) if n == i64::from(SCHEMA) => {}
                Some(n) => errs.push(format!("schema must be {SCHEMA}, not {n}")),
                None => errs.push(format!("schema = {SCHEMA} is required")),
            }
        }
        let spec: RecipeFile = match toml::from_str(&text) {
            Ok(s) => s,
            Err(e) => {
                errs.push(format!("{e}"));
                return Err(errs);
            }
        };
        let dir = file.parent().map(Path::to_path_buf).unwrap_or_default();
        let r = Recipe {
            dir,
            file,
            sha256: sha256_hex(&bytes),
            spec,
        };
        r.validate(&mut errs);
        if errs.is_empty() {
            Ok(r)
        } else {
            Err(errs)
        }
    }

    fn validate(&self, errs: &mut Vec<String>) {
        let s = &self.spec;
        if !valid_name(&s.name) {
            errs.push(format!(
                "name `{}` must be lowercase letters, digits and `-`, at most 64 characters",
                s.name
            ));
        }
        if s.description.trim().is_empty() {
            errs.push("description must not be empty".into());
        }
        if tier_level(&s.tier).is_none() {
            errs.push(format!(
                "tier `{}` is not one of cpu-only, homelab, workstation, multi-gpu",
                s.tier
            ));
        }
        if let Err(e) = Req::parse(&s.pins.fabricate) {
            errs.push(format!("pins.fabricate: {e}"));
        }
        for (name, t) in &s.pins.tools {
            let v = match t {
                ToolPin::Version(v) | ToolPin::Table { version: v, .. } => v,
            };
            if let Err(e) = Req::parse(v) {
                errs.push(format!("pins.tools.{name}: {e}"));
            }
        }
        for m in &s.pins.models {
            if m.name.trim().is_empty() {
                errs.push("pins.models: a model needs a name".into());
            }
            if !is_hex64(&m.sha256) {
                errs.push(format!(
                    "pins.models `{}`: sha256 must be 64 lowercase hex digits",
                    m.name
                ));
            }
        }
        for c in &s.pins.configs {
            if !safe_rel(&c.path) {
                errs.push(format!(
                    "pins.configs: path `{}` must be relative to the recipe, with no `..`",
                    c.path
                ));
            }
            if !is_hex64(&c.sha256) {
                errs.push(format!(
                    "pins.configs `{}`: sha256 must be 64 lowercase hex digits",
                    c.path
                ));
            }
        }
        if let Some(r) = &s.run {
            if !s.pins.configs.iter().any(|c| c.path == r.config) {
                errs.push(format!(
                    "run.config `{}` must be pinned in pins.configs: a recipe runs only inputs it pins",
                    r.config
                ));
            }
        }
        let b = &s.benchmark;
        if b.kind != "wizard" {
            errs.push(format!(
                "benchmark.kind `{}` is not known (only `wizard`: the flow check and canary)",
                b.kind
            ));
        }
        if b.canary == Some(false) {
            errs.push("benchmark.canary must not be false: a recipe includes a canary".into());
        }
        if b.flow_runs == Some(0) {
            errs.push("benchmark.flow_runs must be at least 1".into());
        }
    }

    pub fn name(&self) -> &str {
        &self.spec.name
    }
    pub fn description(&self) -> &str {
        &self.spec.description
    }
    pub fn tier(&self) -> &str {
        &self.spec.tier
    }
    /// The factory config `recipe run` should use, if the recipe names one.
    pub fn run_config(&self) -> Option<PathBuf> {
        self.spec.run.as_ref().map(|r| self.dir.join(&r.config))
    }
    /// The commands the benchmark would run besides the built-in checks.
    /// Read these before running a recipe you did not write.
    pub fn flow_commands(&self) -> &[Vec<String>] {
        &self.spec.benchmark.flow_commands
    }
    fn target_level(&self) -> u8 {
        tier_level(&self.spec.tier).unwrap_or(0)
    }
}

// ---- pins --------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinResult {
    /// `fabricate`, `tool`, `model` or `config`.
    pub kind: String,
    pub name: String,
    /// What the recipe pins.
    pub want: String,
    /// What this machine has.
    pub found: Option<String>,
    pub ok: bool,
    pub note: String,
}

fn pin(
    kind: &str,
    name: &str,
    want: &str,
    found: Option<String>,
    ok: bool,
    note: &str,
) -> PinResult {
    PinResult {
        kind: kind.into(),
        name: name.into(),
        want: want.into(),
        found,
        ok,
        note: note.into(),
    }
}

fn tool_version(program: &str) -> Result<Version, String> {
    let out = Command::new(program)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("{program} not found or not runnable: {e}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Version::from_output(&text)
        .ok_or_else(|| format!("`{program} --version` printed no version: {}", text.trim()))
}

/// Check every pin against this machine. Reads only.
pub fn check_pins(r: &Recipe) -> Vec<PinResult> {
    let s = &r.spec.pins;
    let mut out = Vec::new();
    let (want, ok, note) = match (Req::parse(&s.fabricate), Version::parse(VERSION)) {
        (Ok(req), Some(v)) => {
            let ok = req.matches(&v);
            (
                s.fabricate.clone(),
                ok,
                if ok {
                    ""
                } else {
                    "this is not the pinned Fabricate"
                },
            )
        }
        _ => (s.fabricate.clone(), false, "unreadable version"),
    };
    out.push(pin(
        "fabricate",
        "fabricate",
        &want,
        Some(VERSION.into()),
        ok,
        note,
    ));
    for (name, t) in &s.tools {
        let (want, program) = match t {
            ToolPin::Version(v) => (v.clone(), name.clone()),
            ToolPin::Table { version, program } => (
                version.clone(),
                program.clone().unwrap_or_else(|| name.clone()),
            ),
        };
        let req = Req::parse(&want);
        out.push(match (req, tool_version(&program)) {
            (Ok(req), Ok(v)) => {
                let ok = req.matches(&v);
                pin(
                    "tool",
                    name,
                    &want,
                    Some(v.to_string()),
                    ok,
                    if ok {
                        ""
                    } else {
                        "version does not match the pin"
                    },
                )
            }
            (_, Err(e)) => pin("tool", name, &want, None, false, &e),
            (Err(e), _) => pin("tool", name, &want, None, false, &e),
        });
    }
    for c in &s.configs {
        let path = r.dir.join(&c.path);
        out.push(match safe_rel(&c.path).then(|| sha256_file(&path)) {
            Some(Ok(h)) => {
                let ok = h == c.sha256;
                pin(
                    "config",
                    &c.path,
                    &c.sha256,
                    Some(h),
                    ok,
                    if ok {
                        ""
                    } else {
                        "file does not match its sha256 pin"
                    },
                )
            }
            Some(Err(e)) => pin(
                "config",
                &c.path,
                &c.sha256,
                None,
                false,
                &format!("cannot read: {e}"),
            ),
            None => pin("config", &c.path, &c.sha256, None, false, "unsafe path"),
        });
    }
    for m in &s.models {
        let path = m.path.as_ref().map(|p| {
            let p = PathBuf::from(p);
            if p.is_absolute() {
                p
            } else {
                r.dir.join(p)
            }
        });
        out.push(match path {
            None => pin(
                "model",
                &m.name,
                &m.sha256,
                None,
                false,
                "no path given, so the model file cannot be hashed",
            ),
            Some(p) if !p.is_file() => pin(
                "model",
                &m.name,
                &m.sha256,
                None,
                false,
                "model file not present on this machine (none is bundled)",
            ),
            Some(p) => match sha256_file(&p) {
                Ok(h) => {
                    let ok = h == m.sha256;
                    pin(
                        "model",
                        &m.name,
                        &m.sha256,
                        Some(h),
                        ok,
                        if ok {
                            ""
                        } else {
                            "model file does not match its sha256 pin"
                        },
                    )
                }
                Err(e) => pin(
                    "model",
                    &m.name,
                    &m.sha256,
                    None,
                    false,
                    &format!("cannot read: {e}"),
                ),
            },
        });
    }
    out
}

/// A scratch directory, removed when dropped (even on an early return).
struct Scratch(PathBuf);

impl Scratch {
    fn new(parent: &Path) -> Result<Scratch, String> {
        for n in 0..1000u32 {
            let d = parent.join(format!(".recipe-{}-{n}", std::process::id()));
            match fs::create_dir(&d) {
                Ok(()) => return Ok(Scratch(d)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("cannot make a scratch directory: {e}")),
            }
        }
        Err("cannot make a scratch directory: too many in use".into())
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// ---- the report --------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecipeRef {
    pub name: String,
    /// SHA-256 of the recipe file this report is for.
    pub sha256: String,
    pub tier: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Machine {
    pub hardware: Hardware,
    pub tier: Tier,
    pub git_version: Option<String>,
    pub fs_type: Option<String>,
    pub reflink: bool,
    pub backend: Backend,
    /// Whether coworktree savings apply on this machine.
    pub coworktree_applies: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandSummary {
    pub command: String,
    pub ok: bool,
    pub ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowSummary {
    pub runs: u32,
    pub failures: u32,
    pub total_ms: u64,
    pub commands: Vec<CommandSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepSummary {
    pub name: String,
    pub ok: bool,
    pub ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanarySummary {
    pub ok: bool,
    pub skipped: bool,
    pub total_ms: u64,
    pub steps: Vec<StepSummary>,
}

/// The wizard's flow check and canary, without paths or output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Benchmark {
    pub verdict: Verdict,
    pub flow_check: FlowSummary,
    pub canary: CanarySummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Expectation {
    pub name: String,
    pub want: u64,
    pub got: Option<u64>,
    pub ok: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Timings {
    pub pins_ms: u64,
    pub profile_ms: u64,
    pub verify_ms: u64,
    pub total_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub schema: String,
    pub recipe: RecipeRef,
    pub fabricate_version: String,
    pub verdict: Verdict,
    pub reasons: Vec<String>,
    pub pins: Vec<PinResult>,
    /// `None` when a pin failed and the benchmark was not run.
    pub machine: Option<Machine>,
    pub benchmark: Option<Benchmark>,
    pub expectations: Vec<Expectation>,
    pub timings: Timings,
    /// SHA-256 over this report without this field ([`seal`]).
    pub digest: String,
}

/// The seal of a report: SHA-256 of its compact JSON (keys sorted) without
/// the `digest` field.
pub fn seal(r: &Report) -> String {
    let mut v = serde_json::to_value(r).unwrap_or(Value::Null);
    if let Some(o) = v.as_object_mut() {
        o.remove("digest");
    }
    sha256_hex(v.to_string().as_bytes())
}

fn expectations(r: &Recipe, m: &Machine) -> Vec<Expectation> {
    let e = &r.spec.expect;
    let h = &m.hardware;
    [
        (
            "min_single_mops",
            e.min_single_mops,
            Some(h.cpu.single_mops),
        ),
        ("min_multi_mops", e.min_multi_mops, Some(h.cpu.multi_mops)),
        ("min_copy_mb_s", e.min_copy_mb_s, h.ram.copy_mb_s),
        ("min_write_mb_s", e.min_write_mb_s, h.disk.write_mb_s),
        (
            "min_small_files_per_s",
            e.min_small_files_per_s,
            h.disk.small_files_per_s,
        ),
    ]
    .into_iter()
    .filter_map(|(name, want, got)| {
        want.map(|w| Expectation {
            name: name.into(),
            want: w,
            got,
            ok: got.is_some_and(|g| g >= w),
        })
    })
    .collect()
}

/// The verdict that follows from what a report records.
fn decide(
    r: &Recipe,
    pins: &[PinResult],
    machine: Option<&Machine>,
    bench: Option<&Benchmark>,
    expect: &[Expectation],
) -> (Verdict, Vec<String>) {
    let mut why = Vec::new();
    for p in pins.iter().filter(|p| !p.ok) {
        why.push(format!(
            "pin {} `{}`: wants {}, found {} ({})",
            p.kind,
            p.name,
            p.want,
            p.found.as_deref().unwrap_or("nothing"),
            p.note
        ));
    }
    match (machine, bench) {
        (Some(m), Some(b)) => {
            if m.tier.level < r.target_level() {
                why.push(format!(
                    "tier: this machine is `{}` ({}), the recipe targets `{}` ({})",
                    m.tier.name,
                    m.tier.level,
                    r.tier(),
                    r.target_level()
                ));
            }
            for e in expect.iter().filter(|e| !e.ok) {
                why.push(format!(
                    "{}: got {}, wants at least {}",
                    e.name,
                    e.got.map_or("nothing".to_owned(), |g| g.to_string()),
                    e.want
                ));
            }
            if b.verdict != Verdict::Pass {
                let mut bits = Vec::new();
                if b.flow_check.failures > 0 {
                    bits.push(format!(
                        "flow check failed {} of {} runs",
                        b.flow_check.failures, b.flow_check.runs
                    ));
                }
                for c in b.flow_check.commands.iter().filter(|c| !c.ok) {
                    bits.push(format!("flow command `{}` failed", c.command));
                }
                if !b.canary.ok {
                    let step = b.canary.steps.iter().find(|s| !s.ok);
                    bits.push(format!(
                        "canary failed at {}",
                        step.map_or("setup", |s| s.name.as_str())
                    ));
                }
                why.push(format!("benchmark failed: {}", bits.join("; ")));
            }
        }
        _ => why.push("the benchmark was not run".into()),
    }
    let ok = why.is_empty();
    (if ok { Verdict::Pass } else { Verdict::Fail }, why)
}

fn summarize(w: &wizard::Report) -> Benchmark {
    Benchmark {
        verdict: w.verdict,
        flow_check: FlowSummary {
            runs: w.flow_check.runs,
            failures: w.flow_check.failures,
            total_ms: w.flow_check.total_ms,
            commands: w
                .flow_check
                .commands
                .iter()
                .map(|c| CommandSummary {
                    command: c.command.clone(),
                    ok: c.ok,
                    ms: c.ms,
                })
                .collect(),
        },
        canary: CanarySummary {
            ok: w.canary.ok,
            skipped: w.canary.skipped,
            total_ms: w.canary.total_ms,
            steps: w
                .canary
                .steps
                .iter()
                .map(|s| StepSummary {
                    name: s.name.clone(),
                    ok: s.ok,
                    ms: s.ms,
                })
                .collect(),
        },
    }
}

/// Run a recipe: pins, then (if they hold) the wizard's profile, flow check
/// and canary with the recipe's settings, in `cfg`'s state and worktrees
/// root. Writes nothing itself; see [`run`] for the stage.
pub fn execute(cfg: &Config, r: &Recipe) -> Result<Report, String> {
    let (pins, pins_ms) = measure(|| check_pins(r));
    let mut t = Timings {
        pins_ms,
        ..Timings::default()
    };
    let (mut machine, mut bench, mut expect) = (None, None, Vec::new());
    if pins.iter().all(|p| p.ok) {
        let b = &r.spec.benchmark;
        // Scratch for the whole benchmark, on the disk the factory's worktrees
        // use (so the copy-on-write result means something), removed after.
        // The wizard writes its profile and report into the scratch state
        // root, never into this factory's `machine.json` or wizard report.
        let wt_root = cfg.worktrees_root();
        fs::create_dir_all(&wt_root)
            .map_err(|e| format!("cannot make {}: {e}", wt_root.display()))?;
        let scratch = Scratch::new(&wt_root)?;
        let mut c = cfg.clone();
        c.factory.state_root = scratch.path().join("state");
        c.worktrees.root = Some(scratch.path().join("worktrees"));
        c.wizard.cpu_work_millions = b.cpu_work_millions.or(c.wizard.cpu_work_millions);
        c.wizard.ram_buffer_mb = b.ram_buffer_mb.or(c.wizard.ram_buffer_mb);
        c.wizard.disk_bench_mb = b.disk_bench_mb.or(c.wizard.disk_bench_mb);
        c.wizard.small_files = b.small_files.or(c.wizard.small_files);
        c.wizard.flow_runs = b.flow_runs.or(c.wizard.flow_runs);
        c.wizard.canary = Some(true);
        c.wizard.flow_commands = b.flow_commands.clone();
        c.wizard.flow_dir = Some(r.dir.clone());
        let ev = |kind: &str| Event::new(kind, "recipe", json!({})).map_err(|e| e.to_string());
        let (profiled, profile_ms) = measure(|| wizard::run(&c, &ev("wizard.requested")?));
        profiled?;
        t.profile_ms = profile_ms;
        let (verified, verify_ms) = measure(|| wizard::run(&c, &ev("wizard.profiled")?));
        let (_, payload) = verified?;
        t.verify_ms = verify_ms;
        let w: wizard::Report = serde_json::from_value(payload).map_err(|e| e.to_string())?;
        let mp = MachineProfile::read(&c.factory.state_root)
            .map_err(|e| e.to_string())?
            .ok_or("the wizard wrote no machine profile")?;
        let m = Machine {
            hardware: mp.hardware.ok_or("the machine profile has no hardware")?,
            tier: mp.tier.ok_or("the machine profile has no tier")?,
            git_version: mp.git_version,
            fs_type: mp.fs_type,
            reflink: mp.reflink,
            backend: mp.backend,
            coworktree_applies: mp.backend == Backend::Coworktree,
        };
        expect = expectations(r, &m);
        bench = Some(summarize(&w));
        machine = Some(m);
    }
    let (verdict, mut reasons) = decide(r, &pins, machine.as_ref(), bench.as_ref(), &expect);
    if machine.is_none() {
        reasons.retain(|x| x != "the benchmark was not run");
        reasons.push("the benchmark was not run: a pin did not hold".into());
    }
    t.total_ms = t.pins_ms + t.profile_ms + t.verify_ms;
    let mut rep = Report {
        schema: RESULT_SCHEMA.into(),
        recipe: RecipeRef {
            name: r.name().into(),
            sha256: r.sha256.clone(),
            tier: r.tier().into(),
        },
        fabricate_version: VERSION.into(),
        verdict,
        reasons,
        pins,
        machine,
        benchmark: bench,
        expectations: expect,
        timings: t,
        digest: String::new(),
    };
    rep.digest = seal(&rep);
    Ok(rep)
}

/// Check a report against its recipe. Empty means consistent: sealed
/// untouched, made for this recipe, with a verdict that follows from the
/// numbers it records. It does not say the report passed (see `verdict`),
/// nor that the numbers are honest (re-run the recipe for that).
pub fn verify(r: &Recipe, rep: &Report) -> Vec<String> {
    let mut p = Vec::new();
    if rep.schema != RESULT_SCHEMA {
        p.push(format!(
            "the report's schema is `{}`, not `{RESULT_SCHEMA}`",
            rep.schema
        ));
        return p;
    }
    if rep.digest != seal(rep) {
        p.push("the seal does not match: the report was changed after it was written".into());
    }
    if rep.recipe.sha256 != r.sha256 {
        p.push(format!(
            "the report is for a different version of the recipe (sha256 {} there, {} here)",
            rep.recipe.sha256, r.sha256
        ));
        return p;
    }
    if rep.recipe.name != r.name() || rep.recipe.tier != r.tier() {
        p.push("the report's recipe name or tier does not match the recipe".into());
    }
    let key = |x: &PinResult| (x.kind.clone(), x.name.clone(), x.want.clone());
    let mut have: Vec<_> = rep.pins.iter().map(key).collect();
    let mut want: Vec<_> = check_pins_shape(r);
    have.sort();
    want.sort();
    if have != want {
        p.push("the pins in the report are not the pins in the recipe".into());
    }
    let expect = rep
        .machine
        .as_ref()
        .map(|m| expectations(r, m))
        .unwrap_or_default();
    if expect != rep.expectations {
        p.push("the expectations in the report do not follow from the recipe and the recorded numbers (e.g. min_single_mops)".into());
    }
    let (verdict, _) = decide(
        r,
        &rep.pins,
        rep.machine.as_ref(),
        rep.benchmark.as_ref(),
        &expect,
    );
    if verdict != rep.verdict {
        p.push(format!(
            "the verdict says {:?} but the recorded pins and numbers give {verdict:?}",
            rep.verdict
        ));
    }
    p
}

/// The (kind, name, want) of every pin the recipe makes.
fn check_pins_shape(r: &Recipe) -> Vec<(String, String, String)> {
    let s = &r.spec.pins;
    let mut v = vec![(
        "fabricate".to_owned(),
        "fabricate".to_owned(),
        s.fabricate.clone(),
    )];
    for (n, t) in &s.tools {
        let want = match t {
            ToolPin::Version(v) | ToolPin::Table { version: v, .. } => v.clone(),
        };
        v.push(("tool".into(), n.clone(), want));
    }
    v.extend(
        s.configs
            .iter()
            .map(|c| ("config".into(), c.path.clone(), c.sha256.clone())),
    );
    v.extend(
        s.models
            .iter()
            .map(|m| ("model".into(), m.name.clone(), m.sha256.clone())),
    );
    v
}

// ---- the stage ---------------------------------------------------------

/// `<state_root>/state/recipes/<name>.json`
pub fn report_path(state_root: &Path, name: &str) -> PathBuf {
    state_root
        .join("state")
        .join("recipes")
        .join(format!("{name}.json"))
}

/// The recipe stage: `recipe.requested` (payload `recipe`, a path; optional
/// `out`, where to write the report too) runs a recipe and announces
/// `recipe.passed` or `recipe.failed` with the report.
pub fn run(cfg: &Config, job: &Event) -> Result<(&'static str, Value), String> {
    if job.kind != "recipe.requested" {
        return Err(format!(
            "the recipe stage handles `recipe.requested`, not `{}`",
            job.kind
        ));
    }
    let path = job
        .payload
        .get("recipe")
        .and_then(Value::as_str)
        .ok_or("`recipe.requested` payload needs `recipe` (a path)")?;
    let rec = Recipe::load(Path::new(path)).map_err(|e| e.join("; "))?;
    let rep = execute(cfg, &rec)?;
    let save = |p: &Path| -> Result<(), String> {
        if let Some(d) = p.parent() {
            fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        write_json_atomic(p, &rep).map_err(|e| format!("cannot write {}: {e}", p.display()))
    };
    save(&report_path(&cfg.factory.state_root, rec.name()))?;
    if let Some(out) = job.payload.get("out").and_then(Value::as_str) {
        save(Path::new(out))?;
    }
    let kind = if rep.verdict == Verdict::Pass {
        "recipe.passed"
    } else {
        "recipe.failed"
    };
    Ok((kind, serde_json::to_value(&rep).map_err(|e| e.to_string())?))
}
