//! `fabricate.toml`: one config file for the factory (docs/PLAN.md §3.1).

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::probe::BackendPreference;
use crate::qa::QaConfig;
use crate::secrets::SecretRef;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read config {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid fabricate.toml: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("lane `{0}` is declared more than once")]
    DuplicateLane(String),
    #[error("lane `{0}` must have at least one slot")]
    ZeroSlots(String),
    #[error("route `{route}` targets unknown lane `{lane}`")]
    UnknownLane { route: String, lane: String },
    #[error("`{field}` names secret `{name}`, which is not declared under [secrets]")]
    UnknownSecret { field: String, name: String },
    #[error("`[deploy] timeout_secs` must be at least 1")]
    ZeroDeployTimeout,
    #[error("{0}")]
    Qa(String),
    #[error("{0}")]
    Plugin(String),
    #[error("remote principal `{0}` must have a `name` or an `id`")]
    RemotePrincipalNoIdentity(String),
    #[error("remote principal `{0}` must have a `token` or a `token_env`")]
    RemotePrincipalNoToken(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The path `load` was given, as given; `None` from `from_toml_str`.
    /// Provenance, not configuration: never (de)serialized.
    #[serde(skip)]
    pub source_path: Option<PathBuf>,
    pub factory: FactoryConfig,
    #[serde(default)]
    pub repo: Option<RepoConfig>,
    #[serde(default)]
    pub lanes: Vec<LaneConfig>,
    #[serde(default)]
    pub routes: Vec<RouteConfig>,
    #[serde(default)]
    pub plugins: Vec<PluginConfig>,
    #[serde(default)]
    pub secrets: BTreeMap<String, SecretRef>,
    #[serde(default)]
    pub worktrees: WorktreesConfig,
    #[serde(default)]
    pub tools: ToolsConfig,
    #[serde(default)]
    pub specs: SpecsConfig,
    #[serde(default)]
    pub grill: GrillConfig,
    #[serde(default)]
    pub coder: CoderConfig,
    #[serde(default)]
    pub planner: PlannerConfig,
    #[serde(default)]
    pub plan_writer: PlanWriterConfig,
    #[serde(default)]
    pub hooks: HooksConfig,
    #[serde(default)]
    pub merge: MergeConfig,
    #[serde(default)]
    pub ci: CiConfig,
    #[serde(default)]
    pub deploy: DeployConfig,
    #[serde(default)]
    pub qa: QaConfig,
    #[serde(default)]
    pub readiness: ReadinessConfig,
    #[serde(default)]
    pub wizard: WizardConfig,
    #[serde(default)]
    pub gates: GatesConfig,
    #[serde(default)]
    pub system1: System1Config,
    #[serde(default)]
    pub plant_manager: PlantManagerConfig,
    #[serde(default)]
    pub watchdog: WatchdogConfig,
    #[serde(default)]
    pub webhook: WebhookConfig,
    #[serde(default)]
    pub backlog: BacklogConfig,
    #[serde(default)]
    pub remote: RemoteConfig,
}

/// A remote principal's role (GH-147): cumulative tiers, the top named
/// `super-admin` (never any other name). An unknown role is a serde
/// parse error, i.e. a config error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RemoteRole {
    Viewer,
    Agent,
    Operator,
    SuperAdmin,
}

/// One `[[remote.principals]]` entry: who it is (a `name` or an `id`),
/// how it authenticates (an inline `token` or a `token_env` naming an
/// env var), its role, and an optional per-project scope (absent means
/// every project).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemotePrincipal {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub token_env: Option<String>,
    pub role: RemoteRole,
    #[serde(default)]
    pub projects: Vec<String>,
}

