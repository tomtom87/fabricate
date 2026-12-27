//! The code graph (s23): the managed repo's crate dependency graph as one
//! read-only JSON object. `graph_from_metadata` is pure (no process, no
//! IO); `code_graph` drives `cargo metadata` in the configured checkout
//! and reads nothing else, writes nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use fabricate_core::code_graph;
use fabricate_core::config::Config;
use serde_json::{json, Value};

/// The metadata of a root-less three-crate workspace, shaped like the
/// output of `cargo metadata --format-version 1 --no-deps`: dependency
/// `path`s are absolute manifest dirs, `id`s are
/// `path+file:///<dir>#<version>`.
fn workspace_metadata() -> Value {
    json!({
        "packages": [
            {
                "name": "fabricate-core",
                "version": "0.0.1",
                "id": "path+file:///w/crates/fabricate-core#0.0.1",
                "manifest_path": "/w/crates/fabricate-core/Cargo.toml",
                "dependencies": [
                    {
                        "name": "tempfile",
                        "source": "registry+https://github.com/rust-lang/crates.io-index",
                        "req": "3",
                        "kind": "dev",
                        "path": null
                    }
                ]
            },
            {
                "name": "fabricate-daemon",
                "version": "0.0.1",
                "id": "path+file:///w/crates/fabricate-daemon#0.0.1",
                "manifest_path": "/w/crates/fabricate-daemon/Cargo.toml",
                "dependencies": [
                    {
                        "name": "fabricate-core",
                        "source": null,
                        "req": "*",
                        "kind": null,
                        "path": "/w/crates/fabricate-core"
                    },
                    {
                        "name": "fabricate-watchdog",
                        "source": null,
                        "req": "*",
                        "kind": null,
                        "path": "/w/crates/fabricate-watchdog"
                    },
                    {
                        "name": "serde",
                        "source": "registry+https://github.com/rust-lang/crates.io-index",
                        "req": "1",
                        "kind": null,
                        "path": null
                    }
                ]
            },
            {
                "name": "fabricate-watchdog",
                "version": "0.0.1",
                "id": "path+file:///w/crates/fabricate-watchdog#0.0.1",
                "manifest_path": "/w/crates/fabricate-watchdog/Cargo.toml",
                "dependencies": [
                    {
                        "name": "fabricate-core",
                        "source": null,
                        "req": "*",
                        "kind": null,
                        "path": "/w/crates/fabricate-core"
                    }
                ]
            }
        ],
        "workspace_members": [
            "path+file:///w/crates/fabricate-core#0.0.1",
            "path+file:///w/crates/fabricate-daemon#0.0.1",
            "path+file:///w/crates/fabricate-watchdog#0.0.1"
        ],
        "workspace_root": "/w"
    })
}

#[test]
fn graph_from_metadata_gives_sorted_nodes_and_edges() {
    let (nodes, edges) =
        code_graph::graph_from_metadata(&workspace_metadata()).expect("the graph builds");

    // Three nodes, one per workspace member, sorted by name; the external
    // deps (tempfile, serde) appear nowhere.
    assert_eq!(
        nodes,
        vec![
            json!({
                "id": "fabricate-core",
                "name": "fabricate-core",
                "kind": "crate",
                "version": "0.0.1",
                "path": "crates/fabricate-core"
            }),
            json!({
                "id": "fabricate-daemon",
                "name": "fabricate-daemon",
                "kind": "crate",
                "version": "0.0.1",
                "path": "crates/fabricate-daemon"
            }),
            json!({
                "id": "fabricate-watchdog",
                "name": "fabricate-watchdog",
                "kind": "crate",
                "version": "0.0.1",
                "path": "crates/fabricate-watchdog"
            })
        ]
    );

    // Edges only between workspace members, sorted by (from, to, kind).
    assert_eq!(
        edges,
        vec![
            json!({ "from": "fabricate-daemon", "to": "fabricate-core", "kind": "normal" }),
            json!({ "from": "fabricate-daemon", "to": "fabricate-watchdog", "kind": "normal" }),
            json!({ "from": "fabricate-watchdog", "to": "fabricate-core", "kind": "normal" })
        ]
    );
}

