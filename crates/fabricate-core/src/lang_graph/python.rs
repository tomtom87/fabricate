//! The Python extractor (s44a): the packages, modules and import edges
//! of a checkout's `.py` files, from the path-to-content map. Pure: no
//! IO, no timers (docs/RULES.md §1).

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::{mod_node, parent_dir, pkg_node, LangGraph};

/// The Python graph of `files` (root-relative path -> content).
///
/// A dir is a package when the map holds `DIR/__init__.py`; a file's
/// dotted name is the package dir names below the first non-package
/// dir (the source root) down to the file's dir, then the file stem
/// (`__init__` adds nothing); files with a non-identifier segment are
/// skipped. A top-level package (a package dir directly below its
/// source root) is a package node; every other module is a module node
/// whose `package` is its first segment's id. `import` and
/// `from ... import` statements (comments, triple-quoted strings,
/// backslash and paren continuations handled, `as` aliases stripped)
/// resolve to the deepest known module or package name; unknown
/// targets give no edge.
pub fn python_graph(files: &BTreeMap<String, String>) -> LangGraph {
    // The package dirs (a dir holding `__init__.py`); the root dir is
    // never a package.
    let pkg_dirs: BTreeSet<String> = files
        .keys()
        .filter_map(|p| p.strip_suffix("/__init__.py").map(str::to_string))
        .collect();

    // (path, dotted name) of every .py file, in sorted path order.
    let mut named: Vec<(String, String)> = Vec::new();
    for path in files.keys() {
        if !path.ends_with(".py") {
            continue;
        }
        let file = path.rsplit('/').next().unwrap();
        let stem = &file[..file.len() - 3];
        let mut segs: Vec<String> = Vec::new();
        let mut dir = parent_dir(path);
        while pkg_dirs.contains(dir) {
            segs.push(dir.rsplit('/').next().unwrap().to_string());
            dir = parent_dir(dir);
        }
        segs.reverse();
        if stem != "__init__" {
            segs.push(stem.to_string());
        }
        if segs.is_empty() || segs.iter().any(|s| !is_ident(s)) {
            continue;
        }
        named.push((path.clone(), segs.join(".")));
    }

    // The top-level packages (a one-segment name from an `__init__.py`
    // file), name -> dir; the first by sorted path wins a duplicate.
    let mut pkg_dir_of: BTreeMap<String, String> = BTreeMap::new();
    for (path, name) in &named {
        if !name.contains('.') && path.ends_with("__init__.py") {
            pkg_dir_of
                .entry(name.clone())
                .or_insert_with(|| parent_dir(path).to_string());
        }
    }
    let packages: Vec<Value> = pkg_dir_of
        .iter()
        .map(|(name, dir)| pkg_node("py:", "python", name, dir))
        .collect();

    // The known names: every module dotted name and every top-level
    // package name (the latter are module names already).
    let known: BTreeSet<String> = named.iter().map(|(_, n)| n.clone()).collect();

    // The module nodes: every module except a top-level package's own
    // `__init__.py` (that one is the package node, same id); the first
    // by sorted path wins a duplicate id.
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut modules: Vec<Value> = Vec::new();
    for (path, name) in &named {
        if !name.contains('.') && path.ends_with("__init__.py") {
            continue;
        }
        let id = format!("py:{name}");
        if !seen.insert(id) {
            continue;
        }
        let package = if name.contains('.') {
            Some(format!("py:{}", name.split('.').next().unwrap()))
        } else {
            None
        };
        modules.push(mod_node("py:", "python", name, package.as_deref(), path));
    }

    // The import edges, statement by statement, in sorted path order.
    let mut imports: Vec<(String, String)> = Vec::new();
    for (path, name) in &named {
        let Some(src) = files.get(path) else {
            continue;
        };
        let from = format!("py:{name}");
        let base = rel_base(name, path);
        for stmt in statements(src) {
            let t = stmt.trim();
            if let Some(rest) = t.strip_prefix("import ") {
                for item in rest.split(',') {
                    if let Some(target) = deepest_known(strip_alias(item), &known) {
                        imports.push((from.clone(), format!("py:{target}")));
                    }
                }
            } else if let Some((m_raw, names)) = t.strip_prefix("from ").and_then(split_from) {
                let Some(m) = resolve_module(&m_raw, base.as_deref()) else {
                    continue;
                };
                for target in from_targets(&m, &names, &known) {
                    imports.push((from.clone(), format!("py:{target}")));
                }
            }
        }
    }

    LangGraph {
        language: "python",
        packages,
        modules,
        imports,
    }
}

/// The current package of a module for relative imports: the module's
/// own name's segments for a package `__init__`, its name minus the
/// last segment otherwise; None for a module without a package.
fn rel_base(name: &str, path: &str) -> Option<Vec<String>> {
    let mut segs: Vec<String> = name.split('.').map(str::to_string).collect();
    if !path.ends_with("__init__.py") {
        segs.pop();
    }
    (!segs.is_empty()).then_some(segs)
}

