//! The multi-language code graph (s44): `lang_graph` walks a checkout and
//! extracts Python, JavaScript/TypeScript and Go graphs, which
//! `code_graph` / `code_graph_modules` merge with the Rust graph. The
//! extractors are pure (no IO); `walk_files` is the only reader.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use fabricate_core::code_graph;
use fabricate_core::config::Config;
use fabricate_core::lang_graph;
use serde_json::{json, Value};

/// `pairs` as a BTreeMap from root-relative path to file content.
fn files(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(p, s)| (p.to_string(), s.to_string()))
        .collect()
}

/// Write `pairs` under `root`, creating parent directories.
fn write_tree(root: &Path, pairs: &[(&str, &str)]) {
    for (p, s) in pairs {
        let path = root.join(p);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, s).unwrap();
    }
}

/// A config whose `[repo]` checkout points at `checkout`.
fn config_with(checkout: &Path) -> Config {
    Config::from_toml_str(&format!(
        "[factory]\nname = \"f\"\nstate_root = \"state\"\n\n\
         [repo]\nforge = \"github\"\nowner = \"o\"\nname = \"r\"\ncheckout = \"{}\"\n",
        checkout.display()
    ))
    .expect("the config parses")
}

/// The "id" field of each node, in order.
fn ids(nodes: &[Value]) -> Vec<String> {
    nodes
        .iter()
        .map(|n| n["id"].as_str().unwrap().to_string())
        .collect()
}

