//! `fabricate.toml`: one config file for the factory (docs/PLAN.md §3.1).

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::probe::BackendPreference;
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
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub factory: FactoryConfig,
    #[serde(default)]
    pub repo: Option<RepoConfig>,
    #[serde(default)]
    pub lanes: Vec<LaneConfig>,
    #[serde(default)]
    pub routes: Vec<RouteConfig>,
    #[serde(default)]
    pub secrets: BTreeMap<String, SecretRef>,
    #[serde(default)]
    pub worktrees: WorktreesConfig,
    #[serde(default)]
    pub tools: ToolsConfig,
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
}

impl ToolsConfig {
    pub fn git(&self) -> &str {
        self.git.as_deref().unwrap_or("git")
    }
    pub fn coworktree(&self) -> &str {
        self.coworktree.as_deref().unwrap_or("git-coworktree")
    }
    pub fn cp(&self) -> &str {
        self.cp.as_deref().unwrap_or("cp")
    }
}

/// One lane per scarce resource (a coder slot, CI, a merge train).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaneConfig {
    pub name: String,
    pub slots: u32,
}

/// `kind` is an exact event kind (`spec.saved`) or a prefix glob (`ci.*`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteConfig {
    pub kind: String,
    pub lane: String,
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
        Self::from_toml_str(&text)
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
        Ok(())
    }
}
