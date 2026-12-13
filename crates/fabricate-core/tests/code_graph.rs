//! The code graph (s23): the managed repo's crate dependency graph as one
//! read-only JSON object. `graph_from_metadata` is pure (no process, no
//! IO); `code_graph` drives `cargo metadata` in the configured checkout
//! and reads nothing else, writes nothing.

use std::collections::BTreeSet;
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
        v["error"].as_str().unwrap().starts_with("not a Rust repo"),
        "{}",
        v["error"]
    );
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