#[test]
fn graph_from_metadata_kinds_dedup_root_and_rename() {
    let meta = json!({
        "packages": [
            {
                "name": "root",
                "version": "0.1.0",
                "id": "path+file:///w#0.1.0",
                "manifest_path": "/w/Cargo.toml",
                "dependencies": [
                    { "name": "a", "source": null, "req": "*", "kind": null, "path": "/w/a" }
                ]
            },
            {
                "name": "a",
                "version": "0.1.0",
                "id": "path+file:///w/a#0.1.0",
                "manifest_path": "/w/a/Cargo.toml",
                "dependencies": [
                    { "name": "b", "source": null, "req": "*", "kind": "dev", "path": "/w/b" },
                    { "name": "b", "source": null, "req": "*", "kind": "build", "path": "/w/b" },
                    // A duplicate of the dev entry above: it must appear once.
                    { "name": "b", "source": null, "req": "*", "kind": "dev", "path": "/w/b" }
                ]
            },
            {
                "name": "b",
                "version": "0.1.0",
                "id": "path+file:///w/b#0.1.0",
                "manifest_path": "/w/b/Cargo.toml",
                "dependencies": [
                    // Renamed: `name` is the real package name, `rename` the alias.
                    { "name": "root", "source": null, "req": "*", "kind": null, "path": "/w", "rename": "the-root" }
                ]
            }
        ],
        "workspace_members": [
            "path+file:///w#0.1.0",
            "path+file:///w/a#0.1.0",
            "path+file:///w/b#0.1.0"
        ],
        "workspace_root": "/w"
    });
    let (nodes, edges) = code_graph::graph_from_metadata(&meta).expect("the graph builds");

    // The root package's path is "."; the others are relative to the root.
    assert_eq!(
        nodes,
        vec![
            json!({ "id": "a", "name": "a", "kind": "crate", "version": "0.1.0", "path": "a" }),
            json!({ "id": "b", "name": "b", "kind": "crate", "version": "0.1.0", "path": "b" }),
            json!({ "id": "root", "name": "root", "kind": "crate", "version": "0.1.0", "path": "." })
        ]
    );

    // dev and build kinds are kept; the duplicate dev edge appears once;
    // the renamed dependency edges to the real name.
    assert_eq!(
        edges,
        vec![
            json!({ "from": "a", "to": "b", "kind": "build" }),
            json!({ "from": "a", "to": "b", "kind": "dev" }),
            json!({ "from": "b", "to": "root", "kind": "normal" }),
            json!({ "from": "root", "to": "a", "kind": "normal" })
        ]
    );
}

#[test]
fn graph_from_metadata_requires_a_packages_array() {
    let missing = json!({ "workspace_root": "/w" });
    assert_eq!(
        code_graph::graph_from_metadata(&missing),
        Err("metadata has no packages array".to_owned())
    );
    let not_array = json!({ "packages": "nope", "workspace_root": "/w" });
    assert_eq!(
        code_graph::graph_from_metadata(&not_array),
        Err("metadata has no packages array".to_owned())
    );
}

/// A copy of `workspace_metadata` where each package gets a `targets`
/// array: lib targets for core and watchdog, a bin target for daemon.
fn workspace_metadata_with_targets() -> Value {
    let targets = json!({
        "fabricate-core": [
            { "kind": ["lib"], "src_path": "/w/crates/fabricate-core/src/lib.rs" }
        ],
        "fabricate-daemon": [
            { "kind": ["bin"], "src_path": "/w/crates/fabricate-daemon/src/main.rs" }
        ],
        "fabricate-watchdog": [
            { "kind": ["lib"], "src_path": "/w/crates/fabricate-watchdog/src/lib.rs" }
        ]
    });
    let mut meta = workspace_metadata();
    for p in meta["packages"].as_array_mut().unwrap() {
        p["targets"] = targets[p["name"].as_str().unwrap()].clone();
    }
    meta
}

#[test]
fn crate_roots_lists_workspace_crates_sorted_by_name() {
    let roots =
        code_graph::crate_roots(&workspace_metadata_with_targets()).expect("the roots build");
    assert_eq!(
        roots,
        vec![
            code_graph::CrateRoot {
                name: "fabricate-core".to_owned(),
                dir: "crates/fabricate-core".to_owned(),
                root_file: "/w/crates/fabricate-core/src/lib.rs".to_owned()
            },
            code_graph::CrateRoot {
                name: "fabricate-daemon".to_owned(),
                dir: "crates/fabricate-daemon".to_owned(),
                root_file: "/w/crates/fabricate-daemon/src/main.rs".to_owned()
            },
            code_graph::CrateRoot {
                name: "fabricate-watchdog".to_owned(),
                dir: "crates/fabricate-watchdog".to_owned(),
                root_file: "/w/crates/fabricate-watchdog/src/lib.rs".to_owned()
            }
        ]
    );

    // The same packages-array error as `graph_from_metadata`.
    assert_eq!(
        code_graph::crate_roots(&json!({ "workspace_root": "/w" })),
        Err("metadata has no packages array".to_owned())
    );
}

