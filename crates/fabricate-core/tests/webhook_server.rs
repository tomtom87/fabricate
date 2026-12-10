//! Webhook server: one HTTP connection in, one inbox event out.
//!
//! Every test binds 127.0.0.1:0, hands each accepted connection to its own
//! thread running `handle_connection`, talks to it with a raw TcpStream,
//! and reads the inbox back through the Inbox API.

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::mpsc;

use fabricate_core::hmac::hmac_sha256;
use fabricate_core::inbox::Inbox;
use fabricate_core::webhook_server::handle_connection;

const SECRET: &str = "s3cr3t";
const PATH: &str = "/hook";
const DELIVERY_ID: &str = "11111111-2222-3333-4444-555555555555";

struct Harness {
    listener: TcpListener,
    inbox: Inbox,
    /// Fresh de-dup store dir for the accepted delivery ids.
    seen: PathBuf,
    _dir: tempfile::TempDir,
}

fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let inbox = Inbox::open(dir.path()).unwrap();
    let seen = dir.path().join("webhook").join("seen");
    std::fs::create_dir_all(&seen).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    Harness {
        listener,
        inbox,
        seen,
        _dir: dir,
    }
}

/// Accept one connection and hand it to its own thread; returns the status
/// that thread says it sent.
fn serve_one(h: &Harness) -> u16 {
    let (stream, _) = h.listener.accept().unwrap();
    let inbox = h.inbox.clone();
    let seen = h.seen.clone();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let status = handle_connection(stream, SECRET, PATH, &inbox, &seen);
        tx.send(status).unwrap();
    });
    rx.recv().unwrap().unwrap()
}

/// Raw client on its own thread: connect, send the whole request,
/// half-close, read the response to EOF.
fn client(addr: SocketAddr, request: String) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        stream.shutdown(Shutdown::Write).unwrap();
        let mut out = Vec::new();
        stream.read_to_end(&mut out).unwrap();
        tx.send(String::from_utf8(out).unwrap()).unwrap();
    });
    rx
}

