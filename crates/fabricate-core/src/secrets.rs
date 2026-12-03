//! Secrets are named by reference (an env var or a file path) and resolved
//! at runtime. Values never live in `fabricate.toml` (docs/RULES.md §8).

use serde::Deserialize;

/// Where a secret comes from. Exactly one source per secret.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum SecretRef {
    Env { env: String },
    File { file: std::path::PathBuf },
}