/// The optional `[remote]` section: the principals the remote API
/// authenticates beside the legacy single token, plus the server knobs
/// of the documented table (docs/plans/v0.3-land-and-qa.md): stored,
/// not enforced yet.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteConfig {
    #[serde(default)]
    pub principals: Vec<RemotePrincipal>,
    /// The bind address the control API listens on.
    #[serde(default)]
    pub bind: Option<String>,
    /// Whether the SSE stream endpoint is enabled.
    #[serde(default)]
    pub sse_enabled: Option<bool>,
    /// The maximum number of concurrent SSE stream clients.
    #[serde(default)]
    pub max_stream_clients: Option<u64>,
    /// Whether the health endpoint is enabled.
    #[serde(default)]
    pub healthz_enabled: Option<bool>,
    /// Whether the metrics endpoint is enabled.
    #[serde(default)]
    pub metrics_enabled: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactoryConfig {
    pub name: String,
    /// Root of the on-disk state contract (`inbox/`, `state/`, ...).
    pub state_root: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepoConfig {
    pub forge: String,
    pub owner: String,
    pub name: String,
    /// Local clone that ticket worktrees are made from. Relative paths are
    /// relative to the config file.
    #[serde(default)]
    pub checkout: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorktreeBackend {
    /// git-coworktree when this machine can use it, plain otherwise.
    #[default]
    Auto,
    /// Always plain `git worktree add`.
    Plain,
}

impl From<WorktreeBackend> for BackendPreference {
    fn from(b: WorktreeBackend) -> Self {
        match b {
            WorktreeBackend::Auto => BackendPreference::Auto,
            WorktreeBackend::Plain => BackendPreference::Plain,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreesConfig {
    /// Where ticket worktrees live. Default: `<state_root>/worktrees`.
    #[serde(default)]
    pub root: Option<PathBuf>,
    #[serde(default)]
    pub backend: WorktreeBackend,
}

/// Programs Fabricate runs. Each is a name looked up on `PATH` or a path.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolsConfig {
    git: Option<String>,
    coworktree: Option<String>,
    cp: Option<String>,
    gh: Option<String>,
    nvidia_smi: Option<String>,
    lspci: Option<String>,
    system_profiler: Option<String>,
}

impl ToolsConfig {
    /// A tool given as a relative path (it has a `/`) is relative to
    /// `base`; a bare name is left for `PATH`.
    fn resolve(&mut self, base: &Path) {
        for t in [
            &mut self.git,
            &mut self.coworktree,
            &mut self.cp,
            &mut self.gh,
            &mut self.nvidia_smi,
            &mut self.lspci,
            &mut self.system_profiler,
        ]
        .into_iter()
        .flatten()
        {
            if t.contains('/') && Path::new(t.as_str()).is_relative() {
                *t = base.join(t.as_str()).to_string_lossy().into_owned();
            }
        }
    }
    pub fn git(&self) -> &str {
        self.git.as_deref().unwrap_or("git")
    }
    pub fn coworktree(&self) -> &str {
        self.coworktree.as_deref().unwrap_or("git-coworktree")
    }
    pub fn cp(&self) -> &str {
        self.cp.as_deref().unwrap_or("cp")
    }
    /// The GitHub CLI, used by the GitHub forge adapter.
    pub fn gh(&self) -> &str {
        self.gh.as_deref().unwrap_or("gh")
    }
    /// GPU detection (the hardware wizard): NVIDIA first, then PCI, then
    /// macOS.
    pub fn nvidia_smi(&self) -> &str {
        self.nvidia_smi.as_deref().unwrap_or("nvidia-smi")
    }
    pub fn lspci(&self) -> &str {
        self.lspci.as_deref().unwrap_or("lspci")
    }
    pub fn system_profiler(&self) -> &str {
        self.system_profiler.as_deref().unwrap_or("system_profiler")
    }
}

/// One lane per scarce resource (a coder slot, CI, a merge train).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaneConfig {
    pub name: String,
    pub slots: u32,
    /// A built-in stage the factory runs when a job on this lane is
    /// claimed. Without one, a job waits for an outside worker (M6).
    #[serde(default)]
    pub stage: Option<Stage>,
}

/// Built-in stages (docs/specs.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Stage {
    /// `forge.issue.opened` -> fetch the issue from the forge into
    /// `<state_root>/issues/<number>.md`, open its ticket with
    /// `ticket.opened` and announce `issue.fetched` for the planner lane;
    /// an issue for another repo, or one already fetched (a manual
    /// `fabricated issue` or an earlier delivery), is `issue.skipped`
    /// without a forge call or a second ticket.
    IssueSource,
    /// `issue.fetched` -> plan the issue into a spec with the `[planner]
    /// command`, lint it against the `[specs] limits` and save a clean one
    /// to the checkout -> `spec.saved` or `spec.escalated` when every
    /// attempt failed the lint.
    Planner,
    /// `spec.saved` -> lint the spec -> `spec.linted` or `spec.rejected`.
    SpecLint,
    /// `spec.linted` -> write a plan from the spec with the `[plan_writer]
    /// command` and save a clean one to the checkout -> `plan.saved` or
    /// `plan.write.escalated` when every attempt failed the checks.
    PlanWriter,
    /// `plan.saved` -> grill the plan -> `plan.approved`, `plan.revise`,
    /// `plan.escalated`, `plan.oversized`, `plan.blocked` or
    /// `plan.reviewer.failed`.
    Grill,
    /// `plan.approved` (and `code.failed`, `code.rejected`) -> code the
    /// ticket in its worktree, test first -> `code.done`, `code.failed`,
    /// `code.escalated` or `code.blocked`.
    Code,
    /// `code.done` -> merge hooks: re-run the end-of-task hooks, commit the
    /// spec's files on the ticket's branch, push it, open a pull request ->
    /// `pr.opened` or `pr.updated`; `code.rejected` (back to the coder) or
    /// `merge.failed` when it cannot.
    Merge,
    /// `repo.audit` / `repo.scaffolded` -> audit the repo (build, tests,
    /// lint, smoke, benchmarks, TDD audit) -> `repo.ready` or
    /// `repo.not_ready`; `repo.scaffold` -> lay out a new repo ->
    /// `repo.scaffolded`. Autonomy (the code and merge stages) stays off
    /// until the last audit is ready.
    Readiness,
    /// `wizard.requested` -> measure the machine (CPU, RAM, disk, GPU),
    /// assign a tier, write it to `state/machine.json` -> `wizard.profiled`;
    /// `wizard.profiled` -> flow check and canary -> `wizard.verified`
    /// (pass or fail).
    Wizard,
    /// `code.done`, `pr.opened`, `pr.updated` or `gate.requested` -> run the
    /// configured gate checks in the ticket's worktree -> `gate.passed`,
    /// `gate.failed`, `gate.held`, `gate.escalated` or `gate.blocked`;
    /// `gate.resolve` -> release or fail a held change.
    Gate,
    /// `recipe.requested` -> check a recipe's pins, run its benchmark and
    /// canary, write a sealed result report -> `recipe.passed` or
    /// `recipe.failed`.
    Recipe,
    /// `pr.opened`, `pr.updated`, `gate.held`, `gate.escalated`,
    /// `plan.escalated`, `code.escalated` or `pm.review.request` -> write a
    /// review packet and a briefing to `state/plant-manager/<ticket>/` ->
    /// `pm.review.requested`. The decision comes from the operator
    /// (`fabricated pm decide`), never from a CLI Fabricate runs.
    PlantManager,
    /// `pr.opened`, `pr.updated` or `ci.requested` -> read the pull request
    /// head's CI status through `Forge::ci_status` -> `ci.pending`,
    /// `ci.passed` or `ci.failed` (a refused read is `ci.failed` with
    /// `refused: true`); off by default, and a disabled stage makes no forge
    /// call and announces nothing.
    Ci,
    /// `pm.approved` -> queue the approved pull request in
    /// `state/merge-train/queue.json` and merge the head of the queue when
    /// `[merge] auto_merge` is on -> `merge.train.queued`, `pr.merged` or
    /// `merge.train.failed`. After a merge, the optional `[deploy]` hook
    /// runs in the checkout -> `deploy.done` or `deploy.failed` (written
    /// to the inbox directly, before the train advances).
    MergeTrain,
    /// `backlog.check` -> list the repo's open issues through
    /// `Forge::list_issues`, order them by `[backlog] order`, skip the
    /// issues already taken, and pick the first left -> emit
    /// `forge.issue.opened` for it to the inbox and announce
    /// `backlog.picked` with its `number` and `title`; `backlog.empty`
    /// when nothing is left, `backlog.disabled` when `[backlog] enabled`
    /// is false (the default: no forge call, nothing emitted), and a forge
    /// refusal or failure fails the job with the scrubbed reason.
    Backlog,
    /// `land.requested` claimed on a lane with `stage = "qa"` -> read the
    /// queued record named by the event's `request_id` from
    /// `<state_root>/state/qa/<request_id>.json` and announce
    /// `land.queued` for it. It reads the state root, not the repo
    /// checkout; a missing, invalid or path-traversal `request_id` fails
    /// the job with that error, and the record is not rewritten and no CI
    /// runs in this slice (the scheduler is L5b).
    Qa,
}

/// Where specs and plans live in the repo, and the spec size limits.
/// Defaults are the measured limits in docs/RULES.md §5; see
/// [`crate::spec::Limits`] for the data.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpecsConfig {
    #[serde(default)]
    pub dir: Option<PathBuf>,
    #[serde(default)]
    pub plans_dir: Option<PathBuf>,
    #[serde(default)]
    pub max_code_files: Option<usize>,
    #[serde(default)]
    pub max_listed_files: Option<usize>,
    #[serde(default)]
    pub max_wiring_code_files: Option<usize>,
    #[serde(default)]
    pub max_wiring_listed_files: Option<usize>,
}

impl SpecsConfig {
    /// Specs directory, relative to the repo checkout. Default `specs`.
    pub fn dir(&self) -> PathBuf {
        self.dir.clone().unwrap_or_else(|| "specs".into())
    }
    /// Plans directory, relative to the repo checkout. Default `plans`.
    pub fn plans_dir(&self) -> PathBuf {
        self.plans_dir.clone().unwrap_or_else(|| "plans".into())
    }
    pub fn limits(&self) -> crate::spec::Limits {
        let d = crate::spec::Limits::default();
        crate::spec::Limits {
            max_code_files: self.max_code_files.unwrap_or(d.max_code_files),
            max_listed_files: self.max_listed_files.unwrap_or(d.max_listed_files),
            max_wiring_code_files: self
                .max_wiring_code_files
                .unwrap_or(d.max_wiring_code_files),
            max_wiring_listed_files: self
                .max_wiring_listed_files
                .unwrap_or(d.max_wiring_listed_files),
        }
    }
}

/// The plan grill: a fresh reviewer process per round.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrillConfig {
    /// The reviewer command and its arguments. It reads the prompt on
    /// stdin, runs in the repo checkout, and prints
    /// `{"pass": bool, "objections": [..]}`.
    #[serde(default)]
    pub reviewer: Vec<String>,
    /// Who the reviewer is. A plan whose `Author:` is the same is refused:
    /// the grill needs fresh eyes.
    #[serde(default)]
    pub reviewer_name: Option<String>,
    /// Failed rounds before the plan escalates. Default 2.
    #[serde(default)]
    pub max_rounds: Option<u32>,
    /// Estimated prompt size above which a plan is reported oversized and
    /// not sent. Default 150,000 tokens: on Thicket, runs whose prompt grew
    /// past about 150k tokens passed 36% of the time (n=47), against 71–90%
    /// below it, and half of them ended at the tool limit (RULES.md §5).
    #[serde(default)]
    pub max_prompt_tokens: Option<u64>,
}

