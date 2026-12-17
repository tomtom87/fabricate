//! The multi-language code graph (s44): shared infrastructure for the
//! per-language extractors. `walk_files` is the module's only reader;
//! each extractor is pure over the path-to-content map and yields a
//! `LangGraph`, which `package_level` and `module_level` lift to the
//! crate-level and module-level views. No timers (docs/RULES.md §1).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::{json, Value};

pub mod go;
pub mod js;
pub mod python;

pub use go::go_graph;
pub use js::js_graph;
pub use python::python_graph;

/// The dir names `walk_files` never descends into.
pub const IGNORED_DIRS: &[&str] = &[
    ".git",
    ".venv",
    "venv",
    "__pycache__",
    "node_modules",
    "target",
    "dist",
    "build",
    ".tox",
    ".pytest_cache",
    "vendor",
];

/// Every regular file under `root` as a root-relative path with forward
/// slashes, sorted ascending. Skips dirs named in `IGNORED_DIRS` and
/// every dir whose name starts with '.'; skips symlinks entirely (never
/// followed: cycle guard). Unreadable dirs are skipped silently. Never
/// panics.
pub fn walk_files(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    walk(root, "", &mut out);
    out.sort();
    out
}

/// `walk_files` recursion: one dir's entries, appending the regular
/// files' root-relative paths and recursing into the non-ignored dirs.
fn walk(dir: &Path, rel: &str, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
            continue;
        };
        let ft = meta.file_type();
        if ft.is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        if ft.is_dir() {
            if IGNORED_DIRS.contains(&name.as_str()) || name.starts_with('.') {
                continue;
            }
            walk(&entry.path(), &rel, out);
        } else if ft.is_file() {
            out.push(rel);
        }
    }
}

/// One language's extracted graph. `packages` and `modules` are node
/// JSON objects (built with `pkg_node` / `mod_node`); `imports` are
/// (from module id, to module-or-package id) pairs, unsorted, may
/// repeat.
#[derive(Debug, Clone, Default)]
pub struct LangGraph {
    /// The language's id ("python", "javascript", "go").
    pub language: &'static str,
    /// The package nodes.
    pub packages: Vec<Value>,
    /// The module nodes.
    pub modules: Vec<Value>,
    /// The (from module id, to module-or-package id) import pairs.
    pub imports: Vec<(String, String)>,
}

/// The crate-level view of `g`: the package nodes sorted by id, and
/// each import lifted to (the package of `from`, `to` when `to` is a
/// package id else the package of `to`), skipped when either side has
/// no package or both lift to the same one; the edges are
/// `{"from","to","kind":"imports"}`, sorted by (from, to, kind) and
/// deduped.
pub fn package_level(g: &LangGraph) -> (Vec<Value>, Vec<Value>) {
    let pkg_ids: BTreeSet<String> = g
        .packages
        .iter()
        .filter_map(|p| p.get("id").and_then(Value::as_str))
        .map(str::to_string)
        .collect();
    let mut pkg_of: BTreeMap<String, String> = BTreeMap::new();
    for m in &g.modules {
        let Some(id) = m.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(pkg) = m.get("package").and_then(Value::as_str) else {
            continue;
        };
        pkg_of.insert(id.to_string(), pkg.to_string());
    }
    let lift = |id: &str| -> Option<String> {
        if pkg_ids.contains(id) {
            Some(id.to_string())
        } else {
            pkg_of.get(id).cloned()
        }
    };
    let mut edges: Vec<(String, String, String)> = Vec::new();
    for (from, to) in &g.imports {
        let Some(f) = lift(from) else {
            continue;
        };
        let Some(t) = lift(to) else {
            continue;
        };
        if f != t {
            edges.push((f, t, "imports".to_string()));
        }
    }
    let mut packages = g.packages.clone();
    packages.sort_by(|a, b| node_id(a).cmp(node_id(b)));
    (packages, edge_values(&edges))
}

/// The module-level view of `g`: the package nodes sorted by id, then
/// the module nodes sorted by id; one `{"from": package id, "to":
/// module id, "kind": "contains"}` edge per module whose package is
/// non-null, plus one `{"from","to","kind":"imports"}` edge per import
/// whose ends differ; the edges sorted by (from, to, kind) and deduped.
pub fn module_level(g: &LangGraph) -> (Vec<Value>, Vec<Value>) {
    let mut nodes: Vec<Value> = g.packages.clone();
    nodes.sort_by(|a, b| node_id(a).cmp(node_id(b)));
    let mut modules = g.modules.clone();
    modules.sort_by(|a, b| node_id(a).cmp(node_id(b)));
    nodes.extend(modules);
    let mut edges: Vec<(String, String, String)> = Vec::new();
    for m in &g.modules {
        let Some(id) = m.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(pkg) = m.get("package").and_then(Value::as_str) else {
            continue;
        };
        edges.push((pkg.to_string(), id.to_string(), "contains".to_string()));
    }
    for (from, to) in &g.imports {
        if from != to {
            edges.push((from.clone(), to.clone(), "imports".to_string()));
        }
    }
    (nodes, edge_values(&edges))
}

