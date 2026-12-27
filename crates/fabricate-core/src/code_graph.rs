//! The managed repo's code dependency graph as one read-only JSON object
//! (s23, s44): the Rust workspace crates as nodes with the dependencies
//! between them as edges, merged in polyglot repos with the Python,
//! JavaScript/TypeScript and Go packages and modules that `lang_graph`
//! extracts from the checkout's source files.
//!
//! The Rust part is built from `cargo metadata --format-version 1
//! --no-deps` run in the checkout root (when it holds a Cargo.toml) or
//! in each topmost nested dir that does; the other languages come from
//! the files `lang_graph::walk_files` lists. The checkout is only read;
//! nothing is written, no lock is taken, no timer is used
//! (docs/RULES.md §1).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config::Config;
use crate::lang_graph;

/// The crate dependency graph of the parsed `cargo metadata` output:
/// workspace crates as nodes, dependencies between them as edges. Pure:
/// no process, no IO.
///
/// Nodes are the `packages` whose `id` is in `workspace_members` (all
/// packages when `workspace_members` is absent), sorted by name. Edges are
/// the dependencies of a workspace package on another workspace package,
/// sorted by (from, to, kind) with duplicates removed.
pub fn graph_from_metadata(meta: &Value) -> Result<(Vec<Value>, Vec<Value>), String> {
    let ws_pkgs = workspace_packages(meta)?;
    let root = meta
        .get("workspace_root")
        .and_then(Value::as_str)
        .unwrap_or("");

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

/// One workspace crate's root source file (s30a1): the crate's name, its
/// dir relative to the workspace root (same rule as the graph nodes'
/// `path`, "." for the root package), and the absolute path of its root
/// source, all with forward slashes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrateRoot {
    pub name: String,
    pub dir: String,
    pub root_file: String,
}

/// The workspace crates' root source files, one per workspace package
/// that has a lib or bin target, sorted by name. The root file is the
/// `src_path` of the target whose `kind` array contains "lib", else the
/// first target whose `kind` array contains "bin"; a package with
/// neither is skipped. Pure: no process, no IO.
pub fn crate_roots(meta: &Value) -> Result<Vec<CrateRoot>, String> {
    let root = meta
        .get("workspace_root")
        .and_then(Value::as_str)
        .unwrap_or("");
    let mut roots = Vec::new();
    for p in workspace_packages(meta)? {
        let Some(targets) = p.get("targets").and_then(Value::as_array) else {
            continue;
        };
        let Some(src) = targets
            .iter()
            .find(|t| has_kind(t, "lib"))
            .or_else(|| targets.iter().find(|t| has_kind(t, "bin")))
            .and_then(|t| t.get("src_path").and_then(Value::as_str))
        else {
            continue;
        };
        let manifest = p.get("manifest_path").and_then(Value::as_str).unwrap_or("");
        roots.push(CrateRoot {
            name: p
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            dir: node_path(manifest, root),
            root_file: src.replace('\\', "/"),
        });
    }
    roots.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(roots)
}

/// The source files of the given crate roots (s30a4): each root file
/// and, recursively, the files of its `mod NAME;` declarations (the
/// `NAME.rs` then `NAME/mod.rs` rule `module_graph` uses), keyed by
/// absolute path with forward slashes. Only files that exist are read;
/// unreadable and missing files are skipped. The module's only IO.
pub fn read_sources(roots: &[CrateRoot]) -> BTreeMap<String, String> {
    let mut files = BTreeMap::new();
    let mut seen = HashSet::new();
    for c in roots {
        read_tree(
            &c.root_file,
            &parent_dir(&c.root_file),
            &mut files,
            &mut seen,
        );
    }
    files
}

/// `read_sources` for one file: reads it (skipping it when absent or
/// unreadable), records it, and follows its file-module declarations.
/// A file already in `seen` (read earlier in the call, or reached
/// again through a `mod` cycle) is not read or followed again. Inline
/// modules have no file of their own, so only `mod NAME;` is followed;
/// their declarations stay in the same file and the same `lookup` dir.
fn read_tree(
    file: &str,
    lookup: &str,
    files: &mut BTreeMap<String, String>,
    seen: &mut HashSet<String>,
) {
    if !seen.insert(file.to_owned()) {
        return;
    }
    let Ok(src) = std::fs::read_to_string(file) else {
        return;
    };
    files.insert(file.to_owned(), src.clone());
    let mut in_block = false;
    for line in src.lines() {
        let cleaned = clean_line(line, &mut in_block);
        if let Some((name, false)) = mod_decl(&cleaned) {
            let (f, alt) = mod_file_candidates(lookup, &name);
            let next = if Path::new(&f).is_file() {
                f
            } else if Path::new(&alt).is_file() {
                alt
            } else {
                continue;
            };
            read_tree(&next, &format!("{lookup}/{name}"), files, seen);
        }
    }
}