/// The module part of a `from` statement as an absolute dotted name:
/// the part as-is when absolute, the current package (with one more
/// segment dropped per extra leading dot, then the given module
/// appended) when relative. None for a relative import in a module
/// without a package or one that would go above the top-level package.
fn resolve_module(m_raw: &str, base: Option<&[String]>) -> Option<String> {
    let dots = m_raw.bytes().take_while(|b| *b == b'.').count();
    if dots == 0 {
        return Some(m_raw.to_string());
    }
    let mut segs: Vec<String> = base?.to_vec();
    let extra = dots - 1;
    if segs.len() <= extra {
        return None;
    }
    segs.truncate(segs.len() - extra);
    let m = m_raw.trim_start_matches('.');
    if m.is_empty() {
        Some(segs.join("."))
    } else {
        Some(format!("{}.{}", segs.join("."), m))
    }
}

/// The import statements of a source: comments cut, triple-quoted
/// string lines dropped, backslash-continued lines joined, and
/// parenthesized `from ... import (` spans joined to one line.
fn statements(src: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let (mut in_sq, mut in_dq) = (false, false);
    for line in src.lines() {
        let line = line
            .find('#')
            .map_or_else(|| line.to_string(), |i| line[..i].to_string());
        let (sq, dq) = (count(&line, "'''"), count(&line, "\"\"\""));
        if in_sq || in_dq {
            if in_sq && sq % 2 == 1 {
                in_sq = false;
            }
            if in_dq && dq % 2 == 1 {
                in_dq = false;
            }
            continue;
        }
        if sq % 2 == 1 {
            in_sq = true;
        }
        if dq % 2 == 1 {
            in_dq = true;
        }
        lines.push(line);
    }
    // Join the backslash-continued lines.
    let mut joined: Vec<String> = Vec::new();
    let mut pending: Option<String> = None;
    for line in lines {
        let line = match pending.take() {
            Some(p) => format!("{p} {line}"),
            None => line,
        };
        let t = line.trim_end();
        if let Some(stripped) = t.strip_suffix('\\') {
            pending = Some(stripped.to_string());
        } else {
            joined.push(line);
        }
    }
    if let Some(p) = pending {
        joined.push(p);
    }
    // Join the parenthesized `from ... import (` spans.
    let mut out: Vec<String> = Vec::new();
    let mut paren: Option<String> = None;
    for line in joined {
        let t = line.trim();
        if let Some(acc) = paren.take() {
            if let Some(close) = t.find(')') {
                let inner = t[..close].trim();
                out.push(if inner.is_empty() {
                    acc
                } else {
                    format!("{acc} {inner}")
                });
            } else {
                paren = Some(format!("{acc} {t}"));
            }
            continue;
        }
        if t.starts_with("from ") && t.ends_with('(') {
            paren = Some(t.to_string());
            continue;
        }
        out.push(line);
    }
    if let Some(acc) = paren {
        out.push(acc);
    }
    out
}

/// The module part (with leading dots) and the names part of
/// `<module> import <names>`; None when the `import` is missing.
fn split_from(rest: &str) -> Option<(String, String)> {
    let i = rest.find(" import ")?;
    Some((
        rest[..i].to_string(),
        rest[i + " import ".len()..].to_string(),
    ))
}

/// The resolved target names of `from M import <names>`: for each name
/// `M.<name>` when known, else the deepest known prefix of `M`; `*`
/// the deepest known prefix of `M`.
fn from_targets(m: &str, names: &str, known: &BTreeSet<String>) -> Vec<String> {
    let names = names.trim();
    let names = if names.starts_with('(') {
        let inner = &names[names.find('(').unwrap() + 1..];
        match inner.rfind(')') {
            Some(close) => inner[..close].to_string(),
            None => inner.to_string(),
        }
    } else {
        names.to_string()
    };
    let mut out = Vec::new();
    for item in names.split(',') {
        let item = strip_alias(item);
        if item.is_empty() {
            continue;
        }
        let target = if item == "*" {
            deepest_known(m, known)
        } else if known.contains(&format!("{m}.{item}")) {
            Some(format!("{m}.{item}"))
        } else {
            deepest_known(m, known)
        };
        if let Some(t) = target {
            out.push(t);
        }
    }
    out
}

/// The deepest known prefix of `name` (`name` itself first, then each
/// shorter dotted prefix); None when no prefix is known.
fn deepest_known(name: &str, known: &BTreeSet<String>) -> Option<String> {
    let mut cur: Option<&str> = Some(name);
    while let Some(c) = cur {
        if known.contains(c) {
            return Some(c.to_string());
        }
        cur = c.rsplit_once('.').map(|(prefix, _)| prefix);
    }
    None
}

/// An import item with its `as alias` suffix removed, trimmed.
fn strip_alias(item: &str) -> &str {
    let item = item.trim();
    match item.find(" as ") {
        Some(i) => item[..i].trim(),
        None => item,
    }
}

/// Whether `s` is a Python identifier: ASCII letters, digits and '_',
/// not starting with a digit.
fn is_ident(s: &str) -> bool {
    let bytes = s.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_')
        && bytes
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || *c == b'_')
}

/// The occurrences of `needle` in `haystack`.
fn count(haystack: &str, needle: &str) -> usize {
    haystack.matches(needle).count()
}