#[test]
fn crate_roots_prefers_lib_and_skips_test_only() {
    let meta = json!({
        "packages": [
            {
                "name": "both",
                "version": "0.1.0",
                "id": "path+file:///w/both#0.1.0",
                "manifest_path": "/w/both/Cargo.toml",
                // The bin target comes first: the lib one must still win.
                "targets": [
                    { "kind": ["bin"], "src_path": "/w/both/src/main.rs" },
                    { "kind": ["lib"], "src_path": "/w/both/src/lib.rs" }
                ]
            },
            {
                "name": "tests-only",
                "version": "0.1.0",
                "id": "path+file:///w/tests-only#0.1.0",
                "manifest_path": "/w/tests-only/Cargo.toml",
                "targets": [
                    { "kind": ["test"], "src_path": "/w/tests-only/tests/it.rs" }
                ]
            }
        ],
        "workspace_members": [
            "path+file:///w/both#0.1.0",
            "path+file:///w/tests-only#0.1.0"
        ],
        "workspace_root": "/w"
    });
    let roots = code_graph::crate_roots(&meta).expect("the roots build");
    assert_eq!(
        roots,
        vec![code_graph::CrateRoot {
            name: "both".to_owned(),
            dir: "both".to_owned(),
            root_file: "/w/both/src/lib.rs".to_owned()
        }]
    );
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

#[test]
fn code_graph_without_repo_is_a_structured_error() {
    let cfg = Config::from_toml_str("[factory]\nname = \"f\"\nstate_root = \"state\"\n")
        .expect("the config parses");
    let v = code_graph::code_graph(&cfg);

    assert_eq!(v["ok"], false);
    assert_eq!(v["error"], "no repo checkout is configured");
    assert!(v["repo"].is_null());
    assert!(v["checkout"].is_null());
    assert_eq!(v["nodes"], json!([]));
    assert_eq!(v["edges"], json!([]));
    assert_eq!(v["counts"], json!({ "nodes": 0, "edges": 0 }));
}

#[test]
fn code_graph_without_cargo_toml_is_a_structured_error() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config_with(dir.path());
    let v = code_graph::code_graph(&cfg);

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
fn code_graph_reads_a_real_workspace_with_cargo_metadata() {
    let dir = tempfile::tempdir().unwrap();
    write_workspace(dir.path());
    let cfg = config_with(dir.path());
    let v = code_graph::code_graph(&cfg);

    assert_eq!(v["ok"], true, "{}", v["error"]);
    assert!(v["error"].is_null());
    assert_eq!(
        v["nodes"],
        json!([
            { "id": "a", "name": "a", "kind": "crate", "version": "0.1.0", "path": "crates/a" },
            { "id": "b", "name": "b", "kind": "crate", "version": "0.1.0", "path": "crates/b" }
        ])
    );
    assert_eq!(
        v["edges"],
        json!([{ "from": "b", "to": "a", "kind": "normal" }])
    );
    assert_eq!(v["counts"], json!({ "nodes": 2, "edges": 1 }));
}

#[test]
fn code_graph_with_broken_manifest_reports_cargo_failure() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("Cargo.toml"), "[package\n").unwrap();
    let cfg = config_with(dir.path());
    let v = code_graph::code_graph(&cfg);

    assert_eq!(v["ok"], false);
    assert!(
        v["error"]
            .as_str()
            .unwrap()
            .starts_with("cargo metadata failed"),
        "{}",
        v["error"]
    );
    assert_eq!(v["nodes"], json!([]));
    assert_eq!(v["edges"], json!([]));
}

#[test]
fn code_graph_writes_nothing() {
    let checkout = tempfile::tempdir().unwrap();
    write_workspace(checkout.path());
    let state = tempfile::tempdir().unwrap();
    let cfg = Config::from_toml_str(&format!(
        "[factory]\nname = \"f\"\nstate_root = \"{}\"\n\n\
         [repo]\nforge = \"github\"\nowner = \"o\"\nname = \"r\"\ncheckout = \"{}\"\n",
        state.path().display(),
        checkout.path().display()
    ))
    .expect("the config parses");

    let listing = |p: &Path| -> BTreeSet<String> {
        std::fs::read_dir(p)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect()
    };
    let before_checkout = listing(checkout.path());
    let before_state = listing(state.path());

    let v = code_graph::code_graph(&cfg);
    assert_eq!(v["ok"], true, "{}", v["error"]);

    assert_eq!(listing(checkout.path()), before_checkout);
    assert_eq!(listing(state.path()), before_state);
}

/// A single crate root, the shape `crate_roots` produces.
fn crate_root(name: &str, dir: &str, root_file: &str) -> code_graph::CrateRoot {
    code_graph::CrateRoot {
        name: name.to_owned(),
        dir: dir.to_owned(),
        root_file: root_file.to_owned(),
    }
}

/// `files` as a BTreeMap from absolute path to source text.
fn file_map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(p, s)| (p.to_string(), s.to_string()))
        .collect()
}

#[test]
fn module_graph_nested_file_modules() {
    let crates = vec![crate_root("demo", ".", "/w/src/lib.rs")];
    let files = file_map(&[
        ("/w/src/lib.rs", "pub mod a;\nmod b;\n"),
        ("/w/src/a.rs", "pub mod c;\n"),
        ("/w/src/a/c.rs", ""),
        ("/w/src/b/mod.rs", ""),
    ]);
    let (nodes, edges) = code_graph::module_graph(&crates, &files);

    assert_eq!(
        nodes,
        vec![
            json!({ "id": "demo::a", "name": "a", "kind": "module", "crate": "demo", "path": "src/a.rs" }),
            json!({ "id": "demo::a::c", "name": "c", "kind": "module", "crate": "demo", "path": "src/a/c.rs" }),
            json!({ "id": "demo::b", "name": "b", "kind": "module", "crate": "demo", "path": "src/b/mod.rs" })
        ]
    );
    assert_eq!(
        edges,
        vec![
            json!({ "from": "demo", "to": "demo::a", "kind": "contains" }),
            json!({ "from": "demo", "to": "demo::b", "kind": "contains" }),
            json!({ "from": "demo::a", "to": "demo::a::c", "kind": "contains" })
        ]
    );
}

