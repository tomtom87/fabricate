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

/// How a remote authenticates to its control API. `bearer` sends the
/// token as `Authorization: Bearer <token>`; `basic` sends
/// `Authorization: Basic <base64(user:password)>`; `none` sends no
/// `Authorization` header at all.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuthMode {
    #[default]
    Bearer,
    Basic,
    None,
}

/// One listed remote: its name, the base URL of its control API, its
/// auth mode, and the names of the environment variables that hold its
/// credentials (`token_env` for the bearer token or the basic password,
/// `basic_user_env` for the basic user). The values never land on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteEntry {
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub token_env: String,
    #[serde(default)]
    pub auth_mode: AuthMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basic_user_env: Option<String>,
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

/// The remote URL rule: `http://` or `https://`, a valid authority (see
/// [`validate_authority`]), and no whitespace or control characters. The
/// returned value is normalized by stripping trailing `/`.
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
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    validate_authority(authority)?;
    let mut out = url.to_owned();
    while out.ends_with('/') {
        out.pop();
    }
    Ok(out)
}

/// The port rule: ASCII digits only, in the range 1..=65535.
pub fn validate_port(port: &str) -> Result<(), String> {
    if port.is_empty() {
        return Err("the port must not be empty".to_owned());
    }
    if !port.bytes().all(|b| b.is_ascii_digit()) {
        return Err("the port must be numeric".to_owned());
    }
    let n: u32 = port
        .parse()
        .map_err(|_| "the port must be numeric".to_owned())?;
    if n == 0 || n > 65535 {
        return Err("the port must be between 1 and 65535".to_owned());
    }
    Ok(())
}

/// The authority rule: a non-empty host, optionally followed by `:port`
/// (see [`validate_port`]). Bracketed IPv6 (`[::1]:8080`) is supported;
/// an unterminated bracket, an empty host, an unbracketed host containing
/// `:`, and a missing, non-numeric or out-of-range port are all rejected.
pub fn validate_authority(authority: &str) -> Result<(), String> {
    if authority.is_empty() {
        return Err("must name a host after the scheme".to_owned());
    }
    if let Some(inner) = authority.strip_prefix('[') {
        let (host, rest) = inner
            .split_once(']')
            .ok_or_else(|| "the [ipv6] host is not terminated with ']'".to_owned())?;
        if host.is_empty() {
            return Err("must name a host after the scheme".to_owned());
        }
        match rest.strip_prefix(':') {
            Some(port) => validate_port(port)?,
            None if rest.is_empty() => {}
            None => {
                return Err("a port after ']' must be written as ':port'".to_owned());
            }
        }
        return Ok(());
    }
    if let Some((host, port)) = authority.rsplit_once(':') {
        if host.is_empty() {
            return Err("must name a host after the scheme".to_owned());
        }
        if host.contains(':') {
            return Err("an unbracketed host must not contain ':'".to_owned());
        }
        validate_port(port)?;
    }
    Ok(())
}

/// Split a validated authority into `(host, port)`: the port defaults to
/// `"80"`. Supports `host:port` and bracketed IPv6 (`[::1]:8080`).
pub fn split_authority(authority: &str) -> (String, String) {
    if let Some(inner) = authority.strip_prefix('[') {
        if let Some((host, rest)) = inner.split_once(']') {
            let port = rest
                .strip_prefix(':')
                .filter(|p| !p.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| "80".to_owned());
            return (host.to_owned(), port);
        }
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
            (host.to_owned(), port.to_owned())
        }
        _ => (authority.to_owned(), "80".to_owned()),
    }
}

/// Whether `url` points at a destination that stays on the operator's
/// own network: `localhost`, `127.x.x.x`, `::1`, RFC1918 (`10.x`,
/// `172.16-31.x`, `192.168.x`), Tailscale CGNAT (`100.64-127.x`), or a
/// `.local`/`.ts.net` hostname. The GUI uses this to flag a remote as a
/// `private_route`.
pub fn is_private_url(url: &str) -> bool {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let (host, _port) = split_authority(authority);
    let host = host.to_ascii_lowercase();
    if host == "localhost" || host == "::1" {
        return true;
    }
    if host.ends_with(".local") || host.ends_with(".ts.net") {
        return true;
    }
    is_private_ipv4(&host)
}

/// The private-IPv4 rule over four dotted octets: loopback `127.x`,
/// RFC1918 `10.x` / `172.16-31.x` / `192.168.x`, and Tailscale CGNAT
/// `100.64-127.x`. Anything that is not four octets of 0-255 is public.
fn is_private_ipv4(host: &str) -> bool {
    let octets: Vec<u32> = match host
        .split('.')
        .filter(|s| !s.is_empty() && s.len() <= 3 && s.bytes().all(|b| b.is_ascii_digit()))
        .map(str::parse::<u32>)
        .collect::<Result<Vec<_>, _>>()
    {
        Ok(v) if v.len() == 4 => v,
        _ => return false,
    };
    let (a, b, c, d) = (octets[0], octets[1], octets[2], octets[3]);
    if a > 255 || b > 255 || c > 255 || d > 255 {
        return false;
    }
    a == 127
        || a == 10
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 168)
        || (a == 100 && (64..=127).contains(&b))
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