/// The module graph of the given crates (s30a2): every module reached
/// from a crate root as a node, the parent-child relations as
/// "contains" edges, and the `use` statements as "uses" edges
/// (s30a3). `code_graph_modules` combines these with the crate nodes
/// and crate edges from `graph_from_metadata`.
/// Pure: no process, no IO; `files` maps absolute file paths
/// (forward slashes) to source text.
///
/// Line-based: `mod NAME;` and `mod NAME {` are recognised per line
/// after trimming, with optional `pub`, `pub(crate)`, `pub(super)`,
/// `pub(in ...)` visibility and leading `#[...]` attributes; lines
/// inside `//` and `/* */` comments are ignored. Macros, cfg gating,
/// `#[path]` and `include!` are not understood; mods inside functions
/// belong to the enclosing module. A `mod x;` whose file is absent
/// still yields a node (path = the declaring file) with no children.
///
/// A "uses" edge runs from the module (or the crate node, the package
/// name) containing the statement to the deepest known module the
/// path resolves to: `crate::` starts at the enclosing crate, a
/// workspace crate's ident at that crate, `self::` at the containing
/// module, `super::` at the parent module (further `super::`s walk
/// further up). Grouped `a::{b, c}` items and `a::*` resolve their
/// prefix. Paths to external crates and self-edges give no edge.
pub fn module_graph(
    crates: &[CrateRoot],
    files: &BTreeMap<String, String>,
) -> (Vec<Value>, Vec<Value>) {
    let mut scan = Scan {
        nodes: Vec::new(),
        edges: Vec::new(),
        uses: Vec::new(),
        parents: BTreeMap::new(),
    };
    for c in crates {
        let Some(src) = files.get(&c.root_file) else {
            continue;
        };
        let ctx = ModCtx {
            id: c.name.replace('-', "_"),
            parent: c.name.clone(),
            crate_name: c.name.clone(),
            lookup: parent_dir(&c.root_file),
            file: c.root_file.clone(),
        };
        // The files scanned for this crate, guarding against `mod`
        // cycles (a file already scanned is not scanned again).
        let mut scanned: HashSet<String> = HashSet::new();
        scan_file(
            src,
            &ctx,
            &workspace_root(&c.root_file, &c.dir),
            files,
            &mut scan,
            &mut scanned,
        );
    }
    // The first occurrence of an id wins; then sort by id.
    scan.nodes.sort_by(|a, b| a.0.cmp(&b.0));
    scan.nodes.dedup_by(|a, b| a.0 == b.0);
    // Resolve the collected `use` statements against the finished
    // module tree, before the nodes are moved into their values.
    let known: HashSet<String> = scan.nodes.iter().map(|(id, _)| id.clone()).collect();
    let crate_by_ident: BTreeMap<String, String> = crates
        .iter()
        .map(|c| (c.name.replace('-', "_"), c.name.clone()))
        .collect();
    for u in &scan.uses {
        for path in expand_use_paths(&u.path) {
            let Some(target) = resolve_use(
                &path,
                &u.from,
                &u.crate_name,
                &crate_by_ident,
                &scan.parents,
                &known,
            ) else {
                continue;
            };
            if target != u.from {
                scan.edges.push((u.from.clone(), target, "uses".to_owned()));
            }
        }
    }
    let module_nodes = scan.nodes.into_iter().map(|(_, n)| n).collect();
    scan.edges.sort();
    scan.edges.dedup();
    let all_edges = scan
        .edges
        .into_iter()
        .map(|(from, to, kind)| json!({ "from": from, "to": to, "kind": kind }))
        .collect();
    (module_nodes, all_edges)
}

/// The module context of the body being scanned: the id prefix for
/// child modules (the crate ident at the root, a module id below), the
/// id used as `from` for the children's edges (the package name at the
/// root, the module's own id below), the package name (the node's
/// `crate` field), the dir where a child `mod x;` resolves to `x.rs`
/// then `x/mod.rs`, and the file the body is written in.
struct ModCtx {
    id: String,
    parent: String,
    crate_name: String,
    lookup: String,
    file: String,
}

/// A `use` statement found while scanning (s30a3): the module or crate
/// node containing the statement, the package it is written in, and
/// the path text (no ';', comments already removed).
#[derive(Debug)]
struct UseStmt {
    from: String,
    crate_name: String,
    path: String,
}

/// The state accumulated while scanning the crates' module trees: the
/// module nodes, the edges, the collected `use` statements, and the
/// id-to-parent map (a module id to its parent's node id, a module id
/// or the crate node's package name) kept for `super` resolution.
struct Scan {
    nodes: Vec<(String, Value)>,
    edges: Vec<(String, String, String)>,
    uses: Vec<UseStmt>,
    parents: BTreeMap<String, String>,
}

