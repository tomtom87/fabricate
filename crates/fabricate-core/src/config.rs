//! `fabricate.toml`: one config file for the factory (docs/PLAN.md §3.1).

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use serde::Deserialize;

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
