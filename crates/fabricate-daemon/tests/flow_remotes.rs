//! Flow scenario s48a: the remote registry CLI and the `--remote` client —
//! `fabricated remotes [add | list | remove | test]` and
//! `fabricated --remote <name> <cmd>` against a live
//! `fabricated control --http` listener. The child processes get
//! `FABRICATE_PROJECTS` and the token environment variable set; the
//! listener announces its bound address on its first stdout line and is
//! killed on drop, even when an assertion fails.

mod common;

use std::io::{BufRead, BufReader};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use common::*;

const TOKEN_ENV: &str = "FABRICATE_FLOW_REMOTE_TOKEN";
const TOKEN: &str = "flow-remote-secret-token";

/// Run `fabricated <args>` from `cwd` against the temp registry with the
/// token environment set, and require success.
fn run_ok(cwd: &Path, registry: &Path, args: &[&str]) -> serde_json::Value {
    let out = run_remote(cwd, registry, TOKEN_ENV, TOKEN, args);
    assert!(
        out.status.success(),
        "fabricated {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    json(&String::from_utf8(out.stdout).unwrap())
}

/// Spawn `fabricated control --http 127.0.0.1:0 --token-env <VAR>` with the
/// registry and the token in the environment, and read its first stdout
/// line: the listening address. The child is killed on drop.
fn start_control_http(cwd: &Path, registry: &Path) -> (common::Daemon, SocketAddr) {
    let mut child = Command::new(BIN)
        .args(["control", "--http", "127.0.0.1:0", "--token-env", TOKEN_ENV])
        .current_dir(cwd)
        .env("FABRICATE_PROJECTS", registry)
        .env(TOKEN_ENV, TOKEN)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn fabricated control --http");
    let stdout = child.stdout.take().unwrap();
    let daemon = common::Daemon(child);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let line = BufReader::new(stdout).lines().next();
        let _ = tx.send(line);
    });
    let first = rx
        .recv_timeout(Duration::from_secs(20))
        .expect("control --http went quiet")
        .expect("control --http closed stdout before announcing the address")
        .expect("reading the first line failed");
    let v = json(&first);
    assert_eq!(v["mode"], "http");
    let addr: SocketAddr = v["listening"].as_str().unwrap().parse().unwrap();
    (daemon, addr)
}

#[test]
fn f_remotes_add_list_remove_cli() {
    let dir = tempfile::tempdir().unwrap();
    let registry: PathBuf = dir.path().join("projects.toml");
    let url = "http://10.0.0.5:8080";

    let v = run_ok(
        dir.path(),
        &registry,
        &["remotes", "add", "alpha", url, "--token-env", TOKEN_ENV],
    );
    assert_eq!(v["added"]["name"], "alpha");
    assert_eq!(v["added"]["url"], url);
    assert_eq!(v["added"]["token_env"], TOKEN_ENV);

    let v = run_ok(dir.path(), &registry, &["remotes", "list"]);
    assert_eq!(v["remotes"][0]["name"], "alpha");
    assert_eq!(v["remotes"][0]["token_env"], TOKEN_ENV);

    let v = run_ok(dir.path(), &registry, &["remotes", "remove", "alpha"]);
    assert_eq!(v["removed"]["name"], "alpha");
    assert!(v["remotes"].as_array().unwrap().is_empty());
}

#[test]
fn f_remotes_end_to_end_over_http() {
    let dir = tempfile::tempdir().unwrap();
    let registry: PathBuf = dir.path().join("projects.toml");
    // One registered project, so `projects list` has something to return.
    let proj = dir.path().join("p/fabricate.toml");
    std::fs::create_dir_all(proj.parent().unwrap()).unwrap();
    std::fs::write(&proj, "[factory]\nname = \"p\"\nstate_root = \"state\"\n").unwrap();
    fabricate_core::projects::add_project(&registry, "p", &proj, false).unwrap();

    let (daemon, addr) = start_control_http(dir.path(), &registry);
    let url = format!("http://{}", addr);

    // Register the live listener as a remote.
    let v = run_ok(
        dir.path(),
        &registry,
        &[
            "remotes",
            "add",
            "localtest",
            &url,
            "--token-env",
            TOKEN_ENV,
        ],
    );
    assert_eq!(v["added"]["name"], "localtest");
    assert_eq!(v["added"]["url"], url.as_str());

    // `remotes test` pings it with the token from the environment.
    let v = run_ok(dir.path(), &registry, &["remotes", "test", "localtest"]);
    assert_eq!(v["ok"], true);
    assert_eq!(v["name"], "localtest");

    // `--remote` runs the read-only commands against it over HTTP.
    let v = run_ok(
        dir.path(),
        &registry,
        &["--remote", "localtest", "call", "ping"],
    );
    assert_eq!(v["ok"], true);
    assert!(v["version"].is_string(), "{v}");

    let v = run_ok(
        dir.path(),
        &registry,
        &["--remote", "localtest", "projects", "list"],
    );
    let listed = v["projects"].as_array().expect("a projects array");
    assert_eq!(listed.len(), 1, "{v}");
    assert_eq!(listed[0]["name"], "p");

    drop(daemon);
}
