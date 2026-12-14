//! The plugin/source registry (s27): an extensible registry of plugins and
//! sources in `fabricate.toml`, readable and editable. This slice records
//! configuration only: nothing is installed, downloaded, executed or
//! contacted. No timers, no threads, no polling.

use std::collections::HashSet;
use std::path::Path;

use serde_json::{json, Value};
use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, Value as TomlValue};

use crate::config::{Config, PluginConfig};

/// One plugin kind: what it is and what its `source` must look like.
pub struct Kind {
    pub name: &'static str,
    pub summary: &'static str,
    pub source_hint: &'static str,
}

/// The one kinds table: every kind the registry accepts, in display order.
pub const KINDS: &[Kind] = &[
    Kind {
        name: "github",
        summary: "A git repository, built from source.",
        source_hint: "owner/repo or https://github.com/owner/repo",
    },
    Kind {
        name: "npm",
        summary: "An npm package.",
        source_hint: "a package name, e.g. @scope/pkg",
    },
    Kind {
        name: "homebrew",
        summary: "A Homebrew formula.",
        source_hint: "a formula, or user/tap/formula",
    },
    Kind {
        name: "apt",
        summary: "An apt package.",
        source_hint: "a package name",
    },
    Kind {
        name: "graphify",
        summary: "A graphify build, from a path, a URL or owner/repo.",
        source_hint: "an absolute path, a URL, or owner/repo",
    },
];

/// The kind by name, or None.
pub fn kind(name: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|k| k.name == name)
}

/// The registry's name rule: lowercase letters, digits and hyphens.
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// The registry's version rule: short, no spaces or path separators.
fn valid_version(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= 64
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-' | '=' | '~'))
}

/// Shell metacharacters and whitespace. A source is one word, never a
/// command: any of these is refused before the per-kind shape check.
const FORBIDDEN_SOURCE_CHARS: &[char] = &[
    ';', '|', '&', '`', '$', '<', '>', '(', ')', '{', '}', '[', ']', '!', '*', '?', '\'', '"', '#',
    '~', '\\', ' ', '\t', '\n', '\r',
];

/// A `owner`/`repo`, tap or formula segment.
fn repo_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
}

/// (scheme, authority, path) when `s` is a URL, else None.
fn url_parts(s: &str) -> Option<(&str, &str, &str)> {
    let (scheme, rest) = s.split_once("://")?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    Some((scheme, authority, path))
}

/// Why a source is refused for its kind, or None when it is fine. The
/// reason names the rule, never the source itself.
fn source_reason(kind: &str, source: &str) -> Option<String> {
    if source.is_empty() {
        return Some("must not be empty".to_owned());
    }
    if source.len() > 200 {
        return Some("at most 200 characters".to_owned());
    }
    if source.chars().any(|c| FORBIDDEN_SOURCE_CHARS.contains(&c)) {
        return Some("contains a forbidden character".to_owned());
    }
    if let Some((scheme, authority, path)) = url_parts(source) {
        if scheme != "http" && scheme != "https" {
            return Some("URLs must be http or https".to_owned());
        }
        if authority.contains('@') {
            return Some("URLs must not carry user info".to_owned());
        }
        let host = authority.split(':').next().unwrap_or("");
        if host.is_empty()
            || !host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        {
            return Some("URLs need a host".to_owned());
        }
        if kind == "github" {
            if host != "github.com" {
                return Some("github URLs must point at github.com".to_owned());
            }
            let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
            if segs.len() == 2 && segs.iter().all(|s| repo_segment(s)) {
                return None;
            }
            return Some(
                "github sources are owner/repo or https://github.com/owner/repo".to_owned(),
            );
        }
        return None;
    }
    match kind {
        "github" => {
            let segs: Vec<&str> = source.split('/').collect();
            if segs.len() == 2 && segs.iter().all(|s| repo_segment(s)) {
                None
            } else {
                Some("github sources are owner/repo or https://github.com/owner/repo".to_owned())
            }
        }
        "npm" => {
            if source
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | '-' | '/'))
            {
                None
            } else {
                Some("npm sources are package names, e.g. @scope/pkg".to_owned())
            }
        }
        "homebrew" => {
            let segs: Vec<&str> = source.split('/').filter(|s| !s.is_empty()).collect();
            if (segs.len() == 1 || segs.len() == 3) && segs.iter().all(|s| repo_segment(s)) {
                None
            } else {
                Some("homebrew sources are a formula or user/tap/formula".to_owned())
            }
        }
        "apt" => {
            if source.chars().all(|c| {
                c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '+' | '-')
            }) {
                None
            } else {
                Some("apt sources are package names in lowercase".to_owned())
            }
        }
        "graphify" => {
            if source.starts_with('/') {
                None
            } else {
                let segs: Vec<&str> = source.split('/').collect();
                if segs.len() == 2 && segs.iter().all(|s| repo_segment(s)) {
                    None
                } else {
                    Some("graphify sources are an absolute path, a URL or owner/repo".to_owned())
                }
            }
        }
        // The kind is checked before this runs.
        _ => None,
    }
}

