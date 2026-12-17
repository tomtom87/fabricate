//! Flow scenario s41: `fabricated --all-projects webhook [--listen <addr>]`
//! — one listener that routes a signed forge delivery to whichever
//! registered project the URL names. The registry is read per request, so
//! edits to it take effect on a running listener, and a project that cannot
//! be loaded is isolated: only its own deliveries fail.
//!
//! This drives the real `fabricated` process end to end, the way a reverse
//! proxy in front of it would. The listener binds 127.0.0.1:0 and
//! announces the actual address on its first stdout line; the deliveries
//! are POSTed with a raw TcpStream.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use fabricate_core::hmac::hmac_sha256;

const ALPHA_SECRET: &str = "alpha-secret";
const BETA_SECRET: &str = "beta-secret";
const GAMMA_SECRET: &str = "gamma-secret";

const DELIVERY_ALPHA: &str = "11111111-2222-3333-4444-555555555555";
const DELIVERY_BETA: &str = "22222222-2222-3333-4444-555555555555";
const DELIVERY_BETA_2: &str = "33333333-2222-3333-4444-555555555555";
const DELIVERY_GAMMA: &str = "44444444-2222-3333-4444-555555555555";

/// The project config: a webhook secret resolved from `<NAME>_WEBHOOK_SECRET`.
fn config_for(name: &str) -> String {
    format!(
        r#"
[factory]
name = "proj-{name}"
state_root = "state"

[webhook]
secret = "webhook_secret"

[secrets.webhook_secret]
env = "{env}_WEBHOOK_SECRET"

[[lanes]]
name = "operator"
slots = 1

[[routes]]
kind = "forge.issue.opened"
lane = "operator"
"#,
        env = name.to_uppercase()
    )
}

/// Beta's config with no `[webhook]` secret: deliveries to it must be
/// refused with `webhook_unconfigured`.
const BETA_NO_SECRET_CONFIG: &str = r#"
[factory]
name = "proj-beta"
state_root = "state"

[webhook]

[[lanes]]
name = "operator"
slots = 1

[[routes]]
kind = "forge.issue.opened"
lane = "operator"
"#;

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

impl Projects {
    fn cwd(&self) -> &Path {
        self.dir.path()
    }

    fn alpha_dir(&self) -> PathBuf {
        self.alpha.parent().unwrap().to_path_buf()
    }

    fn beta_dir(&self) -> PathBuf {
        self.beta.parent().unwrap().to_path_buf()
    }

    fn gamma_dir(&self) -> PathBuf {
        self.gamma.parent().unwrap().to_path_buf()
    }
}

/// Spawn `fabricated --all-projects webhook --listen 127.0.0.1:0` with the
/// registry and the three project secrets in the environment, and read its
/// first stdout line: the listening address. The child is killed on drop.
fn start_webhook_all(cwd: &Path, registry: &Path) -> (common::Daemon, SocketAddr) {
    let mut child = Command::new(common::BIN)
        .args(["--all-projects", "webhook", "--listen", "127.0.0.1:0"])
        .current_dir(cwd)
        .env("FABRICATE_PROJECTS", registry)
        .env("ALPHA_WEBHOOK_SECRET", ALPHA_SECRET)
        .env("BETA_WEBHOOK_SECRET", BETA_SECRET)
        .env("GAMMA_WEBHOOK_SECRET", GAMMA_SECRET)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn fabricated --all-projects webhook");
    let stdout = child.stdout.take().unwrap();
    let daemon = common::Daemon(child);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let line = BufReader::new(stdout).lines().next();
        let _ = tx.send(line);
    });
    let first = rx
        .recv_timeout(Duration::from_secs(20))
        .expect("the webhook went quiet")
        .expect("the webhook closed stdout before saying it is listening")
        .expect("reading the webhook's first line failed");
    let v = common::json(&first);
    assert_eq!(v["status"], "listening");
    assert_eq!(v["path"], "/webhook/<project>");
    let addr: SocketAddr = v["addr"].as_str().unwrap().parse().unwrap();
    (daemon, addr)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// `X-Hub-Signature-256` for `body` under `secret`.
fn sign(secret: &str, body: &[u8]) -> String {
    format!("sha256={}", hex(&hmac_sha256(secret.as_bytes(), body)))
}

