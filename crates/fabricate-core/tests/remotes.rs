//! Remote profiles (s48a): the `remotes.toml` registry — add, list, get,
//! remove, validation, and secrets by reference. An entry stores only the
//! name of the environment variable that holds its bearer token; the token
//! value never lands on disk (docs/RULES.md §8). Each test uses a unique
//! environment variable name so parallel tests never race on the process
//! environment.

use std::path::PathBuf;

use fabricate_core::remotes::{self, AuthMode, RemoteEntry};
use tempfile::tempdir;

fn entry(name: &str, url: &str, token_env: &str) -> RemoteEntry {
    RemoteEntry {
        name: name.to_owned(),
        url: url.to_owned(),
        token_env: token_env.to_owned(),
        auth_mode: AuthMode::Bearer,
        basic_user_env: None,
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

#[test]
fn validate_url_rejects_malformed_authorities() {
    for url in [
        "http://:8080",      // empty host
        "http://[::1",       // unterminated bracket
        "http://host:abc",   // non-numeric port
        "http://host:99999", // out-of-range port
        "http://host:",      // empty port
    ] {
        assert!(
            remotes::validate_url(url).is_err(),
            "{url:?} must be rejected"
        );
    }
}

#[test]
fn resolve_token_rejects_control_characters() {
    const VAR: &str = "FABRICATE_TEST_REMOTES_TOK_7";
    let e = entry("alpha", "http://a.example", VAR);

    std::env::set_var(VAR, "tok\r\nX-Injected: 1");
    let err = remotes::resolve_token(&e).unwrap_err();
    assert!(err.contains("control character"), "{err}");
    assert!(
        !err.contains("X-Injected"),
        "the error never echoes a value: {err}"
    );

    std::env::set_var(VAR, "tok\nX-Injected: 1");
    let err = remotes::resolve_token(&e).unwrap_err();
    assert!(err.contains("control character"), "{err}");
    std::env::remove_var(VAR);
}

#[test]
fn auth_modes_round_trip_and_legacy_defaults_to_bearer() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("remotes.toml");

    let basic = remotes::add_remote_with_auth(
        &path,
        "basic",
        "http://b.example:8080",
        AuthMode::Basic,
        "FABRICATE_TEST_REMOTES_TOK_8",
        Some("FABRICATE_TEST_REMOTES_USER_8"),
    )
    .unwrap();
    assert_eq!(basic.auth_mode, AuthMode::Basic);
    assert_eq!(
        basic.basic_user_env.as_deref(),
        Some("FABRICATE_TEST_REMOTES_USER_8")
    );

    let none =
        remotes::add_remote_with_auth(&path, "none", "http://n.example", AuthMode::None, "", None)
            .unwrap();
    assert_eq!(none.auth_mode, AuthMode::None);
    assert_eq!(none.basic_user_env, None);

    // The file round-trips: both modes survive a reload.
    let listed = remotes::list_remotes(&path).unwrap();
    assert_eq!(listed.len(), 2, "{listed:?}");
    assert_eq!(listed[0].auth_mode, AuthMode::Basic);
    assert_eq!(
        listed[0].basic_user_env.as_deref(),
        Some("FABRICATE_TEST_REMOTES_USER_8")
    );
    assert_eq!(listed[1].auth_mode, AuthMode::None);

    // A legacy entry without auth_mode deserializes as Bearer.
    let legacy = dir.path().join("legacy.toml");
    std::fs::write(
        &legacy,
        "[[remotes]]\nname = \"old\"\nurl = \"http://old.example\"\ntoken_env = \"FABRICATE_TEST_REMOTES_TOK_9\"\n",
    )
    .unwrap();
    let legacy = remotes::list_remotes(&legacy).unwrap();
    assert_eq!(legacy.len(), 1, "{legacy:?}");
    assert_eq!(legacy[0].auth_mode, AuthMode::Bearer);
    assert_eq!(legacy[0].basic_user_env, None);
    assert_eq!(legacy[0].token_env, "FABRICATE_TEST_REMOTES_TOK_9");
}

#[test]
fn basic_mode_requires_a_valid_basic_user_env() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("remotes.toml");

    // basic without a basic_user_env is refused.
    let err = remotes::add_remote_with_auth(
        &path,
        "alpha",
        "http://a.example",
        AuthMode::Basic,
        "FABRICATE_TEST_REMOTES_TOK_11",
        None,
    )
    .unwrap_err();
    assert!(err.contains("basic_user_env"), "{err}");

    // basic with a literal secret as the user name is refused.
    let err = remotes::add_remote_with_auth(
        &path,
        "alpha",
        "http://a.example",
        AuthMode::Basic,
        "FABRICATE_TEST_REMOTES_TOK_11",
        Some("user:pass"),
    )
    .unwrap_err();
    assert!(err.contains("invalid basic_user_env"), "{err}");

    // bearer with a stray basic_user_env is refused.
    let err = remotes::add_remote_with_auth(
        &path,
        "alpha",
        "http://a.example",
        AuthMode::Bearer,
        "FABRICATE_TEST_REMOTES_TOK_11",
        Some("FABRICATE_TEST_REMOTES_USER_11"),
    )
    .unwrap_err();
    assert!(err.contains("only valid with auth_mode basic"), "{err}");

    // none does not need a token_env at all.
    assert!(remotes::add_remote_with_auth(
        &path,
        "none",
        "http://a.example",
        AuthMode::None,
        "",
        None,
    )
    .is_ok());
    assert!(
        remotes::list_remotes(&path).unwrap().len() == 1,
        "only the none entry was written"
    );
}

