//! The repo readiness gate (docs/readiness.md, RULES.md §11).
//!
//! `repo.audit` (and `repo.scaffolded`, for a new repo) audits the
//! configured repo in a **throwaway copy of its HEAD** (`git archive`), so
//! the real checkout is never touched:
//!
//! 1. detect the language and build tool, and find the existing tests and
//!    lint;
//! 2. build, run the tests, run the lint and any smoke commands, timing
//!    each (the benchmarks);
//! 3. the **TDD audit**: are there tests, do they run green, and do they
//!    fail when code is broken? Each of a few source files is emptied in
//!    turn and the tests run again; a test run that stays green means that
//!    file is not exercised.
//!
//! The report is written to `state/readiness/<owner>-<name>.json` (with a
//! history, nothing discarded) and announced as `repo.ready` or
//! `repo.not_ready` with its reasons. Autonomy, meaning the code and merge
//! stages, stays off until the last audit is ready ([`autonomy`]).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::atomic::write_json_atomic;
use crate::bench::measure;
use crate::coder::{run as run_cmd, tail_of};
use crate::config::{Config, ReadinessConfig};
use crate::event::Event;
use crate::spec::{is_code_path, is_test_path};

/// Directories that are never the repo's own code or tests.
const IGNORED: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    "vendor",
    ".venv",
    "venv",
    "dist",
    "build",
    "__pycache__",
    ".tox",
    "site-packages",
    ".fabricate",
];
/// Source files that are build plumbing, not behaviour to probe.
const NOT_PROBED: &[&str] = &["setup.py", "conftest.py", "build.rs", "noxfile.py"];
/// Top-level directories of tooling, docs and samples, not the product.
const NOT_PROBED_DIRS: &[&str] = &["scripts", "docs", "examples"];

pub type Cmd = Vec<String>;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Commands {
    pub build: Option<Cmd>,
    pub test: Option<Cmd>,
    pub lint: Option<Cmd>,
    pub smoke: Vec<Cmd>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Detected {
    pub language: Option<String>,
    /// Other languages whose markers are also present.
    pub also: Vec<String>,
    /// The build tool: `cargo`, `npm`, `pnpm`, `yarn`, `go`, `python`, `make`.
    pub tool: String,
    pub commands: Commands,
    pub notes: Vec<String>,
}

/// `.fabricate/readiness.toml` in the repo: the same commands, set by the
/// repo itself.
#[derive(Debug, Default, Deserialize)]
struct RepoFile {
    #[serde(default)]
    build: Vec<String>,
    #[serde(default)]
    test: Vec<String>,
    #[serde(default)]
    lint: Vec<String>,
    #[serde(default)]
    smoke: Vec<Vec<String>>,
}

fn c(v: &[&str]) -> Option<Cmd> {
    Some(v.iter().map(|s| (*s).to_owned()).collect())
}

fn read(root: &Path, rel: &str) -> String {
    fs::read_to_string(root.join(rel)).unwrap_or_default()
}

fn has(root: &Path, rel: &str) -> bool {
    root.join(rel).exists()
}

/// The clippy argv: the Rust `lint` default and the CI auto-detect
/// `clippy` check (specs/qa-ci-auto-detect.md) share it.
pub const CLIPPY_CMD: &[&str] = &[
    "cargo",
    "clippy",
    "-q",
    "--all-targets",
    "--",
    "-D",
    "warnings",
];

/// The Rust lint markers: `(rustfmt, clippy)`. `rustfmt` is a
/// `rustfmt.toml` or `.rustfmt.toml`; `clippy` is a `clippy.toml`,
/// `.clippy.toml`, or `[lints` in `Cargo.toml`.
pub fn rust_markers(root: &Path) -> (bool, bool) {
    let rustfmt = has(root, "rustfmt.toml") || has(root, ".rustfmt.toml");
    let clippy = has(root, "clippy.toml")
        || has(root, ".clippy.toml")
        || read(root, "Cargo.toml").contains("[lints");
    (rustfmt, clippy)
}

const ORDER: [&str; 5] = ["rust", "go", "node", "python", "make"];

fn markers(root: &Path) -> Vec<&'static str> {
    let mut found = Vec::new();
    for lang in ORDER {
        let present = match lang {
            "rust" => has(root, "Cargo.toml"),
            "go" => has(root, "go.mod"),
            "node" => has(root, "package.json"),
            "python" => [
                "pyproject.toml",
                "setup.py",
                "setup.cfg",
                "requirements.txt",
                "Pipfile",
            ]
            .iter()
            .any(|m| has(root, m)),
            _ => ["Makefile", "makefile", "GNUmakefile"]
                .iter()
                .any(|m| has(root, m)),
        };
        if present {
            found.push(lang);
        }
    }
    if found.is_empty() && walk_files(root).iter().any(|f| f.ends_with(".py")) {
        found.push("python");
    }
    found
}