#[test]
fn module_graph_inline_modules_scope_declarations() {
    let crates = vec![crate_root("demo", ".", "/w/src/lib.rs")];
    let files = file_map(&[
        (
            "/w/src/lib.rs",
            "mod outer {\n  pub mod inner {\n  }\n}\nmod after;\n",
        ),
        ("/w/src/after.rs", ""),
    ]);
    let (nodes, edges) = code_graph::module_graph(&crates, &files);

    // Inline modules keep the file they are written in.
    assert_eq!(
        nodes,
        vec![
            json!({ "id": "demo::after", "name": "after", "kind": "module", "crate": "demo", "path": "src/after.rs" }),
            json!({ "id": "demo::outer", "name": "outer", "kind": "module", "crate": "demo", "path": "src/lib.rs" }),
            json!({ "id": "demo::outer::inner", "name": "inner", "kind": "module", "crate": "demo", "path": "src/lib.rs" })
        ]
    );
    assert_eq!(
        edges,
        vec![
            json!({ "from": "demo", "to": "demo::after", "kind": "contains" }),
            json!({ "from": "demo", "to": "demo::outer", "kind": "contains" }),
            json!({ "from": "demo::outer", "to": "demo::outer::inner", "kind": "contains" })
        ]
    );
    // `after` is a sibling of `outer`, not a child of `inner`.
    assert!(
        !edges
            .iter()
            .any(|e| e["from"] == "demo::outer::inner" && e["to"] == "demo::after"),
        "{edges:?}"
    );
}

#[test]
fn module_graph_file_modules_resolve_under_the_module_dir() {
    let crates = vec![crate_root("demo", ".", "/w/src/lib.rs")];
    let files = file_map(&[
        ("/w/src/lib.rs", "mod a;\n"),
        ("/w/src/a.rs", "mod d;\n"),
        ("/w/src/a/d.rs", ""),
    ]);
    let (nodes, edges) = code_graph::module_graph(&crates, &files);

    assert_eq!(
        nodes,
        vec![
            json!({ "id": "demo::a", "name": "a", "kind": "module", "crate": "demo", "path": "src/a.rs" }),
            json!({ "id": "demo::a::d", "name": "d", "kind": "module", "crate": "demo", "path": "src/a/d.rs" })
        ]
    );
    assert_eq!(
        edges,
        vec![
            json!({ "from": "demo", "to": "demo::a", "kind": "contains" }),
            json!({ "from": "demo::a", "to": "demo::a::d", "kind": "contains" })
        ]
    );
}

#[test]
fn module_graph_ignores_comments_and_reads_attributes() {
    let crates = vec![crate_root("demo", ".", "/w/src/lib.rs")];
    let files = file_map(&[(
        "/w/src/lib.rs",
        "// mod hidden;\n/* mod also_hidden; */\n#[cfg(test)] mod tests;\n",
    )]);
    let (nodes, edges) = code_graph::module_graph(&crates, &files);

    // Only `tests` is recognised; it has no file, so it keeps the
    // declaring file's path.
    assert_eq!(
        nodes,
        vec![
            json!({ "id": "demo::tests", "name": "tests", "kind": "module", "crate": "demo", "path": "src/lib.rs" })
        ]
    );
    assert_eq!(
        edges,
        vec![json!({ "from": "demo", "to": "demo::tests", "kind": "contains" })]
    );
}

#[test]
fn module_graph_missing_file_keeps_the_declaring_path() {
    let crates = vec![crate_root("demo", ".", "/w/src/lib.rs")];
    let files = file_map(&[("/w/src/lib.rs", "mod gone;\n")]);
    let (nodes, edges) = code_graph::module_graph(&crates, &files);

    assert_eq!(
        nodes,
        vec![
            json!({ "id": "demo::gone", "name": "gone", "kind": "module", "crate": "demo", "path": "src/lib.rs" })
        ]
    );
    assert_eq!(
        edges,
        vec![json!({ "from": "demo", "to": "demo::gone", "kind": "contains" })]
    );
}