impl GrillConfig {
    pub fn max_rounds(&self) -> u32 {
        self.max_rounds.unwrap_or(2).max(1)
    }
    pub fn max_prompt_tokens(&self) -> u64 {
        self.max_prompt_tokens.unwrap_or(150_000)
    }
}

/// `kind` is an exact event kind (`spec.saved`) or a prefix glob (`ci.*`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteConfig {
    pub kind: String,
    pub lane: String,
}

/// One plugin or source in the registry (s27): where it comes from and
/// what it is. Recorded in `fabricate.toml` only: nothing is installed,
/// downloaded, executed or contacted.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginConfig {
    pub name: String,
    pub kind: String,
    pub source: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

impl Config {
    pub fn from_toml_str(s: &str) -> Result<Self, ConfigError> {
        let cfg: Config = toml::from_str(s)?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let mut cfg = Self::from_toml_str(&text)?;
        cfg.source_path = Some(path.to_path_buf());
        Ok(cfg)
    }

    /// `load`, then `resolve_paths` against the config file's own
    /// directory: the way the daemon and a hot reload read
    /// `fabricate.toml`, so a config named by a relative path (or by
    /// default, as ./fabricate.toml) gives absolute state, checkout and
    /// worktree paths.
    pub fn load_resolved(path: &Path) -> Result<Self, ConfigError> {
        let mut cfg = Self::load(path)?;
        let abs = std::path::absolute(path).map_err(|source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let base = abs.parent().unwrap_or(Path::new("/"));
        cfg.resolve_paths(base);
        Ok(cfg)
    }

    /// The path `load` was given, or an error when the config came from
    /// text with no path.
    pub fn source_file(&self) -> Result<&Path, String> {
        self.source_path
            .as_deref()
            .ok_or_else(|| "config file path unknown".to_owned())
    }

    /// Where ticket worktrees go: `worktrees.root`, or `<state_root>/worktrees`.
    pub fn worktrees_root(&self) -> PathBuf {
        self.worktrees
            .root
            .clone()
            .unwrap_or_else(|| self.factory.state_root.join("worktrees"))
    }

    /// Make relative paths (state root, checkout, worktrees root) relative
    /// to `base`, normally the directory holding `fabricate.toml`.
    pub fn resolve_paths(&mut self, base: &Path) {
        let abs = |p: &mut PathBuf| {
            if p.is_relative() {
                *p = base.join(&*p);
            }
        };
        abs(&mut self.factory.state_root);
        if let Some(c) = self.repo.as_mut().and_then(|r| r.checkout.as_mut()) {
            abs(c);
        }
        if let Some(r) = self.worktrees.root.as_mut() {
            abs(r);
        }
        if let Some(t) = self.plant_manager.template.as_mut() {
            abs(t);
        }
        self.tools.resolve(base);
        // A reviewer, coder, planner, plan writer or deploy hook given as a
        // relative path (not a bare name on PATH).
        for cmd in [
            self.grill.reviewer.first_mut(),
            self.coder.command.first_mut(),
            self.planner.command.first_mut(),
            self.plan_writer.command.first_mut(),
            self.deploy.command.first_mut(),
        ]
        .into_iter()
        .flatten()
        {
            if cmd.contains('/') && Path::new(cmd.as_str()).is_relative() {
                *cmd = base.join(cmd.as_str()).to_string_lossy().into_owned();
            }
        }
    }

    fn validate(&self) -> Result<(), ConfigError> {
        let mut seen = HashSet::new();
        for lane in &self.lanes {
            if !seen.insert(lane.name.as_str()) {
                return Err(ConfigError::DuplicateLane(lane.name.clone()));
            }
            if lane.slots == 0 {
                return Err(ConfigError::ZeroSlots(lane.name.clone()));
            }
        }
        for route in &self.routes {
            if !seen.contains(route.lane.as_str()) {
                return Err(ConfigError::UnknownLane {
                    route: route.kind.clone(),
                    lane: route.lane.clone(),
                });
            }
        }
        if let Some(name) = &self.merge.token {
            if !self.secrets.contains_key(name) {
                return Err(ConfigError::UnknownSecret {
                    field: "merge.token".into(),
                    name: name.clone(),
                });
            }
        }
        if self.deploy.timeout_secs == Some(0) {
            return Err(ConfigError::ZeroDeployTimeout);
        }
        crate::plugins::validate_plugins(&self.plugins).map_err(ConfigError::Plugin)?;
        crate::qa::validate_config(self).map_err(ConfigError::Qa)?;
        for (i, p) in self.remote.principals.iter().enumerate() {
            let label = p
                .name
                .clone()
                .or_else(|| p.id.clone())
                .unwrap_or_else(|| format!("#{i}"));
            if p.name.is_none() && p.id.is_none() {
                return Err(ConfigError::RemotePrincipalNoIdentity(label));
            }
            if p.token.is_none() && p.token_env.is_none() {
                return Err(ConfigError::RemotePrincipalNoToken(label));
            }
        }
        Ok(())
    }
}

/// The coder harness (docs/coder.md). The coder is any CLI: Fabricate
/// binds to no vendor.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoderConfig {
    /// The coder command and its arguments. It runs in the ticket's
    /// worktree, reads the brief on stdin, and is told the phase (`test`,
    /// then `code`) in `FABRICATE_PHASE`.
    #[serde(default)]
    pub command: Vec<String>,
    /// Runs one acceptance test in the worktree; exit 0 is a pass.
    /// `{file}`, `{test}` and `{stem}` are filled in from the spec's
    /// `Acceptance: file::test`. Example: `["cargo", "test", "--test",
    /// "{stem}", "{test}"]`.
    #[serde(default)]
    pub test: Vec<String>,
    /// Failed or rejected attempts before the ticket escalates for re-spec.
    /// Default 2, the same budget as the grill.
    #[serde(default)]
    pub max_attempts: Option<u32>,
}