/// Add a remote to `remotes.toml` at `path` with `AuthMode::Bearer`: the
/// backwards-compatible form of [`add_remote_with_auth`].
pub fn add_remote(
    path: &Path,
    name: &str,
    url: &str,
    token_env: &str,
) -> Result<RemoteEntry, String> {
    add_remote_with_auth(path, name, url, AuthMode::Bearer, token_env, None)
}

/// Add a remote to `remotes.toml` at `path`: the name, URL and the
/// credential references are validated for the given `auth_mode`
/// (`token_env` unless the mode is `none`, `basic_user_env` when the
/// mode is `basic`), a duplicate name is refused, and the write goes
/// through the shared atomic lock/write pipeline. The new text is
/// re-parsed before it is written, so the file never no longer loads.
pub fn add_remote_with_auth(
    path: &Path,
    name: &str,
    url: &str,
    auth_mode: AuthMode,
    token_env: &str,
    basic_user_env: Option<&str>,
) -> Result<RemoteEntry, String> {
    validate_name(name).map_err(|e| format!("remote `{name}` has an invalid name: {e}"))?;
    let url = validate_url(url).map_err(|e| format!("remote `{name}` has an invalid url: {e}"))?;
    if auth_mode != AuthMode::None {
        validate_token_env(token_env)
            .map_err(|e| format!("remote `{name}` has an invalid token_env: {e}"))?;
    }
    let basic_user_env = match auth_mode {
        AuthMode::Basic => {
            let user_env = basic_user_env.ok_or_else(|| {
                format!("remote `{name}` with auth_mode basic must name a basic_user_env")
            })?;
            validate_token_env(user_env)
                .map_err(|e| format!("remote `{name}` has an invalid basic_user_env: {e}"))?;
            Some(user_env.to_owned())
        }
        AuthMode::Bearer | AuthMode::None if basic_user_env.is_some() => {
            return Err(format!(
                "remote `{name}`: basic_user_env is only valid with auth_mode basic"
            ))
        }
        AuthMode::Bearer | AuthMode::None => None,
    };
    let entry = RemoteEntry {
        name: name.to_owned(),
        url,
        token_env: token_env.to_owned(),
        auth_mode,
        basic_user_env,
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
/// named by `entry.token_env`. An unset, empty, or control-character
/// variable is an error that names the variable and the remote, never the
/// value.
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
    if token.chars().any(|c| c.is_control()) {
        return Err(format!(
            "the environment variable {} named by remote {} contains a control character",
            entry.token_env, entry.name
        ));
    }
    Ok(token)
}

/// The credentials of a remote, resolved from the environment for one
/// request. The values are held in memory only and never written back
/// to disk.
pub enum ResolvedAuth {
    /// `auth_mode none`: no `Authorization` header at all.
    None,
    /// `auth_mode bearer`: the token from `token_env`.
    Bearer(String),
    /// `auth_mode basic`: the user from `basic_user_env` and the
    /// password from `token_env`.
    Basic { user: String, password: String },
}

/// The credentials of `entry` per its `auth_mode`, read from the
/// environment: the bearer token, the basic user and password, or
/// nothing. An error names the variable and the remote, never the
/// value.
pub fn resolve_auth(entry: &RemoteEntry) -> Result<ResolvedAuth, String> {
    match entry.auth_mode {
        AuthMode::None => Ok(ResolvedAuth::None),
        AuthMode::Bearer => Ok(ResolvedAuth::Bearer(resolve_token(entry)?)),
        AuthMode::Basic => {
            let user_env = entry.basic_user_env.as_deref().ok_or_else(|| {
                format!(
                    "remote {} uses auth_mode basic but names no basic_user_env",
                    entry.name
                )
            })?;
            validate_token_env(user_env)
                .map_err(|e| format!("remote {} has an invalid basic_user_env: {e}", entry.name))?;
            let user = std::env::var(user_env).map_err(|_| {
                format!(
                    "the environment variable {user_env} named by remote {} is not set",
                    entry.name
                )
            })?;
            if user.is_empty() {
                return Err(format!(
                    "the environment variable {user_env} named by remote {} is empty",
                    entry.name
                ));
            }
            if user.chars().any(|c| c.is_control()) {
                return Err(format!(
                    "the environment variable {user_env} named by remote {} contains a control character",
                    entry.name
                ));
            }
            Ok(ResolvedAuth::Basic {
                user,
                password: resolve_token(entry)?,
            })
        }
    }
}
