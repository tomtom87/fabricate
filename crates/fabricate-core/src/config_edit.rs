//! `set_config` (s25): change one factory setting in `fabricate.toml` by
//! its `get_config` key. Comments and formatting survive (toml_edit), the
//! whole result is re-validated through the loader before anything is
//! written, and a successful write is audited as a `config.changed`
//! event. No timers, no threads, no polling.

use std::path::Path;

use serde_json::{json, Value};
use toml_edit::{Array, DocumentMut, Item, Table, Value as TomlValue};

use crate::atomic;
use crate::config::Config;
use crate::config_view;
use crate::event::Event;
use crate::inbox::Inbox;

/// Where a view key lives in the TOML document.
enum Target {
    /// A key of the table at `table`, created when missing.
    Path {
        table: &'static str,
        field: &'static str,
    },
    /// A key of the `[[lanes]]` entry the key names.
    Lane { field: &'static str },
    /// A key of the `[[gates.checks]]` entry the key names.
    Check { field: &'static str },
}

/// The one table: view key -> TOML location. `<lane>` and `<check>` are
/// wildcards resolved against the lanes and gate checks the config names.
const KEYS: &[(&str, Target)] = &[
    (
        "factory.name",
        Target::Path {
            table: "factory",
            field: "name",
        },
    ),
    (
        "factory.state_root",
        Target::Path {
            table: "factory",
            field: "state_root",
        },
    ),
    (
        "repo.forge",
        Target::Path {
            table: "repo",
            field: "forge",
        },
    ),
    (
        "repo.owner",
        Target::Path {
            table: "repo",
            field: "owner",
        },
    ),
    (
        "repo.name",
        Target::Path {
            table: "repo",
            field: "name",
        },
    ),
    (
        "repo.checkout",
        Target::Path {
            table: "repo",
            field: "checkout",
        },
    ),
    (
        "paths.worktrees_root",
        Target::Path {
            table: "worktrees",
            field: "root",
        },
    ),
    (
        "paths.specs_dir",
        Target::Path {
            table: "specs",
            field: "dir",
        },
    ),
    (
        "paths.plans_dir",
        Target::Path {
            table: "specs",
            field: "plans_dir",
        },
    ),
    (
        "workers.lanes.<lane>.slots",
        Target::Lane { field: "slots" },
    ),
    (
        "workers.lanes.<lane>.stage",
        Target::Lane { field: "stage" },
    ),
    (
        "workers.watchdog.max_active_secs",
        Target::Path {
            table: "watchdog",
            field: "max_active_secs",
        },
    ),
    (
        "workers.watchdog.pending_grace_secs",
        Target::Path {
            table: "watchdog",
            field: "pending_grace_secs",
        },
    ),
    (
        "coders.coder.command",
        Target::Path {
            table: "coder",
            field: "command",
        },
    ),
    (
        "coders.coder.test",
        Target::Path {
            table: "coder",
            field: "test",
        },
    ),
    (
        "coders.coder.max_attempts",
        Target::Path {
            table: "coder",
            field: "max_attempts",
        },
    ),
    (
        "coders.planner.command",
        Target::Path {
            table: "planner",
            field: "command",
        },
    ),
    (
        "coders.planner.max_attempts",
        Target::Path {
            table: "planner",
            field: "max_attempts",
        },
    ),
    (
        "coders.plan_writer.command",
        Target::Path {
            table: "plan_writer",
            field: "command",
        },
    ),
    (
        "coders.plan_writer.max_attempts",
        Target::Path {
            table: "plan_writer",
            field: "max_attempts",
        },
    ),
    (
        "coders.plan_writer.author",
        Target::Path {
            table: "plan_writer",
            field: "author",
        },
    ),
    (
        "coders.grill.reviewer",
        Target::Path {
            table: "grill",
            field: "reviewer",
        },
    ),
    (
        "coders.grill.reviewer_name",
        Target::Path {
            table: "grill",
            field: "reviewer_name",
        },
    ),
    (
        "coders.grill.max_rounds",
        Target::Path {
            table: "grill",
            field: "max_rounds",
        },
    ),
    (
        "coders.grill.max_prompt_tokens",
        Target::Path {
            table: "grill",
            field: "max_prompt_tokens",
        },
    ),
    (
        "ci.checks.<check>.command",
        Target::Check { field: "command" },
    ),
    (
        "ci.checks.<check>.report",
        Target::Check { field: "report" },
    ),
    (
        "ci.checks.<check>.min_percent",
        Target::Check {
            field: "min_percent",
        },
    ),
    (
        "ci.checks.<check>.max_files",
        Target::Check { field: "max_files" },
    ),
    (
        "ci.checks.<check>.max_code_files",
        Target::Check {
            field: "max_code_files",
        },
    ),
    ("ci.checks.<check>.deny", Target::Check { field: "deny" }),
    (
        "ci.max_failures",
        Target::Path {
            table: "gates",
            field: "max_failures",
        },
    ),
    (
        "ci.base",
        Target::Path {
            table: "gates",
            field: "base",
        },
    ),
    (
        "ci.readiness.require_ready",
        Target::Path {
            table: "readiness",
            field: "require_ready",
        },
    ),
    (
        "ci.readiness.require_lint",
        Target::Path {
            table: "readiness",
            field: "require_lint",
        },
    ),
    (
        "ci.readiness.language",
        Target::Path {
            table: "readiness",
            field: "language",
        },
    ),
    (
        "ci.readiness.build",
        Target::Path {
            table: "readiness",
            field: "build",
        },
    ),
    (
        "ci.readiness.test",
        Target::Path {
            table: "readiness",
            field: "test",
        },
    ),
    (
        "ci.readiness.lint",
        Target::Path {
            table: "readiness",
            field: "lint",
        },
    ),
    (
        "ci.readiness.smoke",
        Target::Path {
            table: "readiness",
            field: "smoke",
        },
    ),
    (
        "ci.readiness.max_probes",
        Target::Path {
            table: "readiness",
            field: "max_probes",
        },
    ),
    (
        "ci.readiness.min_caught_percent",
        Target::Path {
            table: "readiness",
            field: "min_caught_percent",
        },
    ),
    (
        "ci.hooks.briefing",
        Target::Path {
            table: "hooks",
            field: "briefing",
        },
    ),
    (
        "ci.hooks.end_of_task",
        Target::Path {
            table: "hooks",
            field: "end_of_task",
        },
    ),
    (
        "ci.merge.remote",
        Target::Path {
            table: "merge",
            field: "remote",
        },
    ),
    (
        "ci.merge.base",
        Target::Path {
            table: "merge",
            field: "base",
        },
    ),
    (
        "ci.merge.author_name",
        Target::Path {
            table: "merge",
            field: "author_name",
        },
    ),
    (
        "ci.merge.author_email",
        Target::Path {
            table: "merge",
            field: "author_email",
        },
    ),
    (
        "system1.adapter",
        Target::Path {
            table: "system1",
            field: "adapter",
        },
    ),
    (
        "system1.command",
        Target::Path {
            table: "system1",
            field: "command",
        },
    ),
    (
        "system1.hold_paths",
        Target::Path {
            table: "system1",
            field: "hold_paths",
        },
    ),
    (
        "system1.hold_over_lines",
        Target::Path {
            table: "system1",
            field: "hold_over_lines",
        },
    ),
    (
        "system1.on_error_fails",
        Target::Path {
            table: "system1",
            field: "on_error",
        },
    ),
    (
        "specs.limits.max_code_files",
        Target::Path {
            table: "specs",
            field: "max_code_files",
        },
    ),
    (
        "specs.limits.max_listed_files",
        Target::Path {
            table: "specs",
            field: "max_listed_files",
        },
    ),
    (
        "specs.limits.max_wiring_code_files",
        Target::Path {
            table: "specs",
            field: "max_wiring_code_files",
        },
    ),
    (
        "specs.limits.max_wiring_listed_files",
        Target::Path {
            table: "specs",
            field: "max_wiring_listed_files",
        },
    ),
    (
        "webhook.listen",
        Target::Path {
            table: "webhook",
            field: "listen",
        },
    ),
    (
        "webhook.path",
        Target::Path {
            table: "webhook",
            field: "path",
        },
    ),
    (
        "webhook.read_timeout_ms",
        Target::Path {
            table: "webhook",
            field: "read_timeout_ms",
        },
    ),
    (
        "webhook.seen_limit",
        Target::Path {
            table: "webhook",
            field: "seen_limit",
        },
    ),
    (
        "plant_manager.post_decisions",
        Target::Path {
            table: "plant_manager",
            field: "post_decisions",
        },
    ),
    (
        "plant_manager.template",
        Target::Path {
            table: "plant_manager",
            field: "template",
        },
    ),
];

/// The keys that name secret material. They are refused before the
/// unknown-key check, and the refusal never echoes a value.
fn is_secret_key(key: &str) -> bool {
    key == "webhook.secret"
        || key == "ci.merge.token"
        || key.starts_with("secrets")
        || key.ends_with("secret_configured")
        || key.ends_with("token_configured")
}

/// The key's TOML target and, for the wildcard keys, the lane or check
/// name the key names.
fn resolve_key(key: &str) -> Result<(&'static Target, Option<String>), String> {
    for (view, target) in KEYS {
        match view.split_once('<') {
            // A plain key: exact match.
            None if *view == key => return Ok((target, None)),
            // A wildcard key: the view key is `<prefix><lane|check><suffix>`,
            // the given key is `<prefix><name><suffix>`.
            Some((prefix, wildcard)) => {
                let suffix = wildcard.split_once('>').map(|(_, s)| s).unwrap_or("");
                if let Some(rest) = key.strip_prefix(prefix) {
                    if let Some((name, tail)) = rest.split_once('.') {
                        if format!(".{tail}") == suffix {
                            return Ok((target, Some(name.to_owned())));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Err(format!("unknown config key {key}"))
}

/// Change one setting in the `fabricate.toml` at `path` by its view key.
/// `dry_run` validates and reports without writing. The result is
/// `{"ok": true, "key", "old", "new", "restart_required", "dry_run"}`,
/// plus `audit_error` when the audit event could not be emitted.
pub fn set_config(path: &Path, key: &str, value: &Value, dry_run: bool) -> Result<Value, String> {
    if is_secret_key(key) {
        return Err(format!(
            "refused: `{key}` names a secret and is never set through config editing"
        ));
    }
    let (target, name) = resolve_key(key)?;
    apply_edit(path, key, dry_run, |doc| {
        let toml_value = to_toml_value(key, value, target)?;
        apply(doc, target, name.as_deref(), toml_value)
    })
}

/// The one edit pipeline for `fabricate.toml`: read the file, validate it
/// through the loader, apply `edit` to the toml_edit document, validate
/// the whole result through the loader again, and — unless `dry_run` or
/// nothing changed — write atomically and emit the `config.changed` audit
/// event. Unless `dry_run`, the whole read -> modify -> validate -> write
/// cycle runs under the shared `atomic::lock_for_edit` lock, so
/// concurrent edits serialize. `old` and `new` are the value of `key` in
/// the config view before and after the edit. Returns
/// `{"ok": true, "key", "old", "new", "restart_required", "dry_run"}`,
/// plus `audit_error` when the audit event could not be emitted.
pub(crate) fn apply_edit(
    path: &Path,
    key: &str,
    dry_run: bool,
    edit: impl FnOnce(&mut DocumentMut) -> Result<(), String>,
) -> Result<Value, String> {
    let _lock = if dry_run {
        None
    } else {
        Some(
            atomic::lock_for_edit(path)
                .map_err(|e| format!("cannot lock config {}: {e}", path.display()))?,
        )
    };
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read config {}: {e}", path.display()))?;
    let before =
        Config::from_toml_str(&text).map_err(|e| format!("config would no longer load: {e}"))?;
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|e| format!("config would no longer load: {e}"))?;
    edit(&mut doc)?;

    let new_text = doc.to_string();
    let after = Config::from_toml_str(&new_text)
        .map_err(|e| format!("config would no longer load: {e}"))?;

    let old = view_value(&config_view::config_view(&before), key);
    let new = view_value(&config_view::config_view(&after), key);
    let changed = old != new;
    let restart_required = changed && crate::config_reload::requires_restart(key);

    if !changed || dry_run {
        return Ok(json!({
            "ok": true,
            "key": key,
            "old": old,
            "new": new,
            "restart_required": restart_required,
            "dry_run": dry_run,
        }));
    }

    atomic::write_bytes_atomic(path, new_text.as_bytes())
        .map_err(|e| format!("cannot write config {}: {e}", path.display()))?;

    let mut result = json!({
        "ok": true,
        "key": key,
        "old": old,
        "new": new,
        "restart_required": restart_required,
        "dry_run": dry_run,
    });
    let event = Event::new(
        "config.changed",
        "config",
        json!({ "key": key, "old": old, "new": new }),
    )
    .expect("the static kind is valid");
    if let Err(e) = emit_audit(path, &before, &event) {
        result["audit_error"] = json!(e);
    }
    Ok(result)
}

/// Emit `event` to the inbox of the state root the config at
/// `config_path` names: the state root as the config file sees it,
/// relative to the config file's directory when the config gives a
/// relative path.
pub(crate) fn emit_audit(config_path: &Path, cfg: &Config, event: &Event) -> Result<(), String> {
    let base = config_path.parent().unwrap_or_else(|| Path::new("."));
    let state_root = if cfg.factory.state_root.is_relative() {
        base.join(&cfg.factory.state_root)
    } else {
        cfg.factory.state_root.clone()
    };
    Inbox::open(&state_root)
        .and_then(|inbox| inbox.emit(event))
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Set the key in the document: create missing intermediate tables, edit
/// the matching `[[lanes]]` or `[[gates.checks]]` entry in place.
fn apply(
    doc: &mut DocumentMut,
    target: &Target,
    name: Option<&str>,
    value: TomlValue,
) -> Result<(), String> {
    match target {
        Target::Path { table, field } => {
            let mut cur = doc.as_table_mut();
            for seg in table.split('.') {
                if !cur.contains_key(seg) {
                    cur.insert(seg, Item::Table(Table::new()));
                }
                cur = cur
                    .get_mut(seg)
                    .and_then(Item::as_table_mut)
                    .ok_or_else(|| {
                        format!("config would no longer load: `{seg}` is not a table")
                    })?;
            }
            cur.insert(field, Item::Value(value));
            Ok(())
        }
        Target::Lane { field } => {
            let name = name.expect("the lane key resolves a lane name");
            let aot = doc
                .get_mut("lanes")
                .and_then(Item::as_array_of_tables_mut)
                .ok_or_else(|| format!("unknown lane {name}"))?;
            let table = aot
                .iter_mut()
                .find(|t| t.get("name").and_then(Item::as_str) == Some(name))
                .ok_or_else(|| format!("unknown lane {name}"))?;
            table.insert(field, Item::Value(value));
            Ok(())
        }
        Target::Check { field } => {
            let name = name.expect("the check key resolves a check name");
            let gates = doc
                .get_mut("gates")
                .and_then(Item::as_table_mut)
                .ok_or_else(|| format!("unknown check {name}"))?;
            let aot = gates
                .get_mut("checks")
                .and_then(Item::as_array_of_tables_mut)
                .ok_or_else(|| format!("unknown check {name}"))?;
            let table = aot
                .iter_mut()
                .find(|t| check_name(t) == Some(name.to_owned()))
                .ok_or_else(|| format!("unknown check {name}"))?;
            table.insert(field, Item::Value(value));
            Ok(())
        }
    }
}

/// The name a `[[gates.checks]]` entry is known by: its `name`, or its
/// `kind` when unnamed — the same rule the view uses.
fn check_name(t: &Table) -> Option<String> {
    t.get("name")
        .and_then(Item::as_str)
        .or_else(|| t.get("kind").and_then(Item::as_str))
        .map(str::to_owned)
}

/// The JSON value as a TOML value: a string, a boolean, a non-negative
/// integer, an array of strings, or an array of arrays of strings. The
/// `on_error_fails` key takes a boolean and writes the `on_error` word.
fn to_toml_value(key: &str, value: &Value, target: &Target) -> Result<TomlValue, String> {
    let bad = || {
        format!(
            "value for {key} must be a string, a boolean, a non-negative integer, \
             an array of strings or an array of arrays of strings"
        )
    };
    if matches!(
        target,
        Target::Path {
            field: "on_error",
            ..
        }
    ) {
        return value
            .as_bool()
            .map(|b| TomlValue::from(if b { "fail" } else { "hold" }))
            .ok_or_else(|| format!("value for {key} must be a boolean"));
    }
    match value {
        Value::String(s) => Ok(TomlValue::from(s.clone())),
        Value::Bool(b) => Ok(TomlValue::from(*b)),
        Value::Number(n) if n.is_u64() => i64::try_from(n.as_u64().unwrap())
            .map(TomlValue::from)
            .map_err(|_| bad()),
        Value::Array(items) => {
            let flat: Option<Vec<String>> = items
                .iter()
                .map(|i| i.as_str().map(str::to_owned))
                .collect();
            if let Some(flat) = flat {
                return Ok(strings_array(flat));
            }
            let nested: Option<Vec<Vec<String>>> = items
                .iter()
                .map(|i| {
                    i.as_array()?
                        .iter()
                        .map(|x| x.as_str().map(str::to_owned))
                        .collect()
                })
                .collect();
            nested.map(nested_strings_array).ok_or_else(bad)
        }
        _ => Err(bad()),
    }
}

fn strings_array(items: Vec<String>) -> TomlValue {
    let mut arr = Array::new();
    for s in items {
        arr.push(TomlValue::from(s));
    }
    TomlValue::Array(arr)
}

fn nested_strings_array(items: Vec<Vec<String>>) -> TomlValue {
    let mut arr = Array::new();
    for inner in items {
        arr.push(strings_array(inner));
    }
    TomlValue::Array(arr)
}

/// The value of `key` in the config view: plain segments index objects,
/// and a `lanes`, `checks` or `plugins` segment picks the entry named by
/// the next segment. Null when the key is not there.
pub(crate) fn view_value(view: &Value, key: &str) -> Value {
    let segs: Vec<&str> = key.split('.').collect();
    let mut cur = view;
    let mut i = 0;
    while i < segs.len() {
        let seg = segs[i];
        cur = if (seg == "lanes" || seg == "checks" || seg == "plugins") && i + 2 <= segs.len() {
            let name = segs[i + 1];
            match cur.get(seg).and_then(Value::as_array).and_then(|arr| {
                arr.iter()
                    .find(|o| o.get("name").and_then(Value::as_str) == Some(name))
            }) {
                Some(entry) => {
                    i += 1;
                    entry
                }
                None => return Value::Null,
            }
        } else {
            match cur.get(seg) {
                Some(v) => v,
                None => return Value::Null,
            }
        };
        i += 1;
    }
    cur.clone()
}

/// The built-in stage names, the fixed values of a lane's `stage`.
const STAGES: &[&str] = &[
    "issue-source",
    "planner",
    "spec-lint",
    "plan-writer",
    "grill",
    "code",
    "merge",
    "readiness",
    "wizard",
    "gate",
    "recipe",
    "plant-manager",
];

/// The form metadata for one `KEYS` base key: its field type, label,
/// plain-English helper text and, for `enum` fields, the fixed options.
#[derive(Clone, Copy)]
struct FieldMeta {
    ty: &'static str,
    label: &'static str,
    description: &'static str,
    options: Option<&'static [&'static str]>,
}

/// The human-readable label of a lane name: the known lane names map to
/// clear words, anything else is humanized — `_` and `-` become spaces
/// and the first ASCII letter is capitalized.
fn lane_display_name(name: &str) -> String {
    match name {
        "coder" => "Coder".to_owned(),
        "grill" => "Grill (plan review)".to_owned(),
        "planner" => "Planner".to_owned(),
        "plan_writer" | "plan-writer" => "Plan writer".to_owned(),
        "spec_lint" | "spec-lint" => "Spec lint".to_owned(),
        "merge" => "Merge".to_owned(),
        "readiness" => "Readiness".to_owned(),
        "gate" => "Gate".to_owned(),
        "wizard" => "Wizard".to_owned(),
        "issue_source" | "issue-source" => "Issue source".to_owned(),
        "plant_manager" | "plant-manager" => "Plant manager".to_owned(),
        "recipe" => "Recipe".to_owned(),
        other => {
            let spaced = other.replace(['_', '-'], " ");
            let mut chars = spaced.chars();
            let mut out = String::with_capacity(other.len());
            if let Some(first) = chars.next() {
                out.push(first.to_ascii_uppercase());
                out.extend(chars);
            }
            out
        }
    }
}

/// The form metadata for a `KEYS` base key. `None` for array-valued keys
/// (commands, hooks, paths lists): they have no single form field.
fn field_meta(base_key: &str) -> Option<FieldMeta> {
    Some(match base_key {
        "factory.name" => FieldMeta {
            ty: "string",
            label: "Factory name",
            description: "Display name of this factory, shown in the UI and in reports.",
            options: None,
        },
        "factory.state_root" => FieldMeta {
            ty: "string",
            label: "State root",
            description: "Directory where the factory keeps its state: inbox, lanes, tickets and the machine profile.",
            options: None,
        },
        "repo.forge" => FieldMeta {
            ty: "enum",
            label: "Forge",
            description: "The code forge this factory works against. Only GitHub is supported today.",
            options: Some(&["github"]),
        },
        "repo.owner" => FieldMeta {
            ty: "string",
            label: "Repo owner",
            description: "The GitHub account or organization that owns the repo.",
            options: None,
        },
        "repo.name" => FieldMeta {
            ty: "string",
            label: "Repo name",
            description: "The name of the GitHub repo the factory codes.",
            options: None,
        },
        "repo.checkout" => FieldMeta {
            ty: "string",
            label: "Repo checkout",
            description: "Local git clone of the repo the factory reads specs and code from.",
            options: None,
        },
        "paths.worktrees_root" => FieldMeta {
            ty: "string",
            label: "Worktrees root",
            description: "Root directory where the factory creates one git worktree per ticket.",
            options: None,
        },
        "paths.specs_dir" => FieldMeta {
            ty: "string",
            label: "Specs dir",
            description: "Directory inside the checkout where accepted specs are saved.",
            options: None,
        },
        "paths.plans_dir" => FieldMeta {
            ty: "string",
            label: "Plans dir",
            description: "Directory inside the checkout where plans are saved.",
            options: None,
        },
        "workers.lanes.<lane>.slots" => FieldMeta {
            ty: "number",
            label: "Lane slots",
            description: "Maximum concurrent jobs for this lane (0 pauses the lane).",
            options: None,
        },
        "workers.lanes.<lane>.stage" => FieldMeta {
            ty: "enum",
            label: "Lane stage",
            description: "Pipeline stage handled by this worker lane.",
            options: Some(STAGES),
        },
        "workers.watchdog.max_active_secs" => FieldMeta {
            ty: "number",
            label: "Max active secs",
            description: "How long a job may stay active before the watchdog marks it stalled.",
            options: None,
        },
        "workers.watchdog.pending_grace_secs" => FieldMeta {
            ty: "number",
            label: "Pending grace secs",
            description: "Grace period after a job is claimed before the watchdog marks it pending too long.",
            options: None,
        },
        "coders.coder.max_attempts" => FieldMeta {
            ty: "number",
            label: "Coder max attempts",
            description: "How many times the coder may retry a ticket before it is escalated.",
            options: None,
        },
        "coders.planner.max_attempts" => FieldMeta {
            ty: "number",
            label: "Planner max attempts",
            description: "How many times the planner may retry a spec before it is escalated.",
            options: None,
        },
        "coders.plan_writer.max_attempts" => FieldMeta {
            ty: "number",
            label: "Plan writer max attempts",
            description: "How many times the plan writer may retry a plan before it is escalated.",
            options: None,
        },
        "coders.plan_writer.author" => FieldMeta {
            ty: "string",
            label: "Plan writer author",
            description: "Author name written into plans the plan writer produces.",
            options: None,
        },
        "coders.grill.reviewer_name" => FieldMeta {
            ty: "string",
            label: "Grill reviewer name",
            description: "Name of the reviewer that grills the plan before it passes.",
            options: None,
        },
        "coders.grill.max_rounds" => FieldMeta {
            ty: "number",
            label: "Grill max rounds",
            description: "Maximum grill rounds between planner and reviewer before the plan passes.",
            options: None,
        },
        "coders.grill.max_prompt_tokens" => FieldMeta {
            ty: "number",
            label: "Grill max prompt tokens",
            description: "Token budget for one grill prompt; longer prompts are refused.",
            options: None,
        },
        "ci.checks.<check>.report" => FieldMeta {
            ty: "string",
            label: "Check report",
            description: "Path of the report file this check writes, relative to the worktree.",
            options: None,
        },
        "ci.checks.<check>.min_percent" => FieldMeta {
            ty: "number",
            label: "Check min percent",
            description: "Minimum percent the check report must reach for the gate to pass.",
            options: None,
        },
        "ci.checks.<check>.max_files" => FieldMeta {
            ty: "number",
            label: "Check max files",
            description: "Maximum number of files this check may touch before the gate fails.",
            options: None,
        },
        "ci.checks.<check>.max_code_files" => FieldMeta {
            ty: "number",
            label: "Check max code files",
            description: "Maximum number of code files this check may touch before the gate fails.",
            options: None,
        },
        "ci.max_failures" => FieldMeta {
            ty: "number",
            label: "Max failures",
            description: "How many gate failures a ticket may accumulate before it is escalated.",
            options: None,
        },
        "ci.base" => FieldMeta {
            ty: "string",
            label: "Gate base",
            description: "The git ref gates compare the ticket's changes against.",
            options: None,
        },
        "ci.readiness.require_ready" => FieldMeta {
            ty: "boolean",
            label: "Require ready",
            description: "Whether the readiness gate requires the repo to report ready.",
            options: None,
        },
        "ci.readiness.require_lint" => FieldMeta {
            ty: "boolean",
            label: "Require lint",
            description: "Whether the readiness gate requires the lint step to pass.",
            options: None,
        },
        "ci.readiness.language" => FieldMeta {
            ty: "enum",
            label: "Readiness language",
            description: "The repo's primary language; it picks the readiness probes.",
            options: Some(&["rust", "go", "node", "python", "make"]),
        },
        "ci.readiness.max_probes" => FieldMeta {
            ty: "number",
            label: "Max probes",
            description: "Maximum readiness probes run per check before the gate gives up.",
            options: None,
        },
        "ci.readiness.min_caught_percent" => FieldMeta {
            ty: "number",
            label: "Min caught percent",
            description: "Minimum percent of planted faults the readiness probes must catch.",
            options: None,
        },
        "ci.merge.remote" => FieldMeta {
            ty: "string",
            label: "Merge remote",
            description: "Git remote the merge lane pushes the merged branch to.",
            options: None,
        },
        "ci.merge.base" => FieldMeta {
            ty: "string",
            label: "Merge base",
            description: "Git ref the merge lane merges the ticket's branch into.",
            options: None,
        },
        "ci.merge.author_name" => FieldMeta {
            ty: "string",
            label: "Merge author name",
            description: "Author name used for merge commits.",
            options: None,
        },
        "ci.merge.author_email" => FieldMeta {
            ty: "string",
            label: "Merge author email",
            description: "Author email used for merge commits.",
            options: None,
        },
        "system1.adapter" => FieldMeta {
            ty: "enum",
            label: "System 1 adapter",
            description: "How System 1 reacts to events: built-in rules or an external command.",
            options: Some(&["rules", "command"]),
        },
        "system1.hold_over_lines" => FieldMeta {
            ty: "number",
            label: "Hold over lines",
            description: "Hold a ticket for review when its change touches more lines than this.",
            options: None,
        },
        "system1.on_error_fails" => FieldMeta {
            ty: "boolean",
            label: "On error fails",
            description: "Whether a System 1 error fails the gate instead of holding the ticket.",
            options: None,
        },
        "specs.limits.max_code_files" => FieldMeta {
            ty: "number",
            label: "Max code files",
            description: "Maximum code files one spec may list; larger specs fail the lint.",
            options: None,
        },
        "specs.limits.max_listed_files" => FieldMeta {
            ty: "number",
            label: "Max listed files",
            description: "Maximum total files one spec may list; larger specs fail the lint.",
            options: None,
        },
        "specs.limits.max_wiring_code_files" => FieldMeta {
            ty: "number",
            label: "Max wiring code files",
            description: "Maximum code files a wiring spec may list; larger wiring specs fail the lint.",
            options: None,
        },
        "specs.limits.max_wiring_listed_files" => FieldMeta {
            ty: "number",
            label: "Max wiring listed files",
            description: "Maximum total files a wiring spec may list; larger wiring specs fail the lint.",
            options: None,
        },
        "webhook.listen" => FieldMeta {
            ty: "string",
            label: "Webhook listen",
            description: "Address the webhook listener binds to. Changing it needs a daemon restart.",
            options: None,
        },
        "webhook.path" => FieldMeta {
            ty: "string",
            label: "Webhook path",
            description: "HTTP path the webhook listener answers on.",
            options: None,
        },
        "webhook.read_timeout_ms" => FieldMeta {
            ty: "number",
            label: "Webhook read timeout (ms)",
            description: "How long the webhook listener waits for a full request body, in milliseconds.",
            options: None,
        },
        "webhook.seen_limit" => FieldMeta {
            ty: "number",
            label: "Webhook seen limit",
            description: "How many recently seen webhook event ids to keep for deduplication.",
            options: None,
        },
        "plant_manager.post_decisions" => FieldMeta {
            ty: "boolean",
            label: "Post decisions",
            description: "Whether plant manager decisions are posted as GitHub comments.",
            options: None,
        },
        "plant_manager.template" => FieldMeta {
            ty: "string",
            label: "Plant manager template",
            description: "Template file for the plant manager's decision comments.",
            options: None,
        },
        // Array-valued keys: no single form field.
        _ => return None,
    })
}

/// The read-only secret references: their key, label and helper text.
/// The descriptions say what is stored: the environment variable name
/// only, never the secret value.
const SECRET_FIELDS: &[(&str, &str, &str)] = &[
    (
        "ci.merge.token_configured",
        "Merge token configured",
        "Whether the merge token environment variable is set on this machine. Only the variable name is stored, never the secret value.",
    ),
    (
        "webhook.secret_configured",
        "Webhook secret configured",
        "Whether the webhook secret environment variable is set on this machine. Only the variable name is stored, never the secret value.",
    ),
    (
        "secrets.count",
        "Secrets count",
        "How many secret references this config declares. Only the environment variable names are stored, never the secret values.",
    ),
];

/// The structured config form (s47a): one field per editable scalar
/// setting, derived from [`KEYS`] so it always names keys
/// [`set_config`] accepts, with the current values read from
/// [`config_view::config_view`] so they match `get_config` exactly.
/// Array-valued keys have no form field; the secret references are
/// appended read-only.
pub fn config_form_fields(cfg: &Config) -> Vec<Value> {
    let view = config_view::config_view(cfg);
    let mut fields = Vec::new();
    for (base_key, target) in KEYS {
        let Some(meta) = field_meta(base_key) else {
            continue;
        };
        match target {
            Target::Path { .. } => {
                fields.push(form_field(
                    base_key,
                    meta,
                    meta.label,
                    meta.description,
                    &view,
                ));
            }
            Target::Lane { field } => {
                for lane in &cfg.lanes {
                    let key = format!("workers.lanes.{}.{}", lane.name, field);
                    let name = lane_display_name(&lane.name);
                    let (label, description) = if *field == "slots" {
                        (
                            format!("{name} workers"),
                            format!(
                                "Maximum concurrent jobs for the {name} lane (0 pauses this lane)."
                            ),
                        )
                    } else {
                        (
                            format!("{name} lane stage"),
                            format!("Pipeline stage handled by the {name} worker lane."),
                        )
                    };
                    fields.push(form_field(&key, meta, &label, &description, &view));
                }
            }
            Target::Check { field } => {
                for check in cfg.gates.checks() {
                    let key = format!("ci.checks.{}.{}", check.name(), field);
                    let label = format!("{}: {}", check.name(), meta.label);
                    fields.push(form_field(&key, meta, &label, meta.description, &view));
                }
            }
        }
    }
    for (key, label, description) in SECRET_FIELDS {
        fields.push(secret_field(key, label, description, &view));
    }
    fields
}

/// One editable form field: the key, its section (first dotted segment),
/// label, type, the current value from the config view, its helper text
/// and its enum options (null for non-enum fields).
fn form_field(key: &str, meta: FieldMeta, label: &str, description: &str, view: &Value) -> Value {
    let options = meta.options.map(|opts| {
        Value::Array(
            opts.iter()
                .map(|o| Value::String((*o).to_owned()))
                .collect(),
        )
    });
    json!({
        "key": key,
        "section": key.split('.').next().unwrap_or(""),
        "label": label,
        "description": description,
        "type": meta.ty,
        "value": view_value(view, key),
        "editable": true,
        "options": options,
    })
}

/// One read-only secret reference field.
fn secret_field(key: &str, label: &str, description: &str, view: &Value) -> Value {
    json!({
        "key": key,
        "section": key.split('.').next().unwrap_or(""),
        "label": label,
        "description": description,
        "type": "secret_ref",
        "value": view_value(view, key),
        "editable": false,
        "options": Value::Null,
    })
}