fn issue_opened_body() -> Vec<u8> {
    serde_json::json!({
        "action": "opened",
        "issue": {
            "number": 42,
            "title": "The oven is on fire",
            "labels": [{"name": "bug"}],
            "html_url": "https://github.com/tomtom87/fabricate/issues/42"
        },
        "repository": {"full_name": "tomtom87/fabricate"},
        "sender": {"login": "tomtom87"}
    })
    .to_string()
    .into_bytes()
}

/// One raw HTTP request to the listener; `delivery` is the
/// `X-GitHub-Delivery` header, absent when `None`; returns the whole
/// response.
fn request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    event: &str,
    body: &[u8],
    signature: &str,
    delivery: Option<&str>,
) -> String {
    let delivery_header = match delivery {
        Some(id) => format!("X-GitHub-Delivery: {id}\r\n"),
        None => String::new(),
    };
    let mut stream = TcpStream::connect(addr).unwrap();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nX-GitHub-Event: {event}\r\n{delivery_header}X-Hub-Signature-256: {signature}\r\nContent-Length: {}\r\n\r\n",
        body.len()
    ) + std::str::from_utf8(body).unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    let mut out = String::new();
    stream.read_to_string(&mut out).unwrap();
    out
}

fn status_of(response: &str) -> u16 {
    response
        .split_whitespace()
        .nth(1)
        .expect("a status in the response line")
        .parse()
        .unwrap()
}

fn body_of(response: &str) -> &str {
    response.split_once("\r\n\r\n").unwrap().1
}

fn event_id_of(response: &str) -> String {
    common::json(body_of(response))
        .get("event_id")
        .and_then(|v| v.as_str())
        .expect("event_id in the 202 body")
        .to_owned()
}

/// The pending event files in the project's inbox events dir.
fn pending_events(project_dir: &Path) -> Vec<PathBuf> {
    let dir = project_dir.join("state/inbox/events");
    match std::fs::read_dir(dir) {
        Ok(rd) => rd.filter_map(|e| e.ok().map(|e| e.path())).collect(),
        Err(_) => Vec::new(),
    }
}

#[test]
fn f_all_webhook_routes_to_each_project() {
    let p = setup();
    let (_daemon, addr) = start_webhook_all(p.cwd(), &p.registry);

    let body = issue_opened_body();

    let response = request(
        addr,
        "POST",
        "/webhook/alpha",
        "issues",
        &body,
        &sign(ALPHA_SECRET, &body),
        Some(DELIVERY_ALPHA),
    );
    assert_eq!(status_of(&response), 202);
    let a_id = event_id_of(&response);

    let response = request(
        addr,
        "POST",
        "/webhook/beta",
        "issues",
        &body,
        &sign(BETA_SECRET, &body),
        Some(DELIVERY_BETA),
    );
    assert_eq!(status_of(&response), 202);
    let b_id = event_id_of(&response);

    assert_ne!(a_id, b_id, "distinct projects make distinct events");
    let alpha_files = pending_events(&p.alpha_dir());
    let beta_files = pending_events(&p.beta_dir());
    assert_eq!(alpha_files.len(), 1, "alpha has exactly one pending event");
    assert_eq!(beta_files.len(), 1, "beta has exactly one pending event");
    assert!(
        alpha_files
            .iter()
            .all(|f| !f.to_string_lossy().contains(&b_id)),
        "beta's event must not appear in alpha: {alpha_files:?}"
    );
    assert!(
        beta_files
            .iter()
            .all(|f| !f.to_string_lossy().contains(&a_id)),
        "alpha's event must not appear in beta: {beta_files:?}"
    );

    // The project segment may be percent-encoded: %62eta is "beta".
    let response = request(
        addr,
        "POST",
        "/webhook/%62eta",
        "issues",
        &body,
        &sign(BETA_SECRET, &body),
        Some(DELIVERY_BETA_2),
    );
    assert_eq!(status_of(&response), 202);
    assert_eq!(
        pending_events(&p.beta_dir()).len(),
        2,
        "the percent-encoded delivery lands in beta"
    );
}