/// The `mod` declarations and `use` statements of one file. A
/// declaration belongs to the innermost inline module still open; a
/// file module's own file is scanned recursively, unless it is
/// already in `scanned` (scanned earlier for this crate, or reached
/// again through a `mod` cycle): then only the module node and its
/// contains edge are emitted. `in_block` carries the `/* */` state
/// across lines, `depth` counts braces, `stack` holds the open inline
/// modules with the brace depth their opening `{` reached, and a
/// `use` statement may span lines until its `;`.
fn scan_file(
    src: &str,
    ctx: &ModCtx,
    ws_root: &str,
    files: &BTreeMap<String, String>,
    scan: &mut Scan,
    scanned: &mut HashSet<String>,
) {
    scanned.insert(ctx.file.clone());
    let mut in_block = false;
    let mut depth: i32 = 0;
    let mut stack: Vec<(ModCtx, i32)> = Vec::new();
    let mut use_acc: Option<String> = None;
    for line in src.lines() {
        let cleaned = clean_line(line, &mut in_block);
        let cur = stack.last().map_or(ctx, |(c, _)| c);
        // Accumulate a (possibly multi-line) `use` statement until ';'.
        let use_path = if let Some(acc) = use_acc.take() {
            let joined = format!("{acc} {cleaned}");
            match joined.find(';') {
                Some(i) => Some(joined[..i].to_owned()),
                None => {
                    use_acc = Some(joined);
                    None
                }
            }
        } else if let Some(rest) = use_decl(&cleaned) {
            match rest.find(';') {
                Some(i) => Some(rest[..i].to_owned()),
                None => {
                    use_acc = Some(rest);
                    None
                }
            }
        } else {
            None
        };
        if let Some(path) = use_path {
            scan.uses.push(UseStmt {
                from: cur.parent.clone(),
                crate_name: cur.crate_name.clone(),
                path,
            });
        }
        if let Some((name, inline)) = mod_decl(&cleaned) {
            let id = format!("{}::{name}", cur.id);
            let child_lookup = format!("{}/{}", cur.lookup, name);
            if inline {
                push_node(
                    scan,
                    &id,
                    &name,
                    &cur.crate_name,
                    &cur.file,
                    ws_root,
                    &cur.parent,
                );
                scan.edges
                    .push((cur.parent.clone(), id.clone(), "contains".to_owned()));
                stack.push((
                    ModCtx {
                        parent: id.clone(),
                        id,
                        crate_name: cur.crate_name.clone(),
                        lookup: child_lookup,
                        file: cur.file.clone(),
                    },
                    depth + 1,
                ));
            } else {
                let (file, alt) = mod_file_candidates(&cur.lookup, &name);
                let resolved = if files.contains_key(&file) {
                    Some(file)
                } else if files.contains_key(&alt) {
                    Some(alt)
                } else {
                    None
                };
                let parent = cur.parent.clone();
                match resolved {
                    Some(f) => {
                        push_node(scan, &id, &name, &cur.crate_name, &f, ws_root, &parent);
                        scan.edges.push((parent, id.clone(), "contains".to_owned()));
                        if let Some(child_src) = files.get(&f) {
                            if !scanned.contains(&f) {
                                scan_file(
                                    child_src,
                                    &ModCtx {
                                        parent: id.clone(),
                                        id,
                                        crate_name: cur.crate_name.clone(),
                                        lookup: child_lookup,
                                        file: f,
                                    },
                                    ws_root,
                                    files,
                                    scan,
                                    scanned,
                                );
                            }
                        }
                    }
                    None => {
                        // No file: the node keeps the declaring file and
                        // has no children.
                        push_node(
                            scan,
                            &id,
                            &name,
                            &cur.crate_name,
                            &cur.file,
                            ws_root,
                            &parent,
                        );
                        scan.edges.push((parent, id, "contains".to_owned()));
                    }
                }
            }
        }
        for c in cleaned.chars() {
            depth += match c {
                '{' => 1,
                '}' => -1,
                _ => 0,
            };
        }
        while let Some((_, open)) = stack.last() {
            if *open > depth {
                stack.pop();
            } else {
                break;
            }
        }
    }
}

/// One module node, keyed by id: the first occurrence of an id wins.
/// `scan.parents` records the id's parent node id for `super`
/// resolution.
fn push_node(
    scan: &mut Scan,
    id: &str,
    name: &str,
    crate_name: &str,
    file: &str,
    ws_root: &str,
    parent: &str,
) {
    if scan.nodes.iter().any(|(n, _)| n == id) {
        return;
    }
    scan.parents.insert(id.to_owned(), parent.to_owned());
    scan.nodes.push((
        id.to_owned(),
        json!({
            "id": id,
            "name": name,
            "kind": "module",
            "crate": crate_name,
            "path": rel_to_root(file, ws_root),
        }),
    ));
}

/// The line with comment content removed (updating the `/* */` state
/// across lines) and string contents dropped, so brace counting and
/// `mod` detection see only code.
fn clean_line(line: &str, in_block: &mut bool) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_string = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if *in_block {
            if c == '*' && chars.peek() == Some(&'/') {
                chars.next();
                *in_block = false;
            }
            continue;
        }
        if in_string {
            if c == '\\' {
                chars.next();
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '/' => match chars.peek() {
                Some(&'/') => break,
                Some(&'*') => {
                    chars.next();
                    *in_block = true;
                }
                _ => out.push(c),
            },
            c => out.push(c),
        }
    }
    out
}

/// A cleaned line with leading `#[...]` attributes and an optional
/// `pub`, `pub(crate)`, `pub(super)`, `pub(in ...)` visibility
/// stripped; empty when an attribute or visibility is unbalanced.
fn strip_attrs_and_pub(line: &str) -> &str {
    let mut rest = line.trim();
    while let Some(r) = rest.strip_prefix("#[") {
        let Some(end) = r.find(']') else {
            return "";
        };
        rest = r[end + 1..].trim_start();
    }
    if let Some(r) = rest.strip_prefix("pub") {
        rest = if r.starts_with('(') {
            match r.find(')') {
                Some(end) => &r[end + 1..],
                None => return "",
            }
        } else if r.is_empty() || r.as_bytes()[0].is_ascii_whitespace() {
            r
        } else {
            return "";
        };
    }
    rest.trim_start()
}