/// Whether any `Makefile`, `makefile` or `GNUmakefile` in `root` defines
/// a target named `name` (a line starting with `name:`).
pub fn make_target(root: &Path, name: &str) -> bool {
    ["Makefile", "makefile", "GNUmakefile"].iter().any(|f| {
        read(root, f)
            .lines()
            .any(|l| l.starts_with(&format!("{name}:")))
    })
}

/// Whether the `Cargo.toml` in `dir` declares a Cargo workspace.
pub fn is_cargo_workspace(dir: &Path) -> bool {
    read(dir, "Cargo.toml").contains("[workspace]")
}

/// Whether `dir` is an Expo/EAS project (specs/qa-expo-eas.md, GH-133):
/// it holds `eas.json` together with an Expo app config — `app.json`,
/// or any file directly in `dir` whose name starts with `app.config.`
/// (for example `app.config.js`). Pure: it reads the directory and
/// writes nothing. The onboarding scan's `expo` stack stays `eas.json`
/// alone (specs/repo-onboarding-scan.md).
pub fn is_expo_eas(dir: &Path) -> bool {
    if !has(dir, "eas.json") {
        return false;
    }
    if has(dir, "app.json") {
        return true;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return false;
    };
    rd.filter_map(Result::ok)
        .any(|e| e.path().is_file() && e.file_name().to_string_lossy().starts_with("app.config."))
}

/// Whether `dir` is a PHP project (specs/qa-legacy-custom-stacks.md,
/// GH-135): it holds `composer.json`, `phpunit.xml` or
/// `phpunit.xml.dist`. Pure: it reads the directory and writes nothing.
/// The onboarding scan's `php` stack also counts `symfony.lock`
/// (specs/repo-onboarding-scan.md).
pub fn is_php(dir: &Path) -> bool {
    ["composer.json", "phpunit.xml", "phpunit.xml.dist"]
        .iter()
        .any(|m| has(dir, m))
}

fn defaults(lang: &str, root: &Path) -> (String, Commands) {
    let mut cmds = Commands::default();
    let tool = match lang {
        "rust" => {
            cmds.build = c(&["cargo", "build", "--all-targets", "-q"]);
            cmds.test = c(&["cargo", "test", "-q"]);
            let (rustfmt, clippy) = rust_markers(root);
            if clippy {
                cmds.lint = c(CLIPPY_CMD);
            } else if rustfmt {
                cmds.lint = c(&["cargo", "fmt", "--check"]);
            }
            "cargo"
        }
        "go" => {
            cmds.build = c(&["go", "build", "./..."]);
            cmds.test = c(&["go", "test", "./..."]);
            cmds.lint = if [".golangci.yml", ".golangci.yaml", ".golangci.toml"]
                .iter()
                .any(|f| has(root, f))
            {
                c(&["golangci-lint", "run"])
            } else {
                c(&["go", "vet", "./..."])
            };
            "go"
        }
        "node" => {
            let tool = if has(root, "pnpm-lock.yaml") {
                "pnpm"
            } else if has(root, "yarn.lock") {
                "yarn"
            } else {
                "npm"
            };
            let pkg: Value =
                serde_json::from_str(&read(root, "package.json")).unwrap_or(Value::Null);
            let script = |name: &str| pkg["scripts"][name].as_str().map(str::to_owned);
            let run = |name: &str| c(&[tool, "run", name]);
            if script("build").is_some() {
                cmds.build = run("build");
            }
            // npm's generated placeholder is not a test.
            if script("test").is_some_and(|s| !s.contains("no test specified")) {
                cmds.test = c(&[tool, "test"]);
            }
            if script("lint").is_some() {
                cmds.lint = run("lint");
            }
            tool
        }
        "python" => {
            cmds.build = c(&["python3", "-m", "compileall", "-q", "."]);
            let pytest = has(root, "pytest.ini")
                || has(root, "conftest.py")
                || has(root, "tests/conftest.py")
                || read(root, "tox.ini").contains("[pytest]")
                || ["pyproject.toml", "setup.cfg"].iter().any(|f| {
                    let t = read(root, f);
                    t.contains("[tool.pytest") || t.contains("[tool:pytest")
                });
            cmds.test = if pytest {
                c(&["python3", "-m", "pytest", "-q"])
            } else if has(root, "tests") {
                c(&[
                    "python3", "-m", "unittest", "discover", "-s", "tests", "-t", ".",
                ])
            } else {
                c(&["python3", "-m", "unittest", "discover", "-t", "."])
            };
            let pyproject = read(root, "pyproject.toml");
            let flake = read(root, "setup.cfg").contains("[flake8]")
                || read(root, "tox.ini").contains("[flake8]");
            if has(root, "ruff.toml") || has(root, ".ruff.toml") || pyproject.contains("[tool.ruff")
            {
                cmds.lint = c(&["ruff", "check", "."]);
            } else if has(root, ".flake8") || flake {
                cmds.lint = c(&["flake8"]);
            }
            "python"
        }
        "make" => {
            for (slot, name) in [
                (&mut cmds.build, "build"),
                (&mut cmds.test, "test"),
                (&mut cmds.lint, "lint"),
            ] {
                if make_target(root, name) {
                    *slot = c(&["make", name]);
                }
            }
            if cmds.build.is_none() && make_target(root, "all") {
                cmds.build = c(&["make", "all"]);
            }
            "make"
        }
        _ => "",
    };
    (tool.to_owned(), cmds)
}