#[test]
fn module_graph_uses_edges_between_modules() {
    let crates = vec![crate_root("demo", ".", "/w/src/lib.rs")];
    let files = file_map(&[
        ("/w/src/lib.rs", "mod a;\nmod b;\n"),
        ("/w/src/a.rs", "use crate::b::Thing;\nuse super::b;\n"),
        ("/w/src/b.rs", "use crate::a;\nuse std::fmt;\n"),
    ]);
    let (nodes, edges) = code_graph::module_graph(&crates, &files);

    assert_eq!(
        nodes,
        vec![
            json!({ "id": "demo::a", "name": "a", "kind": "module", "crate": "demo", "path": "src/a.rs" }),
            json!({ "id": "demo::b", "name": "b", "kind": "module", "crate": "demo", "path": "src/b.rs" })
        ]
    );
    // `use crate::b::Thing` and `use super::b` both resolve to `demo::b`
    // and dedup; `use std::fmt` gives no edge; contains edges unchanged.
    assert_eq!(
        edges,
        vec![
            json!({ "from": "demo", "to": "demo::a", "kind": "contains" }),
            json!({ "from": "demo", "to": "demo::b", "kind": "contains" }),
            json!({ "from": "demo::a", "to": "demo::b", "kind": "uses" }),
            json!({ "from": "demo::b", "to": "demo::a", "kind": "uses" })
        ]
    );
}

#[test]
fn module_graph_uses_edges_across_crates() {
    let crates = vec![
        crate_root("one", "one", "/w/one/src/lib.rs"),
        crate_root("two-x", "two-x", "/w/two-x/src/lib.rs"),
    ];
    let files = file_map(&[
        ("/w/one/src/lib.rs", "use two_x::util::f;\n"),
        ("/w/two-x/src/lib.rs", "pub mod util;\n"),
        ("/w/two-x/src/util.rs", ""),
    ]);
    let (nodes, edges) = code_graph::module_graph(&crates, &files);

    assert_eq!(
        nodes,
        vec![
            json!({ "id": "two_x::util", "name": "util", "kind": "module", "crate": "two-x", "path": "two-x/src/util.rs" })
        ]
    );
    // `two_x` is the crate ident of package `two-x`; the target is the
    // deepest known module below it.
    assert_eq!(
        edges,
        vec![
            json!({ "from": "one", "to": "two_x::util", "kind": "uses" }),
            json!({ "from": "two-x", "to": "two_x::util", "kind": "contains" })
        ]
    );
}

#[test]
fn module_graph_self_super_and_crate_level_uses() {
    let crates = vec![crate_root("demo", ".", "/w/src/lib.rs")];
    let files = file_map(&[
        ("/w/src/lib.rs", "use crate::a;\nmod a;\n"),
        ("/w/src/a.rs", "use self::x::*;\nmod x;\n"),
        ("/w/src/a/x.rs", "use super::super::a::x;\n"),
    ]);
    let (nodes, edges) = code_graph::module_graph(&crates, &files);

    assert_eq!(
        nodes,
        vec![
            json!({ "id": "demo::a", "name": "a", "kind": "module", "crate": "demo", "path": "src/a.rs" }),
            json!({ "id": "demo::a::x", "name": "x", "kind": "module", "crate": "demo", "path": "src/a/x.rs" })
        ]
    );
    // The crate-level `use crate::a` edges from the crate node; the
    // `self` use reaches `demo::a::x`; the `super::super::a::x` use in
    // `a/x.rs` resolves back to its own module and is dropped.
    assert_eq!(
        edges,
        vec![
            json!({ "from": "demo", "to": "demo::a", "kind": "contains" }),
            json!({ "from": "demo", "to": "demo::a", "kind": "uses" }),
            json!({ "from": "demo::a", "to": "demo::a::x", "kind": "contains" }),
            json!({ "from": "demo::a", "to": "demo::a::x", "kind": "uses" })
        ]
    );
}

#[test]
fn module_graph_multiline_grouped_and_commented_uses() {
    let crates = vec![crate_root("demo", ".", "/w/src/lib.rs")];

    // A grouped use spanning lines: the items resolve against the prefix.
    let files = file_map(&[
        ("/w/src/lib.rs", "mod a;\nmod b;\n"),
        ("/w/src/a.rs", "use crate::{\n  b::X,\n};\n"),
    ]);
    let (_, edges) = code_graph::module_graph(&crates, &files);
    assert_eq!(
        edges,
        vec![
            json!({ "from": "demo", "to": "demo::a", "kind": "contains" }),
            json!({ "from": "demo", "to": "demo::b", "kind": "contains" }),
            json!({ "from": "demo::a", "to": "demo::b", "kind": "uses" })
        ]
    );

    // The pub(crate) grouped form resolves the same way.
    let files = file_map(&[
        ("/w/src/lib.rs", "mod a;\nmod b;\n"),
        ("/w/src/a.rs", "pub(crate) use crate::b::{\n X\n};\n"),
    ]);
    let (_, edges) = code_graph::module_graph(&crates, &files);
    assert!(
        edges
            .iter()
            .any(|e| *e == json!({ "from": "demo::a", "to": "demo::b", "kind": "uses" })),
        "{edges:?}"
    );

    // A commented-out use gives no edge.
    let files = file_map(&[
        ("/w/src/lib.rs", "mod a;\nmod b;\n"),
        ("/w/src/a.rs", "// use crate::b;\n"),
    ]);
    let (_, edges) = code_graph::module_graph(&crates, &files);
    assert!(!edges.iter().any(|e| e["kind"] == "uses"), "{edges:?}");
}