impl CoderConfig {
    pub fn max_attempts(&self) -> u32 {
        self.max_attempts.unwrap_or(2).max(1)
    }
}

/// The spec planner (docs/specs.md): the command that turns an issue into
/// a spec. It is any CLI: Fabricate binds to no vendor.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerConfig {
    /// The planner command and its arguments. It runs in the repo
    /// checkout, reads the prompt on stdin, prints a spec as markdown on
    /// stdout, and is told it is the planner in `FABRICATE_PLANNER`.
    #[serde(default)]
    pub command: Vec<String>,
    /// Failed attempts before the planner escalates with its findings.
    /// Default 2, the same budget as the grill and the coder.
    #[serde(default)]
    pub max_attempts: Option<u32>,
}

impl PlannerConfig {
    pub fn max_attempts(&self) -> u32 {
        self.max_attempts.unwrap_or(2).max(1)
    }
}

/// The plan writer (docs/specs.md): the command that turns a linted spec
/// into a plan. It is any CLI: Fabricate binds to no vendor.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanWriterConfig {
    /// The plan writer command and its arguments. It runs in the repo
    /// checkout, reads the prompt on stdin, prints a plan as markdown on
    /// stdout, and is told it is the plan writer in `FABRICATE_PLAN_WRITER`.
    #[serde(default)]
    pub command: Vec<String>,
    /// Failed attempts before the plan writer escalates with its findings.
    /// Default 2, the same budget as the planner, the grill and the coder.
    #[serde(default)]
    pub max_attempts: Option<u32>,
    /// Who the plan is by. It must not be the `[grill] reviewer_name`: the
    /// grill needs fresh eyes. Default `plan-writer`.
    #[serde(default)]
    pub author: Option<String>,
}