/// `.fabricate/readiness.toml` in the repo: the same commands, set by the
/// repo itself. An unreadable file is reported in `notes` and read as
/// empty.
fn repo_file(root: &Path, notes: &mut Vec<String>) -> RepoFile {
    match fs::read_to_string(root.join(".fabricate/readiness.toml")) {
        Ok(t) => toml::from_str::<RepoFile>(&t).unwrap_or_else(|e| {
            notes.push(format!(".fabricate/readiness.toml is unreadable: {e}"));
            RepoFile::default()
        }),
        Err(_) => RepoFile::default(),
    }
}

/// The command precedence `detect` applies: a command in the factory
/// config beats one in the repo's `.fabricate/readiness.toml`, which
/// beats detection.
fn apply_precedence(cmds: &mut Commands, cfg: &ReadinessConfig, repo: &RepoFile) {
    let pick = |factory: &Cmd, repo: &Cmd, found: &mut Option<Cmd>| {
        if !factory.is_empty() {
            *found = Some(factory.clone());
        } else if !repo.is_empty() {
            *found = Some(repo.clone());
        }
    };
    pick(&cfg.build, &repo.build, &mut cmds.build);
    pick(&cfg.test, &repo.test, &mut cmds.test);
    pick(&cfg.lint, &repo.lint, &mut cmds.lint);
    cmds.smoke = if cfg.smoke.is_empty() {
        repo.smoke.clone()
    } else {
        cfg.smoke.clone()
    };
}

/// The commands for `lang` at `root` with the same precedence `detect`
/// uses — the factory config's commands, then the repo's
/// `.fabricate/readiness.toml`, then the language defaults — regardless
/// of which markers are present.
pub fn commands_for(lang: &str, root: &Path, cfg: &ReadinessConfig) -> Commands {
    let (_, mut cmds) = defaults(lang, root);
    let mut notes = Vec::new();
    let repo = repo_file(root, &mut notes);
    apply_precedence(&mut cmds, cfg, &repo);
    cmds
}

/// Detect the language, tool, tests and lint of the repo at `root`. A
/// command in the factory config beats one in the repo's
/// `.fabricate/readiness.toml`, which beats detection.
pub fn detect(root: &Path, cfg: &ReadinessConfig) -> Detected {
    let mut det = Detected::default();
    let found = markers(root);
    let primary = cfg
        .language
        .clone()
        .or_else(|| found.first().map(|s| (*s).to_owned()));
    det.also = found
        .iter()
        .filter(|l| Some(l.to_string()) != primary)
        .map(|s| (*s).to_owned())
        .collect();
    if let Some(lang) = &primary {
        let (tool, cmds) = defaults(lang, root);
        det.tool = tool;
        det.commands = cmds;
    }
    det.language = primary;
    let repo = repo_file(root, &mut det.notes);
    apply_precedence(&mut det.commands, cfg, &repo);
    det
}

/// Every file under `root` as a `/`-separated relative path, skipping
/// vendored and build directories.
fn walk_files(root: &Path) -> Vec<String> {
    fn go(base: &Path, dir: &Path, out: &mut Vec<String>) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd.filter_map(Result::ok) {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if p.is_dir() {
                if !IGNORED.contains(&name.as_str()) {
                    go(base, &p, out);
                }
            } else if let Ok(rel) = p.strip_prefix(base) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut out = Vec::new();
    go(root, root, &mut out);
    out.sort();
    out
}

// ---- the repo onboarding scan (specs/repo-onboarding-scan.md, GH-100)

/// One project directory of an onboarding scan: a directory that directly
/// holds at least one stack marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnboardingProject {
    /// `"."` for the repo root, otherwise the `/`-separated relative
    /// path.
    pub path: String,
    /// The stacks present directly in the directory, in the order
    /// `cargo`, `node`, `php`, `python`, `go`, `expo`, `make`.
    pub stacks: Vec<String>,
}

