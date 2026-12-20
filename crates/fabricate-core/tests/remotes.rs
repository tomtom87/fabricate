//! Remote profiles (s48a): the `remotes.toml` registry — add, list, get,
//! remove, validation, and secrets by reference. An entry stores only the
//! name of the environment variable that holds its bearer token; the token
//! value never lands on disk (docs/RULES.md §8). Each test uses a unique
//! environment variable name so parallel tests never race on the process
//! environment.

use std::path::PathBuf;

use fabricate_core::remotes::{self, RemoteEntry};
use tempfile::tempdir;

fn entry(name: &str, url: &str, token_env: &str) -> RemoteEntry {
    RemoteEntry {
        name: name.to_owned(),
        url: url.to_owned(),
        token_env: token_env.to_owned(),
    }
}

#[test]
fn add_list_get_remove_round_trip() {
    let dir = tempdir().unwrap();
    // `remotes.toml` sits beside `projects.toml`.
    let registry = dir.path().join("projects.toml");
    let path = remotes::remotes_path_for_registry(&registry);
    assert_eq!(path, dir.path().join("remotes.toml"));
    assert_eq!(
        remotes::list_remotes(&path).unwrap(),
        Vec::<RemoteEntry>::new(),
        "a missing file is an empty list"
    );

    let added = remotes::add_remote(
        &path,
        "alpha",
        "http://10.0.0.5:8080/",
        "FABRICATE_TEST_REMOTES_TOK_1",
    )
    .unwrap();
    assert_eq!(
        added,
        entry(
            "alpha",
            "http://10.0.0.5:8080",
            "FABRICATE_TEST_REMOTES_TOK_1"
        ),
        "the trailing / is stripped from the url"
    );

    assert_eq!(remotes::list_remotes(&path).unwrap(), vec![added.clone()]);
    assert_eq!(remotes::get_remote(&path, "alpha").unwrap(), added);

    assert_eq!(remotes::remove_remote(&path, "alpha").unwrap(), added);
    assert!(remotes::list_remotes(&path).unwrap().is_empty());
    assert!(remotes::get_remote(&path, "alpha").is_err());
    assert!(remotes::remove_remote(&path, "alpha").is_err());
}

#[test]
fn a_duplicate_name_is_rejected() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("remotes.toml");
    remotes::add_remote(
        &path,
        "alpha",
        "http://a.example",
        "FABRICATE_TEST_REMOTES_TOK_2",
    )
    .unwrap();

    let err = remotes::add_remote(
        &path,
        "alpha",
        "http://b.example",
        "FABRICATE_TEST_REMOTES_TOK_2",
    )
    .unwrap_err();
    assert!(err.contains("already exists"), "{err}");
    let listed = remotes::list_remotes(&path).unwrap();
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0].url, "http://a.example", "the first entry is kept");
}

#[test]
fn invalid_names_are_rejected() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("remotes.toml");
    for name in ["local", "LOCAL", "Local", "", "has space"] {
        let err = remotes::add_remote(
            &path,
            name,
            "http://a.example",
            "FABRICATE_TEST_REMOTES_TOK_3",
        )
        .unwrap_err();
        assert!(err.contains("invalid name"), "{name:?}: {err}");
    }
    assert!(
        remotes::list_remotes(&path).unwrap().is_empty(),
        "nothing was written"
    );
}

#[test]
fn invalid_urls_are_rejected() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("remotes.toml");
    for url in [
        "10.0.0.5:8080",        // no scheme
        "ftp://a.example",      // unsupported scheme
        "http://a.example bad", // whitespace
        "http://",              // no host
    ] {
        let err =
            remotes::add_remote(&path, "alpha", url, "FABRICATE_TEST_REMOTES_TOK_4").unwrap_err();
        assert!(err.contains("invalid url"), "{url:?}: {err}");
    }
    assert!(
        remotes::list_remotes(&path).unwrap().is_empty(),
        "nothing was written"
    );
}

#[test]
fn invalid_token_env_rejects_literal_secrets() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("remotes.toml");
    for env in [
        "",             // empty
        "1TOKEN",       // starts with a digit
        "MY-TOKEN",     // dash
        "MY:TOKEN",     // colon
        "MY TOKEN",     // space
        "s3cr3t-value", // a pasted token, not a variable name
    ] {
        let err = remotes::add_remote(&path, "alpha", "http://a.example", env).unwrap_err();
        assert!(err.contains("invalid token_env"), "{env:?}: {err}");
    }
    assert!(
        remotes::list_remotes(&path).unwrap().is_empty(),
        "nothing was written"
    );
}

#[test]
fn resolve_token_missing_empty_and_set() {
    const VAR: &str = "FABRICATE_TEST_REMOTES_TOK_5";
    const SECRET: &str = "the-secret-token-value";
    std::env::remove_var(VAR);
    let e = entry("alpha", "http://a.example", VAR);

    let err = remotes::resolve_token(&e).unwrap_err();
    assert!(err.contains(VAR), "the error names the variable: {err}");
    assert!(
        !err.contains(SECRET),
        "the error never echoes a value: {err}"
    );

    std::env::set_var(VAR, "");
    let err = remotes::resolve_token(&e).unwrap_err();
    assert!(err.contains(VAR), "{err}");
    assert!(err.contains("empty"), "{err}");

    std::env::set_var(VAR, SECRET);
    assert_eq!(remotes::resolve_token(&e).unwrap(), SECRET);
    std::env::remove_var(VAR);
}

#[test]
fn remotes_toml_stores_only_the_token_env_never_the_value() {
    const VAR: &str = "FABRICATE_TEST_REMOTES_TOK_6";
    const SECRET: &str = "on-disk-secret-token-value";
    std::env::set_var(VAR, SECRET);
    let dir = tempdir().unwrap();
    let path: PathBuf = dir.path().join("remotes.toml");
    remotes::add_remote(&path, "alpha", "http://10.0.0.5:8080", VAR).unwrap();

    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("token_env"),
        "the file names the token env var: {text}"
    );
    assert!(text.contains(VAR), "{text}");
    assert!(
        !text.contains(SECRET),
        "the token value never lands on disk: {text}"
    );
    std::env::remove_var(VAR);
}