/// Validate one plugin: name, kind, version and source. The error names
/// the plugin and the problem, and never echoes the source.
pub(crate) fn validate_plugin(p: &PluginConfig) -> Result<(), String> {
    if !valid_name(&p.name) {
        return Err(format!(
            "plugin `{}` has an invalid name: use lowercase letters, digits and hyphens",
            p.name
        ));
    }
    if kind(&p.kind).is_none() {
        return Err(format!("plugin `{}` has unknown kind `{}`", p.name, p.kind));
    }
    if let Some(v) = &p.version {
        if !valid_version(v) {
            return Err(format!(
                "plugin `{}` has an invalid version: short, no spaces or slashes",
                p.name
            ));
        }
    }
    if let Some(reason) = source_reason(&p.kind, &p.source) {
        return Err(format!(
            "plugin `{}` has an invalid {} source: {reason}",
            p.name, p.kind
        ));
    }
    Ok(())
}

/// Validate the whole registry: every entry, and no name twice.
pub(crate) fn validate_plugins(plugins: &[PluginConfig]) -> Result<(), String> {
    let mut seen = HashSet::new();
    for p in plugins {
        validate_plugin(p)?;
        if !seen.insert(p.name.as_str()) {
            return Err(format!("plugin `{}` is declared more than once", p.name));
        }
    }
    Ok(())
}

/// One registry entry as JSON: the same item shape the config view uses.
fn plugin_value(p: &PluginConfig) -> Value {
    json!({
        "name": p.name,
        "kind": p.kind,
        "source": p.source,
        "version": p.version.as_deref().map(Value::from).unwrap_or(Value::Null),
        "enabled": p.enabled,
    })
}

/// The registry as one JSON object: the entries (optionally filtered by
/// kind), the counts of the filtered list, and the kinds table.
pub fn list_plugins(cfg: &Config, kind_filter: Option<&str>) -> Result<Value, String> {
    if let Some(k) = kind_filter {
        if kind(k).is_none() {
            return Err(format!("unknown plugin kind `{k}`"));
        }
    }
    let plugins: Vec<Value> = cfg
        .plugins
        .iter()
        .filter(|p| kind_filter.is_none_or(|k| p.kind == k))
        .map(plugin_value)
        .collect();
    let enabled = plugins
        .iter()
        .filter(|p| p["enabled"] == json!(true))
        .count();
    let kinds: Vec<Value> = KINDS
        .iter()
        .map(|k| {
            json!({
                "name": k.name,
                "summary": k.summary,
                "source_hint": k.source_hint,
            })
        })
        .collect();
    Ok(json!({
        "plugins": plugins,
        "counts": { "total": plugins.len(), "enabled": enabled },
        "kinds": kinds,
    }))
}

/// The add/remove result: the pipeline's `old`/`new` become `plugin`
/// (the new entry on an add, the old one on a remove).
fn plugin_result(action: &str, plugin: &Value, base: &Value) -> Value {
    let mut v = json!({
        "ok": true,
        "action": action,
        "plugin": plugin,
        "restart_required": base["restart_required"],
        "dry_run": base["dry_run"],
    });
    if let Some(err) = base.get("audit_error") {
        v["audit_error"] = err.clone();
    }
    v
}