/// The onboarding scan of a repo: the project directories and their
/// stacks, and the existing CI and compose files. Everything is only
/// recorded: nothing is created, and no hosted CI workflow is ever
/// written.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OnboardingScan {
    /// The project directories, sorted by path.
    pub projects: Vec<OnboardingProject>,
    /// The existing CI files, repo-relative, sorted.
    pub ci_files: Vec<String>,
    /// The compose files, repo-relative, sorted.
    pub compose_files: Vec<String>,
}

/// Every directory under `root` as a `/`-separated relative path, `"."`
/// for the root itself, skipping the same directories `walk_files`
/// skips. Sorted by path.
fn walk_dirs(root: &Path) -> Vec<String> {
    fn go(base: &Path, dir: &Path, out: &mut Vec<String>) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd.filter_map(Result::ok) {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if p.is_dir() && !IGNORED.contains(&name.as_str()) {
                if let Ok(rel) = p.strip_prefix(base) {
                    out.push(rel.to_string_lossy().replace('\\', "/"));
                }
                go(base, &p, out);
            }
        }
    }
    let mut out = vec![".".to_owned()];
    go(root, root, &mut out);
    out.sort();
    out
}

/// The stacks present directly in `dir`, in the deterministic order
/// `cargo`, `node`, `php`, `python`, `go`, `expo`, `make`.
fn project_stacks(dir: &Path) -> Vec<&'static str> {
    let mut stacks = Vec::new();
    if has(dir, "Cargo.toml") {
        stacks.push("cargo");
    }
    if has(dir, "package.json") {
        stacks.push("node");
    }
    if [
        "composer.json",
        "phpunit.xml",
        "phpunit.xml.dist",
        "symfony.lock",
    ]
    .iter()
    .any(|m| has(dir, m))
    {
        stacks.push("php");
    }
    if [
        "pyproject.toml",
        "setup.py",
        "setup.cfg",
        "requirements.txt",
        "Pipfile",
    ]
    .iter()
    .any(|m| has(dir, m))
    {
        stacks.push("python");
    }
    if has(dir, "go.mod") {
        stacks.push("go");
    }
    // An Expo project is a Node project with an `eas.json`.
    if has(dir, "eas.json") {
        stacks.push("expo");
    }
    if ["Makefile", "makefile", "GNUmakefile"]
        .iter()
        .any(|m| has(dir, m))
    {
        stacks.push("make");
    }
    stacks
}

/// The known existing-CI files, probed directly at the repo root (the
/// dot-directories they live in are not walked for this).
const CI_FILES: &[&str] = &[
    "Jenkinsfile",
    ".gitlab-ci.yml",
    ".circleci/config.yml",
    "azure-pipelines.yml",
    "bitbucket-pipelines.yml",
    ".travis.yml",
];

/// The compose files, probed directly at the repo root.
const COMPOSE_FILES: &[&str] = &[
    "docker-compose.yml",
    "docker-compose.yaml",
    "compose.yml",
    "compose.yaml",
];

