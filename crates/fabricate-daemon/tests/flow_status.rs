//! Flow scenario S22: `fabricated config` and `fabricated project-status`
//! print the two executive views as one JSON object each. Both are
//! read-only: no lock, nothing written.

mod common;

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::json;

use common::*;

const CONFIG: &str = r#"
[factory]
name = "flow-status"
state_root = "state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "checkout"

[webhook]
secret = "hook"

[secrets.hook]
env = "SUPERSECRET_ENV_MARKER"
"#;

/// A factory with a git repo checkout beside the config, so `open` can
/// make a worktree on the next drain.
fn rig() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path());
    let cfg = dir.path().join("fabricate.toml");
    std::fs::write(&cfg, CONFIG).unwrap();
    (dir, cfg)
}

/// Run `fabricated mcp` with the given stdin lines and return the parsed
/// stdout lines. Dropping stdin closes it: the server exits 0 at EOF.
fn mcp(cfg: &Path, input: &[&str]) -> Vec<serde_json::Value> {
    let mut child = Command::new(BIN)
        .arg("--config")
        .arg(cfg)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn fabricated mcp");
    {
        let mut stdin = child.stdin.take().expect("piped stdin");
        for line in input {
            stdin.write_all(line.as_bytes()).expect("write to stdin");
            stdin.write_all(b"\n").expect("write to stdin");
        }
        stdin.flush().expect("flush stdin");
    }
    let (tx, rx) = mpsc::channel();
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    let out = match rx.recv_timeout(Duration::from_secs(30)) {
        Ok(out) => out.expect("wait for the server"),
        Err(_) => {
            let _ = Command::new("kill").arg("-9").arg(pid.to_string()).status();
            panic!("fabricated mcp blocked for 30s");
        }
    };
    assert!(
        out.status.success(),
        "fabricated mcp failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .expect("stdout is utf-8")
        .lines()
        .map(json)
        .collect()
}

#[test]
fn f_status_config_is_json_and_equals_mcp_get_config() {
    let (_dir, cfg) = rig();
    let cli = json(&run(&cfg, &["config"]));
    assert!(cli.is_object(), "the config output is one JSON object");

    let lines = mcp(
        &cfg,
        &[r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_config"}}"#],
    );
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["result"]["isError"], false);
    let text = lines[0]["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(json(text), cli);
}

#[test]
fn f_status_project_status_after_open() {
    let (_dir, cfg) = rig();
    run(&cfg, &["open", "T-1"]);
    run(&cfg, &["drain"]);

    let v = json(&run(&cfg, &["project-status"]));
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(v["factory"], "flow-status");
    assert_eq!(v["repo"]["full_name"], "o/n");
    assert_eq!(v["tickets"]["total"], 1);
    assert_eq!(v["tickets"]["open"], 1);
    assert_eq!(v["tickets"]["items"][0]["ticket"], "T-1");
    assert_eq!(v["attention"], json!([]));
}

#[test]
fn f_status_extra_arguments_are_a_usage_error() {
    let (_dir, cfg) = rig();
    let out = run_raw(&cfg, &["config", "extra"]);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("usage: fabricated"),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = run_raw(&cfg, &["project-status", "extra"]);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("usage: fabricated"),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn f_status_config_never_prints_secret_values() {
    let (_dir, cfg) = rig();
    let out = run(&cfg, &["config"]);
    assert!(!out.contains("SUPERSECRET_ENV_MARKER"), "{out}");
    let v = json(&out);
    assert_eq!(v["webhook"]["secret_configured"], true);
    assert_eq!(v["secrets"]["count"], 1);
}