#[test]
fn module_graph_crate_in_subdir_uses_underscore_ident() {
    let crates = vec![crate_root(
        "two-x",
        "crates/two-x",
        "/w/crates/two-x/src/lib.rs",
    )];
    let files = file_map(&[
        ("/w/crates/two-x/src/lib.rs", "pub mod util;\n"),
        ("/w/crates/two-x/src/util.rs", ""),
    ]);
    let (nodes, edges) = code_graph::module_graph(&crates, &files);

    // The node id uses the underscored ident; the `crate` field and the
    // top-level edge's `from` keep the package name.
    assert_eq!(
        nodes,
        vec![
            json!({ "id": "two_x::util", "name": "util", "kind": "module", "crate": "two-x", "path": "crates/two-x/src/util.rs" })
        ]
    );
    assert_eq!(
        edges,
        vec![json!({ "from": "two-x", "to": "two_x::util", "kind": "contains" })]
    );
}

#[test]
fn module_graph_stops_on_cycle() {
    // The self cycle: `lib` in lib.rs resolves to lib.rs itself.
    let crates = vec![crate_root("demo", ".", "/w/src/lib.rs")];
    let files = file_map(&[("/w/src/lib.rs", "pub mod lib;\n")]);
    let (nodes, edges) = code_graph::module_graph(&crates, &files);

    // The module node and its contains edge exist; the cycle is not
    // followed, so there is nothing below it.
    assert_eq!(
        nodes,
        vec![
            json!({ "id": "demo::lib", "name": "lib", "kind": "module", "crate": "demo", "path": "src/lib.rs" })
        ]
    );
    assert_eq!(
        edges,
        vec![json!({ "from": "demo", "to": "demo::lib", "kind": "contains" })]
    );
}

#[test]
fn read_sources_follows_file_modules() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    std::fs::create_dir_all(src.join("a")).unwrap();
    std::fs::create_dir_all(src.join("b")).unwrap();
    std::fs::write(src.join("lib.rs"), "pub mod a;\nmod b;\n").unwrap();
    std::fs::write(src.join("a.rs"), "pub mod c;\n").unwrap();
    std::fs::write(src.join("a").join("c.rs"), "").unwrap();
    std::fs::write(src.join("b").join("mod.rs"), "").unwrap();
    // Declared by nothing: it must not be read.
    std::fs::write(src.join("unused.rs"), "").unwrap();

    let roots = vec![crate_root(
        "demo",
        ".",
        &src.join("lib.rs").to_string_lossy(),
    )];
    let map = code_graph::read_sources(&roots);
    let key = |p: &Path| p.to_string_lossy().into_owned();

    assert_eq!(map.len(), 4);
    assert_eq!(
        map.get(&key(&src.join("lib.rs"))),
        Some(&"pub mod a;\nmod b;\n".to_owned())
    );
    assert!(map.contains_key(&key(&src.join("a.rs"))));
    assert!(map.contains_key(&key(&src.join("a").join("c.rs"))));
    assert!(map.contains_key(&key(&src.join("b").join("mod.rs"))));
    assert!(!map.contains_key(&key(&src.join("unused.rs"))));
}

#[test]
fn read_sources_skips_declared_missing_files() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("lib.rs"), "mod gone;\n").unwrap();

    let roots = vec![crate_root(
        "demo",
        ".",
        &src.join("lib.rs").to_string_lossy(),
    )];
    let map = code_graph::read_sources(&roots);

    // No panic; only the root file is in the map.
    assert_eq!(map.len(), 1);
    assert!(map.contains_key(&src.join("lib.rs").to_string_lossy().into_owned()));
}

#[test]
fn read_sources_stops_on_self_cycle() {
    // `lib` in lib.rs resolves to lib.rs itself.
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("lib.rs"), "pub mod lib;\n").unwrap();

    let roots = vec![crate_root(
        "demo",
        ".",
        &src.join("lib.rs").to_string_lossy(),
    )];
    let map = code_graph::read_sources(&roots);

    // The cycle is not followed: the one file is read exactly once.
    assert_eq!(map.len(), 1);
    assert!(map.contains_key(&src.join("lib.rs").to_string_lossy().into_owned()));
}