/// A `mod NAME;` or `mod NAME {` declaration in a cleaned line: the
/// name and whether the module is inline. Optional `pub`,
/// `pub(crate)`, `pub(super)`, `pub(in ...)` and leading `#[...]`
/// attributes are allowed.
fn mod_decl(line: &str) -> Option<(String, bool)> {
    let after_mod = strip_attrs_and_pub(line).strip_prefix("mod")?;
    if !after_mod.is_empty() && !after_mod.as_bytes()[0].is_ascii_whitespace() {
        return None;
    }
    let t = after_mod.trim_start();
    let name: String = t
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if name.is_empty() {
        return None;
    }
    let after = t[name.len()..].trim_start();
    if after.starts_with(';') {
        Some((name, false))
    } else if after.starts_with('{') {
        Some((name, true))
    } else {
        None
    }
}

/// The two candidate files of a `mod NAME;` declaration in a module
/// whose file-module dir is `lookup`, forward slashes, in the order
/// `read_sources` and `module_graph` try them: `NAME.rs` then
/// `NAME/mod.rs`.
fn mod_file_candidates(lookup: &str, name: &str) -> (String, String) {
    (
        format!("{lookup}/{name}.rs"),
        format!("{lookup}/{name}/mod.rs"),
    )
}

/// The path text of a `use` statement in a cleaned line, if the line
/// starts one: everything after `use`, with optional `#[...]`
/// attributes and `pub`/`pub(...)` visibility stripped.
fn use_decl(line: &str) -> Option<String> {
    let after = strip_attrs_and_pub(line).strip_prefix("use")?;
    if !after.is_empty() && !after.as_bytes()[0].is_ascii_whitespace() {
        return None;
    }
    Some(after.trim_start().to_owned())
}

/// The simple paths of one `use` path text (no ';'): grouped
/// `a::{b, c}` items expand to `a::b` and `a::c` (recursively), and
/// `a::*` collapses to `a`.
fn expand_use_paths(path: &str) -> Vec<String> {
    let path = path.trim();
    if let Some(star) = path.find('*') {
        return vec![path[..star].trim_end_matches("::").to_owned()];
    }
    if let Some(open) = path.find('{') {
        let prefix = &path[..open];
        let close = path.rfind('}').unwrap_or(path.len());
        let mut out = Vec::new();
        for item in path[open + 1..close].split(',') {
            let item = item.trim();
            if !item.is_empty() {
                out.extend(expand_use_paths(&format!("{prefix}{item}")));
            }
        }
        return out;
    }
    vec![path.to_owned()]
}

/// The target node id of one simple `use` path: the first segment
/// picks the starting node (`crate` the enclosing crate, `self` the
/// module containing the statement, `super` the parent module, any
/// other ident a workspace crate by its crate ident), and the
/// remaining segments follow known module nodes as far as they go.
/// `None` for paths to external crates and for `super`s past the
/// crate root.
fn resolve_use(
    path: &str,
    from: &str,
    crate_name: &str,
    crate_by_ident: &BTreeMap<String, String>,
    parents: &BTreeMap<String, String>,
    known: &HashSet<String>,
) -> Option<String> {
    let segs: Vec<&str> = path.split("::").filter(|s| !s.is_empty()).collect();
    // (target node id, prefix for child module ids, next segment)
    let (mut target, mut prefix, next): (String, String, usize) = match *segs.first()? {
        "crate" => (crate_name.to_owned(), crate_name.replace('-', "_"), 1),
        "self" => (from.to_owned(), ident_prefix(from), 1),
        "super" => {
            let mut cur = from.to_owned();
            let mut i = 0usize;
            while i < segs.len() && segs[i] == "super" {
                cur = parents.get(&cur)?.clone();
                i += 1;
            }
            let prefix = ident_prefix(&cur);
            (cur, prefix, i)
        }
        other => {
            let pkg = crate_by_ident.get(other)?.clone();
            (pkg, other.to_string(), 1)
        }
    };
    for s in &segs[next..] {
        let candidate = format!("{prefix}::{s}");
        if known.contains(&candidate) {
            prefix = candidate.clone();
            target = candidate;
        } else {
            break;
        }
    }
    Some(target)
}

/// The prefix a node id uses for its children: the id itself for a
/// module, the crate ident (dashes to underscores) for a crate node.
fn ident_prefix(node: &str) -> String {
    if node.contains("::") {
        node.to_owned()
    } else {
        node.replace('-', "_")
    }
}

/// Whether a target's `kind` array contains `kind` (e.g. "lib", "bin").
fn has_kind(target: &Value, kind: &str) -> bool {
    target
        .get("kind")
        .and_then(Value::as_array)
        .is_some_and(|kinds| kinds.iter().any(|k| k.as_str() == Some(kind)))
}

/// The workspace packages, in metadata order: the `packages` whose `id`
/// is in `workspace_members` (all packages when the member list is
/// absent).
fn workspace_packages(meta: &Value) -> Result<Vec<&Value>, String> {
    let packages = meta
        .get("packages")
        .and_then(Value::as_array)
        .ok_or("metadata has no packages array")?;
    let members: Option<HashSet<&str>> = meta
        .get("workspace_members")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect::<HashSet<_>>());
    Ok(packages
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
        .collect())
}

/// The graph at one level: `"crate"` (the default) is [`code_graph`],
/// `"module"` is [`code_graph_modules`]; any other level is an error
/// naming it.
pub fn graph_at_level(cfg: &Config, level: &str) -> Result<Value, String> {
    match level {
        "crate" => Ok(code_graph(cfg)),
        "module" => Ok(code_graph_modules(cfg)),
        other => Err(format!("level must be one of crate, module (got {other})")),
    }
}

