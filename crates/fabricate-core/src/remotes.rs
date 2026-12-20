//! Remote profiles (s48a): the user-level registry of remote Fabricate
//! daemons, stored in `remotes.toml` beside `projects.toml`. Secrets are
//! by reference only: an entry names the environment variable that holds
//! the bearer token (`token_env`), and the token value itself never lands
//! on disk (docs/RULES.md §8). Edits go through the shared
//! `atomic::lock_for_edit` + `atomic::write_bytes_atomic` pipeline. No
//! timers, no threads, no polling.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::atomic;

/// One listed remote: its name, the base URL of its control API, and the
/// name of the environment variable that holds its bearer token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteEntry {
    pub name: String,
    pub url: String,
    pub token_env: String,
}

/// The `remotes.toml` file: the listed remotes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotesFile {
    #[serde(default)]
    pub remotes: Vec<RemoteEntry>,
}

/// The remote name rule: 1-64 characters of `[A-Za-z0-9_-]`, and not
/// `local` (case-insensitive), which is reserved for the local daemon.
pub fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("must not be empty".to_owned());
    }
    if name.len() > 64 {
        return Err("must be at most 64 characters".to_owned());
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("must be ASCII letters, digits, '-' or '_'".to_owned());
    }
    if name.eq_ignore_ascii_case("local") {
        return Err("`local` is reserved for the local daemon".to_owned());
    }
    Ok(())
}

/// The remote URL rule: `http://` or `https://`, a non-empty host after
/// the scheme, and no whitespace or control characters. The returned
/// value is normalized by stripping trailing `/`.
pub fn validate_url(url: &str) -> Result<String, String> {
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("must not contain whitespace or control characters".to_owned());
    }
    let rest = match url.strip_prefix("http://") {
        Some(r) => r,
        None => match url.strip_prefix("https://") {
            Some(r) => r,
            None => {
                return Err("must start with http:// or https://".to_owned());
            }
        },
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() {
        return Err("must name a host after the scheme".to_owned());
    }
    let mut out = url.to_owned();
    while out.ends_with('/') {
        out.pop();
    }
    Ok(out)
}

/// The `token_env` rule: a valid environment variable name — starts with
/// an ASCII letter or `_`, the rest ASCII alphanumeric or `_`. This
/// rejects literal secrets (spaces, colons, dashes, dots, slashes) by
/// construction: only a variable name is accepted.
pub fn validate_token_env(env_name: &str) -> Result<(), String> {
    let mut chars = env_name.chars();
    let Some(first) = chars.next() else {
        return Err("must not be empty".to_owned());
    };
    if !first.is_ascii_alphabetic() && first != '_' {
        return Err("must start with an ASCII letter or '_'".to_owned());
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err("must be ASCII letters, digits or '_'".to_owned());
    }
    Ok(())
}

/// Where `remotes.toml` lives for a registry at `registry`: the same
/// directory, the file name `remotes.toml`.
pub fn remotes_path_for_registry(registry: &Path) -> PathBuf {
    registry.with_file_name("remotes.toml")
}

/// `remotes.toml` beside the registry from the real environment
/// (`FABRICATE_PROJECTS`, else the XDG/HOME default).
pub fn remotes_path_from_env() -> Result<PathBuf, String> {
    Ok(remotes_path_for_registry(
        &crate::projects::registry_path_from_env()?,
    ))
}

/// Load `remotes.toml` at `path`: a missing file is an empty list; an
/// unreadable or invalid file is an error naming the path.
fn load_file(path: &Path) -> Result<RemotesFile, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(RemotesFile::default()),
        Err(e) => return Err(format!("cannot read remotes {}: {e}", path.display())),
    };
    toml::from_str(&text).map_err(|e| format!("{}: invalid remotes file: {e}", path.display()))
}

/// The listed remotes at `path`; a missing file is an empty list.
pub fn list_remotes(path: &Path) -> Result<Vec<RemoteEntry>, String> {
    Ok(load_file(path)?.remotes)
}

/// The remote named `name` at `path`; an error when it is not listed.
pub fn get_remote(path: &Path, name: &str) -> Result<RemoteEntry, String> {
    list_remotes(path)?
        .into_iter()
        .find(|e| e.name == name)
        .ok_or_else(|| format!("unknown remote {name}"))
}

/// Add a remote to `remotes.toml` at `path`: the name, URL and `token_env`
/// are validated, a duplicate name is refused, and the write goes through
/// the shared atomic lock/write pipeline. The new text is re-parsed before
/// it is written, so the file never no longer loads.
pub fn add_remote(
    path: &Path,
    name: &str,
    url: &str,
    token_env: &str,
) -> Result<RemoteEntry, String> {
    validate_name(name).map_err(|e| format!("remote `{name}` has an invalid name: {e}"))?;
    let url = validate_url(url).map_err(|e| format!("remote `{name}` has an invalid url: {e}"))?;
    validate_token_env(token_env)
        .map_err(|e| format!("remote `{name}` has an invalid token_env: {e}"))?;
    let entry = RemoteEntry {
        name: name.to_owned(),
        url,
        token_env: token_env.to_owned(),
    };
    let _lock = atomic::lock_for_edit(path)
        .map_err(|e| format!("cannot lock remotes {}: {e}", path.display()))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let mut file = load_file(path)?;
    if file.remotes.iter().any(|r| r.name == entry.name) {
        return Err(format!("remote {name} already exists"));
    }
    file.remotes.push(entry.clone());
    write_file(path, &file)?;
    Ok(entry)
}

/// Remove the remote named `name` from `remotes.toml` at `path`, through
/// the shared atomic lock/write pipeline; an error when it is not listed.
pub fn remove_remote(path: &Path, name: &str) -> Result<RemoteEntry, String> {
    let _lock = atomic::lock_for_edit(path)
        .map_err(|e| format!("cannot lock remotes {}: {e}", path.display()))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let mut file = load_file(path)?;
    let pos = file
        .remotes
        .iter()
        .position(|r| r.name == name)
        .ok_or_else(|| format!("unknown remote {name}"))?;
    let removed = file.remotes.remove(pos);
    write_file(path, &file)?;
    Ok(removed)
}

/// Serialize `file` to TOML, verify it round-trips back to the same
/// entries, and write it atomically.
fn write_file(path: &Path, file: &RemotesFile) -> Result<(), String> {
    let text = toml::to_string_pretty(file)
        .map_err(|e| format!("cannot serialize remotes {}: {e}", path.display()))?;
    let round: RemotesFile =
        toml::from_str(&text).map_err(|e| format!("remotes would no longer load: {e}"))?;
    if round.remotes != file.remotes {
        return Err("remotes would no longer load: the round-trip changed the entries".to_owned());
    }
    atomic::write_bytes_atomic(path, text.as_bytes())
        .map_err(|e| format!("cannot write remotes {}: {e}", path.display()))
}

/// The bearer token of `entry`: the value of the environment variable
/// named by `entry.token_env`. An unset or empty variable is an error that
/// names the variable, never the value.
pub fn resolve_token(entry: &RemoteEntry) -> Result<String, String> {
    let token = std::env::var(&entry.token_env).map_err(|_| {
        format!(
            "the environment variable {} named by remote {} is not set",
            entry.token_env, entry.name
        )
    })?;
    if token.is_empty() {
        return Err(format!(
            "the environment variable {} named by remote {} is empty",
            entry.token_env, entry.name
        ));
    }
    Ok(token)
}