#[test]
fn read_sources_stops_on_two_step_cycle() {
    // lib.rs -> a.rs -> a/b.rs, and `b` in a/b.rs resolves to a/b.rs
    // itself, back on the read path.
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    std::fs::create_dir_all(src.join("a")).unwrap();
    std::fs::write(src.join("lib.rs"), "mod a;\n").unwrap();
    std::fs::write(src.join("a.rs"), "mod b;\n").unwrap();
    std::fs::write(src.join("a").join("b.rs"), "mod b;\n").unwrap();

    let roots = vec![crate_root(
        "demo",
        ".",
        &src.join("lib.rs").to_string_lossy(),
    )];
    let map = code_graph::read_sources(&roots);
    let key = |p: &Path| p.to_string_lossy().into_owned();

    // The cycle is not followed: each file is in the map exactly once.
    assert_eq!(map.len(), 3);
    assert!(map.contains_key(&key(&src.join("lib.rs"))));
    assert!(map.contains_key(&key(&src.join("a.rs"))));
    assert!(map.contains_key(&key(&src.join("a").join("b.rs"))));
}

/// A two-crate workspace: `a` has a `util` module, `b` depends on `a`
/// and uses `a::util`. Written to `root`.
fn write_module_workspace(root: &Path) {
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
    std::fs::write(root.join("crates/a/src/lib.rs"), "pub mod util;\n").unwrap();
    std::fs::write(root.join("crates/a/src/util.rs"), "pub fn f() {}\n").unwrap();
    std::fs::write(
        root.join("crates/b/Cargo.toml"),
        "[package]\nname = \"b\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\na = { path = \"../a\" }\n",
    )
    .unwrap();
    std::fs::write(root.join("crates/b/src/lib.rs"), "use a::util::f;\n").unwrap();
}

#[test]
fn code_graph_modules_combines_crate_and_module_graphs() {
    let dir = tempfile::tempdir().unwrap();
    write_module_workspace(dir.path());
    let cfg = config_with(dir.path());
    let v = code_graph::code_graph_modules(&cfg);
    assert_eq!(v["ok"], true, "{}", v["error"]);

    // The crate-level nodes and edges are exactly `code_graph`'s.
    let cg = code_graph::code_graph(&cfg);
    assert_eq!(cg["ok"], true, "{}", cg["error"]);
    let nodes = v["nodes"].as_array().unwrap();
    let edges = v["edges"].as_array().unwrap();
    let crate_nodes: Vec<Value> = nodes
        .iter()
        .filter(|n| n["kind"] == "crate")
        .cloned()
        .collect();
    assert_eq!(Value::Array(crate_nodes), cg["nodes"]);
    let crate_edges: Vec<Value> = edges
        .iter()
        .filter(|e| e["kind"] == "normal")
        .cloned()
        .collect();
    assert_eq!(Value::Array(crate_edges), cg["edges"]);

    // The module node, sorted by id after the crate nodes.
    let module_nodes: Vec<&Value> = nodes.iter().filter(|n| n["kind"] == "module").collect();
    assert_eq!(
        module_nodes,
        vec![
            &json!({ "id": "a::util", "name": "util", "kind": "module", "crate": "a", "path": "crates/a/src/util.rs" })
        ]
    );
    assert_eq!(nodes.len(), 3);

    // All edges: crate edge plus contains and uses, sorted by
    // (from, to, kind); counts match the lengths.
    assert_eq!(
        v["edges"],
        json!([
            { "from": "a", "to": "a::util", "kind": "contains" },
            { "from": "b", "to": "a", "kind": "normal" },
            { "from": "b", "to": "a::util", "kind": "uses" }
        ])
    );
    assert_eq!(
        v["counts"],
        json!({ "nodes": nodes.len(), "edges": edges.len() })
    );
}

#[test]
fn code_graph_modules_without_repo_is_a_structured_error() {
    let cfg = Config::from_toml_str("[factory]\nname = \"f\"\nstate_root = \"state\"\n")
        .expect("the config parses");
    let v = code_graph::code_graph_modules(&cfg);

    assert_eq!(v["ok"], false);
    assert_eq!(v["error"], "no repo checkout is configured");
    assert_eq!(v["nodes"], json!([]));
    assert_eq!(v["edges"], json!([]));
    assert_eq!(v["counts"], json!({ "nodes": 0, "edges": 0 }));
}

#[test]
fn code_graph_modules_writes_nothing() {
    let checkout = tempfile::tempdir().unwrap();
    write_module_workspace(checkout.path());
    let cfg = config_with(checkout.path());

    let listing = |p: &Path| -> BTreeSet<String> {
        std::fs::read_dir(p)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect()
    };
    let before = listing(checkout.path());

    let v = code_graph::code_graph_modules(&cfg);
    assert_eq!(v["ok"], true, "{}", v["error"]);

    assert_eq!(listing(checkout.path()), before);
}

#[test]
fn code_graph_modules_stops_on_self_cycle() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    // `lib` in lib.rs resolves to lib.rs itself.
    std::fs::write(dir.path().join("src/lib.rs"), "pub mod lib;\n").unwrap();
    let cfg = config_with(dir.path());

    let v = code_graph::code_graph_modules(&cfg);
    assert_eq!(v["ok"], true, "{}", v["error"]);

    // Finite: the crate node plus the one module node, one contains edge.
    assert_eq!(v["counts"], json!({ "nodes": 2, "edges": 1 }));
    assert_eq!(
        v["nodes"],
        json!([
            { "id": "demo", "name": "demo", "kind": "crate", "version": "0.1.0", "path": "." },
            { "id": "demo::lib", "name": "lib", "kind": "module", "crate": "demo", "path": "src/lib.rs" }
        ])
    );
    assert_eq!(
        v["edges"],
        json!([{ "from": "demo", "to": "demo::lib", "kind": "contains" }])
    );
}