/// Scan the repo at `root` for the onboarding report: the project
/// directories (the root and the sub-directories that directly hold a
/// stack marker, skipping the directories `walk_files` skips) and their
/// stacks, the existing CI files (the known CI configs and the files
/// directly under `.github/workflows/`) and the compose files, all
/// recorded and sorted. Pure and deterministic: it reads the repo and
/// writes nothing.
pub fn scan_onboarding(root: &Path) -> OnboardingScan {
    let mut projects = Vec::new();
    for rel in walk_dirs(root) {
        let dir = if rel == "." {
            root.to_path_buf()
        } else {
            root.join(&rel)
        };
        let stacks = project_stacks(&dir);
        if !stacks.is_empty() {
            projects.push(OnboardingProject {
                path: rel,
                stacks: stacks.into_iter().map(|s| s.to_owned()).collect(),
            });
        }
    }
    let mut ci_files: Vec<String> = CI_FILES
        .iter()
        .filter(|f| root.join(**f).is_file())
        .map(|f| (*f).to_owned())
        .collect();
    let workflows = root.join(".github").join("workflows");
    if let Ok(rd) = fs::read_dir(&workflows) {
        for e in rd.filter_map(Result::ok) {
            let p = e.path();
            if p.is_file() {
                if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                    ci_files.push(format!(".github/workflows/{name}"));
                }
            }
        }
    }
    ci_files.sort();
    let mut compose_files: Vec<String> = COMPOSE_FILES
        .iter()
        .filter(|f| root.join(**f).is_file())
        .map(|f| (*f).to_owned())
        .collect();
    compose_files.sort();
    OnboardingScan {
        projects,
        ci_files,
        compose_files,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TestsFound {
    /// Test files (by convention) that hold at least one test.
    pub files: usize,
    /// Test functions, counted by the usual markers. Approximate.
    pub functions: usize,
}

fn is_test_fn(line: &str) -> bool {
    let l = line.trim_start();
    l.starts_with("def test")
        || l.starts_with("async def test")
        || l.starts_with("#[test]")
        || l.starts_with("#[tokio::test")
        || l.starts_with("func Test")
        || l.starts_with("it(")
        || l.starts_with("test(")
}

/// Find the existing tests: files by the same convention the spec lint
/// uses, and test functions by their markers (Rust's inline `#[test]`s
/// count too).
pub fn find_tests(root: &Path) -> TestsFound {
    let mut t = TestsFound::default();
    for rel in walk_files(root) {
        let ext = rel.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
        if !crate::spec::CODE_EXTS.contains(&ext) {
            continue;
        }
        let Ok(text) = fs::read_to_string(root.join(&rel)) else {
            continue;
        };
        let n = text.lines().filter(|l| is_test_fn(l)).count();
        t.functions += n;
        if n > 0 && is_test_path(&rel) {
            t.files += 1;
        }
    }
    t
}

// ---- the report ----------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Ready,
    NotReady,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    /// `build`, `test`, `lint`, `smoke:<n>` or `probe:<file>`. For a probe,
    /// `ok` means the breakage was caught.
    pub name: String,
    pub command: Cmd,
    pub ok: bool,
    pub ms: u64,
    /// The end of the output of a failed step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Benchmarks {
    pub build_ms: Option<u64>,
    pub test_ms: Option<u64>,
    pub lint_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Probe {
    pub file: String,
    /// The tests failed when this file was emptied.
    pub caught: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Tdd {
    pub has_tests: bool,
    /// The test command ran green on the unbroken code.
    pub runs: bool,
    pub probes: Vec<Probe>,
    pub sampled: usize,
    pub caught: usize,
    pub required_percent: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub repo: String,
    pub event_id: String,
    pub head: Option<String>,
    /// `existing`, or `scaffold` for a repo Fabricate just laid out.
    pub origin: String,
    pub language: Option<String>,
    pub also: Vec<String>,
    pub tool: String,
    pub commands: Commands,
    pub tests: TestsFound,
    pub steps: Vec<Step>,
    pub benchmarks: Benchmarks,
    pub tdd: Tdd,
    pub verdict: Verdict,
    /// Why it is not ready. Empty when it is.
    pub reasons: Vec<String>,
    /// Gaps that do not block.
    pub notes: Vec<String>,
}

/// `<owner>-<name>`: the key of a repo's readiness record.
pub fn slug(cfg: &Config) -> String {
    cfg.repo
        .as_ref()
        .map(|r| format!("{}-{}", r.owner, r.name))
        .unwrap_or_else(|| "repo".into())
}

fn git(cfg: &Config, dir: &Path, args: &[&str]) -> (bool, String) {
    match Command::new(cfg.tools.git())
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
    {
        Ok(o) => {
            let mut s = String::from_utf8_lossy(&o.stdout).into_owned();
            if !o.status.success() {
                s.push_str(&String::from_utf8_lossy(&o.stderr));
            }
            (o.status.success(), s.trim().to_owned())
        }
        Err(e) => (false, format!("cannot run git: {e}")),
    }
}

/// A scratch directory that is removed when it goes out of scope.
struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Audit<'a> {
    cfg: &'a Config,
    tree: &'a Path,
    report: Report,
}

impl Audit<'_> {
    fn step(&mut self, name: &str, cmd: &Cmd) -> (bool, u64) {
        let ((ok, out), ms) = measure(|| run_cmd(cmd, self.tree, "", &[]));
        self.report.steps.push(Step {
            name: name.to_owned(),
            command: cmd.clone(),
            ok,
            ms,
            tail: (!ok).then(|| tail_of(&out)),
        });
        (ok, ms)
    }
    fn reason(&mut self, r: impl Into<String>) {
        self.report.reasons.push(r.into());
    }
    fn note(&mut self, n: impl Into<String>) {
        self.report.notes.push(n.into());
    }
    fn last_tail(&self) -> String {
        self.report
            .steps
            .last()
            .and_then(|s| s.tail.clone())
            .unwrap_or_default()
    }
}