/// The managed repo's code dependency graph (s44): one JSON object,
/// never an error and never a panic. The nodes are the Rust crate nodes
/// (sorted by name) followed, per language in the order python,
/// javascript, go, the language's package nodes; the edges are the Rust
/// crate edges plus the package-level import edges, sorted by
/// (from, to, kind) with duplicates removed. The error cases carry
/// `ok: false` and an `error` string with empty nodes/edges and no
/// languages. The checkout is only read.
pub fn code_graph(cfg: &Config) -> Value {
    let checkout = match checkout_dir(cfg) {
        Some(c) => c,
        None => {
            return view(
                cfg,
                false,
                Some("no repo checkout is configured"),
                &[],
                &[],
                &[],
            )
        }
    };
    let (rust, py, js, go, languages) = match graph_parts(&checkout) {
        Ok(p) => p,
        Err(e) => return view(cfg, false, Some(&e), &[], &[], &[]),
    };
    if languages.is_empty() {
        return view(
            cfg,
            false,
            Some(&no_sources_error(&checkout)),
            &[],
            &[],
            &[],
        );
    }
    let mut nodes = rust.crate_nodes;
    let mut edges = rust.crate_edges;
    for g in [&py, &js, &go] {
        if g.modules.is_empty() {
            continue;
        }
        let (packages, pkg_edges) = lang_graph::package_level(g);
        nodes.extend(packages);
        edges.extend(pkg_edges);
    }
    sort_edges(&mut edges);
    view(cfg, true, None, &languages, &nodes, &edges)
}

/// The managed repo's code and module graph (s30a4, s44): one JSON
/// object, never an error and never a panic, the same shape as
/// `code_graph`. The nodes are the Rust crate nodes (sorted by name)
/// followed by the Rust module nodes (sorted by id) and, per language
/// in the order python, javascript, go, the language's package and
/// module nodes; the edges are the Rust crate, "contains" and "uses"
/// edges plus the module-level edges of the other languages, sorted by
/// (from, to, kind) with duplicates removed. The error cases are the
/// same as `code_graph`'s. The checkout is only read.
pub fn code_graph_modules(cfg: &Config) -> Value {
    let checkout = match checkout_dir(cfg) {
        Some(c) => c,
        None => {
            return view(
                cfg,
                false,
                Some("no repo checkout is configured"),
                &[],
                &[],
                &[],
            )
        }
    };
    let (rust, py, js, go, languages) = match graph_parts(&checkout) {
        Ok(p) => p,
        Err(e) => return view(cfg, false, Some(&e), &[], &[], &[]),
    };
    if languages.is_empty() {
        return view(
            cfg,
            false,
            Some(&no_sources_error(&checkout)),
            &[],
            &[],
            &[],
        );
    }
    let mut nodes = rust.crate_nodes;
    nodes.extend(rust.module_nodes);
    let mut edges = rust.crate_edges;
    edges.extend(rust.module_edges);
    for g in [&py, &js, &go] {
        if g.modules.is_empty() {
            continue;
        }
        let (lang_nodes, lang_edges) = lang_graph::module_level(g);
        nodes.extend(lang_nodes);
        edges.extend(lang_edges);
    }
    sort_edges(&mut edges);
    view(cfg, true, None, &languages, &nodes, &edges)
}

/// The blast radius of the changed files (specs/qa-impact-job.md,
/// GH-106): the changed modules plus their direct dependants, and the
/// direct dependants that have no tests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Impact {
    /// The changed modules plus their direct dependants, as
    /// repo-relative node paths, sorted and deduplicated.
    pub blast_radius: Vec<String>,
    /// The direct dependants (never the changed modules themselves)
    /// that have no tests, as repo-relative node paths, sorted and
    /// deduplicated.
    pub untested: Vec<String>,
}

/// The edge kinds that are dependencies: `"uses"` (Rust), `"imports"`
/// (Python/JavaScript/Go) and `"normal"` (a crate dependency).
/// `"contains"` edges are not dependencies.
const DEP_KINDS: &[&str] = &["uses", "imports", "normal"];