/// A package node: `{"id": "<prefix><name>", "name": "<name>", "kind":
/// "package", "language": "<lang>", "path": "<dir rel to checkout,
/// '.' for the root>"}`.
pub(crate) fn pkg_node(prefix: &str, language: &str, name: &str, path: &str) -> Value {
    json!({
        "id": format!("{prefix}{name}"),
        "name": name,
        "kind": "package",
        "language": language,
        "path": path,
    })
}

/// A module node: `{"id": "<prefix><x>", "name": "<x>", "kind":
/// "module", "language": "<lang>", "package": "<package id>" | null,
/// "path": "<file rel path>"}`.
pub(crate) fn mod_node(
    prefix: &str,
    language: &str,
    name: &str,
    package: Option<&str>,
    path: &str,
) -> Value {
    json!({
        "id": format!("{prefix}{name}"),
        "name": name,
        "kind": "module",
        "language": language,
        "package": package,
        "path": path,
    })
}

/// Join a dir and a relative spec lexically, resolving "." and ".."
/// components; None when ".." would escape the root.
pub(crate) fn normalize_rel(dir: &str, spec: &str) -> Option<String> {
    let mut parts: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
    for p in spec.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    Some(parts.join("/"))
}

/// The parent dir of a relative file path ("" for a root file).
pub(crate) fn parent_dir(p: &str) -> &str {
    p.rfind('/').map_or("", |i| &p[..i])
}

/// The nearest dir in `dirs` that is `dir` itself or one of its
/// ancestors, walking up from `dir` ("" the root checked last); None
/// when no ancestor dir is in `dirs`.
pub(crate) fn nearest_ancestor(dir: &str, dirs: &BTreeSet<String>) -> Option<String> {
    let mut cur = dir;
    loop {
        if dirs.contains(cur) {
            return Some(cur.to_string());
        }
        if cur.is_empty() {
            return None;
        }
        cur = parent_dir(cur);
    }
}

/// `src` with its C-style comments removed: `//` to the end of its
/// line and `/* */` spans (the newlines inside a span are kept), but
/// never inside a '...', "..." or `...` string, whose content is kept
/// verbatim.
pub(crate) fn strip_c_comments(src: &str) -> String {
    let chars: Vec<char> = src.chars().collect();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\'' || c == '"' || c == '`' {
            let end = string_end(&chars, i).unwrap_or(chars.len());
            out.extend(chars[i..end].iter());
            i = end;
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                if chars[i] == '\n' {
                    out.push('\n');
                }
                i += 1;
            }
            i = (i + 2).min(chars.len());
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

/// The content of the quoted string that opens at `chars[start]` (a
/// ' " or ` quote) and the index just past its closing quote; None
/// when the string is unterminated. ' and " honour backslash escapes;
/// backtick strings are raw.
pub(crate) fn quoted_string(chars: &[char], start: usize) -> Option<(String, usize)> {
    let end = string_end(chars, start)?;
    let content: String = chars[start + 1..end - 1].iter().collect();
    Some((content, end))
}

/// The index just past the closing quote of the string that opens at
/// `chars[start]`; None when the string is unterminated.
fn string_end(chars: &[char], start: usize) -> Option<usize> {
    let q = chars[start];
    let mut i = start + 1;
    while i < chars.len() {
        let d = chars[i];
        if d == q {
            return Some(i + 1);
        }
        if d == '\\' && q != '`' && i + 1 < chars.len() {
            i += 2;
        } else {
            i += 1;
        }
    }
    None
}

/// The (from, to, kind) triples sorted by (from, to, kind) and deduped,
/// as edge JSON objects.
pub(crate) fn edge_values(edges: &[(String, String, String)]) -> Vec<Value> {
    let mut sorted = edges.to_vec();
    sorted.sort();
    sorted.dedup();
    sorted
        .into_iter()
        .map(|(from, to, kind)| json!({ "from": from, "to": to, "kind": kind }))
        .collect()
}

/// A node's "id" string ("" when absent).
fn node_id(n: &Value) -> &str {
    n.get("id").and_then(Value::as_str).unwrap_or("")
}