/// Audit the configured repo. The checkout is only read; everything runs in
/// a throwaway copy of HEAD under `state/readiness/work/`. `Err` means the
/// request cannot be worked at all (no `[repo]`); anything wrong with the
/// repo is a `not_ready` report.
pub fn audit(cfg: &Config, origin: &str, event_id: &str) -> Result<Report, String> {
    let repo = cfg
        .repo
        .as_ref()
        .ok_or("no [repo] is configured to audit")?;
    let rc = &cfg.readiness;
    let mut report = Report {
        repo: slug(cfg),
        event_id: event_id.to_owned(),
        head: None,
        origin: origin.to_owned(),
        language: None,
        also: Vec::new(),
        tool: String::new(),
        commands: Commands::default(),
        tests: TestsFound::default(),
        steps: Vec::new(),
        benchmarks: Benchmarks::default(),
        tdd: Tdd {
            required_percent: rc.min_caught_percent(),
            ..Tdd::default()
        },
        verdict: Verdict::NotReady,
        reasons: Vec::new(),
        notes: Vec::new(),
    };
    let finish = |mut r: Report| {
        r.verdict = if r.reasons.is_empty() {
            Verdict::Ready
        } else {
            Verdict::NotReady
        };
        Ok(r)
    };
    let Some(co) = repo.checkout.as_deref() else {
        report
            .reasons
            .push("no `repo.checkout` is configured".into());
        return finish(report);
    };
    if !co.is_dir() {
        report
            .reasons
            .push(format!("the checkout {} does not exist", co.display()));
        return finish(report);
    }
    let top = git(cfg, co, &["rev-parse", "--show-toplevel"]);
    let is_root = top.0 && fs::canonicalize(&top.1).ok() == fs::canonicalize(co).ok();
    if !is_root {
        report
            .reasons
            .push(format!("{} is not a git repository", co.display()));
        return finish(report);
    }
    let head = git(cfg, co, &["rev-parse", "--verify", "HEAD"]);
    if !head.0 {
        report
            .reasons
            .push("the repository has no commits to audit".into());
        return finish(report);
    }
    report.head = Some(head.1);
    if !git(cfg, co, &["status", "--porcelain"]).1.is_empty() {
        report
            .notes
            .push("uncommitted changes in the checkout are not audited: this is HEAD".into());
    }

    // The throwaway copy of HEAD.
    let work = cfg
        .factory
        .state_root
        .join("state")
        .join("readiness")
        .join("work")
        .join(event_id);
    let scratch = Scratch(work.clone());
    let tree = work.join("tree");
    fs::create_dir_all(&tree).map_err(|e| e.to_string())?;
    let tar = work.join("head.tar");
    let tar_arg = tar.to_string_lossy().into_owned();
    let (ok, out) = git(
        cfg,
        co,
        &["archive", "--format=tar", "-o", &tar_arg, "HEAD"],
    );
    let extracted = ok
        && Command::new("tar")
            .arg("-xf")
            .arg(&tar)
            .arg("-C")
            .arg(&tree)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
    if !extracted {
        report
            .reasons
            .push(format!("cannot copy HEAD for the audit: {out}"));
        return finish(report);
    }

    let det = detect(&tree, rc);
    report.language = det.language.clone();
    report.also = det.also.clone();
    report.tool = det.tool.clone();
    report.commands = det.commands.clone();
    report.notes.extend(det.notes.clone());
    report.tests = find_tests(&tree);

    let mut a = Audit {
        cfg,
        tree: &tree,
        report,
    };
    let _ = a.cfg;
    audit_tree(&mut a, rc);
    drop(scratch);
    finish(a.report)
}

fn audit_tree(a: &mut Audit, rc: &ReadinessConfig) {
    let cmds = a.report.commands.clone();
    let Some(test) = cmds.test.clone() else {
        a.reason(
            "no test command: the language is not recognised or has no test script; \
             set [readiness] test or .fabricate/readiness.toml",
        );
        return;
    };
    a.report.tdd.has_tests = a.report.tests.functions > 0;
    if !a.report.tdd.has_tests {
        a.reason("no tests found in the repo (nothing to run, nothing to protect the code)");
        return;
    }
    if let Some(build) = &cmds.build {
        let (ok, ms) = a.step("build", build);
        a.report.benchmarks.build_ms = Some(ms);
        if !ok {
            let t = a.last_tail();
            a.reason(format!("build fails: {}", t.trim()));
            return;
        }
    } else {
        a.note("no build command: nothing was built before the tests");
    }
    let (ok, ms) = a.step("test", &test);
    a.report.benchmarks.test_ms = Some(ms);
    if !ok {
        let t = a.last_tail();
        a.reason(format!("tests fail on the unbroken code: {}", t.trim()));
    } else {
        a.report.tdd.runs = true;
    }
    match &cmds.lint {
        Some(lint) => {
            let (ok, ms) = a.step("lint", lint);
            a.report.benchmarks.lint_ms = Some(ms);
            if !ok {
                let t = a.last_tail();
                if rc.require_lint() {
                    a.reason(format!("lint fails: {}", t.trim()));
                } else {
                    a.note(format!("lint fails: {}", t.trim()));
                }
            }
        }
        None if rc.require_lint() => a.reason(
            "no lint command found: the coder's end-of-task hook needs one \
             (set [readiness] lint or .fabricate/readiness.toml)",
        ),
        None => a.note("no lint command found (not required)"),
    }
    for (i, smoke) in cmds.smoke.iter().enumerate() {
        let name = format!("smoke:{}", i + 1);
        let (ok, _) = a.step(&name, smoke);
        if !ok {
            let t = a.last_tail();
            a.reason(format!(
                "smoke command {} fails: {}",
                smoke.join(" "),
                t.trim()
            ));
        }
    }
    if a.report.tdd.runs {
        tdd_probes(a, rc, &test);
    }
}

