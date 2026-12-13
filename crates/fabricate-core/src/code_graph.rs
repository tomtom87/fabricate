//! The managed repo's crate dependency graph as one read-only JSON object
//! (s23): workspace crates as nodes, dependencies between them as edges.
//!
//! Built from `cargo metadata --format-version 1 --no-deps` run in the
//! configured checkout. The checkout is only read; nothing is written, no
//! lock is taken, no timer is used (docs/RULES.md §1). Top-level modules
//! are out of scope; only the crate-level graph is reported.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Value};

use crate::config::Config;

/// The crate dependency graph of the parsed `cargo metadata` output:
/// workspace crates as nodes, dependencies between them as edges. Pure:
/// no process, no IO.
///
/// Nodes are the `packages` whose `id` is in `workspace_members` (all
/// packages when `workspace_members` is absent), sorted by name. Edges are
/// the dependencies of a workspace package on another workspace package,
/// sorted by (from, to, kind) with duplicates removed.
pub fn graph_from_metadata(meta: &Value) -> Result<(Vec<Value>, Vec<Value>), String> {
    let packages = meta
        .get("packages")
        .and_then(Value::as_array)
        .ok_or("metadata has no packages array")?;
    let members: Option<HashSet<&str>> = meta
        .get("workspace_members")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect::<HashSet<_>>());
    let root = meta
        .get("workspace_root")
        .and_then(Value::as_str)
        .unwrap_or("");

    // The workspace packages: `id` in `workspace_members`, or every
    // package when the member list is absent.
    let ws_pkgs: Vec<&Value> = packages
        .iter()
        .filter(|p| {
            let Some(id) = p.get("id").and_then(Value::as_str) else {
                return false;
            };
            match &members {
                Some(set) => set.contains(id),
                None => true,
            }
        })
        .collect();

    // The member manifest dirs (normalized), so a dependency's `path` can
    // be checked against them.
    let member_dirs: HashSet<PathBuf> = ws_pkgs
        .iter()
        .filter_map(|p| p.get("manifest_path").and_then(Value::as_str))
        .filter_map(|mp| Path::new(mp).parent())
        .map(normalize)
        .collect();
    let member_names: HashSet<&str> = ws_pkgs
        .iter()
        .filter_map(|p| p.get("name").and_then(Value::as_str))
        .collect();

    let mut nodes: Vec<Value> = ws_pkgs
        .iter()
        .map(|p| {
            let name = p.get("name").and_then(Value::as_str).unwrap_or("");
            let path = p
                .get("manifest_path")
                .and_then(Value::as_str)
                .map(|mp| node_path(mp, root))
                .unwrap_or_default();
            json!({
                "id": name,
                "name": name,
                "kind": "crate",
                "version": p.get("version").cloned().unwrap_or(Value::Null),
                "path": path,
            })
        })
        .collect();
    nodes.sort_by(|a, b| {
        a.get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .cmp(b.get("name").and_then(Value::as_str).unwrap_or(""))
    });

    let mut edges: Vec<(String, String, String)> = Vec::new();
    for a in &ws_pkgs {
        let a_name = a.get("name").and_then(Value::as_str).unwrap_or("");
        for d in a
            .get("dependencies")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            // The dependency must name another workspace package...
            let Some(b_name) = d.get("name").and_then(Value::as_str) else {
                continue;
            };
            if b_name == a_name || !member_names.contains(b_name) {
                continue;
            }
            // ...and point at a member manifest dir (external crates have
            // no `path`, or a path outside the workspace).
            let Some(dep_path) = d.get("path").and_then(Value::as_str) else {
                continue;
            };
            if !member_dirs.contains(&resolve(root, dep_path)) {
                continue;
            }
            let kind = d
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("normal")
                .to_owned();
            edges.push((a_name.to_owned(), b_name.to_owned(), kind));
        }
    }
    edges.sort();
    edges.dedup();
    let edges: Vec<Value> = edges
        .into_iter()
        .map(|(from, to, kind)| json!({ "from": from, "to": to, "kind": kind }))
        .collect();

    Ok((nodes, edges))
}

/// The managed repo's crate dependency graph: one JSON object, never an
/// error and never a panic. The error cases carry `ok: false` and an
/// `error` string with empty nodes/edges; the success case carries the
/// graph. The checkout is only read.
pub fn code_graph(cfg: &Config) -> Value {
    let checkout = match cfg.repo.as_ref().and_then(|r| r.checkout.clone()) {
        Some(c) => c,
        None => return view(cfg, false, Some("no repo checkout is configured"), &[], &[]),
    };
    if !checkout.join("Cargo.toml").is_file() {
        return view(
            cfg,
            false,
            Some(&format!(
                "not a Rust repo: no Cargo.toml in {}",
                checkout.display()
            )),
            &[],
            &[],
        );
    }
    let out = match Command::new("cargo")
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .current_dir(&checkout)
        .output()
    {
        Ok(out) => out,
        Err(e) => {
            return view(
                cfg,
                false,
                Some(&format!("cargo metadata failed: {e}")),
                &[],
                &[],
            )
        }
    };
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return view(
            cfg,
            false,
            Some(&format!("cargo metadata failed: {stderr}")),
            &[],
            &[],
        );
    }
    let meta: Value = match serde_json::from_slice(&out.stdout) {
        Ok(v) => v,
        Err(e) => {
            return view(
                cfg,
                false,
                Some(&format!("cargo metadata output is not JSON: {e}")),
                &[],
                &[],
            )
        }
    };
    match graph_from_metadata(&meta) {
        Ok((nodes, edges)) => view(cfg, true, None, &nodes, &edges),
        Err(e) => view(cfg, false, Some(&e), &[], &[]),
    }
}

/// The one object shape, written once: the repo (reusing the config view's
/// helper), the checkout, the ok/error pair and the graph with its counts.
fn view(cfg: &Config, ok: bool, error: Option<&str>, nodes: &[Value], edges: &[Value]) -> Value {
    json!({
        "repo": crate::config_view::repo_value(&cfg.repo),
        "checkout": checkout_value(cfg),
        "ok": ok,
        "error": error,
        "nodes": nodes,
        "edges": edges,
        "counts": { "nodes": nodes.len(), "edges": edges.len() },
    })
}

/// `repo.checkout` as a JSON string, or null when absent.
fn checkout_value(cfg: &Config) -> Value {
    cfg.repo
        .as_ref()
        .and_then(|r| r.checkout.as_deref())
        .map(|p| Value::String(p.to_string_lossy().into_owned()))
        .unwrap_or(Value::Null)
}

/// A package's manifest dir relative to the workspace root, forward
/// slashes, "." for the root package.
fn node_path(manifest_path: &str, root: &str) -> String {
    let dir = match Path::new(manifest_path).parent() {
        Some(d) => d,
        None => return ".".to_owned(),
    };
    if dir == Path::new(root) {
        return ".".to_owned();
    }
    match dir.strip_prefix(root) {
        Ok(p) => p.to_string_lossy().replace('\\', "/"),
        Err(_) => dir.to_string_lossy().replace('\\', "/"),
    }
}

/// A dependency's `path` (absolute, or relative to the workspace root)
/// resolved to a normalized absolute manifest dir.
fn resolve(root: &str, p: &str) -> PathBuf {
    let pb = Path::new(p);
    let abs = if pb.is_relative() {
        Path::new(root).join(pb)
    } else {
        pb.to_path_buf()
    };
    normalize(&abs)
}

/// Collapse `.` and `..` components of an absolute path.
fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}