impl PlanWriterConfig {
    pub fn max_attempts(&self) -> u32 {
        self.max_attempts.unwrap_or(2).max(1)
    }
    pub fn author(&self) -> &str {
        self.author.as_deref().unwrap_or("plan-writer")
    }
}

/// Commands run in the ticket's worktree around the coder. Each is a
/// command and its arguments.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HooksConfig {
    /// Before the coder starts. Their output is appended to the brief.
    #[serde(default)]
    pub briefing: Vec<Vec<String>>,
    /// After the coder finishes: fast local checks (lint, format). All must
    /// exit 0; then the acceptance test must pass (the TDD hook).
    #[serde(default)]
    pub end_of_task: Vec<Vec<String>>,
}

/// How the forge merges a pull request (docs/merge.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MergeMethod {
    /// The default: rebase the pull request's commits onto the base branch.
    #[default]
    Rebase,
    /// A merge commit.
    Merge,
}

/// Merge hooks (docs/merge.md): where the ticket's branch is pushed and how
/// the pull request is opened.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeConfig {
    /// Git remote the branch is pushed to. Default `origin`.
    #[serde(default)]
    pub remote: Option<String>,
    /// Branch the pull request targets. Default `main`.
    #[serde(default)]
    pub base: Option<String>,
    /// Name of a `[secrets.*]` entry holding the forge token (by reference:
    /// an env var or a file). Without it the forge CLI uses its own login.
    #[serde(default)]
    pub token: Option<String>,
    /// Author and committer for the ticket's commits. Default: git's own
    /// configured identity.
    #[serde(default)]
    pub author_name: Option<String>,
    #[serde(default)]
    pub author_email: Option<String>,
    /// Once a pull request is approved and its checks pass, merge it
    /// without waiting for a person. Default true; false keeps the manual
    /// behaviour.
    #[serde(default)]
    pub auto_merge: Option<bool>,
    /// How the forge merges: `rebase` (default) or `merge`.
    #[serde(default)]
    pub method: Option<MergeMethod>,
}

impl MergeConfig {
    pub fn remote(&self) -> &str {
        self.remote.as_deref().unwrap_or("origin")
    }
    pub fn base(&self) -> &str {
        self.base.as_deref().unwrap_or("main")
    }
    /// `[merge] auto_merge`: default true.
    pub fn auto_merge(&self) -> bool {
        self.auto_merge.unwrap_or(true)
    }
    /// `[merge] method`: default rebase.
    pub fn method(&self) -> MergeMethod {
        self.method.unwrap_or_default()
    }
}

/// The `ci` stage (docs/ci-module.md): a lane that reads a pull request
/// head's CI status through the forge and announces one `ci.*` event.
/// Off by default: a disabled stage makes no forge call and announces
/// nothing.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CiConfig {
    #[serde(default)]
    pub enabled: bool,
    /// Check names that must be present with outcome `passed`, matched
    /// exactly, before a `Passed` fold announces `ci.passed`. Default
    /// empty: with no required checks the fold announces as before. A
    /// required check that is missing, or present but not `passed`,
    /// announces `ci.pending` instead, re-read on the next `ci.requested`
    /// or `pr.updated`.
    #[serde(default)]
    pub required: Vec<String>,
}