/// Empty a few source files, one at a time, and see whether the tests
/// notice. Compiled languages fail to build with a file emptied, so there a
/// catch means the file is part of what the tests run, not that an
/// assertion covers it: the audit says what it measured and no more.
fn tdd_probes(a: &mut Audit, rc: &ReadinessConfig, test: &Cmd) {
    let mut files: Vec<(u64, String)> = walk_files(a.tree)
        .into_iter()
        .filter(|f| is_code_path(f))
        .filter(|f| !NOT_PROBED.contains(&f.rsplit('/').next().unwrap_or("")))
        .filter(|f| !NOT_PROBED_DIRS.contains(&f.split('/').next().unwrap_or("")))
        .filter_map(|f| {
            let len = fs::metadata(a.tree.join(&f)).ok()?.len();
            (len > 0).then_some((len, f))
        })
        .collect();
    files.sort_by(|x, y| y.0.cmp(&x.0).then(x.1.cmp(&y.1)));
    files.truncate(rc.max_probes());
    if files.is_empty() {
        a.note("no source files to probe: the TDD audit could not check that tests fail when code breaks");
        return;
    }
    for (_, rel) in files {
        let path = a.tree.join(&rel);
        let Ok(original) = fs::read(&path) else {
            continue;
        };
        if fs::write(&path, b"").is_err() {
            continue;
        }
        let name = format!("probe:{rel}");
        let ((ok, _), ms) = measure(|| run_cmd(test, a.tree, "", &[]));
        let _ = fs::write(&path, original);
        let caught = !ok;
        a.report.steps.push(Step {
            name,
            command: test.clone(),
            ok: caught,
            ms,
            tail: None,
        });
        a.report.tdd.probes.push(Probe { file: rel, caught });
    }
    let sampled = a.report.tdd.probes.len();
    let caught = a.report.tdd.probes.iter().filter(|p| p.caught).count();
    a.report.tdd.sampled = sampled;
    a.report.tdd.caught = caught;
    let missed: Vec<String> = a
        .report
        .tdd
        .probes
        .iter()
        .filter(|p| !p.caught)
        .map(|p| p.file.clone())
        .collect();
    let need = rc.min_caught_percent() as usize;
    if sampled > 0 && caught * 100 < need * sampled {
        a.reason(format!(
            "tests do not catch broken code: {caught} of {sampled} probed files noticed \
             (need {need}%); the tests stay green with these emptied: {}",
            missed.join(", ")
        ));
    } else if !missed.is_empty() {
        a.note(format!(
            "tests stay green when these are emptied, so they are not exercised: {}",
            missed.join(", ")
        ));
    }
}

// ---- state and autonomy -------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub event_id: String,
    pub head: Option<String>,
    pub verdict: Verdict,
    pub reasons: Vec<String>,
}

/// `state/readiness/<owner>-<name>.json`: the latest report, and every
/// audit's verdict before it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadinessRecord {
    pub repo: String,
    pub latest: Report,
    pub history: Vec<HistoryEntry>,
}

fn dir(state_root: &Path) -> PathBuf {
    state_root.join("state").join("readiness")
}

/// Lock-free reads of the readiness records.
pub struct ReadinessReader {
    dir: PathBuf,
}

