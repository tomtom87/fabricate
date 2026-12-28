#![cfg(unix)]
//! Flow scenario: `fabricated --all-projects control` — one multiplexed
//! control socket serving every registered project, the registry re-read
//! on every command line. The listener announces the socket path on its
//! first stdout line; the commands go over a raw UnixStream.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use common::*;

fn config_for(name: &str) -> String {
    format!(
        r#"
[factory]
name = "proj-{name}"
state_root = "state"

[[lanes]]
name = "operator"
slots = 1

[[routes]]
kind = "demo.hello"
lane = "operator"
"#
    )
}

struct Projects {
    dir: tempfile::TempDir,
    registry: PathBuf,
    alpha: PathBuf,
    beta: PathBuf,
    gamma: PathBuf,
}

/// The registry text for the given (name, config path) entries.
fn registry_text(entries: &[(&str, &Path)]) -> String {
    let mut text = String::new();
    for (name, config) in entries {
        text.push_str(&format!(
            "[[projects]]\nname = \"{name}\"\nconfig = \"{}\"\n\n",
            config.display()
        ));
    }
    text
}

/// Rewrite the registry with the given entries, the way the real edits do
/// it: a temp file `.<name>.tmp` next to it, renamed over the registry.
fn write_registry(path: &Path, entries: &[(&str, &Path)]) {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .expect("the registry has a file name");
    let tmp = path.with_file_name(format!(".{name}.tmp"));
    std::fs::write(&tmp, registry_text(entries)).unwrap();
    std::fs::rename(&tmp, path).unwrap();
}

/// Three project configs in alpha/, beta/ and gamma/ and a registry
/// listing alpha and beta.
fn setup() -> Projects {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let alpha = root.join("alpha/fabricate.toml");
    let beta = root.join("beta/fabricate.toml");
    let gamma = root.join("gamma/fabricate.toml");
    for (c, name) in [(&alpha, "alpha"), (&beta, "beta"), (&gamma, "gamma")] {
        std::fs::create_dir_all(c.parent().unwrap()).unwrap();
        std::fs::write(c, config_for(name)).unwrap();
    }
    let registry = root.join("projects.toml");
    std::fs::write(
        &registry,
        registry_text(&[("alpha", &alpha), ("beta", &beta)]),
    )
    .unwrap();
    Projects {
        dir,
        registry,
        alpha,
        beta,
        gamma,
    }
}

/// Spawn `fabricated --all-projects control`; the `Daemon` kills it on
/// drop.
fn start_all(cwd: &Path, registry: &Path) -> (Daemon, mpsc::Receiver<String>) {
    let mut child = Command::new(BIN)
        .args(["--all-projects", "control"])
        .current_dir(cwd)
        .env("FABRICATE_PROJECTS", registry)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let daemon = Daemon(child);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if tx.send(line.unwrap()).is_err() {
                break;
            }
        }
    });
    (daemon, rx)
}