/// The order of the backlog feed's candidates (the `backlog` stage).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BacklogOrder {
    /// Lowest created time first.
    #[default]
    Oldest,
    /// Highest created time first.
    Newest,
    /// Issues with a milestone first, by milestone due date; issues
    /// without a due date after those with one, then issues without a
    /// milestone; ties by oldest first.
    Milestone,
}

/// The backlog feed (the `backlog` stage): which open issues are
/// candidates and in what order. Off by default: the feeder is off
/// unless turned on.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BacklogConfig {
    /// The feeder is off unless turned on. Default false.
    #[serde(default)]
    pub enabled: bool,
    /// Only open issues carrying this label are candidates; none means
    /// every open issue.
    #[serde(default)]
    pub label: Option<String>,
    /// The order of the candidates. Default `oldest`.
    #[serde(default)]
    pub order: BacklogOrder,
}

impl BacklogConfig {
    /// `[backlog] enabled`: default false, the feeder is off unless
    /// turned on.
    pub fn enabled(&self) -> bool {
        self.enabled
    }
    /// `[backlog] label`: only open issues carrying it are candidates;
    /// `None` means every open issue.
    pub fn label(&self) -> Option<&str> {
        self.label.as_deref()
    }
    /// `[backlog] order`: default `oldest`.
    pub fn order(&self) -> BacklogOrder {
        self.order
    }
}

/// The merge-train's post-merge deploy hook (docs/merge.md): an optional
/// command the train runs in the `[repo]` checkout after it merges a head.
/// Off by default: an empty `command` runs nothing, records nothing and
/// announces no `deploy.*` event.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeployConfig {
    /// The hook command and its arguments, run as argv (never through a
    /// shell). Empty (the default): no hook.
    #[serde(default)]
    pub command: Vec<String>,
    /// Seconds the hook may run before it is killed. Default 600; 0 is
    /// refused.
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    /// The named deploy destinations the hook targets, each with the
    /// adapter that deploys to it.
    #[serde(default)]
    pub targets: Vec<DeployTarget>,
}

impl DeployConfig {
    /// `[deploy] timeout_secs`: default 600.
    pub fn timeout_secs(&self) -> u64 {
        self.timeout_secs.unwrap_or(600)
    }
}

/// The adapter that deploys to a `[[deploy.targets]]` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeployTargetAdapter {
    /// A command run on the factory host. The default.
    #[default]
    Local,
    /// An EAS build.
    EasBuild,
    /// An EAS update.
    EasUpdate,
}

/// One `[[deploy.targets]]` entry: a named deploy destination and the
/// adapter that deploys to it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeployTarget {
    /// Non-empty; unique within `[[deploy.targets]]`.
    pub name: String,
    /// The adapter that deploys to it. Default `local`.
    #[serde(default)]
    pub adapter: DeployTargetAdapter,
    /// `local`: the deploy command and its arguments.
    #[serde(default)]
    pub command: Vec<String>,
    /// `eas-build` / `eas-update`: the destination URL.
    #[serde(default)]
    pub url: Option<String>,
    /// Commands that must exit 0 after the deploy.
    #[serde(default)]
    pub verify: Vec<String>,
    /// Promote the deploy automatically. Default false.
    #[serde(default)]
    pub auto_promote: bool,
    /// Commands run when the deploy must be rolled back.
    #[serde(default)]
    pub rollback: Vec<String>,
}

/// The repo readiness gate (docs/readiness.md). Every command is a program
/// and its arguments, run in a throwaway copy of the repo's HEAD. A command
/// set here beats one in the repo's `.fabricate/readiness.toml`, which beats
/// detection.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadinessConfig {
    /// Autonomy (coding and merging) waits for a ready audit. Default true.
    #[serde(default)]
    pub require_ready: Option<bool>,
    /// A missing or failing lint blocks readiness. Default true: the
    /// coder's end-of-task hook needs one.
    #[serde(default)]
    pub require_lint: Option<bool>,
    /// Name the language instead of detecting it.
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub build: Vec<String>,
    #[serde(default)]
    pub test: Vec<String>,
    #[serde(default)]
    pub lint: Vec<String>,
    /// Extra commands that must exit 0 after the build, for example the app
    /// started with `--help`.
    #[serde(default)]
    pub smoke: Vec<Vec<String>>,
    /// Source files the TDD audit breaks to see whether the tests notice.
    /// Default 3, the largest ones.
    #[serde(default)]
    pub max_probes: Option<usize>,
    /// Share of probed files whose breakage the tests must catch. Default
    /// 50. A Fabricate default, not a measured limit (RULES.md §5 measures
    /// spec size only).
    #[serde(default)]
    pub min_caught_percent: Option<u32>,
}

impl ReadinessConfig {
    pub fn require_ready(&self) -> bool {
        self.require_ready.unwrap_or(true)
    }
    pub fn require_lint(&self) -> bool {
        self.require_lint.unwrap_or(true)
    }
    pub fn max_probes(&self) -> usize {
        self.max_probes.unwrap_or(3)
    }
    pub fn min_caught_percent(&self) -> u32 {
        self.min_caught_percent.unwrap_or(50).min(100)
    }
}