/// Impact (specs/qa-impact-job.md, GH-106): a committed single-crate
/// package `demo` whose root declares the modules `x`, `tested_user`
/// (an importer of `x` that carries tests) and `bare_user` (an importer
/// of `x` with no tests). Changing `x`'s file puts the files of all
/// three modules in the blast radius, and `untested` is exactly
/// `bare_user`'s file — the tested importer is not listed, and the
/// changed module itself is never listed under `untested`.
#[test]
fn impact_lists_changed_module_and_importers_and_flags_untested_importer() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // The fixture: a single-crate package `demo`, committed in git.
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/lib.rs"),
        "pub mod x;\npub mod tested_user;\npub mod bare_user;\n",
    )
    .unwrap();
    std::fs::write(root.join("src/x.rs"), "pub fn f() {}\n").unwrap();
    std::fs::write(
        root.join("src/tested_user.rs"),
        "use crate::x::f;\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn it_runs() {\n        crate::x::f();\n    }\n}\n",
    )
    .unwrap();
    std::fs::write(root.join("src/bare_user.rs"), "use crate::x::f;\n").unwrap();
    git_run(root, &["init", "-q", "-b", "main"]);
    git_run(root, &["add", "."]);
    git_run(root, &["commit", "-q", "-m", "fixture"]);

    // The changed file is the fixture module x's file, repo-relative.
    let impact = code_graph::impact(root, &["src/x.rs".to_owned()]);

    // The blast radius carries the files of the changed module and both
    // of its importers.
    for file in ["src/x.rs", "src/tested_user.rs", "src/bare_user.rs"] {
        assert!(
            impact.blast_radius.contains(&file.to_owned()),
            "the blast radius does not carry `{file}`: {impact:?}"
        );
    }

    // `untested` is exactly the importer without tests: the tested
    // importer and the changed module itself are not listed.
    assert_eq!(impact.untested, vec!["src/bare_user.rs".to_owned()]);
}

/// Impact (GH-106 review fix): a direct dependant that has no inline
/// tests but is imported by a separate test file is not flagged
/// `untested`. The fixture is a single-crate package `demo` with the
/// modules `x`, `bare_user` (an importer of `x` with no inline tests)
/// and `lonely_user` (an importer of `x` with no inline tests and no
/// test importing it), plus the test module `tests::bare_test` (a file
/// under a `tests/` dir, hence a test file) that imports `bare_user`.
/// Changing `x`'s file puts all three importers' files in the blast
/// radius; `untested` is exactly `lonely_user`'s file — `bare_user` is
/// covered by the separate test file and is not listed.
#[test]
fn impact_does_not_flag_dependant_covered_by_separate_test_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // The fixture: a single-crate package `demo`, committed in git.
    std::fs::create_dir_all(root.join("src/tests")).unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/lib.rs"),
        "pub mod x;\npub mod bare_user;\npub mod lonely_user;\npub mod tests;\n",
    )
    .unwrap();
    std::fs::write(root.join("src/x.rs"), "pub fn f() {}\n").unwrap();
    std::fs::write(
        root.join("src/bare_user.rs"),
        "use crate::x::f;\npub fn g() { f() }\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/lonely_user.rs"),
        "use crate::x::f;\npub fn g() { f() }\n",
    )
    .unwrap();
    std::fs::write(root.join("src/tests/mod.rs"), "pub mod bare_test;\n").unwrap();
    std::fs::write(
        root.join("src/tests/bare_test.rs"),
        "use crate::bare_user::g;\n\n#[test]\nfn it_runs() {\n    g();\n}\n",
    )
    .unwrap();
    git_run(root, &["init", "-q", "-b", "main"]);
    git_run(root, &["add", "."]);
    git_run(root, &["commit", "-q", "-m", "fixture"]);

    // The changed file is the fixture module x's file, repo-relative.
    let impact = code_graph::impact(root, &["src/x.rs".to_owned()]);

    // The blast radius carries the files of the changed module and all
    // three of its importers.
    for file in ["src/x.rs", "src/bare_user.rs", "src/lonely_user.rs"] {
        assert!(
            impact.blast_radius.contains(&file.to_owned()),
            "the blast radius does not carry `{file}`: {impact:?}"
        );
    }

    // `untested` is exactly the importer with no tests and no test
    // importing it: `bare_user` is covered by the separate test file
    // `tests::bare_test` and is not listed.
    assert_eq!(impact.untested, vec!["src/lonely_user.rs".to_owned()]);
}

/// Run git in `dir` with a throwaway identity, asserting success.
fn git_run(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}