/// The blast radius of the files `changed` in the checkout at `root`
/// (specs/qa-impact-job.md, GH-106). The module-level graph of the
/// checkout is assembled exactly as [`code_graph_modules`] does. The
/// changed modules are every node (crate, module or package) whose
/// `path` equals a changed file, or whose `path` is a directory prefix
/// of a changed file when the node is a package (changed paths are
/// repo-relative with `/` separators); a changed file that matches no
/// node contributes nothing. The direct dependants are every `from` of
/// a dependency edge into a changed module. `blast_radius` is the
/// changed modules plus their direct dependants; `untested` is the
/// direct dependants (never the changed modules themselves) that are
/// not tested — a dependant is tested when its own file (read from
/// `root`) carries a test marker for its language (Rust: `#[test]`,
/// `#[cfg(test)]` or `#[tokio::test]`; Python: `def test_` or
/// `class Test`; JavaScript/TypeScript: `test(`, `it(` or `describe(`;
/// Go: `func Test`), when it is itself a test file (a path under a
/// `tests/` or `test/` dir, or named `*_test.go`, `test_*.py`,
/// `*.test.*` or `*.spec.*`), or when one of its own direct dependants
/// (the same dependency edge kinds) is a test file; a file that cannot
/// be read counts as untested. When the graph cannot be built (a
/// `cargo metadata` failure, or no sources) the result is empty. Only
/// files under `root` are read; the function never panics.
pub fn impact(root: &Path, changed: &[String]) -> Impact {
    let empty = Impact {
        blast_radius: Vec::new(),
        untested: Vec::new(),
    };
    let (rust, py, js, go, languages) = match graph_parts(root) {
        Ok(p) => p,
        Err(_) => return empty,
    };
    if languages.is_empty() {
        return empty;
    }
    // The module-level graph, assembled exactly as `code_graph_modules`.
    let mut nodes = rust.crate_nodes;
    nodes.extend(rust.module_nodes);
    let mut edges = rust.crate_edges;
    edges.extend(rust.module_edges);
    for g in [&py, &js, &go] {
        if g.modules.is_empty() {
            continue;
        }
        let (lang_nodes, lang_edges) = lang_graph::module_level(g);
        nodes.extend(lang_nodes);
        edges.extend(lang_edges);
    }
    let by_id: BTreeMap<&str, &Value> = nodes
        .iter()
        .filter_map(|n| n.get("id").and_then(Value::as_str).map(|id| (id, n)))
        .collect();

    // The changed modules: every node whose `path` equals a changed
    // file, or whose `path` is a directory prefix of one when the node
    // is a package.
    let mut changed_ids: BTreeSet<String> = BTreeSet::new();
    for n in &nodes {
        let Some(path) = n.get("path").and_then(Value::as_str) else {
            continue;
        };
        let is_package = n.get("kind").and_then(Value::as_str) == Some("package");
        let hit = changed.iter().any(|c| {
            c.as_str() == path
                || (is_package && (path == "." || c.starts_with(&format!("{path}/"))))
        });
        if hit {
            if let Some(id) = n.get("id").and_then(Value::as_str) {
                changed_ids.insert(id.to_owned());
            }
        }
    }

    // The direct dependants: every `from` of a dependency edge into a
    // changed module.
    let dependants: BTreeSet<String> = edges
        .iter()
        .filter(|e| DEP_KINDS.contains(&e.get("kind").and_then(Value::as_str).unwrap_or("")))
        .filter(|e| {
            e.get("to")
                .and_then(Value::as_str)
                .is_some_and(|to| changed_ids.contains(to))
        })
        .filter_map(|e| e.get("from").and_then(Value::as_str).map(str::to_owned))
        .collect();

    // The direct dependants of every node (dependency edges only), for
    // the "a direct dependant is a test file" test: a dependency edge
    // runs from the dependant to the dependency, so key the map by
    // `to` and store `from`.
    let dependants_of: BTreeMap<&str, Vec<&str>> = edges
        .iter()
        .filter(|e| DEP_KINDS.contains(&e.get("kind").and_then(Value::as_str).unwrap_or("")))
        .fold(BTreeMap::new(), |mut m, e| {
            if let (Some(from), Some(to)) = (
                e.get("from").and_then(Value::as_str),
                e.get("to").and_then(Value::as_str),
            ) {
                m.entry(to).or_default().push(from);
            }
            m
        });

    // A node's repo-relative path, falling back to its id.
    let node_path = |n: &Value| -> String {
        n.get("path")
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| n.get("id").and_then(Value::as_str).unwrap_or(""))
            .to_owned()
    };

    let mut blast: BTreeSet<String> = BTreeSet::new();
    for id in changed_ids.iter().chain(dependants.iter()) {
        if let Some(n) = by_id.get(id.as_str()) {
            blast.insert(node_path(n));
        }
    }

    // A test file: a path under a `tests/` or `test/` dir, or named
    // `*_test.go`, `test_*.py`, `*.test.*` or `*.spec.*`.
    let is_test_file = |path: &str| {
        let mut parts = path.split('/');
        let name = parts.next_back().unwrap_or("");
        parts.any(|p| p == "tests" || p == "test")
            || name.ends_with("_test.go")
            || (name.starts_with("test_") && name.ends_with(".py"))
            || name.contains(".test.")
            || name.contains(".spec.")
    };

    // The test markers of a node's file, by its language (the node's
    // `language` field, else the file extension).
    let markers = |n: &Value, path: &str| -> &'static [&'static str] {
        match n.get("language").and_then(Value::as_str) {
            Some("python") => &["def test_", "class Test"],
            Some("javascript") => &["test(", "it(", "describe("],
            Some("go") => &["func Test"],
            Some(_) => &[],
            None => {
                if path.ends_with(".rs") {
                    &["#[test]", "#[cfg(test)]", "#[tokio::test]"]
                } else if path.ends_with(".py") {
                    &["def test_", "class Test"]
                } else if path.ends_with(".go") {
                    &["func Test"]
                } else {
                    &[]
                }
            }
        }
    };

    let tested = |id: &str| -> bool {
        let Some(n) = by_id.get(id) else {
            return false;
        };
        let path = n.get("path").and_then(Value::as_str).unwrap_or("");
        if is_test_file(path) {
            return true;
        }
        // Its own file's test marker; a file that cannot be read counts
        // as untested.
        if let Ok(src) = std::fs::read_to_string(root.join(path)) {
            if markers(n, path).iter().any(|m| src.contains(m)) {
                return true;
            }
        }
        // A direct dependant of its own that is a test file.
        dependants_of.get(id).is_some_and(|ds| {
            ds.iter().any(|d| {
                by_id
                    .get(d)
                    .and_then(|dn| dn.get("path").and_then(Value::as_str))
                    .is_some_and(is_test_file)
            })
        })
    };

    let mut untested: BTreeSet<String> = BTreeSet::new();
    for id in &dependants {
        if changed_ids.contains(id) || tested(id) {
            continue;
        }
        if let Some(n) = by_id.get(id.as_str()) {
            untested.insert(node_path(n));
        }
    }
    Impact {
        blast_radius: blast.into_iter().collect(),
        untested: untested.into_iter().collect(),
    }
}

