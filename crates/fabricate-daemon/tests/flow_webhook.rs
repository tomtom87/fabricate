//! Flow scenario F18: the webhook listener — a signed forge delivery is
//! routed like any other event, and a bad signature or a misconfigured
//! listener is refused.
//!
//! This drives the real `fabricated webhook` process end to end, the way a
//! reverse proxy in front of it would. The listener binds 127.0.0.1:0 and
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

const SECRET_ENV: &str = "F18_WEBHOOK_SECRET";
const SECRET: &str = "s3cr3t";
const DELIVERY_ID: &str = "11111111-2222-3333-4444-555555555555";

const CONFIG: &str = r#"
[factory]
name = "flow-f18"
state_root = "state"

[webhook]
listen = "127.0.0.1:0"
secret = "webhook_secret"

[secrets.webhook_secret]
env = "F18_WEBHOOK_SECRET"

[[lanes]]
name = "operator"
slots = 1

[[routes]]
kind = "forge.issue.opened"
lane = "operator"
"#;

/// `[webhook]` with no secret: the command must refuse to start.
const NO_SECRET_CONFIG: &str = r#"
[factory]
name = "flow-f18"
state_root = "state"

[webhook]
listen = "127.0.0.1:0"
"#;

/// `[webhook]` on a non-loopback address: the command must refuse to start.
const NON_LOOPBACK_CONFIG: &str = r#"
[factory]
name = "flow-f18"
state_root = "state"

[webhook]
listen = "0.0.0.0:8787"
secret = "webhook_secret"

[secrets.webhook_secret]
env = "F18_WEBHOOK_SECRET"
"#;

/// `[webhook]` with a zero seen limit: the command must refuse to start.
const ZERO_SEEN_LIMIT_CONFIG: &str = r#"
[factory]
name = "flow-f18"
state_root = "state"

[webhook]
listen = "127.0.0.1:0"
secret = "webhook_secret"
seen_limit = 0

[secrets.webhook_secret]
env = "F18_WEBHOOK_SECRET"

[[lanes]]
name = "operator"
slots = 1

[[routes]]
kind = "forge.issue.opened"
lane = "operator"
"#;

/// `[webhook]` with a short read timeout: a client that stalls in the
/// middle of its request head is closed after the timeout.
const STALLED_CONFIG: &str = r#"
[factory]
name = "flow-f18"
state_root = "state"

[webhook]
listen = "127.0.0.1:0"
secret = "webhook_secret"
read_timeout_ms = 200

[secrets.webhook_secret]
env = "F18_WEBHOOK_SECRET"

[[lanes]]
name = "operator"
slots = 1

[[routes]]
kind = "forge.issue.opened"
lane = "operator"
"#;