/// The hardware wizard (docs/wizard.md). Every number here is a Fabricate
/// default for how much work the benchmarks do, not a measured limit; the
/// work is a fixed amount, timed with a stopwatch, never waited on.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WizardConfig {
    /// Millions of integer operations per CPU thread. Default 200.
    #[serde(default)]
    pub cpu_work_millions: Option<u64>,
    /// Size of the buffer copied for the RAM benchmark. Default 256 MiB.
    #[serde(default)]
    pub ram_buffer_mb: Option<u64>,
    /// File size written and read back for the disk benchmark. Default
    /// 256 MiB.
    #[serde(default)]
    pub disk_bench_mb: Option<u64>,
    /// Small files created, read and removed for the metadata benchmark.
    /// Default 2000.
    #[serde(default)]
    pub small_files: Option<u64>,
    /// How many times the built-in flow check repeats. Default 5.
    #[serde(default)]
    pub flow_runs: Option<u32>,
    /// Run the canary: a scratch ticket through the real worktree backend,
    /// coder harness and merge hooks, with a dry-run forge. Default true.
    #[serde(default)]
    pub canary: Option<bool>,
    /// Extra flow scenarios to run, each a program and its arguments, for
    /// example `["cargo", "test", "-p", "fabricate-daemon", "--test",
    /// "flow_tickets"]` in a source checkout. Run in `flow_dir`.
    #[serde(default)]
    pub flow_commands: Vec<Vec<String>>,
    /// Where `flow_commands` run. Default the current directory.
    #[serde(default)]
    pub flow_dir: Option<PathBuf>,
    /// Autonomy (coding and merging) also waits for a passing wizard report.
    /// Default false: the wizard advises, it does not gate, unless asked.
    #[serde(default)]
    pub require_verified: Option<bool>,
}

impl WizardConfig {
    pub fn cpu_work_millions(&self) -> u64 {
        self.cpu_work_millions.unwrap_or(200).max(1)
    }
    pub fn ram_buffer_mb(&self) -> u64 {
        self.ram_buffer_mb.unwrap_or(256).max(1)
    }
    pub fn disk_bench_mb(&self) -> u64 {
        self.disk_bench_mb.unwrap_or(256).max(1)
    }
    pub fn small_files(&self) -> u64 {
        self.small_files.unwrap_or(2000).max(1)
    }
    pub fn flow_runs(&self) -> u32 {
        self.flow_runs.unwrap_or(5).max(1)
    }
    pub fn canary(&self) -> bool {
        self.canary.unwrap_or(true)
    }
    pub fn require_verified(&self) -> bool {
        self.require_verified.unwrap_or(false)
    }
}

/// Gates (docs/gates.md): the checks a change must pass, in order. Without
/// any listed, the gate runs `acceptance`, `spec-conformance` and
/// `blast-radius`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GatesConfig {
    #[serde(default)]
    pub checks: Vec<GateCheck>,
    /// Failed gate runs of one ticket (same spec) before it escalates for
    /// re-spec instead of going back again. Default 2, the grill's and the
    /// coder's budget.
    #[serde(default)]
    pub max_failures: Option<u32>,
    /// The branch changes are measured against. Default `[merge] base`.
    #[serde(default)]
    pub base: Option<String>,
}