/// Run one request/response cycle against a fresh connection.
fn roundtrip(h: &Harness, request: String) -> (u16, String) {
    let rx = client(h.listener.local_addr().unwrap(), request);
    let status = serve_one(h);
    (status, rx.recv().unwrap())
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

/// A POST to `PATH` with the webhook headers and `body` as the payload.
fn post(body: &[u8], event: &str, signature: &str) -> String {
    let head = format!(
        "POST {PATH} HTTP/1.1\r\nHost: localhost\r\nX-GitHub-Event: {event}\r\nX-GitHub-Delivery: {DELIVERY_ID}\r\nX-Hub-Signature-256: {signature}\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    head + std::str::from_utf8(body).unwrap()
}

fn status_of(response: &str) -> u16 {
    response
        .split_whitespace()
        .nth(1)
        .expect("a status in the response line")
        .parse()
        .unwrap()
}

fn header(response: &str, name: &str) -> Option<String> {
    let head = response.split_once("\r\n\r\n").unwrap().0;
    head.lines().skip(1).find_map(|line| {
        let (k, v) = line.split_once(':')?;
        if k.trim().eq_ignore_ascii_case(name) {
            Some(v.trim().to_owned())
        } else {
            None
        }
    })
}

fn body_of(response: &str) -> &str {
    response.split_once("\r\n\r\n").unwrap().1
}

#[test]
fn a_signed_delivery_lands_in_the_inbox_and_is_answered_202() {
    let h = harness();
    let body = issue_opened_body();
    let (status, response) = roundtrip(&h, post(&body, "issues", &sign(SECRET, &body)));

    assert_eq!(status, 202);
    assert_eq!(status_of(&response), 202);
    assert_eq!(header(&response, "connection"), Some("close".to_owned()));

    let event_id = serde_json::from_str::<serde_json::Value>(body_of(&response))
        .unwrap()
        .get("event_id")
        .and_then(|v| v.as_str())
        .expect("event_id in the 202 body")
        .to_owned();

    let pending = h.inbox.pending().unwrap();
    assert_eq!(pending.len(), 1, "exactly one event in the inbox");
    let event = h.inbox.read(&pending[0]).unwrap();
    assert_eq!(event.id, event_id);
    assert_eq!(event.kind, "forge.issue.opened");
    assert_eq!(event.source, "forge");
    assert_eq!(event.payload["number"], 42);
    assert_eq!(event.payload["delivery"], DELIVERY_ID);
}

#[test]
fn a_bad_signature_is_401_and_writes_nothing() {
    let h = harness();
    let body = issue_opened_body();
    let (status, response) = roundtrip(&h, post(&body, "issues", &sign("wrong-secret", &body)));

    assert_eq!(status, 401);
    assert_eq!(status_of(&response), 401);
    assert!(h.inbox.pending().unwrap().is_empty(), "nothing may land");
}

#[test]
fn a_ping_is_204_and_writes_nothing() {
    let h = harness();
    let body = serde_json::json!({"zen": "Make it work, make it right."})
        .to_string()
        .into_bytes();
    let (status, response) = roundtrip(&h, post(&body, "ping", &sign(SECRET, &body)));

    assert_eq!(status, 204);
    assert_eq!(status_of(&response), 204);
    assert_eq!(body_of(&response), "");
    assert!(h.inbox.pending().unwrap().is_empty(), "nothing may land");
}

#[test]
fn get_is_405() {
    let h = harness();
    let request = format!("GET {PATH} HTTP/1.1\r\nHost: localhost\r\n\r\n");
    let (status, response) = roundtrip(&h, request);

    assert_eq!(status, 405);
    assert_eq!(status_of(&response), 405);
    assert_eq!(header(&response, "allow"), Some("POST".to_owned()));
    assert!(h.inbox.pending().unwrap().is_empty());
}

#[test]
fn wrong_path_is_404() {
    let h = harness();
    let body = issue_opened_body();
    let request = format!(
        "POST /elsewhere HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n",
        body.len()
    ) + std::str::from_utf8(&body).unwrap();
    let (status, response) = roundtrip(&h, request);

    assert_eq!(status, 404);
    assert_eq!(status_of(&response), 404);
    assert!(h.inbox.pending().unwrap().is_empty());
}

#[test]
fn missing_content_length_is_411() {
    let h = harness();
    let request =
        format!("POST {PATH} HTTP/1.1\r\nHost: localhost\r\nX-GitHub-Event: issues\r\n\r\n");
    let (status, response) = roundtrip(&h, request);

    assert_eq!(status, 411);
    assert_eq!(status_of(&response), 411);
    assert!(h.inbox.pending().unwrap().is_empty());
}

#[test]
fn an_oversized_body_is_413_without_reading_it() {
    let h = harness();
    // One byte past the 1 MiB cap, but only a few body bytes are actually
    // sent: a server that tried to read the body would hit EOF and answer
    // something other than 413.
    let request = format!(
        "POST {PATH} HTTP/1.1\r\nHost: localhost\r\nX-GitHub-Event: issues\r\nContent-Length: 1048577\r\n\r\npartial"
    );
    let (status, response) = roundtrip(&h, request);

    assert_eq!(status, 413);
    assert_eq!(status_of(&response), 413);
    assert!(h.inbox.pending().unwrap().is_empty());
}

#[test]
fn a_non_json_signed_body_is_400() {
    let h = harness();
    let body = b"this is not json".to_vec();
    let (status, response) = roundtrip(&h, post(&body, "issues", &sign(SECRET, &body)));

    assert_eq!(status, 400);
    assert_eq!(status_of(&response), 400);
    assert!(h.inbox.pending().unwrap().is_empty());
}

#[test]
fn headers_are_case_insensitive() {
    let h = harness();
    let body = issue_opened_body();
    let signature = sign(SECRET, &body);
    let request = format!(
        "POST {PATH} HTTP/1.1\r\nhost: localhost\r\nx-github-event: issues\r\nX-GITHUB-DELIVERY: {DELIVERY_ID}\r\nx-hub-signature-256: {signature}\r\nCONTENT-LENGTH: {}\r\n\r\n",
        body.len()
    ) + std::str::from_utf8(&body).unwrap();
    let (status, response) = roundtrip(&h, request);

    assert_eq!(status, 202);
    assert_eq!(status_of(&response), 202);
    let pending = h.inbox.pending().unwrap();
    assert_eq!(pending.len(), 1);
    let event = h.inbox.read(&pending[0]).unwrap();
    assert_eq!(event.kind, "forge.issue.opened");
    assert_eq!(event.payload["delivery"], DELIVERY_ID);
}