/// Add one plugin to the `fabricate.toml` at `path`: validate the input,
/// then append a `[[plugins]]` entry through the shared edit pipeline,
/// which re-validates the whole file, writes atomically and emits the
/// `config.changed` audit event unless `dry_run`.
pub fn add_plugin(
    path: &Path,
    name: &str,
    kind: &str,
    source: &str,
    version: Option<&str>,
    enabled: bool,
    dry_run: bool,
) -> Result<Value, String> {
    let plugin = PluginConfig {
        name: name.to_owned(),
        kind: kind.to_owned(),
        source: source.to_owned(),
        version: version.map(str::to_owned),
        enabled,
    };
    validate_plugin(&plugin)?;
    let key = format!("plugins.{}", plugin.name);
    let base = crate::config_edit::apply_edit(path, &key, dry_run, |doc| {
        if let Some(existing) = doc.get("plugins").and_then(Item::as_array_of_tables) {
            if existing
                .iter()
                .any(|t| t.get("name").and_then(Item::as_str) == Some(plugin.name.as_str()))
            {
                return Err(format!("plugin {} already exists", plugin.name));
            }
        }
        let mut table = Table::new();
        table.insert("name", Item::Value(TomlValue::from(plugin.name.as_str())));
        table.insert("kind", Item::Value(TomlValue::from(plugin.kind.as_str())));
        table.insert(
            "source",
            Item::Value(TomlValue::from(plugin.source.as_str())),
        );
        if let Some(v) = &plugin.version {
            table.insert("version", Item::Value(TomlValue::from(v.as_str())));
        }
        if !enabled {
            table.insert("enabled", Item::Value(TomlValue::from(false)));
        }
        if !doc.contains_key("plugins") {
            doc.insert("plugins", Item::ArrayOfTables(ArrayOfTables::new()));
        }
        let aot = doc
            .get_mut("plugins")
            .and_then(Item::as_array_of_tables_mut)
            .ok_or_else(|| {
                "config would no longer load: `plugins` is not an array of tables".to_owned()
            })?;
        aot.push(table);
        Ok(())
    })?;
    Ok(plugin_result("added", &base["new"], &base))
}

/// The `[[plugins]]` array and the index of the entry named `name`, or
/// the unknown-plugin error.
fn plugin_entry<'d>(
    doc: &'d mut DocumentMut,
    name: &str,
) -> Result<(&'d mut ArrayOfTables, usize), String> {
    let aot = doc
        .get_mut("plugins")
        .and_then(Item::as_array_of_tables_mut)
        .ok_or_else(|| format!("unknown plugin {name}"))?;
    let pos = aot
        .iter()
        .position(|t| t.get("name").and_then(Item::as_str) == Some(name))
        .ok_or_else(|| format!("unknown plugin {name}"))?;
    Ok((aot, pos))
}

/// Remove the plugin named `name` from the `fabricate.toml` at `path`,
/// through the shared edit pipeline.
pub fn remove_plugin(path: &Path, name: &str, dry_run: bool) -> Result<Value, String> {
    let key = format!("plugins.{name}");
    let base = crate::config_edit::apply_edit(path, &key, dry_run, |doc| {
        let (aot, pos) = plugin_entry(doc, name)?;
        aot.remove(pos);
        Ok(())
    })?;
    Ok(plugin_result("removed", &base["old"], &base))
}

/// Set `enabled` on the plugin named `name` in the `fabricate.toml` at
/// `path`, through the shared edit pipeline. A toggle to the state the
/// plugin already has is a no-op: nothing is written, no event is
/// emitted, and the action is `unchanged`.
pub fn set_plugin_enabled(
    path: &Path,
    name: &str,
    enabled: bool,
    dry_run: bool,
) -> Result<Value, String> {
    let key = format!("plugins.{name}");
    let base = crate::config_edit::apply_edit(path, &key, dry_run, |doc| {
        let (aot, pos) = plugin_entry(doc, name)?;
        let table = aot
            .iter_mut()
            .nth(pos)
            .expect("the position was just found");
        table.insert("enabled", Item::Value(TomlValue::from(enabled)));
        Ok(())
    })?;
    let action = if base["old"]["enabled"] == json!(enabled) {
        "unchanged"
    } else if enabled {
        "enabled"
    } else {
        "disabled"
    };
    Ok(plugin_result(action, &base["new"], &base))
}