/// The Rust part of the graph of one checkout (s44): the crate nodes
/// and edges plus the module nodes and edges, every node's `path`
/// relative to the checkout.
#[derive(Debug, Default)]
struct RustGraph {
    crate_nodes: Vec<Value>,
    crate_edges: Vec<Value>,
    module_nodes: Vec<Value>,
    module_edges: Vec<Value>,
}

/// The whole graph of the checkout (s44): the Rust part (when the
/// checkout holds a Cargo.toml anywhere), the Python,
/// JavaScript/TypeScript and Go graphs of the checkout's files, and
/// the present languages in the fixed order ["rust", "python",
/// "javascript", "go"]. The error is the `cargo metadata` failure of
/// one of the Rust roots.
fn graph_parts(
    checkout: &Path,
) -> Result<
    (
        RustGraph,
        lang_graph::LangGraph,
        lang_graph::LangGraph,
        lang_graph::LangGraph,
        Vec<String>,
    ),
    String,
> {
    let walked = lang_graph::walk_files(checkout);
    let rust = rust_graph(checkout, &walked)?;
    let rust_present = rust.is_some();
    let rust = rust.unwrap_or_default();
    let files = read_lang_files(checkout, &walked);
    let py = lang_graph::python_graph(&files);
    let js = lang_graph::js_graph(&files);
    let go = lang_graph::go_graph(&files);
    let languages = present_languages(rust_present, &py, &js, &go);
    Ok((rust, py, js, go, languages))
}

/// The present languages in the fixed order ["rust", "python",
/// "javascript", "go"]: Rust when at least one Rust root ran, a
/// language when its graph has at least one module node.
fn present_languages(
    rust: bool,
    py: &lang_graph::LangGraph,
    js: &lang_graph::LangGraph,
    go: &lang_graph::LangGraph,
) -> Vec<String> {
    let mut out = Vec::new();
    if rust {
        out.push("rust".to_owned());
    }
    if !py.modules.is_empty() {
        out.push("python".to_owned());
    }
    if !js.modules.is_empty() {
        out.push("javascript".to_owned());
    }
    if !go.modules.is_empty() {
        out.push("go".to_owned());
    }
    out
}

/// The error of a checkout with no supported source files at all.
fn no_sources_error(checkout: &Path) -> String {
    format!(
        "no supported source files in {} (Rust, Python, JavaScript/TypeScript, Go)",
        checkout.display()
    )
}

/// The Rust graph of the checkout (s44): the checkout root's graph
/// when it holds a Cargo.toml, else the graphs of the topmost nested
/// Cargo.toml dirs (sorted), each node's `path` prefixed with its
/// subdir; the roots' nodes merged first-id-wins. `None` when the
/// checkout holds no Cargo.toml at all.
fn rust_graph(checkout: &Path, walked: &[String]) -> Result<Option<RustGraph>, String> {
    let roots = rust_roots(checkout, walked);
    if roots.is_empty() {
        return Ok(None);
    }
    let mut graph = RustGraph::default();
    for root in &roots {
        let meta = metadata(&checkout.join(root))?;
        let (mut crate_nodes, crate_edges) = graph_from_metadata(&meta)?;
        let crate_roots = crate_roots(&meta)?;
        let files = read_sources(&crate_roots);
        let (mut module_nodes, module_edges) = module_graph(&crate_roots, &files);
        // The node paths are relative to the crate's workspace root
        // (the subdir for a nested root); prefix them with the subdir.
        if !root.is_empty() {
            for n in crate_nodes.iter_mut().chain(module_nodes.iter_mut()) {
                prefix_path(n, root);
            }
        }
        merge_first_wins(&mut graph.crate_nodes, crate_nodes);
        merge_first_wins(&mut graph.module_nodes, module_nodes);
        graph.crate_edges.extend(crate_edges);
        graph.module_edges.extend(module_edges);
    }
    Ok(Some(graph))
}

/// The Rust roots of the checkout (s44): "" (the checkout itself) when
/// it holds a Cargo.toml, else the dirs of the `walked` Cargo.toml
/// files that are not below another such dir, sorted.
fn rust_roots(checkout: &Path, walked: &[String]) -> Vec<String> {
    if checkout.join("Cargo.toml").is_file() {
        return vec![String::new()];
    }
    let all: Vec<String> = walked
        .iter()
        .filter(|p| p.as_str() == "Cargo.toml" || p.ends_with("/Cargo.toml"))
        .filter_map(|p| p.strip_suffix("/Cargo.toml").map(str::to_string))
        .collect();
    let mut roots: Vec<String> = Vec::new();
    for d in &all {
        if !all
            .iter()
            .any(|o| o != d && d.starts_with(&format!("{o}/")))
        {
            roots.push(d.clone());
        }
    }
    roots.sort();
    roots
}