impl ReadinessReader {
    pub fn new(state_root: &Path) -> Self {
        ReadinessReader {
            dir: dir(state_root),
        }
    }
    pub fn get(&self, slug: &str) -> std::io::Result<Option<ReadinessRecord>> {
        match fs::read_to_string(self.dir.join(format!("{slug}.json"))) {
            Ok(t) => serde_json::from_str(&t)
                .map(Some)
                .map_err(std::io::Error::other),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
    pub fn list(&self) -> std::io::Result<Vec<ReadinessRecord>> {
        let mut out = Vec::new();
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Ok(out);
        };
        for e in entries.filter_map(Result::ok) {
            let name = e.file_name().to_string_lossy().into_owned();
            if let Some(s) = name.strip_suffix(".json") {
                if !s.starts_with('.') {
                    out.extend(self.get(s)?);
                }
            }
        }
        out.sort_by(|a, b| a.repo.cmp(&b.repo));
        Ok(out)
    }
}

fn record(cfg: &Config, report: &Report) -> Result<(), String> {
    let d = dir(&cfg.factory.state_root);
    let mut rec = ReadinessReader::new(&cfg.factory.state_root)
        .get(&report.repo)
        .map_err(|e| e.to_string())?
        .map(|mut r| {
            r.latest = report.clone();
            r
        })
        .unwrap_or(ReadinessRecord {
            repo: report.repo.clone(),
            latest: report.clone(),
            history: Vec::new(),
        });
    rec.history.push(HistoryEntry {
        event_id: report.event_id.clone(),
        head: report.head.clone(),
        verdict: report.verdict,
        reasons: report.reasons.clone(),
    });
    write_json_atomic(&d.join(format!("{}.json", report.repo)), &rec).map_err(|e| e.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Autonomy {
    /// `[readiness] require_ready = false`: no gate.
    NotRequired,
    On,
    Off {
        reason: String,
    },
}

/// Whether the coder and merge stages may run: only once the last audit of
/// the repo was ready (unless the gate is switched off).
pub fn autonomy(cfg: &Config) -> Autonomy {
    let ready = readiness_gate(cfg);
    if matches!(ready, Autonomy::Off { .. }) || !cfg.wizard.require_verified() {
        return ready;
    }
    // `[wizard] require_verified`: the hardware wizard must also have passed.
    match crate::wizard::WizardReader::new(&cfg.factory.state_root).get() {
        Ok(Some(rec)) if rec.latest.verdict == crate::wizard::Verdict::Pass => ready,
        Ok(Some(rec)) => Autonomy::Off {
            reason: format!(
                "the last hardware wizard report failed: {}",
                rec.latest.reasons.join("; ")
            ),
        },
        Ok(None) => Autonomy::Off {
            reason: "the hardware wizard has not verified this machine (emit `wizard.requested`)"
                .into(),
        },
        Err(e) => Autonomy::Off {
            reason: format!("the hardware wizard report is unreadable: {e}"),
        },
    }
}

fn readiness_gate(cfg: &Config) -> Autonomy {
    if !cfg.readiness.require_ready() {
        return Autonomy::NotRequired;
    }
    let slug = slug(cfg);
    match ReadinessReader::new(&cfg.factory.state_root).get(&slug) {
        Ok(Some(rec)) if rec.latest.verdict == Verdict::Ready => Autonomy::On,
        Ok(Some(rec)) => Autonomy::Off {
            reason: format!(
                "the last readiness audit ({}) was not ready: {}",
                rec.latest
                    .head
                    .as_deref()
                    .map(|h| &h[..h.len().min(8)])
                    .unwrap_or("no head"),
                rec.latest.reasons.join("; ")
            ),
        },
        Ok(None) => Autonomy::Off {
            reason: "no readiness audit has been run for this repo (emit `repo.audit`, or \
                     `repo.scaffold` for a new one)"
                .into(),
        },
        Err(e) => Autonomy::Off {
            reason: format!("the readiness record is unreadable: {e}"),
        },
    }
}

/// The readiness stage: `repo.scaffold` lays out a new repo; anything else
/// (`repo.audit`, `repo.scaffolded`) audits it.
pub fn run(cfg: &Config, job: &Event) -> Result<(&'static str, Value), String> {
    if job.kind == "repo.scaffold" {
        return crate::scaffold::scaffold(cfg, job);
    }
    let d = dir(&cfg.factory.state_root);
    fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    // One audit of a repo at a time; the OS drops the lock if a worker dies.
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(d.join(format!(".{}.lock", slug(cfg))))
        .map_err(|e| e.to_string())?;
    lock.lock().map_err(|e| e.to_string())?;
    let origin = if job.kind == "repo.scaffolded" {
        "scaffold"
    } else {
        "existing"
    };
    let report = audit(cfg, origin, &job.id)?;
    record(cfg, &report)?;
    let kind = match report.verdict {
        Verdict::Ready => "repo.ready",
        Verdict::NotReady => "repo.not_ready",
    };
    let mut payload = serde_json::to_value(&report).map_err(|e| e.to_string())?;
    payload["report"] = json!(d.join(format!("{}.json", report.repo)));
    Ok((kind, payload))
}