/// The (from, to) pairs of the edges of `kind`, sorted.
fn edges_of_kind(edges: &[Value], kind: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = edges
        .iter()
        .filter(|e| e["kind"] == kind)
        .map(|e| {
            (
                e["from"].as_str().unwrap().to_string(),
                e["to"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    out.sort();
    out
}

#[test]
fn walk_files_sorts_and_skips_ignored_dirs() {
    let dir = tempfile::tempdir().unwrap();
    write_tree(
        dir.path(),
        &[
            ("a.py", ""),
            ("sub/b.py", ""),
            ("z/y/w.go", ""),
            (".git/x.py", ""),
            ("node_modules/m/index.js", ""),
            ("target/t.rs", ""),
            ("__pycache__/c.py", ""),
            (".venv/v.py", ""),
            ("venv/v.py", ""),
            ("dist/d.js", ""),
            ("build/b.js", ""),
            (".tox/t.py", ""),
            (".pytest_cache/p", ""),
            ("vendor/v.go", ""),
            (".hidden/h.py", ""),
        ],
    );
    assert_eq!(
        lang_graph::walk_files(dir.path()),
        vec![
            "a.py".to_string(),
            "sub/b.py".to_string(),
            "z/y/w.go".to_string()
        ]
    );
}

#[cfg(unix)]
#[test]
fn walk_files_skips_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.py"), "").unwrap();
    // A loop back to the root: following it would never terminate.
    std::os::unix::fs::symlink(dir.path(), dir.path().join("loop")).unwrap();
    std::os::unix::fs::symlink("a.py", dir.path().join("link.py")).unwrap();
    assert_eq!(lang_graph::walk_files(dir.path()), vec!["a.py".to_string()]);
}

#[test]
fn python_graph_packages_modules_and_imports() {
    let files = files(&[
        ("wordfreq/__init__.py", ""),
        ("wordfreq/__main__.py", "from .cli import main\nmain()\n"),
        (
            "wordfreq/cli.py",
            "import argparse\nimport collections\nfrom wordfreq import counter\n",
        ),
        ("wordfreq/counter.py", "from collections import Counter\n"),
        ("tests/__init__.py", ""),
        (
            "tests/test_cli.py",
            "import pytest\nfrom wordfreq.cli import main\nimport wordfreq.counter as c\n",
        ),
        ("setup.py", "from setuptools import setup\n"),
    ]);
    let g = lang_graph::python_graph(&files);
    assert_eq!(g.language, "python");

    let (packages, edges) = lang_graph::package_level(&g);
    assert_eq!(
        packages,
        vec![
            json!({ "id": "py:tests", "name": "tests", "kind": "package", "language": "python", "path": "tests" }),
            json!({ "id": "py:wordfreq", "name": "wordfreq", "kind": "package", "language": "python", "path": "wordfreq" })
        ]
    );
    assert_eq!(
        edges,
        vec![json!({ "from": "py:tests", "to": "py:wordfreq", "kind": "imports" })]
    );

    let (nodes, edges) = lang_graph::module_level(&g);
    assert_eq!(
        ids(&nodes),
        vec![
            "py:tests",
            "py:wordfreq",
            "py:setup",
            "py:tests.test_cli",
            "py:wordfreq.__main__",
            "py:wordfreq.cli",
            "py:wordfreq.counter"
        ]
    );
    let setup = nodes.iter().find(|n| n["id"] == "py:setup").unwrap();
    assert_eq!(
        setup,
        &json!({ "id": "py:setup", "name": "setup", "kind": "module", "language": "python", "package": null, "path": "setup.py" })
    );
    let cli = nodes.iter().find(|n| n["id"] == "py:wordfreq.cli").unwrap();
    assert_eq!(
        cli,
        &json!({ "id": "py:wordfreq.cli", "name": "wordfreq.cli", "kind": "module", "language": "python", "package": "py:wordfreq", "path": "wordfreq/cli.py" })
    );

    let mut expected = vec![
        ("py:tests".to_string(), "py:tests.test_cli".to_string()),
        (
            "py:wordfreq".to_string(),
            "py:wordfreq.__main__".to_string(),
        ),
        ("py:wordfreq".to_string(), "py:wordfreq.cli".to_string()),
        ("py:wordfreq".to_string(), "py:wordfreq.counter".to_string()),
    ];
    expected.sort();
    assert_eq!(edges_of_kind(&edges, "contains"), expected);

    let mut expected = vec![
        (
            "py:tests.test_cli".to_string(),
            "py:wordfreq.cli".to_string(),
        ),
        (
            "py:tests.test_cli".to_string(),
            "py:wordfreq.counter".to_string(),
        ),
        (
            "py:wordfreq.__main__".to_string(),
            "py:wordfreq.cli".to_string(),
        ),
        (
            "py:wordfreq.cli".to_string(),
            "py:wordfreq.counter".to_string(),
        ),
    ];
    expected.sort();
    assert_eq!(edges_of_kind(&edges, "imports"), expected);

    // The whole edges array is sorted by (from, to, kind).
    let mut sorted: Vec<Value> = edges.to_vec();
    sorted.sort_by(|a, b| {
        (
            a["from"].as_str().unwrap(),
            a["to"].as_str().unwrap(),
            a["kind"].as_str().unwrap(),
        )
            .cmp(&(
                b["from"].as_str().unwrap(),
                b["to"].as_str().unwrap(),
                b["kind"].as_str().unwrap(),
            ))
    });
    assert_eq!(edges, sorted);
}

#[test]
fn python_relative_levels_multiline_comments_and_docstrings() {
    let files = files(&[
        ("src/pkg/__init__.py", ""),
        (
            "src/pkg/a.py",
            "from . import b\nfrom .sub import (\n    c,\n    d as dd,\n)\n",
        ),
        ("src/pkg/b.py", "from .. import nothing\n"),
        ("src/pkg/sub/__init__.py", "from .c import x\n"),
        (
            "src/pkg/sub/c.py",
            "from ..b import f \\\n    , g\nimport pkg.sub.d, os\n",
        ),
        (
            "src/pkg/sub/d.py",
            "# import pkg.a\n'''\nimport pkg.b\n'''\nx = 1\n",
        ),
    ]);
    let g = lang_graph::python_graph(&files);

    let (packages, _) = lang_graph::package_level(&g);
    assert_eq!(
        packages,
        vec![
            json!({ "id": "py:pkg", "name": "pkg", "kind": "package", "language": "python", "path": "src/pkg" })
        ]
    );

    let (nodes, edges) = lang_graph::module_level(&g);
    let module_ids: Vec<String> = nodes
        .iter()
        .filter(|n| n["kind"] == "module")
        .map(|n| n["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        module_ids,
        vec![
            "py:pkg.a",
            "py:pkg.b",
            "py:pkg.sub",
            "py:pkg.sub.c",
            "py:pkg.sub.d"
        ]
    );
    let sub = nodes.iter().find(|n| n["id"] == "py:pkg.sub").unwrap();
    assert_eq!(sub["path"], "src/pkg/sub/__init__.py");

    let mut expected = vec![
        ("py:pkg.a".to_string(), "py:pkg.b".to_string()),
        ("py:pkg.a".to_string(), "py:pkg.sub.c".to_string()),
        ("py:pkg.a".to_string(), "py:pkg.sub.d".to_string()),
        ("py:pkg.sub".to_string(), "py:pkg.sub.c".to_string()),
        ("py:pkg.sub.c".to_string(), "py:pkg.b".to_string()),
        ("py:pkg.sub.c".to_string(), "py:pkg.sub.d".to_string()),
    ];
    expected.sort();
    assert_eq!(edges_of_kind(&edges, "imports"), expected);
}

#[test]
fn js_graph_workspaces_and_imports() {
    let files = files(&[
        (
            "package.json",
            "{\"name\":\"root\",\"private\":true,\"workspaces\":[\"packages/*\"]}",
        ),
        ("packages/ui/package.json", "{\"name\":\"@acme/ui\"}"),
        (
            "packages/ui/src/index.ts",
            "export { Button } from './button';\nexport * from \"./theme.js\";\n",
        ),
        (
            "packages/ui/src/button.tsx",
            "import React from 'react';\nimport {\n  color,\n} from './theme';\n",
        ),
        (
            "packages/ui/src/theme.ts",
            "export const url = 'http://x.test/a'; // import x from './nope'\n/* require('./nope2') */\n",
        ),
        ("packages/ui/src/types.d.ts", "import './button';\n"),
        (
            "packages/app/package.json",
            "{\"name\":\"app\",\"dependencies\":{\"@acme/ui\":\"*\"}}",
        ),
        (
            "packages/app/main.mjs",
            "import { Button } from '@acme/ui';\nimport util from '@acme/ui/src/theme';\nconst lazy = import('./lazy');\nconst cfg = require(\"./lib\");\nimport 'left-pad';\n",
        ),
        ("packages/app/lazy.js", "module.exports = 1;\n"),
        ("packages/app/lib/index.cjs", "const path = require('path');\n"),
        ("scripts/build.js", "require('../packages/app/lazy')\n"),
    ]);
    let g = lang_graph::js_graph(&files);
    assert_eq!(g.language, "javascript");

    let (packages, edges) = lang_graph::package_level(&g);
    assert_eq!(
        packages,
        vec![
            json!({ "id": "js:@acme/ui", "name": "@acme/ui", "kind": "package", "language": "javascript", "path": "packages/ui" }),
            json!({ "id": "js:app", "name": "app", "kind": "package", "language": "javascript", "path": "packages/app" }),
            json!({ "id": "js:root", "name": "root", "kind": "package", "language": "javascript", "path": "." })
        ]
    );
    assert_eq!(
        edges,
        vec![
            json!({ "from": "js:app", "to": "js:@acme/ui", "kind": "imports" }),
            json!({ "from": "js:root", "to": "js:app", "kind": "imports" })
        ]
    );

    let (nodes, edges) = lang_graph::module_level(&g);
    let module_ids: Vec<String> = nodes
        .iter()
        .filter(|n| n["kind"] == "module")
        .map(|n| n["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        module_ids,
        vec![
            "js:packages/app/lazy.js",
            "js:packages/app/lib/index.cjs",
            "js:packages/app/main.mjs",
            "js:packages/ui/src/button.tsx",
            "js:packages/ui/src/index.ts",
            "js:packages/ui/src/theme.ts",
            "js:scripts/build.js"
        ]
    );
    let build = nodes
        .iter()
        .find(|n| n["id"] == "js:scripts/build.js")
        .unwrap();
    assert_eq!(build["package"], "js:root");
    let theme = nodes
        .iter()
        .find(|n| n["id"] == "js:packages/ui/src/theme.ts")
        .unwrap();
    assert_eq!(
        theme,
        &json!({
            "id": "js:packages/ui/src/theme.ts",
            "name": "packages/ui/src/theme.ts",
            "kind": "module",
            "language": "javascript",
            "package": "js:@acme/ui",
            "path": "packages/ui/src/theme.ts"
        })
    );

    let mut expected = vec![
        (
            "js:packages/ui/src/index.ts".to_string(),
            "js:packages/ui/src/button.tsx".to_string(),
        ),
        (
            "js:packages/ui/src/index.ts".to_string(),
            "js:packages/ui/src/theme.ts".to_string(),
        ),
        (
            "js:packages/ui/src/button.tsx".to_string(),
            "js:packages/ui/src/theme.ts".to_string(),
        ),
        (
            "js:packages/app/main.mjs".to_string(),
            "js:@acme/ui".to_string(),
        ),
        (
            "js:packages/app/main.mjs".to_string(),
            "js:packages/app/lazy.js".to_string(),
        ),
        (
            "js:packages/app/main.mjs".to_string(),
            "js:packages/app/lib/index.cjs".to_string(),
        ),
        (
            "js:scripts/build.js".to_string(),
            "js:packages/app/lazy.js".to_string(),
        ),
    ];
    expected.sort();
    assert_eq!(edges_of_kind(&edges, "imports"), expected);
}

#[test]
fn go_graph_packages_and_imports() {
    let files = files(&[
        ("go.mod", "module example.com/svc\n\ngo 1.22\n"),
        (
            "main.go",
            "package main\n\nimport (\n\t\"fmt\"\n\tapi \"example.com/svc/internal/api\"\n\t_ \"example.com/svc/internal/db\" // driver\n)\n",
        ),
        (
            "internal/api/api.go",
            "package api\n\nimport \"example.com/svc/internal/db\"\n",
        ),
        (
            "internal/api/api_test.go",
            "package api\n\nimport \"example.com/svc/tools\"\n",
        ),
        (
            "internal/db/db.go",
            "package db\n/*\nimport \"example.com/svc\"\n*/\n",
        ),
        ("tools/other.go", "package tools\n"),
    ]);
    let g = lang_graph::go_graph(&files);
    assert_eq!(g.language, "go");

    let (packages, edges) = lang_graph::package_level(&g);
    assert_eq!(
        packages,
        vec![
            json!({ "id": "go:example.com/svc", "name": "example.com/svc", "kind": "package", "language": "go", "path": "." }),
            json!({ "id": "go:example.com/svc/internal/api", "name": "example.com/svc/internal/api", "kind": "package", "language": "go", "path": "internal/api" }),
            json!({ "id": "go:example.com/svc/internal/db", "name": "example.com/svc/internal/db", "kind": "package", "language": "go", "path": "internal/db" }),
            json!({ "id": "go:example.com/svc/tools", "name": "example.com/svc/tools", "kind": "package", "language": "go", "path": "tools" })
        ]
    );
    let mut expected = vec![
        (
            "go:example.com/svc".to_string(),
            "go:example.com/svc/internal/api".to_string(),
        ),
        (
            "go:example.com/svc".to_string(),
            "go:example.com/svc/internal/db".to_string(),
        ),
        (
            "go:example.com/svc/internal/api".to_string(),
            "go:example.com/svc/internal/db".to_string(),
        ),
    ];
    expected.sort();
    assert_eq!(edges_of_kind(&edges, "imports"), expected);

    let (nodes, edges) = lang_graph::module_level(&g);
    let module_ids: Vec<String> = nodes
        .iter()
        .filter(|n| n["kind"] == "module")
        .map(|n| n["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        module_ids,
        vec![
            "go:internal/api/api.go",
            "go:internal/db/db.go",
            "go:main.go",
            "go:tools/other.go"
        ]
    );
    let main = nodes.iter().find(|n| n["id"] == "go:main.go").unwrap();
    assert_eq!(main["package"], "go:example.com/svc");

    let mut expected = vec![
        (
            "go:main.go".to_string(),
            "go:example.com/svc/internal/api".to_string(),
        ),
        (
            "go:main.go".to_string(),
            "go:example.com/svc/internal/db".to_string(),
        ),
        (
            "go:internal/api/api.go".to_string(),
            "go:example.com/svc/internal/db".to_string(),
        ),
    ];
    expected.sort();
    assert_eq!(edges_of_kind(&edges, "imports"), expected);
}

#[test]
fn go_graph_nested_modules() {
    let files = files(&[
        ("go.mod", "module example.com/root\n"),
        (
            "app.go",
            "package main\nimport (\n\t\"example.com/lib\"\n\t\"example.com/root/lib\"\n)\n",
        ),
        ("lib/go.mod", "module \"example.com/lib\" // the lib\n"),
        ("lib/l.go", "package lib\n"),
    ]);
    let g = lang_graph::go_graph(&files);

    let (packages, edges) = lang_graph::package_level(&g);
    assert_eq!(
        ids(&packages),
        vec!["go:example.com/lib", "go:example.com/root"]
    );
    let lib = packages
        .iter()
        .find(|n| n["id"] == "go:example.com/lib")
        .unwrap();
    assert_eq!(lib["path"], "lib");

    let mut expected = vec![(
        "go:example.com/root".to_string(),
        "go:example.com/lib".to_string(),
    )];
    expected.sort();
    assert_eq!(edges_of_kind(&edges, "imports"), expected);
}

#[test]
fn code_graph_python_repo() {
    let dir = tempfile::tempdir().unwrap();
    write_tree(
        dir.path(),
        &[
            ("wordfreq/__init__.py", ""),
            ("wordfreq/__main__.py", "from .cli import main\nmain()\n"),
            (
                "wordfreq/cli.py",
                "import argparse\nimport collections\nfrom wordfreq import counter\n",
            ),
            ("wordfreq/counter.py", "from collections import Counter\n"),
            ("tests/__init__.py", ""),
            (
                "tests/test_cli.py",
                "import pytest\nfrom wordfreq.cli import main\nimport wordfreq.counter as c\n",
            ),
            ("setup.py", "from setuptools import setup\n"),
            // Ignored dirs: neither file may reach the graph.
            (".venv/lib/site.py", "import wordfreq\n"),
            ("node_modules/x/index.js", ""),
        ],
    );
    let cfg = config_with(dir.path());

    let v = code_graph::code_graph(&cfg);
    assert_eq!(v["ok"], true, "{}", v["error"]);
    assert!(v["error"].is_null());
    assert_eq!(v["languages"], json!(["python"]));
    assert_eq!(
        v["nodes"],
        json!([
            { "id": "py:tests", "name": "tests", "kind": "package", "language": "python", "path": "tests" },
            { "id": "py:wordfreq", "name": "wordfreq", "kind": "package", "language": "python", "path": "wordfreq" }
        ])
    );
    assert_eq!(
        v["edges"],
        json!([{ "from": "py:tests", "to": "py:wordfreq", "kind": "imports" }])
    );
    assert_eq!(v["counts"], json!({ "nodes": 2, "edges": 1 }));

    let m = code_graph::code_graph_modules(&cfg);
    assert_eq!(m["ok"], true, "{}", m["error"]);
    assert_eq!(m["languages"], json!(["python"]));
    assert_eq!(m["counts"]["nodes"], 7);
    assert!(
        m["edges"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| {
                *e == json!({ "from": "py:wordfreq.cli", "to": "py:wordfreq.counter", "kind": "imports" })
            }),
        "{m:?}"
    );
}

#[test]
fn code_graph_repo_without_sources_is_a_structured_error() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("README.md"), "# readme\n").unwrap();
    let cfg = config_with(dir.path());

    for v in [
        code_graph::code_graph(&cfg),
        code_graph::code_graph_modules(&cfg),
    ] {
        assert_eq!(v["ok"], false);
        assert!(
            v["error"]
                .as_str()
                .unwrap()
                .starts_with("no supported source files"),
            "{}",
            v["error"]
        );
        assert_eq!(v["languages"], json!([]));
        assert_eq!(v["nodes"], json!([]));
        assert_eq!(v["edges"], json!([]));
        assert_eq!(v["counts"], json!({ "nodes": 0, "edges": 0 }));
    }
}

#[test]
fn code_graph_polyglot_tauri_layout() {
    let dir = tempfile::tempdir().unwrap();
    write_tree(
        dir.path(),
        &[
            ("package.json", "{\"name\":\"desk\"}"),
            ("src/main.ts", "import { a } from './a';\n"),
            ("src/a.ts", "export const a = 1;\n"),
            (
                "src-tauri/Cargo.toml",
                "[package]\nname = \"desk-app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            ),
            ("src-tauri/src/main.rs", "mod cmds;\nfn main() {}\n"),
            ("src-tauri/src/cmds.rs", "pub fn f() {}\n"),
        ],
    );
    let cfg = config_with(dir.path());

    let listing = |p: &Path| -> BTreeSet<String> {
        std::fs::read_dir(p)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect()
    };
    let tauri = dir.path().join("src-tauri");
    let before_top = listing(dir.path());
    let before_tauri = listing(&tauri);

    let v = code_graph::code_graph(&cfg);
    assert_eq!(v["ok"], true, "{}", v["error"]);
    assert_eq!(v["languages"], json!(["rust", "javascript"]));
    assert_eq!(
        v["nodes"][0],
        json!({ "id": "desk-app", "name": "desk-app", "kind": "crate", "version": "0.1.0", "path": "src-tauri" })
    );
    assert!(
        ids(v["nodes"].as_array().unwrap()).contains(&"js:desk".to_string()),
        "{v:?}"
    );

    let m = code_graph::code_graph_modules(&cfg);
    assert_eq!(m["ok"], true, "{}", m["error"]);
    let cmds = m["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["id"] == "desk_app::cmds")
        .unwrap();
    assert_eq!(cmds["path"], "src-tauri/src/cmds.rs");
    let edges = m["edges"].as_array().unwrap();
    assert!(
        edges.iter().any(|e| {
            *e == json!({ "from": "js:src/main.ts", "to": "js:src/a.ts", "kind": "imports" })
        }),
        "{m:?}"
    );
    assert!(
        edges.iter().any(|e| {
            *e == json!({ "from": "js:desk", "to": "js:src/main.ts", "kind": "contains" })
        }),
        "{m:?}"
    );

    assert_eq!(listing(dir.path()), before_top);
    assert_eq!(listing(&tauri), before_tauri);
}

/// A root-less two-crate workspace: `b` depends on `a` by path, `a` has no
/// dependencies. Written to `root`.
fn write_workspace(root: &Path) {
    std::fs::create_dir_all(root.join("crates/a/src")).unwrap();
    std::fs::create_dir_all(root.join("crates/b/src")).unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/a\", \"crates/b\"]\n",
    )
    .unwrap();
    std::fs::write(
        root.join("crates/a/Cargo.toml"),
        "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(root.join("crates/a/src/lib.rs"), "").unwrap();
    std::fs::write(
        root.join("crates/b/Cargo.toml"),
        "[package]\nname = \"b\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\na = { path = \"../a\" }\n",
    )
    .unwrap();
    std::fs::write(root.join("crates/b/src/lib.rs"), "").unwrap();
}

#[test]
fn code_graph_rust_plus_python_scripts() {
    let dir = tempfile::tempdir().unwrap();
    write_workspace(dir.path());
    std::fs::create_dir_all(dir.path().join("scripts")).unwrap();
    std::fs::write(dir.path().join("scripts/tool.py"), "import helper\n").unwrap();
    std::fs::write(dir.path().join("scripts/helper.py"), "X = 1\n").unwrap();
    let cfg = config_with(dir.path());

    let v = code_graph::code_graph(&cfg);
    assert_eq!(v["ok"], true, "{}", v["error"]);
    assert_eq!(v["languages"], json!(["rust", "python"]));
    // Standalone Python modules have no package, so no Python
    // crate-level nodes.
    assert_eq!(
        ids(v["nodes"].as_array().unwrap()),
        vec!["a".to_string(), "b".to_string()]
    );
    assert_eq!(
        v["edges"],
        json!([{ "from": "b", "to": "a", "kind": "normal" }])
    );

    let m = code_graph::code_graph_modules(&cfg);
    assert_eq!(m["ok"], true, "{}", m["error"]);
    assert_eq!(m["languages"], json!(["rust", "python"]));
    let mids = ids(m["nodes"].as_array().unwrap());
    for id in ["a", "b", "py:helper", "py:tool"] {
        assert!(mids.iter().any(|x| x == id), "{mids:?}");
    }
    // The Rust nodes come first.
    assert!(
        mids.iter().position(|x| x == "a").unwrap()
            < mids.iter().position(|x| x == "py:helper").unwrap()
    );
    assert!(
        m["edges"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| { *e == json!({ "from": "py:tool", "to": "py:helper", "kind": "imports" }) }),
        "{m:?}"
    );
}

#[test]
fn code_graph_rust_only_reports_languages_rust() {
    let dir = tempfile::tempdir().unwrap();
    write_workspace(dir.path());
    let cfg = config_with(dir.path());

    let v = code_graph::code_graph(&cfg);
    assert_eq!(v["ok"], true, "{}", v["error"]);
    assert_eq!(v["languages"], json!(["rust"]));
    assert_eq!(
        ids(v["nodes"].as_array().unwrap()),
        vec!["a".to_string(), "b".to_string()]
    );
}