/// Wait for the listener's first line and take the socket path.
fn wait_socket(rx: &mpsc::Receiver<String>) -> PathBuf {
    let line = json(
        &rx.recv_timeout(Duration::from_secs(20))
            .expect("the listener went quiet"),
    );
    assert_eq!(line["status"], "listening", "{line:?}");
    PathBuf::from(line["socket"].as_str().expect("the socket path"))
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

/// The project's pending event files, sorted.
fn inbox_events(p: &Projects, name: &str) -> Vec<PathBuf> {
    let dir = p.dir.path().join(name).join("state/inbox/events");
    let mut v: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map(|rd| rd.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

#[test]
fn f_all_projects_control_routes_each_project_and_isolates_inboxes() {
    let p = setup();
    let (_daemon, rx) = start_all(p.dir.path(), &p.registry);
    let sock = wait_socket(&rx);

    // The socket sits in the registry's directory, private to the user.
    assert_eq!(sock, p.dir.path().join("control-all.sock"));
    assert_eq!(
        std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::metadata(p.dir.path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );

    // A given project field routes the command to that project.
    let a = command(
        &sock,
        r#"{"cmd":"emit","kind":"demo.hello","project":"alpha"}"#,
    );
    assert_eq!(a["ok"], true);
    assert_eq!(a["kind"], "demo.hello");
    let a_id = a["event_id"].as_str().unwrap().to_owned();

    let b = command(
        &sock,
        r#"{"cmd":"emit","kind":"demo.hello","project":"beta"}"#,
    );
    assert_eq!(b["ok"], true);
    assert_eq!(b["kind"], "demo.hello");
    let b_id = b["event_id"].as_str().unwrap().to_owned();

    // Per-project isolation: each event is in its own project's inbox only.
    let alpha_events = inbox_events(&p, "alpha");
    let beta_events = inbox_events(&p, "beta");
    assert_eq!(alpha_events.len(), 1);
    assert!(alpha_events[0].ends_with(format!("event-{a_id}.json")));
    assert_eq!(beta_events.len(), 1);
    assert!(beta_events[0].ends_with(format!("event-{b_id}.json")));
    assert!(!alpha_events
        .iter()
        .any(|e| e.ends_with(format!("event-{b_id}.json"))));
    assert!(!beta_events
        .iter()
        .any(|e| e.ends_with(format!("event-{a_id}.json"))));

    // The registry is re-read on every command line: a project added while
    // the listener runs is served by the same socket.
    write_registry(
        &p.registry,
        &[("alpha", &p.alpha), ("beta", &p.beta), ("gamma", &p.gamma)],
    );
    let g = command(
        &sock,
        r#"{"cmd":"emit","kind":"demo.hello","project":"gamma"}"#,
    );
    assert_eq!(g["ok"], true);
    let g_id = g["event_id"].as_str().unwrap().to_owned();
    let gamma_events = inbox_events(&p, "gamma");
    assert_eq!(gamma_events.len(), 1);
    assert!(gamma_events[0].ends_with(format!("event-{g_id}.json")));
}

#[test]
fn f_all_projects_control_omitted_project_with_several_is_an_error_listing_them() {
    let p = setup();
    let (_daemon, rx) = start_all(p.dir.path(), &p.registry);
    let sock = wait_socket(&rx);

    let r = command(&sock, r#"{"cmd":"emit","kind":"demo.hello"}"#);
    assert_eq!(r["ok"], false);
    let err = r["error"].as_str().unwrap();
    assert!(err.contains("alpha"), "{err}");
    assert!(err.contains("beta"), "{err}");

    // Nothing was emitted.
    assert!(inbox_events(&p, "alpha").is_empty());
    assert!(inbox_events(&p, "beta").is_empty());
}

#[test]
fn f_all_projects_control_unknown_project_is_an_error_naming_it() {
    let p = setup();
    let (_daemon, rx) = start_all(p.dir.path(), &p.registry);
    let sock = wait_socket(&rx);

    let r = command(
        &sock,
        r#"{"cmd":"emit","kind":"demo.hello","project":"nope"}"#,
    );
    assert_eq!(r["ok"], false);
    assert!(r["error"].as_str().unwrap().contains("nope"));

    // Nothing was emitted.
    assert!(inbox_events(&p, "alpha").is_empty());
    assert!(inbox_events(&p, "beta").is_empty());
}

#[test]
fn f_all_projects_control_star_applies_to_every_registered_project() {
    let p = setup();
    let (_daemon, rx) = start_all(p.dir.path(), &p.registry);
    let sock = wait_socket(&rx);

    // "*" applies the command to every registered project and replies one
    // line with each project's own reply.
    let r = command(&sock, r#"{"cmd":"emit","kind":"demo.hello","project":"*"}"#);
    assert_eq!(r["ok"], true);
    assert_eq!(r["projects"]["alpha"]["ok"], true);
    assert_eq!(r["projects"]["beta"]["ok"], true);
    let a_id = r["projects"]["alpha"]["event_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let b_id = r["projects"]["beta"]["event_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Each event landed only in its own project's inbox.
    let alpha_events = inbox_events(&p, "alpha");
    let beta_events = inbox_events(&p, "beta");
    assert_eq!(alpha_events.len(), 1);
    assert!(alpha_events[0].ends_with(format!("event-{a_id}.json")));
    assert_eq!(beta_events.len(), 1);
    assert!(beta_events[0].ends_with(format!("event-{b_id}.json")));

    // A project added while the listener runs joins the next fan-out.
    write_registry(
        &p.registry,
        &[("alpha", &p.alpha), ("beta", &p.beta), ("gamma", &p.gamma)],
    );
    let r = command(&sock, r#"{"cmd":"emit","kind":"demo.hello","project":"*"}"#);
    assert_eq!(r["ok"], true);
    assert_eq!(r["projects"]["gamma"]["ok"], true);
    let g_id = r["projects"]["gamma"]["event_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let gamma_events = inbox_events(&p, "gamma");
    assert_eq!(gamma_events.len(), 1);
    assert!(gamma_events[0].ends_with(format!("event-{g_id}.json")));
}