#[test]
fn is_private_url_classifies_private_and_public() {
    for private in [
        "http://127.0.0.1:8080",
        "http://192.168.1.5",
        "http://100.64.1.2",
        "http://10.1.2.3",
        "http://172.16.0.9",
        "http://172.31.255.255",
        "http://localhost:7742",
        "http://[::1]:8080",
        "https://node.local",
        "https://node.ts.net",
    ] {
        assert!(
            remotes::is_private_url(private),
            "{private:?} must be private"
        );
    }
    for public in [
        "https://api.example.com",
        "http://8.8.8.8",
        "http://172.32.0.1",
        "http://100.128.0.1",
        "http://11.0.0.1",
        "https://example.com",
    ] {
        assert!(
            !remotes::is_private_url(public),
            "{public:?} must be public"
        );
    }
}

#[test]
fn test_remote_draft_against_a_live_listener() {
    use std::net::TcpListener;
    use std::time::Duration;

    const VAR: &str = "FABRICATE_TEST_REMOTES_TOK_10";
    const TOKEN: &str = "draft-secret-token";
    let dir = tempdir().unwrap();
    let registry = dir.path().join("projects.toml");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        fabricate_core::remote_api::serve_http(
            listener,
            registry,
            TOKEN.to_owned(),
            Duration::from_secs(10),
        );
    });

    std::env::set_var(VAR, TOKEN);
    let v = fabricate_core::gui_api::test_remote_draft(
        &format!("http://{addr}"),
        AuthMode::Bearer,
        VAR,
        None,
    )
    .unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(v["url"], format!("http://{addr}"));
    assert!(v["version"].is_string(), "{v}");
    assert_eq!(v["private_route"], true, "127.0.0.1 is a private route");
    std::env::remove_var(VAR);

    // An unset credential variable is an error that names the variable,
    // never the value.
    const UNSET: &str = "FABRICATE_TEST_REMOTES_TOK_12";
    std::env::remove_var(UNSET);
    let err = fabricate_core::gui_api::test_remote_draft(
        &format!("http://{addr}"),
        AuthMode::Bearer,
        UNSET,
        None,
    )
    .unwrap_err();
    assert!(err.contains(UNSET), "{err}");
}