#[test]
fn f_all_webhook_wrong_secret_rejected() {
    let p = setup();
    let (_daemon, addr) = start_webhook_all(p.cwd(), &p.registry);

    let body = issue_opened_body();
    let response = request(
        addr,
        "POST",
        "/webhook/alpha",
        "issues",
        &body,
        &sign(BETA_SECRET, &body),
        Some(DELIVERY_ALPHA),
    );
    assert_eq!(status_of(&response), 401);

    assert!(
        pending_events(&p.alpha_dir()).is_empty(),
        "a refused delivery must not be queued in alpha"
    );
    assert!(
        pending_events(&p.beta_dir()).is_empty(),
        "a refused delivery must not be queued in beta"
    );
}

#[test]
fn f_all_webhook_unknown_and_bad_paths() {
    let p = setup();
    let (_daemon, addr) = start_webhook_all(p.cwd(), &p.registry);

    let body = issue_opened_body();

    // A project that is not registered.
    let response = request(
        addr,
        "POST",
        "/webhook/nope",
        "issues",
        &body,
        &sign(ALPHA_SECRET, &body),
        None,
    );
    assert_eq!(status_of(&response), 404);
    assert_eq!(
        common::json(body_of(&response))["reason"],
        "unknown_project"
    );

    // No project segment at all.
    let response = request(
        addr,
        "POST",
        "/webhook",
        "issues",
        &body,
        &sign(ALPHA_SECRET, &body),
        None,
    );
    assert_eq!(status_of(&response), 404);

    // Extra segments after the project.
    let response = request(
        addr,
        "POST",
        "/webhook/alpha/extra",
        "issues",
        &body,
        &sign(ALPHA_SECRET, &body),
        None,
    );
    assert_eq!(status_of(&response), 404);

    // The listener only accepts POST.
    let response = request(addr, "GET", "/webhook/alpha", "issues", &[], "", None);
    assert_eq!(status_of(&response), 405);
    assert!(
        response.to_ascii_lowercase().contains("allow: post"),
        "the 405 must advertise Allow: POST: {response}"
    );

    // A non-POST is refused before the route is looked up: an unknown
    // project still gets the 405, not the 404.
    let response = request(addr, "GET", "/webhook/nope", "issues", &[], "", None);
    assert_eq!(status_of(&response), 405);
    assert!(
        response.to_ascii_lowercase().contains("allow: post"),
        "the 405 must advertise Allow: POST: {response}"
    );

    // Nothing was written anywhere.
    assert!(pending_events(&p.alpha_dir()).is_empty());
    assert!(pending_events(&p.beta_dir()).is_empty());
    assert!(pending_events(&p.gamma_dir()).is_empty());
}

#[test]
fn f_all_webhook_registry_changes_take_effect_live() {
    let p = setup();
    let (_daemon, addr) = start_webhook_all(p.cwd(), &p.registry);

    let body = issue_opened_body();

    // Gamma is not registered yet: unknown project.
    let response = request(
        addr,
        "POST",
        "/webhook/gamma",
        "issues",
        &body,
        &sign(GAMMA_SECRET, &body),
        Some(DELIVERY_GAMMA),
    );
    assert_eq!(status_of(&response), 404);
    assert_eq!(
        common::json(body_of(&response))["reason"],
        "unknown_project"
    );

    // Register gamma: the running listener serves it on the next request.
    write_registry(
        &p.registry,
        &[("alpha", &p.alpha), ("beta", &p.beta), ("gamma", &p.gamma)],
    );
    let response = request(
        addr,
        "POST",
        "/webhook/gamma",
        "issues",
        &body,
        &sign(GAMMA_SECRET, &body),
        Some(DELIVERY_GAMMA),
    );
    assert_eq!(status_of(&response), 202);
    assert_eq!(
        pending_events(&p.gamma_dir()).len(),
        1,
        "gamma has exactly one pending event"
    );

    // Drop alpha from the registry: its deliveries are refused, beta's are
    // not.
    write_registry(&p.registry, &[("beta", &p.beta), ("gamma", &p.gamma)]);
    let response = request(
        addr,
        "POST",
        "/webhook/alpha",
        "issues",
        &body,
        &sign(ALPHA_SECRET, &body),
        Some(DELIVERY_ALPHA),
    );
    assert_eq!(status_of(&response), 404);
    assert_eq!(
        common::json(body_of(&response))["reason"],
        "unknown_project"
    );
    assert!(
        pending_events(&p.alpha_dir()).is_empty(),
        "a removed project gets no new events"
    );
    let response = request(
        addr,
        "POST",
        "/webhook/beta",
        "issues",
        &body,
        &sign(BETA_SECRET, &body),
        Some(DELIVERY_BETA),
    );
    assert_eq!(status_of(&response), 202);
}

