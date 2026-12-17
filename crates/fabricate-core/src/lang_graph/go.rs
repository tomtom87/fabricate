//! The Go extractor (s44b): the packages, modules and import edges of
//! a checkout's `.go` files, from the path-to-content map. Pure: no
//! IO, no timers (docs/RULES.md §1).

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::{
    mod_node, nearest_ancestor, parent_dir, pkg_node, quoted_string, strip_c_comments, LangGraph,
};

/// The Go graph of `files` (root-relative path -> content).
///
/// Every `.go` file (excluding `_test.go`) is a module node owned by
/// the nearest ancestor-or-same dir holding a `go.mod` (files with no
/// `go.mod` are ignored); its package's import path is the owning
/// module's path (the `go.mod`'s first `module` line, quotes and //
/// comments stripped) plus the file dir's path below the `go.mod`
/// dir, the module path itself at the `go.mod` dir. One package node
/// per import path. `import "x"`, `import alias "x"` (alias, "_" or
/// ".") and `import ( ... )` blocks (one spec per line, backtick
/// strings allowed) give an edge when `x` is a known package import
/// path; otherwise no edge.
pub fn go_graph(files: &BTreeMap<String, String>) -> LangGraph {
    // The go.mod dirs and their module paths, in sorted path order.
    let mut gomod_dirs: BTreeSet<String> = BTreeSet::new();
    let mut module_of_dir: BTreeMap<String, String> = BTreeMap::new();
    for (path, content) in files {
        if path != "go.mod" && !path.ends_with("/go.mod") {
            continue;
        }
        if let Some(module) = module_path(content) {
            let dir = parent_dir(path).to_string();
            gomod_dirs.insert(dir.clone());
            module_of_dir.insert(dir, module);
        }
    }

    // Every source file's import path, in sorted file order; one
    // package per import path (the first file of a dir wins its path).
    let mut import_paths: BTreeSet<String> = BTreeSet::new();
    let mut dir_of_path: BTreeMap<String, String> = BTreeMap::new();
    let mut file_paths: Vec<(String, String)> = Vec::new();
    for path in files.keys() {
        if !path.ends_with(".go") || path.ends_with("_test.go") {
            continue;
        }
        let file_dir = parent_dir(path);
        let Some(gomod_dir) = nearest_ancestor(file_dir, &gomod_dirs) else {
            continue;
        };
        let Some(module) = module_of_dir.get(&gomod_dir) else {
            continue;
        };
        let import_path = if file_dir == gomod_dir {
            module.clone()
        } else {
            // The owning go.mod is a proper ancestor, so file_dir is
            // below gomod_dir (or at the root when gomod_dir is "").
            let rel = if gomod_dir.is_empty() {
                file_dir
            } else {
                let Some(rel) = file_dir.strip_prefix(&format!("{gomod_dir}/")) else {
                    continue;
                };
                rel
            };
            format!("{module}/{rel}")
        };
        import_paths.insert(import_path.clone());
        dir_of_path.entry(import_path.clone()).or_insert_with(|| {
            if file_dir.is_empty() {
                ".".to_string()
            } else {
                file_dir.to_string()
            }
        });
        file_paths.push((path.clone(), import_path));
    }

    let packages: Vec<Value> = import_paths
        .iter()
        .map(|ip| pkg_node("go:", "go", ip, dir_of_path.get(ip).unwrap()))
        .collect();

    let modules: Vec<Value> = file_paths
        .iter()
        .map(|(f, ip)| mod_node("go:", "go", f, Some(&format!("go:{ip}")), f))
        .collect();

    // The import edges, file by file, in sorted file order.
    let mut imports: Vec<(String, String)> = Vec::new();
    for (path, _) in &file_paths {
        let Some(content) = files.get(path) else {
            continue;
        };
        let src = strip_c_comments(content);
        for spec in go_imports(&src) {
            if import_paths.contains(&spec) {
                imports.push((format!("go:{path}"), format!("go:{spec}")));
            }
        }
    }

    LangGraph {
        language: "go",
        packages,
        modules,
        imports,
    }
}

/// The module path of a `go.mod`: the first line starting with
/// "module ", its // comment and the string quotes removed; None when
/// the file has no such line.
fn module_path(content: &str) -> Option<String> {
    for line in content.lines() {
        let Some(rest) = line.trim_start().strip_prefix("module ") else {
            continue;
        };
        let path = rest
            .split("//")
            .next()
            .unwrap()
            .trim()
            .trim_matches(['"', '`'])
            .trim();
        if !path.is_empty() {
            return Some(path.to_string());
        }
    }
    None
}

/// The import paths of a comment-stripped Go source: the single-spec
/// `import` lines (an optional alias, "_" or "." before the string)
/// and the one-spec-per-line `import ( ... )` blocks, in source
/// order.
fn go_imports(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_block = false;
    for line in src.lines() {
        let t = line.trim();
        if in_block {
            match t.find(')') {
                Some(close) => {
                    in_block = false;
                    let inner = t[..close].trim();
                    if !inner.is_empty() {
                        push_spec(inner, &mut out);
                    }
                }
                None => push_spec(t, &mut out),
            }
            continue;
        }
        let after = match t.strip_prefix("import") {
            Some(a) if a.is_empty() || a.as_bytes()[0].is_ascii_whitespace() => a,
            _ => continue,
        };
        let rest = after.trim();
        match rest.strip_prefix('(') {
            Some(inner) => {
                if let Some(close) = inner.find(')') {
                    let spec = inner[..close].trim();
                    if !spec.is_empty() {
                        push_spec(spec, &mut out);
                    }
                } else {
                    in_block = true;
                    let spec = inner.trim();
                    if !spec.is_empty() {
                        push_spec(spec, &mut out);
                    }
                }
            }
            None => push_spec(rest, &mut out),
        }
    }
    out
}

/// One import spec line: its first quoted string (' ", `), when any.
fn push_spec(spec: &str, out: &mut Vec<String>) {
    let chars: Vec<char> = spec.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if *c == '\'' || *c == '"' || *c == '`' {
            if let Some((content, _)) = quoted_string(&chars, i) {
                out.push(content);
            }
            return;
        }
    }
}