/// A Rust node's `path` relative to the checkout: the subdir itself
/// for the workspace-root path ".", else the subdir prefixed.
fn prefix_path(node: &mut Value, subdir: &str) {
    let Some(p) = node.get("path").and_then(Value::as_str) else {
        return;
    };
    node["path"] = Value::String(if p == "." {
        subdir.to_owned()
    } else {
        format!("{subdir}/{p}")
    });
}

/// The nodes of `new` appended to `existing`, skipping the ids
/// `existing` already has (the first root's node wins a duplicate id).
fn merge_first_wins(existing: &mut Vec<Value>, new: Vec<Value>) {
    let known: BTreeSet<String> = existing
        .iter()
        .filter_map(|n| n.get("id").and_then(Value::as_str).map(str::to_string))
        .collect();
    existing.extend(new.into_iter().filter(|n| {
        n.get("id")
            .and_then(Value::as_str)
            .is_none_or(|id| !known.contains(id))
    }));
}

/// The checkout's files relevant to a non-Rust extractor (s44): the
/// `.py`, JS/TS source and `.go` files and the `package.json` /
/// `go.mod` manifests, keyed by root-relative path. Files over 1 MiB
/// and unreadable files are skipped.
fn read_lang_files(checkout: &Path, walked: &[String]) -> BTreeMap<String, String> {
    let mut files = BTreeMap::new();
    for rel in walked {
        if !is_lang_file(rel) {
            continue;
        }
        let abs = checkout.join(rel);
        let Ok(meta) = std::fs::metadata(&abs) else {
            continue;
        };
        if meta.len() > 1024 * 1024 {
            continue;
        }
        let Ok(bytes) = std::fs::read(&abs) else {
            continue;
        };
        files.insert(rel.clone(), String::from_utf8_lossy(&bytes).into_owned());
    }
    files
}

/// Whether `rel` is a file one of the non-Rust extractors reads: a
/// `.py`, `.go` or JS/TS source file, or a `package.json` / `go.mod`
/// manifest.
fn is_lang_file(rel: &str) -> bool {
    rel == "package.json"
        || rel.ends_with("/package.json")
        || rel == "go.mod"
        || rel.ends_with("/go.mod")
        || rel.ends_with(".py")
        || rel.ends_with(".go")
        || [".js", ".jsx", ".ts", ".tsx", ".mjs", ".cjs"]
            .iter()
            .any(|e| rel.ends_with(e))
}

/// A JSON edge's (from, to, kind) sort key.
fn edge_key(e: &Value) -> (&str, &str, &str) {
    (
        e.get("from").and_then(Value::as_str).unwrap_or(""),
        e.get("to").and_then(Value::as_str).unwrap_or(""),
        e.get("kind").and_then(Value::as_str).unwrap_or(""),
    )
}

/// The edges sorted by (from, to, kind) with duplicates removed.
fn sort_edges(edges: &mut Vec<Value>) {
    edges.sort_by(|a, b| edge_key(a).cmp(&edge_key(b)));
    edges.dedup();
}

/// `repo.checkout` as a PathBuf, None when absent.
fn checkout_dir(cfg: &Config) -> Option<PathBuf> {
    cfg.repo.as_ref().and_then(|r| r.checkout.clone())
}

/// The parsed `cargo metadata --format-version 1 --no-deps` output of
/// the dir, or the error string the graph functions report as
/// `ok: false`.
fn metadata(dir: &Path) -> Result<Value, String> {
    let out = Command::new("cargo")
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .current_dir(dir)
        .output()
        .map_err(|e| format!("cargo metadata failed: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(format!("cargo metadata failed: {stderr}"));
    }
    serde_json::from_slice(&out.stdout)
        .map_err(|e| format!("cargo metadata output is not JSON: {e}"))
}

/// The one object shape, written once: the repo (reusing the config view's
/// helper), the checkout, the ok/error pair, the present languages and
/// the graph with its counts.
fn view(
    cfg: &Config,
    ok: bool,
    error: Option<&str>,
    languages: &[String],
    nodes: &[Value],
    edges: &[Value],
) -> Value {
    json!({
        "repo": crate::config_view::repo_value(&cfg.repo),
        "checkout": checkout_value(cfg),
        "ok": ok,
        "error": error,
        "languages": languages,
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

/// The workspace root of a crate: the prefix of its root file before
/// `/<dir>/src/`, or before `/src/` for the root package.
fn workspace_root(root_file: &str, dir: &str) -> String {
    let marker = if dir == "." {
        "/src/".to_owned()
    } else {
        format!("/{dir}/src/")
    };
    root_file
        .find(&marker)
        .map_or_else(String::new, |i| root_file[..i].to_owned())
}

/// The parent dir of an absolute file path (forward slashes).
fn parent_dir(p: &str) -> String {
    p.rfind('/').map_or_else(String::new, |i| p[..i].to_owned())
}

/// A file path relative to the workspace root, forward slashes.
fn rel_to_root(file: &str, ws_root: &str) -> String {
    if ws_root.is_empty() {
        return file.trim_start_matches('/').to_owned();
    }
    file.strip_prefix(ws_root).map_or_else(
        || file.to_owned(),
        |rest| rest.trim_start_matches('/').to_owned(),
    )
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