#[test]
fn f_all_webhook_unloadable_project_isolated() {
    let p = setup();
    // Beta's config is broken before the listener starts: the listener must
    // still come up, and only beta's deliveries must fail.
    std::fs::write(&p.beta, "not [ valid toml").unwrap();
    let (mut daemon, addr) = start_webhook_all(p.cwd(), &p.registry);

    let body = issue_opened_body();

    let response = request(
        addr,
        "POST",
        "/webhook/beta",
        "issues",
        &body,
        &sign(BETA_SECRET, &body),
        Some(DELIVERY_BETA),
    );
    assert_eq!(status_of(&response), 503);
    assert_eq!(
        common::json(body_of(&response))["reason"],
        "config_unloadable"
    );

    // Alpha is unaffected.
    let response = request(
        addr,
        "POST",
        "/webhook/alpha",
        "issues",
        &body,
        &sign(ALPHA_SECRET, &body),
        Some(DELIVERY_ALPHA),
    );
    assert_eq!(status_of(&response), 202);

    // Beta's config loads again but has no webhook secret.
    std::fs::write(&p.beta, BETA_NO_SECRET_CONFIG).unwrap();
    let response = request(
        addr,
        "POST",
        "/webhook/beta",
        "issues",
        &body,
        &sign(BETA_SECRET, &body),
        Some(DELIVERY_BETA),
    );
    assert_eq!(status_of(&response), 503);
    assert_eq!(
        common::json(body_of(&response))["reason"],
        "webhook_unconfigured"
    );

    // Alpha still works.
    let response = request(
        addr,
        "POST",
        "/webhook/alpha",
        "issues",
        &body,
        &sign(ALPHA_SECRET, &body),
        Some(DELIVERY_ALPHA),
    );
    assert_eq!(status_of(&response), 202);

    // An unreadable registry fails every request, and a restored registry
    // recovers it.
    let tmp = p.registry.with_file_name(".projects.toml.tmp");
    std::fs::write(&tmp, "[[projects").unwrap();
    std::fs::rename(&tmp, &p.registry).unwrap();
    let response = request(
        addr,
        "POST",
        "/webhook/alpha",
        "issues",
        &body,
        &sign(ALPHA_SECRET, &body),
        Some(DELIVERY_ALPHA),
    );
    assert_eq!(status_of(&response), 503);
    assert_eq!(
        common::json(body_of(&response))["reason"],
        "registry_unreadable"
    );

    write_registry(&p.registry, &[("alpha", &p.alpha), ("beta", &p.beta)]);
    let response = request(
        addr,
        "POST",
        "/webhook/alpha",
        "issues",
        &body,
        &sign(ALPHA_SECRET, &body),
        Some(DELIVERY_ALPHA),
    );
    assert_eq!(status_of(&response), 202);

    // The listener survived every failure: it is still running.
    assert!(
        daemon.0.try_wait().unwrap().is_none(),
        "the listener must still be alive"
    );
}

#[test]
fn f_all_webhook_cli_rejections() {
    let p = setup();

    // --all-projects and --config are mutually exclusive.
    let out = common::run_projects(
        p.cwd(),
        &p.registry,
        &["--all-projects", "--config", "x", "webhook"],
    );
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--all-projects cannot be combined"),
        "stderr: {stderr}"
    );

    // webhook is not the only --all-projects command, but drain is not it
    // either.
    let out = common::run_projects(p.cwd(), &p.registry, &["--all-projects", "drain"]);
    assert!(!out.status.success());

    // The listener is loopback-only, like the single-project one.
    let out = common::run_projects(
        p.cwd(),
        &p.registry,
        &["--all-projects", "webhook", "--listen", "0.0.0.0:0"],
    );
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("loopback"), "stderr: {stderr}");
}