impl GatesConfig {
    pub fn max_failures(&self) -> u32 {
        self.max_failures.unwrap_or(2).max(1)
    }
    /// The checks to run: the configured ones, or the defaults.
    pub fn checks(&self) -> Vec<GateCheck> {
        if !self.checks.is_empty() {
            return self.checks.clone();
        }
        [
            GateKind::Acceptance,
            GateKind::SpecConformance,
            GateKind::BlastRadius,
        ]
        .into_iter()
        .map(|kind| GateCheck {
            kind,
            ..GateCheck::default()
        })
        .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum GateKind {
    /// A command run in the worktree (tests, lint); exit 0 passes.
    #[default]
    Command,
    /// The spec's acceptance test, through `[coder] test`.
    Acceptance,
    /// Every changed file is listed in the spec, and its tests exist.
    SpecConformance,
    /// How much the change touches: files, code files, denied paths.
    BlastRadius,
    /// Coverage of the changed code files, from an LCOV report. Fail-closed.
    Coverage,
    /// Ask the System 1 adapter (`[system1]`).
    System1,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateCheck {
    /// Shown in the report. Default: the kind.
    #[serde(default)]
    pub name: Option<String>,
    pub kind: GateKind,
    /// `command` and `coverage`: the program and its arguments.
    #[serde(default)]
    pub command: Vec<String>,
    /// `coverage`: the LCOV file the command writes, relative to the worktree.
    #[serde(default)]
    pub report: Option<String>,
    /// `coverage`: lines of each changed code file that must be covered.
    /// Default 50, a Fabricate default, not measured.
    #[serde(default)]
    pub min_percent: Option<u32>,
    /// `blast-radius`: changed files, default 7 (RULES.md §5, measured).
    #[serde(default)]
    pub max_files: Option<usize>,
    /// `blast-radius`: changed non-test code files, default 2 (RULES.md §5,
    /// measured).
    #[serde(default)]
    pub max_code_files: Option<usize>,
    /// `blast-radius`: path prefixes a change may not touch.
    #[serde(default)]
    pub deny: Vec<String>,
}

impl GateCheck {
    pub fn name(&self) -> String {
        self.name.clone().unwrap_or_else(|| {
            serde_json::to_value(self.kind)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default()
        })
    }
    pub fn min_percent(&self) -> u32 {
        self.min_percent.unwrap_or(50).min(100)
    }
    pub fn max_files(&self) -> usize {
        self.max_files.unwrap_or(7)
    }
    pub fn max_code_files(&self) -> usize {
        self.max_code_files.unwrap_or(2)
    }
}

/// System 1 (docs/system1.md): the fast local classifier or decision engine
/// Settings for `fabricated watchdog` (docs/watchdog.md), the outside check
/// an external health check runs. Nothing in the factory core reads this.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WatchdogConfig {
    /// Flag a work order that has been active longer than this many seconds
    /// (a hung build or reviewer). Default 7200; 0 turns the check off.
    #[serde(default)]
    pub max_active_secs: Option<u64>,
    /// Flag a lane whose oldest pending order has waited longer than this
    /// many seconds with no worker running for it. Default 300; 0 turns the
    /// check off.
    #[serde(default)]
    pub pending_grace_secs: Option<u64>,
}

impl WatchdogConfig {
    pub fn pending_grace_secs(&self) -> u64 {
        self.pending_grace_secs.unwrap_or(300)
    }
    pub fn max_active_secs(&self) -> u64 {
        self.max_active_secs.unwrap_or(7200)
    }
}

/// The Plant Manager (docs/plant-manager.md): review packets and the
/// briefing the operator hands to their own CLI.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlantManagerConfig {
    /// A briefing template of your own (`{{placeholders}}`, see
    /// `fabricated pm template`). Default: the built-in one.
    #[serde(default)]
    pub template: Option<PathBuf>,
    /// Post the decision as a comment on the ticket's pull request (or,
    /// with no pull request, its issue) when `fabricated pm decide` records
    /// it. Default false: the decision is recorded and announced, and
    /// nothing is posted.
    #[serde(default)]
    pub post_decisions: bool,
}

/// the `system1` gate check asks. Adapter only; no model is bundled.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct System1Config {
    /// `rules` (default, built in) or `command` (a local engine).
    #[serde(default)]
    pub adapter: Option<String>,
    /// `command`: the engine, a program and its arguments. It reads one
    /// question as JSON on stdin and prints a decision as JSON.
    #[serde(default)]
    pub command: Vec<String>,
    /// `rules`: path prefixes whose changes are held for a person.
    #[serde(default)]
    pub hold_paths: Vec<String>,
    /// `rules`: changes bigger than this many lines (added plus removed)
    /// are held. Default 400, a Fabricate default, not measured.
    #[serde(default)]
    pub hold_over_lines: Option<u64>,
    /// What an engine error does to the check: `hold` (default) or `fail`.
    /// Never pass: the gate is fail-closed.
    #[serde(default)]
    pub on_error: Option<String>,
}

impl System1Config {
    pub fn adapter(&self) -> &str {
        self.adapter.as_deref().unwrap_or("rules")
    }
    pub fn hold_over_lines(&self) -> u64 {
        self.hold_over_lines.unwrap_or(400)
    }
    pub fn on_error_fails(&self) -> bool {
        self.on_error.as_deref() == Some("fail")
    }
}

/// The forge webhook listener (`fabricated webhook`): where a signed
/// delivery is POSTed and which secret verifies it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebhookConfig {
    /// The address to listen on. Default `127.0.0.1:8787`. Loopback only:
    /// put a reverse proxy in front for anything else.
    #[serde(default)]
    pub listen: Option<String>,
    /// Name of a `[secrets.*]` entry holding the delivery signing secret.
    /// Required: without it `fabricated webhook` is an error.
    #[serde(default)]
    pub secret: Option<String>,
    /// The path a delivery is POSTed to. Default `/webhook`.
    #[serde(default)]
    pub path: Option<String>,
    /// How long an accepted connection may stall before it is closed, in
    /// milliseconds. Default 30000; 0 is refused at startup.
    #[serde(default)]
    pub read_timeout_ms: Option<u64>,
    /// How many delivery records the seen store keeps: the most recent are
    /// retained, the oldest are pruned. Default 1000; 0 is refused at
    /// startup.
    #[serde(default)]
    pub seen_limit: Option<usize>,
}

impl WebhookConfig {
    pub fn listen(&self) -> &str {
        self.listen.as_deref().unwrap_or("127.0.0.1:8787")
    }
    pub fn path(&self) -> &str {
        self.path.as_deref().unwrap_or("/webhook")
    }
    /// The read timeout for accepted connections. Default
    /// [`crate::webhook_server::DEFAULT_READ_TIMEOUT`].
    pub fn read_timeout(&self) -> std::time::Duration {
        match self.read_timeout_ms {
            Some(ms) => std::time::Duration::new(ms / 1000, (ms % 1000) as u32 * 1_000_000),
            None => crate::webhook_server::DEFAULT_READ_TIMEOUT,
        }
    }
    /// The seen store limit: the most delivery records kept. Default
    /// [`crate::webhook_server::DEFAULT_SEEN_LIMIT`].
    pub fn seen_limit(&self) -> usize {
        self.seen_limit
            .unwrap_or(crate::webhook_server::DEFAULT_SEEN_LIMIT)
    }
}
