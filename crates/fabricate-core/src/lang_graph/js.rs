//! The JavaScript/TypeScript extractor (s44b): the packages, modules
//! and import edges of a checkout's JS/TS source files, from the
//! path-to-content map. Pure: no IO, no timers (docs/RULES.md §1).

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::{
    mod_node, nearest_ancestor, normalize_rel, parent_dir, pkg_node, quoted_string,
    strip_c_comments, LangGraph,
};

/// The source file extensions, in the resolution order.
const EXTS: [&str; 6] = ["ts", "tsx", "js", "jsx", "mjs", "cjs"];

/// The JavaScript graph of `files` (root-relative path -> content).
///
/// Every `package.json` (any depth) is a package node: its "name"
/// string when the file parses as JSON and holds one, else the dir's
/// basename, else "root" for the checkout root. Every source file
/// (`.js .jsx .ts .tsx .mjs .cjs`, excluding `.d.ts`) is a module
/// node whose package is the nearest ancestor-or-same dir holding a
/// `package.json`, else null. Specifiers after `from`, in bare
/// `import '<s>'`, `import('<s>')` and `require('<s>')` (comments
/// removed, quoted strings respected, backtick strings without `${`
/// interpolation) resolve: a relative specifier to the first known
/// source file among the normalized path, its extension-suffixed and
/// extension-swapped forms and its `index` forms; a bare specifier to
/// the package it names or extends. Unknown targets give no edge.
pub fn js_graph(files: &BTreeMap<String, String>) -> LangGraph {
    // The source files, in sorted path order.
    let sources: BTreeSet<String> = files
        .keys()
        .filter(|p| is_source(p))
        .map(ToString::to_string)
        .collect();

    // The packages, in sorted package.json path order (the first wins
    // a duplicate id): id by dir and by name.
    let mut pkg_id_of_dir: BTreeMap<String, String> = BTreeMap::new();
    let mut pkg_by_name: BTreeMap<String, String> = BTreeMap::new();
    let mut seen_ids: BTreeSet<String> = BTreeSet::new();
    let mut packages: Vec<Value> = Vec::new();
    for (path, content) in files {
        if path != "package.json" && !path.ends_with("/package.json") {
            continue;
        }
        let dir = parent_dir(path).to_string();
        let name = pkg_name(&dir, content);
        let id = format!("js:{name}");
        if !seen_ids.insert(id.clone()) {
            continue;
        }
        pkg_id_of_dir.insert(dir.clone(), id.clone());
        pkg_by_name.insert(name.clone(), id.clone());
        packages.push(pkg_node(
            "js:",
            "javascript",
            &name,
            if dir.is_empty() { "." } else { &dir },
        ));
    }
    let pkg_dirs: BTreeSet<String> = pkg_id_of_dir.keys().cloned().collect();

    // The module nodes, in sorted path order.
    let mut modules: Vec<Value> = Vec::new();
    for path in &sources {
        let pkg = nearest_ancestor(parent_dir(path), &pkg_dirs)
            .and_then(|d| pkg_id_of_dir.get(&d).cloned());
        modules.push(mod_node("js:", "javascript", path, pkg.as_deref(), path));
    }

    // The import edges, file by file, in sorted path order.
    let mut imports: Vec<(String, String)> = Vec::new();
    for path in &sources {
        let Some(content) = files.get(path) else {
            continue;
        };
        let src = strip_c_comments(content);
        let from = format!("js:{path}");
        for spec in specifiers(&src) {
            let target = if spec.starts_with("./") || spec.starts_with("../") {
                resolve_rel(parent_dir(path), &spec, &sources).map(|p| format!("js:{p}"))
            } else {
                resolve_bare(&spec, &pkg_by_name)
            };
            if let Some(t) = target {
                imports.push((from.clone(), t));
            }
        }
    }

    LangGraph {
        language: "javascript",
        packages,
        modules,
        imports,
    }
}

/// Whether `path` is a JS/TS source file: one of the source
/// extensions, excluding `.d.ts` declaration files.
fn is_source(path: &str) -> bool {
    if path.ends_with(".d.ts") {
        return false;
    }
    EXTS.iter().any(|e| path.ends_with(&format!(".{e}")))
}

/// A package's name: its `package.json` "name" string when the file
/// parses as JSON and holds one, else the dir's basename, else "root"
/// for the checkout root.
fn pkg_name(dir: &str, content: &str) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(content) {
        if let Some(n) = v.get("name").and_then(Value::as_str) {
            if !n.is_empty() {
                return n.to_string();
            }
        }
    }
    if dir.is_empty() {
        return "root".to_string();
    }
    dir.rsplit('/').next().unwrap().to_string()
}

/// The specifier strings of a comment-stripped source: the quoted
/// string (single, double, or a backtick string with no `${`
/// interpolation) that directly follows `from`, `import`, `import(`
/// or `require(`, in source order.
fn specifiers(src: &str) -> Vec<String> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if !(c == '\'' || c == '"' || c == '`') {
            i += 1;
            continue;
        }
        let Some((content, end)) = quoted_string(&chars, i) else {
            i += 1;
            continue;
        };
        if c != '`' || !content.contains("${") {
            let before: String = chars[..i].iter().collect();
            let before = before.trim_end();
            if ends_with_word(before, "from")
                || ends_with_word(before, "import(")
                || ends_with_word(before, "require(")
                || ends_with_word(before, "import")
            {
                out.push(content);
            }
        }
        i = end;
    }
    out
}

/// Whether `s` ends with `word` at an identifier boundary (the char
/// before the word, when present, is not an identifier char).
fn ends_with_word(s: &str, word: &str) -> bool {
    if !s.ends_with(word) {
        return false;
    }
    let start = s.len() - word.len();
    start == 0 || {
        let b = s.as_bytes()[start - 1];
        !(b.is_ascii_alphanumeric() || b == b'_' || b == b'$')
    }
}

/// The known source file a relative specifier resolves to: the
/// normalized path itself, then the path plus each source extension,
/// then (for a `.js/.jsx/.mjs/.cjs` path) the path with that
/// extension replaced by `.ts` then `.tsx`, then the path's
/// `index.<ext>` forms; None when nothing is known.
fn resolve_rel(dir: &str, spec: &str, sources: &BTreeSet<String>) -> Option<String> {
    let p = normalize_rel(dir, spec)?;
    if sources.contains(&p) {
        return Some(p);
    }
    for e in EXTS {
        let c = format!("{p}.{e}");
        if sources.contains(&c) {
            return Some(c);
        }
    }
    for old in [".js", ".jsx", ".mjs", ".cjs"] {
        if let Some(stripped) = p.strip_suffix(old) {
            for new in [".ts", ".tsx"] {
                let c = format!("{stripped}{new}");
                if sources.contains(&c) {
                    return Some(c);
                }
            }
        }
    }
    for e in EXTS {
        let c = format!("{p}/index.{e}");
        if sources.contains(&c) {
            return Some(c);
        }
    }
    None
}

/// The package a bare specifier names: the package of the same name,
/// or (when the specifier extends a package name with a "/..."
/// suffix) the longest such package; None for external specifiers.
fn resolve_bare(spec: &str, pkg_by_name: &BTreeMap<String, String>) -> Option<String> {
    if let Some(id) = pkg_by_name.get(spec) {
        return Some(id.clone());
    }
    let mut best: Option<(usize, &String)> = None;
    for (name, id) in pkg_by_name {
        if spec.starts_with(&format!("{name}/")) && best.is_none_or(|(len, _)| name.len() > len) {
            best = Some((name.len(), id));
        }
    }
    best.map(|(_, id)| id.clone())
}