/// Start `fabricated webhook` with the secret in `SECRET_ENV` and read its
/// first stdout line: the listening address. The child is killed on drop.
fn start_webhook(cfg: &Path) -> (common::Daemon, SocketAddr) {
    let mut child = Command::new(common::BIN)
        .arg("--config")
        .arg(cfg)
        .arg("webhook")
        .env(SECRET_ENV, SECRET)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn fabricated webhook");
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
    assert_eq!(v["path"], "/webhook");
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

/// POST one signed delivery on a raw TcpStream; `delivery` is the
/// `X-GitHub-Delivery` header, absent when `None`; returns the whole
/// response.
fn post(
    addr: SocketAddr,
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
        "POST /webhook HTTP/1.1\r\nHost: localhost\r\nX-GitHub-Event: {event}\r\n{delivery_header}X-Hub-Signature-256: {signature}\r\nContent-Length: {}\r\n\r\n",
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

/// The pending event files in the inbox events dir.
fn pending_events(factory: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(factory.join("state/inbox/events"))
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect()
}

/// Event ids of the operator lane's jobs: (running, queued).
fn operator_jobs(cfg: &Path) -> (Vec<String>, Vec<String>) {
    let state = common::json(&common::run(cfg, &["state"]));
    let lanes = state["lanes"].as_array().unwrap();
    let op = lanes.iter().find(|l| l["lane"] == "operator").unwrap();
    let ids = |key: &str| {
        op[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|j| j["event_id"].as_str().unwrap().to_owned())
            .collect()
    };
    (ids("running"), ids("queued"))
}

#[test]
fn f18_a_signed_webhook_is_routed_like_any_event() {
    let (dir, cfg) = common::factory(CONFIG);
    let (_daemon, addr) = start_webhook(&cfg);

    let body = issue_opened_body();
    let response = post(
        addr,
        "issues",
        &body,
        &sign(SECRET, &body),
        Some(DELIVERY_ID),
    );
    assert_eq!(status_of(&response), 202);
    let resp_id = event_id_of(&response);

    // The delivery is an inbox event like any other: `drain` routes it to
    // the operator lane.
    let drained = common::run(&cfg, &["drain"]);
    let routed: Vec<_> = drained
        .lines()
        .map(common::json)
        .filter(|l| l["outcome"] == "routed")
        .collect();
    assert_eq!(routed.len(), 1);
    assert_eq!(routed[0]["lane"], "operator");
    assert_eq!(routed[0]["event_id"], resp_id.as_str());
    assert_eq!(routed[0]["new_job"], true);

    // The job sits on the operator lane (the free slot took it) and the
    // event is archived.
    let (running, queued) = operator_jobs(&cfg);
    assert!(
        running.iter().chain(queued.iter()).any(|e| e == &resp_id),
        "the event must sit on the operator lane: running {running:?}, queued {queued:?}"
    );
    assert!(dir
        .path()
        .join(format!("state/inbox/processed/event-{resp_id}.json"))
        .exists());
}

#[test]
fn f18_a_bad_signature_is_401_and_nothing_is_queued() {
    let (_dir, cfg) = common::factory(CONFIG);
    let (_daemon, addr) = start_webhook(&cfg);

    let body = issue_opened_body();
    let response = post(
        addr,
        "issues",
        &body,
        &sign("wrong-secret", &body),
        Some(DELIVERY_ID),
    );
    assert_eq!(status_of(&response), 401);

    let drained = common::run(&cfg, &["drain"]);
    assert!(
        !drained.lines().any(|l| l.contains("\"routed\"")),
        "a refused delivery must not be routed: {drained}"
    );
    assert_eq!(operator_jobs(&cfg), (vec![], vec![]));
}

#[test]
fn f18_no_secret_is_an_error() {
    let (_dir, cfg) = common::factory(NO_SECRET_CONFIG);
    let out = common::run_raw(&cfg, &["webhook"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("no [webhook] secret is configured"),
        "stderr: {stderr}"
    );
}

#[test]
fn f18_a_zero_seen_limit_is_refused() {
    let (_dir, cfg) = common::factory(ZERO_SEEN_LIMIT_CONFIG);
    // The secret resolves fine (the env var is set); the zero seen limit is
    // what must be refused.
    let out = Command::new(common::BIN)
        .arg("--config")
        .arg(&cfg)
        .arg("webhook")
        .env(SECRET_ENV, SECRET)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("spawn fabricated webhook");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("[webhook] seen_limit must be at least 1"),
        "stderr: {stderr}"
    );
}

#[test]
fn f18_a_non_loopback_address_is_refused() {
    let (_dir, cfg) = common::factory(NON_LOOPBACK_CONFIG);
    // The secret resolves fine; the address is what must be refused.
    let out = Command::new(common::BIN)
        .arg("--config")
        .arg(&cfg)
        .arg("webhook")
        .env(SECRET_ENV, SECRET)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("spawn fabricated webhook");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("the webhook listens on loopback only; put a reverse proxy in front"),
        "stderr: {stderr}"
    );
}

#[test]
fn f18_a_redelivered_id_is_202_and_makes_no_second_event() {
    let (dir, cfg) = common::factory(CONFIG);
    let (_daemon, addr) = start_webhook(&cfg);

    let body = issue_opened_body();
    let signature = sign(SECRET, &body);
    let first = post(addr, "issues", &body, &signature, Some(DELIVERY_ID));
    assert_eq!(status_of(&first), 202);
    let first_id = event_id_of(&first);

    // The same signed delivery, same id: 202 again, marked duplicate, and
    // no second inbox event.
    let second = post(addr, "issues", &body, &signature, Some(DELIVERY_ID));
    assert_eq!(status_of(&second), 202);
    let second_body = common::json(body_of(&second));
    assert_eq!(second_body["duplicate"], true);
    assert_eq!(second_body["event_id"], first_id);

    assert_eq!(
        pending_events(dir.path()).len(),
        1,
        "exactly one file in the inbox events dir"
    );
}

#[test]
fn f18_distinct_ids_make_distinct_events() {
    let (dir, cfg) = common::factory(CONFIG);
    let (_daemon, addr) = start_webhook(&cfg);

    let body = issue_opened_body();
    let signature = sign(SECRET, &body);
    assert_eq!(
        status_of(&post(
            addr,
            "issues",
            &body,
            &signature,
            Some("11111111-2222-3333-4444-555555555555")
        )),
        202
    );
    assert_eq!(
        status_of(&post(
            addr,
            "issues",
            &body,
            &signature,
            Some("22222222-3333-4444-5555-666666666666")
        )),
        202
    );

    assert_eq!(
        pending_events(dir.path()).len(),
        2,
        "two distinct ids make two events"
    );
}

#[test]
fn f18_a_missing_delivery_id_is_not_deduplicated() {
    let (dir, cfg) = common::factory(CONFIG);
    let (_daemon, addr) = start_webhook(&cfg);

    let body = issue_opened_body();
    let signature = sign(SECRET, &body);
    assert_eq!(
        status_of(&post(addr, "issues", &body, &signature, None)),
        202
    );
    assert_eq!(
        status_of(&post(addr, "issues", &body, &signature, None)),
        202
    );

    assert_eq!(
        pending_events(dir.path()).len(),
        2,
        "no delivery id: each one is an event"
    );
}

#[test]
fn f18_an_unsafe_id_is_not_deduplicated_and_writes_no_file() {
    let (dir, cfg) = common::factory(CONFIG);
    let (_daemon, addr) = start_webhook(&cfg);

    let body = issue_opened_body();
    let signature = sign(SECRET, &body);
    assert_eq!(
        status_of(&post(addr, "issues", &body, &signature, Some("../x"))),
        202
    );
    assert_eq!(
        status_of(&post(addr, "issues", &body, &signature, Some("../x"))),
        202
    );

    // The unsafe id is never used in a path: nothing lands outside
    // webhook/seen, and seen has no entries.
    let state = dir.path().join("state");
    assert!(
        !state.join("webhook/x").exists(),
        "the id must not escape webhook/seen"
    );
    let seen = state.join("webhook/seen");
    let entries = std::fs::read_dir(&seen)
        .unwrap()
        .filter_map(|e| e.ok())
        .count();
    assert_eq!(entries, 0, "seen must have no entries");
    assert_eq!(pending_events(dir.path()).len(), 2, "two events");
}

#[test]
fn f18_the_seen_file_survives_a_restart() {
    let (dir, cfg) = common::factory(CONFIG);
    let (daemon, addr) = start_webhook(&cfg);

    let body = issue_opened_body();
    let signature = sign(SECRET, &body);
    let first = post(addr, "issues", &body, &signature, Some(DELIVERY_ID));
    assert_eq!(status_of(&first), 202);
    let first_id = event_id_of(&first);

    // Kill the listener and start another one on the same state root.
    drop(daemon);
    let (_daemon, addr) = start_webhook(&cfg);

    let second = post(addr, "issues", &body, &signature, Some(DELIVERY_ID));
    assert_eq!(status_of(&second), 202);
    let second_body = common::json(body_of(&second));
    assert_eq!(second_body["duplicate"], true);
    assert_eq!(second_body["event_id"], first_id);
    assert_eq!(pending_events(dir.path()).len(), 1, "still one event");
}

#[test]
fn f18_a_stalled_connection_is_closed_after_the_read_timeout() {
    let (dir, cfg) = common::factory(STALLED_CONFIG);
    let (_daemon, addr) = start_webhook(&cfg);

    // A client that stalls in the middle of the request head: the server
    // must close the connection after the read timeout instead of holding
    // its handler thread forever.
    let mut stalled = TcpStream::connect(addr).unwrap();
    stalled
        .write_all(b"POST /webhook HTTP/1.1\r\nHost: localhost\r\n")
        .unwrap();
    stalled
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut got = Vec::new();
    stalled
        .read_to_end(&mut got)
        .expect("the server closed the stalled connection (a guard timeout means it did not)");

    // The listener keeps serving: a valid signed delivery still lands.
    let body = issue_opened_body();
    let response = post(
        addr,
        "issues",
        &body,
        &sign(SECRET, &body),
        Some(DELIVERY_ID),
    );
    assert_eq!(status_of(&response), 202);
    assert_eq!(
        pending_events(dir.path()).len(),
        1,
        "exactly one inbox event"
    );
}
