#![cfg(unix)]
//! Flow scenario F19: the local control socket — a control message is
//! routed like any other event, and the socket stays private to the user.
//!
//! This drives the real `fabricated control` process end to end, the way a
//! local operator tool would. The listener announces the socket path on its
//! first stdout line; the commands go over a raw UnixStream.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use common::*;

const CONFIG: &str = r#"
[factory]
name = "flow-f19"
state_root = "state"

[[lanes]]
name = "operator"
slots = 1

[[routes]]
kind = "demo.hello"
lane = "operator"
"#;

/// Start `fabricated control` and wait for its first stdout line: the
/// socket path. The child is killed on drop.
fn start_control(cfg: &Path) -> (Running, PathBuf) {
    let d = Running::start_with(cfg, &["control"]);
    let v = d.next_where(&|l| l["status"] == "listening");
    let sock = PathBuf::from(v["socket"].as_str().expect("socket path in the line"));
    (d, sock)
}

/// Send one control command on a fresh connection and read the reply line.
fn command(sock: &Path, line: &str) -> serde_json::Value {
    let mut stream = UnixStream::connect(sock).expect("connect to the control socket");
    stream
        .write_all(format!("{line}\n").as_bytes())
        .expect("send the command");
    let reply = BufReader::new(&stream)
        .lines()
        .next()
        .expect("a reply line")
        .expect("reading the reply failed");
    json(&reply)
}

/// A factory with a git repo checkout beside the config, the way F4 rigs
/// one: `open` over the socket must reach a real worktree.
fn rig() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path());
    let cfg = dir.path().join("fabricate.toml");
    std::fs::write(
        &cfg,
        r#"
[factory]
name = "flow-f19"
state_root = "state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "checkout"

[worktrees]
root = "wt"
"#,
    )
    .unwrap();
    (dir, cfg)
}

#[test]
fn f19_a_control_message_is_routed_like_any_event() {
    let (dir, cfg) = common::factory(CONFIG);
    let (_d, sock) = start_control(&cfg);

    let reply = command(&sock, r#"{"cmd":"emit","kind":"demo.hello","payload":{}}"#);
    assert_eq!(reply["ok"], true);
    assert_eq!(reply["kind"], "demo.hello");
    let event_id = reply["event_id"].as_str().unwrap().to_owned();

    // The emitted event is routed like any other: `drain` queues it on the
    // operator lane.
    let drained = run(&cfg, &["drain"]);
    let routed: Vec<_> = drained
        .lines()
        .map(json)
        .filter(|l| l["outcome"] == "routed")
        .collect();
    assert_eq!(routed.len(), 1);
    assert_eq!(routed[0]["lane"], "operator");
    assert_eq!(routed[0]["event_id"], event_id.as_str());
    assert_eq!(routed[0]["new_job"], true);
    assert!(dir
        .path()
        .join(format!("state/inbox/processed/event-{event_id}.json"))
        .exists());
}

#[test]
fn f19_open_via_the_socket_makes_the_worktree() {
    let (dir, cfg) = rig();
    let (_d, sock) = start_control(&cfg);

    let reply = command(&sock, r#"{"cmd":"open","ticket":"T-1"}"#);
    assert_eq!(reply["ok"], true);
    assert_eq!(reply["kind"], "ticket.opened");

    let out = run(&cfg, &["drain"]);
    let opened = out
        .lines()
        .map(json)
        .find(|l| l["outcome"] == "ticket_opened")
        .unwrap_or_else(|| panic!("no ticket_opened in:\n{out}"));
    assert_eq!(opened["ticket"], "T-1");
    assert_eq!(opened["created"], true);
    assert!(dir.path().join("wt/T-1/README").is_file());
}

#[test]
fn f19_a_running_daemon_routes_control_commands_on_events_alone() {
    let (dir, cfg) = rig();
    let d = Running::start(&cfg);
    d.next_where(&|l| l["status"] == "ready");

    let (_c, sock) = start_control(&cfg);

    let reply = command(&sock, r#"{"cmd":"open","ticket":"T-1"}"#);
    assert_eq!(reply["ok"], true);
    assert_eq!(reply["kind"], "ticket.opened");

    // No `drain` by hand: the running daemon reacts to the event file on
    // its own and opens the worktree.
    let opened = d.next_where(&|l| l["outcome"] == "ticket_opened" && l["ticket"] == "T-1");
    assert_eq!(opened["ticket"], "T-1");
    assert!(dir.path().join("wt/T-1/README").is_file());

    let bad = command(&sock, r#"{"cmd":"nope"}"#);
    assert_eq!(bad["ok"], false);
}

#[test]
fn f19_a_second_listener_is_refused_and_a_stale_socket_is_replaced() {
    let (_dir, cfg) = common::factory(CONFIG);
    let (first, sock) = start_control(&cfg);
    // A Unix socket is not a regular file, so `exists`, not `is_file`.
    assert!(sock.exists());

    // A second listener on the same socket is refused at once.
    let out = run_raw(&cfg, &["control"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(&format!(
            "a control socket is already in use at {}",
            sock.display()
        )),
        "stderr: {stderr}"
    );

    // Kill the first listener: its socket file stays behind, stale.
    drop(first);
    assert!(sock.exists(), "the dead listener's socket file must remain");

    // A new listener replaces the stale file and answers again.
    let (second, sock2) = start_control(&cfg);
    assert_eq!(sock2, sock);
    let reply = command(&sock, r#"{"cmd":"emit","kind":"demo.hello","payload":{}}"#);
    assert_eq!(reply["ok"], true);
    drop(second);
}

#[test]
fn f19_the_socket_directory_is_private() {
    let (_dir, cfg) = common::factory(CONFIG);
    let (_d, sock) = start_control(&cfg);

    let dir = sock.parent().expect("the socket sits in its directory");
    assert_eq!(dir, cfg.parent().unwrap().join("state/control"));
    assert_eq!(
        std::fs::metadata(dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777,
        0o600
    );
}
