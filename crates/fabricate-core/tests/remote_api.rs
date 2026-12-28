//! The remote HTTP control API (s48a): one authenticated JSON-RPC
//! endpoint, `POST /api/v1/call`, served over plain HTTP/1.1. These tests
//! bind a loopback listener, run `remote_api::serve_http` on a background
//! thread against a temp registry with one project, and drive it with raw
//! HTTP requests and the built-in `call_remote` client. The `gui_api`
//! remote functions are exercised end to end against the same server.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use fabricate_core::config::Config;
use fabricate_core::event::Event;
use fabricate_core::qa::{
    format_atom_feed, format_cloudevents_feed, QaDepsFinding, QaFailure, QaGrinderBenchRegression,
    QaGrinderResult, QaGrinderSecurityFinding, QaMode, QaRecord, QaRequest, QaState,
};
use fabricate_core::{gui_api, inbox::Inbox, projects, remote_api};
use serde_json::{json, Value};
use tempfile::tempdir;

const TOKEN: &str = "loopback-secret-token-xyz";

/// A minimal factory config at `dir/name/fabricate.toml`.
fn project(dir: &Path, name: &str) -> PathBuf {
    let root = dir.join(name);
    std::fs::create_dir_all(root.join("checkout")).unwrap();
    let cfg = root.join("fabricate.toml");
    std::fs::write(
        &cfg,
        format!(
            "[factory]\nname = \"{name}\"\nstate_root = \"state\"\n\n\
             [repo]\nforge = \"github\"\nowner = \"o\"\nname = \"n\"\ncheckout = \"checkout\"\n"
        ),
    )
    .unwrap();
    cfg
}

/// The server under test: a loopback listener running `serve_http` on a
/// background thread, against a temp registry with one project. The
/// listener thread blocks in `accept()` until the process exits; each
/// test binds its own port, so parallel tests never collide.
struct Rig {
    // Held only to keep the temp dir (and its registry) alive.
    _dir: tempfile::TempDir,
    registry: PathBuf,
    addr: SocketAddr,
    _thread: std::thread::JoinHandle<()>,
}

impl Rig {
    fn new() -> Self {
        let dir = tempdir().unwrap();
        let registry = dir.path().join("projects.toml");
        let a = project(dir.path(), "a");
        projects::add_project(&registry, "a", &a, false).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let registry_for_server = registry.clone();
        let thread = std::thread::spawn(move || {
            remote_api::serve_http(
                listener,
                registry_for_server,
                TOKEN.to_owned(),
                Duration::from_secs(10),
            );
        });
        Rig {
            _dir: dir,
            registry,
            addr,
            _thread: thread,
        }
    }

    /// A Rig that shares `broadcaster` with the test, so the test can
    /// wake the stream handler after emitting an event.
    fn with_broadcaster(broadcaster: Arc<remote_api::EventBroadcaster>) -> Self {
        let dir = tempdir().unwrap();
        let registry = dir.path().join("projects.toml");
        let a = project(dir.path(), "a");
        projects::add_project(&registry, "a", &a, false).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let registry_for_server = registry.clone();
        let thread = std::thread::spawn(move || {
            remote_api::serve_http_with_broadcaster(
                listener,
                registry_for_server,
                TOKEN.to_owned(),
                Duration::from_secs(10),
                broadcaster,
            );
        });
        Rig {
            _dir: dir,
            registry,
            addr,
            _thread: thread,
        }
    }

    fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// The temp dir holding the registry and the project's state.
    fn dir(&self) -> &Path {
        self._dir.path()
    }
}

/// Send one raw HTTP request and read the whole response.
fn raw_request(addr: SocketAddr, request: &str) -> String {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    let mut out = String::new();
    stream.read_to_string(&mut out).unwrap();
    out
}

/// One `POST /api/v1/call`; `auth` is the bearer token, or `None` for no
/// Authorization header at all.
fn post_call(addr: SocketAddr, auth: Option<&str>, body: &str) -> String {
    let auth_header = match auth {
        Some(t) => format!("Authorization: Bearer {t}\r\n"),
        None => String::new(),
    };
    raw_request(
        addr,
        &format!(
            "POST /api/v1/call HTTP/1.1\r\nHost: localhost\r\n{auth_header}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    )
}

fn status_of(response: &str) -> u16 {
    response
        .split_whitespace()
        .nth(1)
        .expect("a status in the response line")
        .parse()
        .unwrap()
}

fn body_of(response: &str) -> Value {
    let body = response.split_once("\r\n\r\n").expect("a response body").1;
    serde_json::from_str(body).expect("the response body is json")
}

/// The raw response body (the part after the blank line), unparsed.
fn body_text(response: &str) -> String {
    response
        .split_once("\r\n\r\n")
        .expect("a response body")
        .1
        .to_owned()
}

/// The value of the first `name` header of a raw response (case
/// insensitive); empty when absent.
fn header_of(response: &str, name: &str) -> String {
    let head = response
        .split_once("\r\n\r\n")
        .map(|(h, _)| h)
        .unwrap_or("");
    head.lines()
        .find_map(|line| {
            let lower = line.to_ascii_lowercase();
            lower
                .strip_prefix(&format!("{name}:"))
                .map(|v| v.trim().to_owned())
        })
        .unwrap_or_default()
}

/// [`raw_request`] with a read timeout: a response that never finishes
/// (an open stream that should have been refused) fails the test
/// instead of hanging it.
fn raw_request_bounded(addr: SocketAddr, request: &str) -> String {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    let mut out = String::new();
    stream
        .read_to_string(&mut out)
        .expect("the response finishes (a refusal, not an open stream)");
    out
}

/// One `GET path`; `auth` is the bearer token, or `None` for no
/// Authorization header at all.
fn get_request(addr: SocketAddr, path: &str, auth: Option<&str>) -> String {
    let auth_header = match auth {
        Some(t) => format!("Authorization: Bearer {t}\r\n"),
        None => String::new(),
    };
    raw_request(
        addr,
        &format!(
            "GET {path} HTTP/1.1\r\nHost: localhost\r\n{auth_header}Connection: close\r\n\r\n"
        ),
    )
}

/// The Atom feed with its `<updated>` timestamps blanked: the server
/// stamps the feed with its own clock, so the body is compared to the
/// local `format_atom_feed` output modulo the timestamps.
fn blank_updated(s: &str) -> String {
    s.lines()
        .map(|l| {
            if l.starts_with("<updated>") {
                "<updated>?</updated>"
            } else {
                l
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The CloudEvents batch with each event's `time` zeroed: the server
/// stamps the events with its own clock, so the body is compared to the
/// local `format_cloudevents_feed` output modulo the times.
fn zeroed_times(s: &str) -> String {
    let mut events: Vec<Value> = serde_json::from_str(s).expect("a JSON array of events");
    for ev in &mut events {
        ev["time"] = json!("?");
    }
    serde_json::to_string(&events).expect("the events serialize")
}

#[test]
fn unauthenticated_and_wrong_token_are_401() {
    let r = Rig::new();
    // No Authorization header at all.
    let resp = post_call(r.addr, None, r#"{"method":"ping","params":{}}"#);
    assert_eq!(status_of(&resp), 401);
    assert_eq!(body_of(&resp)["error"], "unauthorized");

    // A wrong bearer token, via the built-in client.
    let err = remote_api::call_remote(&r.url(), "wrong-token", "ping", json!({})).unwrap_err();
    assert!(err.contains("401"), "{err}");
    assert!(err.contains("unauthorized"), "{err}");
}

#[test]
fn ping_list_projects_and_project_status_are_200() {
    let r = Rig::new();
    // ping: ok and the server's version.
    let resp = post_call(r.addr, Some(TOKEN), r#"{"method":"ping","params":{}}"#);
    assert_eq!(status_of(&resp), 200);
    let v = body_of(&resp);
    assert_eq!(v["ok"], true);
    assert!(v["version"].is_string(), "{v}");

    // list_projects: the one registered project.
    let resp = post_call(
        r.addr,
        Some(TOKEN),
        r#"{"method":"list_projects","params":{}}"#,
    );
    assert_eq!(status_of(&resp), 200);
    let v = body_of(&resp);
    let listed = v["projects"].as_array().expect("a projects array");
    assert_eq!(listed.len(), 1, "{v}");
    assert_eq!(listed[0]["name"], "a");

    // project_status: the named project's status.
    let resp = post_call(
        r.addr,
        Some(TOKEN),
        r#"{"method":"project_status","params":{"project":"a"}}"#,
    );
    assert_eq!(status_of(&resp), 200);
    let v = body_of(&resp);
    assert_eq!(v["project"], "a");
    assert!(v["status"].is_object(), "{v}");
}

/// An authenticated `land.submit` queues a QA request for the named
/// project: it answers 200 with the allocated `request_id`, writes the
/// queued record to the project's state root, and wakes the factory with
/// exactly one `land.requested` inbox event.
#[test]
fn authenticated_land_submit_queues_a_request() {
    let r = Rig::new();

    // An authenticated `land.submit` with a `ref` on the Rig project.
    let resp = post_call(
        r.addr,
        Some(TOKEN),
        r#"{"method":"land.submit","params":{"project":"a","ref":"main"}}"#,
    );
    assert_eq!(status_of(&resp), 200);
    let v = body_of(&resp);
    assert_eq!(v["request_id"], "qa-000001");

    // The queued record lives at the project's state root:
    // `<dir>/a/state/state/qa/qa-000001.json`.
    let state_root = r.dir().join("a").join("state");
    let record_path = state_root.join("state").join("qa").join("qa-000001.json");
    assert!(record_path.is_file(), "{} missing", record_path.display());
    let record: Value =
        serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    assert_eq!(record["request_id"], "qa-000001");
    assert_eq!(record["state"], "queued");
    assert_eq!(record["request"]["ref"], "main");
    assert_eq!(record["request"]["project"], "a");

    // Exactly one `land.requested` wake event in the project inbox. The
    // count filters on the kind, not the total, because `Rig::new()`'s
    // `projects::add_project` already wrote a `projects.changed` audit
    // event into that same inbox.
    let events = Inbox::attach(&state_root).history().unwrap();
    let land_requested: Vec<_> = events
        .iter()
        .filter(|e| e.kind == "land.requested")
        .collect();
    assert_eq!(
        land_requested.len(),
        1,
        "expected exactly one land.requested event, got {events:?}"
    );
    assert_eq!(land_requested[0].payload["request_id"], "qa-000001");
}

/// A `land.submit` with a wrong bearer token is refused 401 before the
/// dispatch is consulted: no QA record is written and no
/// `land.requested` event is emitted.
#[test]
fn land_submit_with_a_bad_token_is_401_and_writes_nothing() {
    let r = Rig::new();

    let resp = post_call(
        r.addr,
        Some("wrong-token"),
        r#"{"method":"land.submit","params":{"project":"a","ref":"main"}}"#,
    );
    assert_eq!(status_of(&resp), 401);
    assert_eq!(body_of(&resp)["error"], "unauthorized");

    // Nothing was written: no record file, no `land.requested` event.
    let state_root = r.dir().join("a").join("state");
    assert!(
        !state_root
            .join("state")
            .join("qa")
            .join("qa-000001.json")
            .is_file(),
        "no QA record may be written"
    );
    let events = Inbox::attach(&state_root).history().unwrap();
    let land_requested: Vec<_> = events
        .iter()
        .filter(|e| e.kind == "land.requested")
        .collect();
    assert!(
        land_requested.is_empty(),
        "no land.requested event may be emitted: {events:?}"
    );
}

/// `land.status` answers 200 with the stored `QaRecord` for a submitted
/// request: the record's fields come back as the response body.
#[test]
fn land_status_returns_the_stored_record() {
    let r = Rig::new();

    let resp = post_call(
        r.addr,
        Some(TOKEN),
        r#"{"method":"land.submit","params":{"project":"a","ref":"main"}}"#,
    );
    assert_eq!(status_of(&resp), 200);
    let request_id = body_of(&resp)["request_id"].as_str().unwrap().to_owned();

    let resp = post_call(
        r.addr,
        Some(TOKEN),
        &format!(r#"{{"method":"land.status","params":{{"request_id":"{request_id}"}}}}"#),
    );
    assert_eq!(status_of(&resp), 200);
    let v = body_of(&resp);
    assert_eq!(v["request_id"], request_id);
    assert_eq!(v["state"], "queued");
    assert_eq!(v["request"]["mode"], "land");
    assert_eq!(v["request"]["ref"], "main");
    assert_eq!(v["request"]["project"], "a");
    assert_eq!(v["request"]["jobs"], json!(["ci"]));
}

/// Invalid `land.submit` input and bad `land.status` ids are all 400
/// with the error message, and the refused submits write nothing.
#[test]
fn land_submit_invalid_request_and_bad_status_id_are_400() {
    let r = Rig::new();

    // One authenticated call that must answer 400; returns the error.
    let bad = |body: &str| -> String {
        let resp = post_call(r.addr, Some(TOKEN), body);
        assert_eq!(status_of(&resp), 400, "{resp}");
        body_of(&resp)["error"].as_str().unwrap().to_owned()
    };

    // A bad `mode` is a 400.
    let err =
        bad(r#"{"method":"land.submit","params":{"project":"a","ref":"main","mode":"bogus"}}"#);
    assert!(err.contains("mode"), "{err}");

    // A non-array `jobs` is a 400.
    let err = bad(r#"{"method":"land.submit","params":{"project":"a","ref":"main","jobs":"ci"}}"#);
    assert!(err.contains("jobs"), "{err}");

    // A non-string `targets` entry is a 400.
    let err =
        bad(r#"{"method":"land.submit","params":{"project":"a","ref":"main","targets":[1]}}"#);
    assert!(err.contains("targets"), "{err}");

    // An unknown `project` is a 400.
    let err = bad(r#"{"method":"land.submit","params":{"project":"nope","ref":"main"}}"#);
    assert!(err.contains("nope"), "{err}");

    // A missing `request_id` is a 400.
    let err = bad(r#"{"method":"land.status","params":{}}"#);
    assert!(err.contains("request_id"), "{err}");

    // A path-traversal `request_id` is a 400.
    let err = bad(r#"{"method":"land.status","params":{"request_id":"../projects.toml"}}"#);
    assert!(err.contains("request_id"), "{err}");

    // A missing record is a 400.
    let err = bad(r#"{"method":"land.status","params":{"request_id":"qa-000042"}}"#);
    assert!(err.contains("qa-000042"), "{err}");

    // The refused submits wrote nothing.
    let state_root = r.dir().join("a").join("state");
    assert!(
        !state_root.join("state").join("qa").is_dir(),
        "no qa directory may be created by a refused submit"
    );
}

#[test]
fn unknown_method_wrong_path_get_and_bad_json() {
    let r = Rig::new();
    // 404: an unknown RPC method.
    let resp = post_call(
        r.addr,
        Some(TOKEN),
        r#"{"method":"no_such_method","params":{}}"#,
    );
    assert_eq!(status_of(&resp), 404);
    assert!(body_of(&resp)["error"]
        .as_str()
        .unwrap()
        .contains("unknown method"));

    // 404: a wrong HTTP path.
    let resp = raw_request(
        r.addr,
        &format!(
            "POST /wrong HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {TOKEN}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
        ),
    );
    assert_eq!(status_of(&resp), 404);

    // 405: GET on the call path.
    let resp = raw_request(
        r.addr,
        &format!(
            "GET /api/v1/call HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {TOKEN}\r\n\r\n"
        ),
    );
    assert_eq!(status_of(&resp), 405);

    // 400: an invalid JSON body.
    let resp = post_call(r.addr, Some(TOKEN), "this is not json");
    assert_eq!(status_of(&resp), 400);
    assert!(body_of(&resp)["error"]
        .as_str()
        .unwrap()
        .contains("bad json"));
}

/// L16b HTTP feeds (specs/qa-http-feeds.md): the authenticated
/// `GET /api/v1/feed.atom` and `GET /api/v1/notifications` serve the
/// selected project's finished QA records as a scrubbed Atom feed and a
/// CloudEvents batch: one entry per record with a verdict, in record
/// order, carrying the verdicts and scrubbed excerpts only — never the
/// request's patch, never a secret's value. A record without a verdict
/// is omitted; a non-GET on either feed path is 405.
#[test]
fn feed_atom_and_notifications_serve_scrubbed_finished_records() {
    let r = Rig::new();
    let dir = r.dir();

    // A `[secrets]` entry in the selected project's config, backed by a
    // secret file: the server re-reads the config per request, so the
    // rewrite is picked up without a restart.
    let secret = "s3cr3t-feed-value";
    let secret_file = dir.join("feed-secret.txt");
    std::fs::write(&secret_file, format!("{secret}\n")).unwrap();
    let cfg_path = dir.join("a").join("fabricate.toml");
    let cfg_text = std::fs::read_to_string(&cfg_path).unwrap();
    std::fs::write(
        &cfg_path,
        format!(
            "{cfg_text}\n[secrets.feed_secret]\nfile = \"{sec}\"\n",
            sec = secret_file.display()
        ),
    )
    .unwrap();

    // Three records under the selected project's state root: a finished
    // pass, a finished fail whose excerpt carries the raw secret and an
    // `&` (and whose request carries a patch), and a queued record with
    // no verdict.
    let qa_dir = dir.join("a").join("state").join("state").join("qa");
    std::fs::create_dir_all(&qa_dir).unwrap();
    let rec_pass = QaRecord {
        request_id: "qa-000001".to_owned(),
        state: QaState::Passed,
        request: QaRequest {
            mode: QaMode::Land,
            r#ref: Some("feed-pass".to_owned()),
            patch: None,
            jobs: vec!["ci".to_owned()],
            targets: vec![],
            project: "a".to_owned(),
        },
        slot: None,
        shared_with: None,
        verdict: Some("pass".to_owned()),
        commit: Some("aaa111".to_owned()),
        checks: None,
        excerpt: None,
        failures: None,
        impact: None,
        deps: None,
        fuzz: None,
        repro_tests: None,
        testgen: None,
        eval: None,
        browser: None,
        grinder: None,
    };
    let rec_fail = QaRecord {
        request_id: "qa-000002".to_owned(),
        state: QaState::Failed,
        request: QaRequest {
            mode: QaMode::Check,
            r#ref: Some("feed-fail".to_owned()),
            patch: Some("MARKER-PATCH-TEXT".to_owned()),
            jobs: vec!["ci".to_owned()],
            targets: vec![],
            project: "a".to_owned(),
        },
        slot: None,
        shared_with: None,
        verdict: Some("fail".to_owned()),
        commit: Some("bbb222".to_owned()),
        checks: None,
        excerpt: Some(format!("boom: token={secret} & more")),
        failures: None,
        impact: None,
        deps: None,
        fuzz: None,
        repro_tests: None,
        testgen: None,
        eval: None,
        browser: None,
        grinder: None,
    };
    let rec_queued = QaRecord {
        request_id: "qa-000003".to_owned(),
        state: QaState::Queued,
        request: QaRequest {
            mode: QaMode::Check,
            r#ref: Some("feed-queued".to_owned()),
            patch: None,
            jobs: vec!["ci".to_owned()],
            targets: vec![],
            project: "a".to_owned(),
        },
        slot: None,
        shared_with: None,
        verdict: None,
        commit: None,
        checks: None,
        excerpt: None,
        failures: None,
        impact: None,
        deps: None,
        fuzz: None,
        repro_tests: None,
        testgen: None,
        eval: None,
        browser: None,
        grinder: None,
    };
    for rec in [&rec_pass, &rec_fail, &rec_queued] {
        std::fs::write(
            qa_dir.join(format!("{}.json", rec.request_id)),
            serde_json::to_string(rec).unwrap(),
        )
        .unwrap();
    }
    let records = vec![rec_pass.clone(), rec_fail.clone(), rec_queued.clone()];

    // The config the server reads per request: the same file, resolved
    // the same way.
    let cfg = Config::load_resolved(&cfg_path).unwrap();

    // GET /api/v1/feed.atom: 200, application/atom+xml, the
    // `format_atom_feed` output of the finished records, modulo the
    // server's own `<updated>` timestamps.
    let resp = get_request(r.addr, "/api/v1/feed.atom", Some(TOKEN));
    assert_eq!(status_of(&resp), 200, "{resp}");
    assert_eq!(
        header_of(&resp, "content-type"),
        "application/atom+xml",
        "{resp}"
    );
    let body = body_text(&resp);
    assert_eq!(
        blank_updated(&body),
        blank_updated(&format_atom_feed(&cfg, &records, 0)),
        "the atom feed body:\n{body}"
    );
    assert!(
        body.contains("qa-000001: pass"),
        "the feed lacks the pass title:\n{body}"
    );
    assert!(
        body.contains("qa-000002: fail"),
        "the feed lacks the fail title:\n{body}"
    );
    assert!(
        !body.contains("qa-000003"),
        "the feed carries the verdict-less record:\n{body}"
    );
    assert!(
        body.contains("[redacted]"),
        "the feed does not carry `[redacted]`:\n{body}"
    );
    assert!(
        body.contains("&amp;"),
        "the feed does not escape `&`:\n{body}"
    );
    assert!(
        !body.contains(secret),
        "the feed carries the raw secret:\n{body}"
    );
    assert!(
        !body.contains("MARKER-PATCH-TEXT"),
        "the feed carries the patch:\n{body}"
    );

    // GET /api/v1/notifications: 200,
    // application/cloudevents-batch+json, the `format_cloudevents_feed`
    // output of the finished records, modulo the server's own `time`.
    let resp = get_request(r.addr, "/api/v1/notifications", Some(TOKEN));
    assert_eq!(status_of(&resp), 200, "{resp}");
    assert_eq!(
        header_of(&resp, "content-type"),
        "application/cloudevents-batch+json",
        "{resp}"
    );
    let body = body_text(&resp);
    assert_eq!(
        zeroed_times(&body),
        zeroed_times(&format_cloudevents_feed(&cfg, &records, 0)),
        "the notifications body:\n{body}"
    );
    let events: Vec<Value> =
        serde_json::from_str(&body).expect("the notifications body is a JSON array");
    assert_eq!(events.len(), 2, "expected two events:\n{body}");
    let pass_ev = events
        .iter()
        .find(|e| e["id"] == json!("qa-000001"))
        .unwrap_or_else(|| panic!("no event for qa-000001:\n{body}"));
    assert_eq!(pass_ev["specversion"], json!("1.0"), "{pass_ev:?}");
    assert_eq!(pass_ev["type"], json!("qa.finished"), "{pass_ev:?}");
    assert_eq!(pass_ev["data"]["verdict"], json!("pass"), "{pass_ev:?}");
    assert_eq!(pass_ev["data"]["commit"], json!("aaa111"), "{pass_ev:?}");
    assert_eq!(pass_ev["data"]["mode"], json!("land"), "{pass_ev:?}");
    let fail_ev = events
        .iter()
        .find(|e| e["id"] == json!("qa-000002"))
        .unwrap_or_else(|| panic!("no event for qa-000002:\n{body}"));
    assert_eq!(fail_ev["specversion"], json!("1.0"), "{fail_ev:?}");
    assert_eq!(fail_ev["type"], json!("qa.finished"), "{fail_ev:?}");
    assert_eq!(fail_ev["data"]["verdict"], json!("fail"), "{fail_ev:?}");
    assert_eq!(fail_ev["data"]["commit"], json!("bbb222"), "{fail_ev:?}");
    assert_eq!(fail_ev["data"]["mode"], json!("check"), "{fail_ev:?}");
    let excerpt = fail_ev["data"]["excerpt"].as_str().unwrap_or_default();
    assert!(
        excerpt.contains("[redacted]"),
        "the excerpt does not carry `[redacted]`: {excerpt:?}"
    );
    assert!(
        !body.contains(secret),
        "the feed carries the raw secret:\n{body}"
    );
    assert!(
        !body.contains("MARKER-PATCH-TEXT"),
        "the feed carries the patch:\n{body}"
    );

    // A non-GET on either feed path is 405.
    for path in ["/api/v1/feed.atom", "/api/v1/notifications"] {
        let resp = raw_request(
            r.addr,
            &format!(
                "POST {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {TOKEN}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ),
        );
        assert_eq!(status_of(&resp), 405, "{resp}");
    }
}

/// L16b HTTP feeds (specs/qa-http-feeds.md): the feed paths sit behind
/// the same bearer check as `POST /api/v1/call`: a `GET` on either feed
/// path without an `Authorization` header, with a wrong bearer token, or
/// against a server started with an empty token is answered 401
/// `{"error":"unauthorized"}` before the path is consulted.
#[test]
fn feeds_without_or_with_wrong_bearer_token_are_401() {
    let r = Rig::new();
    for path in ["/api/v1/feed.atom", "/api/v1/notifications"] {
        // No Authorization header at all.
        let resp = get_request(r.addr, path, None);
        assert_eq!(status_of(&resp), 401, "{resp}");
        assert_eq!(body_of(&resp)["error"], "unauthorized");

        // A wrong bearer token.
        let resp = get_request(r.addr, path, Some("wrong-token"));
        assert_eq!(status_of(&resp), 401, "{resp}");
        assert_eq!(body_of(&resp)["error"], "unauthorized");
    }

    // A server started with an empty token refuses the feed paths too.
    let dir = tempdir().unwrap();
    let registry = dir.path().join("projects.toml");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        remote_api::serve_http(listener, registry, String::new(), Duration::from_secs(10));
    });
    for path in ["/api/v1/feed.atom", "/api/v1/notifications"] {
        let resp = get_request(addr, path, Some("anything"));
        assert_eq!(status_of(&resp), 401, "{resp}");
        assert_eq!(body_of(&resp)["error"], "unauthorized");
    }
}

#[test]
fn an_oversized_header_line_is_413() {
    let r = Rig::new();
    let padding = "a".repeat(9 * 1024);
    let resp = raw_request(
        r.addr,
        &format!("POST /api/v1/call HTTP/1.1\r\nHost: localhost\r\nX-Big: {padding}\r\n\r\n"),
    );
    assert_eq!(status_of(&resp), 413);
}

#[test]
fn conflicting_content_length_headers_are_400() {
    let r = Rig::new();
    let body = r#"{"method":"ping","params":{}}"#;
    let resp = raw_request(
        r.addr,
        &format!(
            "POST /api/v1/call HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {TOKEN}\r\nContent-Length: {}\r\nContent-Length: 3\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    );
    assert_eq!(status_of(&resp), 400);
}

#[test]
fn an_empty_server_token_refuses_every_request() {
    let dir = tempdir().unwrap();
    let registry = dir.path().join("projects.toml");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        remote_api::serve_http(listener, registry, String::new(), Duration::from_secs(10));
    });
    let resp = post_call(addr, Some("anything"), r#"{"method":"ping","params":{}}"#);
    assert_eq!(status_of(&resp), 401);
    assert_eq!(body_of(&resp)["error"], "unauthorized");
}

#[test]
fn call_remote_rejects_a_crlf_bearer_token() {
    let err = remote_api::call_remote(
        "http://127.0.0.1:1",
        "tok\r\nX-Injected: 1",
        "ping",
        json!({}),
    )
    .unwrap_err();
    assert!(err.contains("control character"), "{err}");
}

/// A mock server: accepts one connection, reads the full request
/// (headers and the declared body, so the close does not RST), answers
/// with a fixed 200 body, and returns the captured request text.
fn mock_server_once() -> (String, std::thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            if stream.read(&mut byte).unwrap() == 0 {
                break;
            }
            buf.push(byte[0]);
            if buf.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        let header_end = buf
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("the end of the headers")
            + 4;
        let headers = String::from_utf8_lossy(&buf[..header_end]);
        let len = headers
            .lines()
            .filter_map(|l| {
                let lower = l.to_ascii_lowercase();
                lower
                    .strip_prefix("content-length:")
                    .and_then(|v| v.trim().parse::<usize>().ok())
            })
            .next()
            .unwrap_or(0);
        let mut body = vec![0u8; len];
        stream.read_exact(&mut body).unwrap();
        let request = String::from_utf8_lossy(&buf).into_owned();
        let answer = r#"{"ok":true,"version":"mock"}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
            answer.len()
        );
        stream.write_all(response.as_bytes()).unwrap();
        stream.flush().unwrap();
        request
    });
    (format!("http://{addr}"), handle)
}

#[test]
fn basic_auth_sends_a_base64_authorization_header() {
    let (url, handle) = mock_server_once();
    let auth = fabricate_core::remotes::ResolvedAuth::Basic {
        user: "alice".to_owned(),
        password: "s3cr3t".to_owned(),
    };
    let v = remote_api::call_remote_with_auth(&url, &auth, "ping", json!({})).unwrap();
    assert_eq!(v["ok"], true);
    let request = handle.join().unwrap();
    // base64("alice:s3cr3t")
    assert!(
        request.contains("Authorization: Basic YWxpY2U6czNjcjN0"),
        "{request}"
    );
}

#[test]
fn none_auth_omits_the_authorization_header() {
    let (url, handle) = mock_server_once();
    let v = remote_api::call_remote_with_auth(
        &url,
        &fabricate_core::remotes::ResolvedAuth::None,
        "ping",
        json!({}),
    )
    .unwrap();
    assert_eq!(v["ok"], true);
    let request = handle.join().unwrap();
    assert!(!request.contains("Authorization"), "{request}");
}

#[test]
fn https_is_routed_through_curl() {
    // A plain TCP listener speaks no TLS: curl must run and fail (or
    // report itself missing) — never the old tunnel refusal.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let acceptor = std::thread::spawn(move || {
        let _ = listener.accept();
    });
    let err =
        remote_api::call_remote(&format!("https://{addr}"), "tok", "ping", json!({})).unwrap_err();
    assert!(!err.contains("Tailscale"), "{err}");
    assert!(err.contains("curl"), "the error names curl: {err}");
    acceptor.join().unwrap();
}

#[test]
fn gui_api_remotes_end_to_end() {
    const VAR: &str = "FABRICATE_TEST_REMOTE_API_TOK_1";
    let r = Rig::new();

    // add_remote registers the live listener.
    let v = gui_api::add_remote(&r.registry, "alpha", &r.url(), VAR).unwrap();
    assert_eq!(v["added"]["name"], "alpha");
    assert_eq!(v["added"]["url"], r.url().as_str());
    assert_eq!(v["added"]["token_env"], VAR);

    // list_remotes: token_set reflects the environment, and the raw token
    // value never appears in the JSON.
    std::env::set_var(VAR, TOKEN);
    let v = gui_api::list_remotes(&r.registry).unwrap();
    let text = v.to_string();
    assert!(
        !text.contains(TOKEN),
        "the raw token must not appear: {text}"
    );
    let alpha = &v["remotes"][0];
    assert_eq!(alpha["token_set"], true);
    assert_eq!(alpha["token_env"], VAR);

    // test_remote pings the live server with the token from the env.
    let v = gui_api::test_remote(&r.registry, "alpha").unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(v["name"], "alpha");
    assert!(v["version"].is_string(), "{v}");

    // remote_call runs a method on the live server.
    let v = gui_api::remote_call(&r.registry, "alpha", "list_projects", json!({})).unwrap();
    assert_eq!(v["projects"].as_array().unwrap().len(), 1);

    // remove_remote drops it again.
    let v = gui_api::remove_remote(&r.registry, "alpha").unwrap();
    assert_eq!(v["removed"]["name"], "alpha");
    assert!(v["remotes"].as_array().unwrap().is_empty());
    std::env::remove_var(VAR);
}

/// Open an SSE stream: send the GET without shutting the write side
/// down, and return the response head (up to and including the blank
/// line) plus a buffered reader over the still-open connection.
fn open_stream(addr: SocketAddr, request: &str) -> (String, BufReader<TcpStream>) {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut reader = BufReader::new(stream);
    let mut head = String::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        head.push_str(&line);
        if line == "\r\n" {
            return (head, reader);
        }
    }
}

/// Read one HTTP/1.1 chunked frame: `<hex>\r\n<bytes>\r\n`. The test
/// socket carries a 10s read timeout, so a frame that never arrives
/// fails the test instead of hanging it.
fn read_chunked_frame(reader: &mut BufReader<TcpStream>) -> String {
    reader
        .get_mut()
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut len_line = String::new();
    reader.read_line(&mut len_line).unwrap();
    let len = usize::from_str_radix(len_line.trim(), 16).expect("a chunk size");
    let mut bytes = vec![0u8; len];
    reader.read_exact(&mut bytes).unwrap();
    let mut terminator = [0u8; 2];
    reader.read_exact(&mut terminator).unwrap();
    assert_eq!(&terminator, b"\r\n");
    String::from_utf8(bytes).expect("a utf-8 frame")
}

/// Read chunked frames until one carries `marker`; return that frame.
fn read_frames_until(reader: &mut BufReader<TcpStream>, marker: &str) -> String {
    for _ in 0..1000 {
        let frame = read_chunked_frame(reader);
        if frame.contains(marker) {
            return frame;
        }
    }
    panic!("no frame carrying {marker:?} arrived within 1000 frames")
}

/// The `id:` line of an SSE frame.
fn id_of(frame: &str) -> String {
    frame
        .lines()
        .find_map(|l| l.strip_prefix("id: "))
        .expect("an id line in the frame")
        .to_owned()
}

/// The `data:` line of an SSE frame, parsed as JSON.
fn data_of(frame: &str) -> Value {
    let data = frame
        .lines()
        .find_map(|l| l.strip_prefix("data: "))
        .expect("a data line in the frame");
    serde_json::from_str(data).expect("the data line is json")
}

/// The SSE stream endpoint (GH-137, pillar 2): an authenticated
/// `GET /api/v1/events/stream` answers 200 with the SSE head and pushes
/// every emitted inbox event as one chunked frame, scrubbed of the
/// project's `[secrets.*]` values; a `qa.finished` frame carries the
/// payload's `request_id`.
#[test]
fn stream_pushes_emitted_event_as_scrubbed_sse_frame() {
    let broadcaster = Arc::new(remote_api::EventBroadcaster::new());
    let r = Rig::with_broadcaster(broadcaster.clone());
    let dir = r.dir();

    // A `[secrets.stream_secret]` entry in project a, backed by a file:
    // the server re-reads the config per connection, so the rewrite is
    // picked up without a restart.
    let secret = "s3cr3t-stream-value";
    let secret_file = dir.join("stream-secret.txt");
    std::fs::write(&secret_file, format!("{secret}\n")).unwrap();
    let cfg_path = dir.join("a").join("fabricate.toml");
    let cfg_text = std::fs::read_to_string(&cfg_path).unwrap();
    std::fs::write(
        &cfg_path,
        format!(
            "{cfg_text}\n[secrets.stream_secret]\nfile = \"{sec}\"\n",
            sec = secret_file.display()
        ),
    )
    .unwrap();

    let (head, mut reader) = open_stream(
        r.addr,
        &format!(
            "GET /api/v1/events/stream HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {TOKEN}\r\n\r\n"
        ),
    );
    assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
    assert!(head.contains("Content-Type: text/event-stream"), "{head}");
    assert!(head.contains("Cache-Control: no-cache"), "{head}");
    assert!(head.contains("Transfer-Encoding: chunked"), "{head}");

    // Emit a spec.saved event whose payload carries the raw secret.
    let state_root = dir.join("a").join("state");
    let inbox = Inbox::open(&state_root).unwrap();
    let ev = Event::new(
        "spec.saved",
        "cli",
        json!({ "spec": format!("the secret is {secret}") }),
    )
    .unwrap();
    inbox.emit(&ev).unwrap();
    broadcaster.notify();

    // Skip the initial projects.changed audit frame until the spec.saved
    // frame arrives.
    let frame = read_frames_until(&mut reader, "event: spec.saved");
    assert!(frame.contains(&format!("id: {}", ev.id)), "{frame}");
    let data = data_of(&frame);
    assert_eq!(data["project"], "a", "{frame}");
    assert_eq!(data["kind"], "spec.saved", "{frame}");
    assert_eq!(data["ticket"], "", "{frame}");
    assert!(data["ts_ms"].is_number(), "{frame}");
    let summary = data["summary"].as_str().expect("a summary string");
    assert!(summary.contains("[redacted]"), "{summary}");
    assert!(
        !frame.contains(secret),
        "the frame carries the raw secret: {frame}"
    );

    // A qa.finished event carries its request_id in the frame's data.
    let ev2 = Event::new(
        "qa.finished",
        "qa",
        json!({ "request_id": "req-42", "verdict": "pass" }),
    )
    .unwrap();
    inbox.emit(&ev2).unwrap();
    broadcaster.notify();
    let frame = read_frames_until(&mut reader, "event: qa.finished");
    assert!(frame.contains(&format!("id: {}", ev2.id)), "{frame}");
    let data = data_of(&frame);
    assert_eq!(data["kind"], "qa.finished", "{frame}");
    assert_eq!(data["request_id"], "req-42", "{frame}");

    broadcaster.close();
}

/// The SSE stream path sits behind the same bearer check as every other
/// route: no header, a wrong token, or an empty server token answers 401
/// before the path is consulted; a non-GET answers 405.
#[test]
fn stream_refuses_unauthenticated_requests() {
    let r = Rig::new();

    // No Authorization header at all.
    let resp = raw_request(
        r.addr,
        "GET /api/v1/events/stream HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(status_of(&resp), 401, "{resp}");
    assert_eq!(body_of(&resp)["error"], "unauthorized");

    // A wrong bearer token.
    let resp = raw_request(
        r.addr,
        "GET /api/v1/events/stream HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer wrong-token\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(status_of(&resp), 401, "{resp}");
    assert_eq!(body_of(&resp)["error"], "unauthorized");

    // A non-GET on the stream path is 405.
    let resp = raw_request(
        r.addr,
        &format!(
            "POST /api/v1/events/stream HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {TOKEN}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(status_of(&resp), 405, "{resp}");
    assert_eq!(body_of(&resp)["error"], "method not allowed");

    // A server started with an empty token refuses the stream path too.
    let dir = tempdir().unwrap();
    let registry = dir.path().join("projects.toml");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        remote_api::serve_http(listener, registry, String::new(), Duration::from_secs(10));
    });
    let resp = raw_request(
        addr,
        "GET /api/v1/events/stream HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer anything\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(status_of(&resp), 401, "{resp}");
    assert_eq!(body_of(&resp)["error"], "unauthorized");
}

/// A reconnecting client that sends its `Last-Event-ID` gets exactly the
/// events it missed, in order: the last-seen event itself is not
/// re-sent.
#[test]
fn stream_replays_missed_events_after_last_event_id() {
    let broadcaster = Arc::new(remote_api::EventBroadcaster::new());
    let r = Rig::with_broadcaster(broadcaster.clone());
    let state_root = r.dir().join("a").join("state");
    let inbox = Inbox::open(&state_root).unwrap();
    let e1 = Event::new("spec.saved", "cli", json!({ "n": 1 })).unwrap();
    let e2 = Event::new("spec.saved", "cli", json!({ "n": 2 })).unwrap();
    let e3 = Event::new("spec.saved", "cli", json!({ "n": 3 })).unwrap();
    for e in [&e1, &e2, &e3] {
        inbox.emit(e).unwrap();
    }

    let (head, mut reader) = open_stream(
        r.addr,
        &format!(
            "GET /api/v1/events/stream HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {TOKEN}\r\nLast-Event-ID: {}\r\n\r\n",
            e1.id
        ),
    );
    assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");

    // Frames 2 and 3 arrive, in order; the last-seen frame 1 does not.
    let f2 = read_chunked_frame(&mut reader);
    assert_eq!(id_of(&f2), e2.id, "{f2}");
    let f3 = read_chunked_frame(&mut reader);
    assert_eq!(id_of(&f3), e3.id, "{f3}");
    assert!(!f2.contains(&format!("id: {}", e1.id)));
    assert!(!f3.contains(&format!("id: {}", e1.id)));

    broadcaster.close();
}

/// The replay is bounded to the most recent 200 matching events, and the
/// `project` query filters the stream: `?project=a` sends only a's
/// events, `?project=*` sends both projects', and an unregistered name
/// answers 404.
#[test]
fn stream_replay_is_bounded_to_200_events_and_respects_project_filter() {
    let broadcaster = Arc::new(remote_api::EventBroadcaster::new());
    let r = Rig::with_broadcaster(broadcaster.clone());
    let dir = r.dir();

    // A second registered project.
    let b = project(dir, "b");
    projects::add_project(&r.registry, "b", &b, false).unwrap();

    let inbox_a = Inbox::open(&dir.join("a").join("state")).unwrap();
    let inbox_b = Inbox::open(&dir.join("b").join("state")).unwrap();
    let mut ids_a = Vec::new();
    for i in 0..210u64 {
        let e = Event::new("spec.saved", "cli", json!({ "n": i })).unwrap();
        ids_a.push(e.id.clone());
        inbox_a.emit(&e).unwrap();
    }
    for i in 0..2u64 {
        inbox_b
            .emit(&Event::new("spec.saved", "cli", json!({ "n": i })).unwrap())
            .unwrap();
    }

    // ?project=a with a Last-Event-ID before all 210: exactly the most
    // recent 200 of a, in order, none from b.
    let (head, mut reader) = open_stream(
        r.addr,
        &format!(
            "GET /api/v1/events/stream?project=a HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {TOKEN}\r\nLast-Event-ID: 0000000000000-00000000-000000\r\n\r\n"
        ),
    );
    assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
    let mut got = Vec::new();
    for _ in 0..200 {
        let frame = read_chunked_frame(&mut reader);
        assert_eq!(data_of(&frame)["project"], "a", "{frame}");
        got.push(id_of(&frame));
    }
    assert_eq!(
        got,
        ids_a[10..].to_vec(),
        "the most recent 200 of a, in order"
    );

    // ?project=* with no Last-Event-ID: the most recent 200 across both
    // projects, so both names appear.
    let (head, mut reader) = open_stream(
        r.addr,
        &format!(
            "GET /api/v1/events/stream?project=* HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {TOKEN}\r\n\r\n"
        ),
    );
    assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
    let mut names = std::collections::HashSet::new();
    for _ in 0..200 {
        let frame = read_chunked_frame(&mut reader);
        names.insert(data_of(&frame)["project"].as_str().unwrap().to_owned());
    }
    assert_eq!(
        names,
        std::collections::HashSet::from(["a".to_owned(), "b".to_owned()]),
        "the * stream carries both projects"
    );

    // ?project=unknown: 404.
    let resp = raw_request(
        r.addr,
        &format!(
            "GET /api/v1/events/stream?project=unknown HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {TOKEN}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(status_of(&resp), 404, "{resp}");
    assert!(
        body_of(&resp)["error"]
            .as_str()
            .unwrap()
            .contains("unknown project"),
        "{resp}"
    );

    broadcaster.close();
}

/// The stream is bounded to 32 concurrent clients per server: the 33rd
/// connection is refused 503 while 32 streams are open.
#[test]
fn stream_refuses_the_thirty_third_concurrent_client_with_503() {
    let broadcaster = Arc::new(remote_api::EventBroadcaster::new());
    let r = Rig::with_broadcaster(broadcaster.clone());

    // 32 concurrent streams hold every slot.
    let mut readers = Vec::new();
    for _ in 0..32 {
        let (head, reader) = open_stream(
            r.addr,
            &format!(
                "GET /api/v1/events/stream HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {TOKEN}\r\n\r\n"
            ),
        );
        assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
        readers.push(reader);
    }

    // The 33rd is refused.
    let resp = raw_request(
        r.addr,
        &format!(
            "GET /api/v1/events/stream HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {TOKEN}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(status_of(&resp), 503, "{resp}");
    assert_eq!(body_of(&resp)["error"], "too many stream clients");

    // Drop the clients and close the broadcaster so the server threads
    // exit cleanly.
    drop(readers);
    broadcaster.close();
}

/// The acceptance test (GH-147): `[[remote.principals]]` entries in a
/// project's `[remote]` section authenticate beside the legacy token:
/// an inline `token` and a `token_env` (the env var's value) both get
/// 200, the legacy token still works, and an unknown token gets a
/// uniform 401 whose response carries no `Server:` header.
#[test]
fn principal_bearer_token_authenticates() {
    const VAR: &str = "FABRICATE_TEST_REMOTE_PRINCIPALS_TOK";
    let r = Rig::new();
    std::env::set_var(VAR, "viewer-token-456");
    let cfg_path = r.dir().join("a").join("fabricate.toml");
    let cfg_text = std::fs::read_to_string(&cfg_path).unwrap();
    std::fs::write(
        &cfg_path,
        format!(
            "{cfg_text}\n\
             [remote]\n\
             \n\
             [[remote.principals]]\n\
             name = \"agent-bot\"\n\
             token = \"agent-token-123\"\n\
             role = \"agent\"\n\
             \n\
             [[remote.principals]]\n\
             id = \"viewer-1\"\n\
             token_env = \"{VAR}\"\n\
             role = \"viewer\"\n\
             projects = [\"a\"]\n"
        ),
    )
    .unwrap();

    // The inline token authenticates.
    let resp = post_call(
        r.addr,
        Some("agent-token-123"),
        r#"{"method":"ping","params":{}}"#,
    );
    assert_eq!(status_of(&resp), 200, "{resp}");

    // The token_env token (the env var's value) authenticates.
    let resp = post_call(
        r.addr,
        Some("viewer-token-456"),
        r#"{"method":"ping","params":{}}"#,
    );
    assert_eq!(status_of(&resp), 200, "{resp}");

    // The legacy token still works.
    let resp = post_call(r.addr, Some(TOKEN), r#"{"method":"ping","params":{}}"#);
    assert_eq!(status_of(&resp), 200, "{resp}");

    // An unknown token: a uniform 401 with no Server: header.
    let resp = post_call(
        r.addr,
        Some("no-such-token"),
        r#"{"method":"ping","params":{}}"#,
    );
    assert_eq!(status_of(&resp), 401, "{resp}");
    assert_eq!(body_of(&resp)["error"], "unauthorized");
    assert_eq!(header_of(&resp, "server"), "", "{resp}");
    std::env::remove_var(VAR);
}

/// Each role may call only its methods: viewer and agent are refused 403
/// on an operator method, operator may open tickets, super-admin may set
/// config (dry-run: validated without writing), and operator is refused
/// on that admin action.
#[test]
fn each_role_may_call_only_its_methods() {
    const VAR: &str = "FABRICATE_TEST_REMOTE_ROLES_TOK";
    let r = Rig::new();
    std::env::set_var(VAR, "operator-token-789");
    let cfg_path = r.dir().join("a").join("fabricate.toml");
    let cfg_text = std::fs::read_to_string(&cfg_path).unwrap();
    std::fs::write(
        &cfg_path,
        format!(
            "{cfg_text}\n\
             [remote]\n\
             \n\
             [[remote.principals]]\n\
             name = \"viewer-role\"\n\
             token = \"viewer-role-tok\"\n\
             role = \"viewer\"\n\
             \n\
             [[remote.principals]]\n\
             name = \"agent-role\"\n\
             token = \"agent-role-tok\"\n\
             role = \"agent\"\n\
             \n\
             [[remote.principals]]\n\
             name = \"operator-role\"\n\
             token_env = \"{VAR}\"\n\
             role = \"operator\"\n\
             \n\
             [[remote.principals]]\n\
             name = \"root-role\"\n\
             token = \"superadmin-role-tok\"\n\
             role = \"super-admin\"\n"
        ),
    )
    .unwrap();

    // viewer: read-only; open_ticket is an operator method.
    let resp = post_call(
        r.addr,
        Some("viewer-role-tok"),
        r#"{"method":"ping","params":{}}"#,
    );
    assert_eq!(status_of(&resp), 200, "{resp}");
    let resp = post_call(
        r.addr,
        Some("viewer-role-tok"),
        r#"{"method":"open_ticket","params":{"project":"a","ticket":"t1"}}"#,
    );
    assert_eq!(status_of(&resp), 403, "{resp}");
    assert_eq!(body_of(&resp)["error"], "forbidden");

    // agent: read-only plus worker actions; no operator methods.
    let resp = post_call(
        r.addr,
        Some("agent-role-tok"),
        r#"{"method":"ping","params":{}}"#,
    );
    assert_eq!(status_of(&resp), 200, "{resp}");
    let resp = post_call(
        r.addr,
        Some("agent-role-tok"),
        r#"{"method":"open_ticket","params":{"project":"a","ticket":"t1"}}"#,
    );
    assert_eq!(status_of(&resp), 403, "{resp}");
    assert_eq!(body_of(&resp)["error"], "forbidden");

    // operator: control mutations on allowed projects.
    let resp = post_call(
        r.addr,
        Some("operator-token-789"),
        r#"{"method":"open_ticket","params":{"project":"a","ticket":"t1"}}"#,
    );
    assert_eq!(status_of(&resp), 200, "{resp}");

    // super-admin: admin actions (dry-run: validated without writing).
    let resp = post_call(
        r.addr,
        Some("superadmin-role-tok"),
        r#"{"method":"set_config","params":{"project":"a","key":"factory.name","value":"root","dry_run":true}}"#,
    );
    assert_eq!(status_of(&resp), 200, "{resp}");

    // operator may not call an admin action.
    let resp = post_call(
        r.addr,
        Some("operator-token-789"),
        r#"{"method":"set_config","params":{"project":"a","key":"factory.name","value":"root","dry_run":true}}"#,
    );
    assert_eq!(status_of(&resp), 403, "{resp}");
    assert_eq!(body_of(&resp)["error"], "forbidden");

    // The legacy token is a super-admin with all projects.
    let resp = post_call(
        r.addr,
        Some(TOKEN),
        r#"{"method":"list_projects","params":{}}"#,
    );
    assert_eq!(status_of(&resp), 200, "{resp}");
    std::env::remove_var(VAR);
}

/// A scoped principal outside its projects is refused 403 with a uniform
/// body that does not reveal whether the project exists: an existing but
/// forbidden project, an unknown project and `*` all get the same answer
/// on a call and on the stream.
#[test]
fn a_scoped_principal_outside_its_projects_is_403() {
    let r = Rig::new();
    // A second registered project, so "b" exists but is not in the scope.
    let b = project(r.dir(), "b");
    projects::add_project(&r.registry, "b", &b, false).unwrap();
    let cfg_path = r.dir().join("a").join("fabricate.toml");
    let cfg_text = std::fs::read_to_string(&cfg_path).unwrap();
    std::fs::write(
        &cfg_path,
        format!(
            "{cfg_text}\n\
             [remote]\n\
             \n\
             [[remote.principals]]\n\
             id = \"scoped-1\"\n\
             token = \"scoped-token-111\"\n\
             role = \"operator\"\n\
             projects = [\"a\"]\n"
        ),
    )
    .unwrap();

    // A call for an existing but forbidden project: 403 forbidden.
    let resp = post_call(
        r.addr,
        Some("scoped-token-111"),
        r#"{"method":"open_ticket","params":{"project":"b","ticket":"t1"}}"#,
    );
    assert_eq!(status_of(&resp), 403, "{resp}");
    assert_eq!(body_of(&resp)["error"], "forbidden");
    let body_b = body_text(&resp);

    // A call for a project that does not exist: the same status and
    // byte-identical body (no existence leak).
    let resp = post_call(
        r.addr,
        Some("scoped-token-111"),
        r#"{"method":"open_ticket","params":{"project":"nope","ticket":"t1"}}"#,
    );
    assert_eq!(status_of(&resp), 403, "{resp}");
    assert_eq!(body_text(&resp), body_b, "no existence leak");

    // A call for its own project: 200.
    let resp = post_call(
        r.addr,
        Some("scoped-token-111"),
        r#"{"method":"open_ticket","params":{"project":"a","ticket":"t1"}}"#,
    );
    assert_eq!(status_of(&resp), 200, "{resp}");

    // The stream: the same uniform 403 for a forbidden project...
    let resp = raw_request(
        r.addr,
        "GET /api/v1/events/stream?project=b HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer scoped-token-111\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(status_of(&resp), 403, "{resp}");
    assert_eq!(body_of(&resp)["error"], "forbidden");
    let stream_b = body_text(&resp);

    // ...an unknown project (the same byte-identical body)...
    let resp = raw_request(
        r.addr,
        "GET /api/v1/events/stream?project=nope HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer scoped-token-111\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(status_of(&resp), 403, "{resp}");
    assert_eq!(body_text(&resp), stream_b, "no existence leak");

    // ...and `*`.
    let resp = raw_request(
        r.addr,
        "GET /api/v1/events/stream?project=* HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer scoped-token-111\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(status_of(&resp), 403, "{resp}");
    assert_eq!(body_of(&resp)["error"], "forbidden");
}

/// The fail-closed bind check: a non-loopback bind is refused unless
/// auth is configured; loopback (IPv4, localhost, bracketed IPv6) is
/// always allowed.
#[test]
fn check_bind_refuses_non_loopback_without_auth() {
    assert!(remote_api::check_bind("127.0.0.1:8080", false).is_ok());
    assert!(remote_api::check_bind("localhost:8080", false).is_ok());
    assert!(remote_api::check_bind("[::1]:8080", false).is_ok());
    assert!(remote_api::check_bind("0.0.0.0:8080", false).is_err());
    assert!(remote_api::check_bind("192.168.1.5:8080", false).is_err());
    assert!(remote_api::check_bind("0.0.0.0:8080", true).is_ok());
}

/// Per-client-IP auth-failure rate limiting: five failed authentications
/// in a window are answered 401, the sixth 429.
#[test]
fn repeated_auth_failures_are_rate_limited_with_429() {
    let r = Rig::new();
    for _ in 0..5 {
        let resp = post_call(
            r.addr,
            Some("wrong-rl-token"),
            r#"{"method":"ping","params":{}}"#,
        );
        assert_eq!(status_of(&resp), 401, "{resp}");
    }
    let resp = post_call(
        r.addr,
        Some("wrong-rl-token"),
        r#"{"method":"ping","params":{}}"#,
    );
    assert_eq!(status_of(&resp), 429, "{resp}");
    assert_eq!(body_of(&resp)["error"], "too many requests");
}

/// Auth failures, denials and mutating calls are audit-logged as JSONL
/// lines beside the registry, scrubbed of secrets, and never carrying a
/// token.
#[test]
fn auth_failures_and_denials_are_audit_logged_without_tokens() {
    let r = Rig::new();
    let audit_path = r.dir().join("remote-audit.jsonl");

    // An auth failure.
    let resp = post_call(
        r.addr,
        Some("wrong-audit-token"),
        r#"{"method":"ping","params":{}}"#,
    );
    assert_eq!(status_of(&resp), 401, "{resp}");

    // A denial: a viewer may not open tickets.
    let cfg_path = r.dir().join("a").join("fabricate.toml");
    let cfg_text = std::fs::read_to_string(&cfg_path).unwrap();
    std::fs::write(
        &cfg_path,
        format!(
            "{cfg_text}\n\
             [remote]\n\
             \n\
             [[remote.principals]]\n\
             name = \"audit-viewer\"\n\
             token = \"audit-viewer-token\"\n\
             role = \"viewer\"\n"
        ),
    )
    .unwrap();
    let resp = post_call(
        r.addr,
        Some("audit-viewer-token"),
        r#"{"method":"open_ticket","params":{"project":"a","ticket":"t1"}}"#,
    );
    assert_eq!(status_of(&resp), 403, "{resp}");

    // A mutating call.
    let resp = post_call(
        r.addr,
        Some(TOKEN),
        r#"{"method":"open_ticket","params":{"project":"a","ticket":"t2"}}"#,
    );
    assert_eq!(status_of(&resp), 200, "{resp}");

    // The audit log has at least one line per kind, and no token.
    let text = std::fs::read_to_string(&audit_path).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert!(
        lines.len() >= 3,
        "expected at least three audit lines: {text}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.contains("\"kind\":\"auth_failure\"")),
        "no auth_failure line: {text}"
    );
    assert!(
        lines.iter().any(|l| l.contains("\"kind\":\"denied\"")),
        "no denied line: {text}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.contains("\"kind\":\"mutating_call\"")),
        "no mutating_call line: {text}"
    );
    for tok in ["wrong-audit-token", "audit-viewer-token", TOKEN] {
        assert!(!text.contains(tok), "the audit log carries a token: {text}");
    }
}

/// The legacy single token keeps full super-admin access with all
/// projects (regression guard).
#[test]
fn the_legacy_token_still_authenticates_as_super_admin() {
    let r = Rig::new();
    let resp = post_call(
        r.addr,
        Some(TOKEN),
        r#"{"method":"list_projects","params":{}}"#,
    );
    assert_eq!(status_of(&resp), 200, "{resp}");
    let resp = post_call(
        r.addr,
        Some(TOKEN),
        r#"{"method":"open_ticket","params":{"project":"a","ticket":"t1"}}"#,
    );
    assert_eq!(status_of(&resp), 200, "{resp}");
}

/// A `[remote]` section with a valid role loads; an unknown role is a
/// config error.
#[test]
fn a_remote_config_with_an_unknown_role_is_an_error() {
    let base = "[factory]\nname = \"a\"\nstate_root = \"state\"\n";
    let valid = format!(
        "{base}\n\
         [remote]\n\
         \n\
         [[remote.principals]]\n\
         name = \"x\"\n\
         token = \"t\"\n\
         role = \"viewer\"\n"
    );
    let cfg = Config::from_toml_str(&valid).expect("a valid role loads");
    assert_eq!(cfg.remote.principals.len(), 1);

    let bogus = format!(
        "{base}\n\
         [remote]\n\
         \n\
         [[remote.principals]]\n\
         name = \"x\"\n\
         token = \"t\"\n\
         role = \"bogus\"\n"
    );
    assert!(
        Config::from_toml_str(&bogus).is_err(),
        "an unknown role is a config error"
    );
}

/// A config without a `[remote]` section loads as before, with an empty
/// principal list.
#[test]
fn a_config_without_a_remote_section_still_loads() {
    let cfg = Config::from_toml_str("[factory]\nname = \"a\"\nstate_root = \"state\"\n").unwrap();
    assert!(cfg.remote.principals.is_empty());
}

/// GH-147 review: the documented `[remote]` server table
/// (docs/plans/v0.3-land-and-qa.md) loads: `bind`, `sse_enabled`,
/// `max_stream_clients`, `healthz_enabled` and `metrics_enabled` are
/// accepted and stored beside `principals`; a truly unknown key is
/// still rejected.
#[test]
fn a_remote_section_with_the_documented_server_keys_loads() {
    let cfg = Config::from_toml_str(
        "[factory]\nname = \"a\"\nstate_root = \"state\"\n\n\
         [remote]\n\
         bind = \"127.0.0.1:7420\"\n\
         sse_enabled = true\n\
         max_stream_clients = 32\n\
         healthz_enabled = true\n\
         metrics_enabled = false\n",
    )
    .expect("the documented [remote] keys load");
    assert_eq!(cfg.remote.bind.as_deref(), Some("127.0.0.1:7420"));
    assert_eq!(cfg.remote.sse_enabled, Some(true));
    assert_eq!(cfg.remote.max_stream_clients, Some(32));
    assert_eq!(cfg.remote.healthz_enabled, Some(true));
    assert_eq!(cfg.remote.metrics_enabled, Some(false));
    assert!(cfg.remote.principals.is_empty());

    // A truly unknown key is still rejected.
    let bogus = "[factory]\nname = \"a\"\nstate_root = \"state\"\n\n[remote]\nnope = 1\n";
    assert!(
        Config::from_toml_str(bogus).is_err(),
        "a truly unknown key stays a config error"
    );
}

/// GH-147 review: a principal scoped to "a" cannot reach the selected
/// project "b" by omitting the project: a call with `params.project`
/// omitted, the stream without `?project=` and both feeds (which serve
/// the selected project) are all refused with the same uniform 403
/// body, while the scoped project stays reachable and `list_projects`
/// lists only the scoped projects. Unscoped principals and the legacy
/// token keep today's behaviour.
#[test]
fn a_scoped_principal_cannot_reach_the_selected_project_by_omitting_it() {
    let broadcaster = Arc::new(remote_api::EventBroadcaster::new());
    let r = Rig::with_broadcaster(broadcaster.clone());
    // Register "b" and select it: "a" is the only project in the
    // principal's scope, "b" the selected one.
    let b = project(r.dir(), "b");
    projects::add_project(&r.registry, "b", &b, false).unwrap();
    projects::use_project(&r.registry, "b", false).unwrap();
    let cfg_path = r.dir().join("a").join("fabricate.toml");
    let cfg_text = std::fs::read_to_string(&cfg_path).unwrap();
    std::fs::write(
        &cfg_path,
        format!(
            "{cfg_text}\n\
             [remote]\n\
             \n\
             [[remote.principals]]\n\
             id = \"scoped-sel\"\n\
             token = \"scoped-sel-token\"\n\
             role = \"operator\"\n\
             projects = [\"a\"]\n\
             \n\
             [[remote.principals]]\n\
             id = \"scoped-both\"\n\
             token = \"scoped-both-token\"\n\
             role = \"viewer\"\n\
             projects = [\"a\", \"b\"]\n"
        ),
    )
    .unwrap();

    // A call with `params.project` omitted resolves the selected
    // project "b": a uniform 403.
    let resp = post_call(
        r.addr,
        Some("scoped-sel-token"),
        r#"{"method":"project_status","params":{}}"#,
    );
    assert_eq!(status_of(&resp), 403, "{resp}");
    assert_eq!(body_of(&resp)["error"], "forbidden");
    let forbidden = body_text(&resp);

    // A mutating call with the project omitted is refused too, and
    // writes nothing to "b"'s inbox.
    let resp = post_call(
        r.addr,
        Some("scoped-sel-token"),
        r#"{"method":"open_ticket","params":{"ticket":"t1"}}"#,
    );
    assert_eq!(status_of(&resp), 403, "{resp}");
    assert_eq!(body_text(&resp), forbidden, "the uniform 403 body");
    let events = Inbox::attach(&r.dir().join("b").join("state"))
        .history()
        .unwrap();
    let opened: Vec<_> = events
        .iter()
        .filter(|e| e.kind == "ticket.opened")
        .collect();
    assert!(
        opened.is_empty(),
        "no ticket may be opened in b: {events:?}"
    );

    // The stream without `?project=` streams the selected project: the
    // same uniform 403.
    let resp = raw_request_bounded(
        r.addr,
        "GET /api/v1/events/stream HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer scoped-sel-token\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(status_of(&resp), 403, "{resp}");
    assert_eq!(body_text(&resp), forbidden, "the uniform 403 body");

    // Both feeds serve the selected project: the same uniform 403.
    for path in ["/api/v1/feed.atom", "/api/v1/notifications"] {
        let resp = get_request(r.addr, path, Some("scoped-sel-token"));
        assert_eq!(status_of(&resp), 403, "{resp}");
        assert_eq!(body_text(&resp), forbidden, "the uniform 403 body");
    }

    // The refusals are audit-logged as denied/scope.
    let audit = std::fs::read_to_string(r.dir().join("remote-audit.jsonl")).unwrap();
    assert!(
        audit.contains("\"kind\":\"denied\"") && audit.contains("\"reason\":\"scope\""),
        "no denied/scope audit line: {audit}"
    );

    // The scoped project stays reachable: the named call and the named
    // stream.
    let resp = post_call(
        r.addr,
        Some("scoped-sel-token"),
        r#"{"method":"project_status","params":{"project":"a"}}"#,
    );
    assert_eq!(status_of(&resp), 200, "{resp}");
    assert_eq!(body_of(&resp)["project"], "a");
    let (head, reader) = open_stream(
        r.addr,
        "GET /api/v1/events/stream?project=a HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer scoped-sel-token\r\n\r\n",
    );
    assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
    drop(reader);

    // A scope that covers the selected project may stream without
    // `?project=`.
    let (head, reader) = open_stream(
        r.addr,
        "GET /api/v1/events/stream HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer scoped-both-token\r\n\r\n",
    );
    assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
    drop(reader);

    // list_projects lists only the scoped projects, and reveals
    // nothing about "b" — not even as the selected one.
    let resp = post_call(
        r.addr,
        Some("scoped-sel-token"),
        r#"{"method":"list_projects","params":{}}"#,
    );
    assert_eq!(status_of(&resp), 200, "{resp}");
    let v = body_of(&resp);
    let listed = v["projects"].as_array().expect("a projects array");
    let names: Vec<&str> = listed.iter().filter_map(|p| p["name"].as_str()).collect();
    assert_eq!(names, vec!["a"], "{v}");
    assert_eq!(v["counts"]["total"], 1, "{v}");
    assert!(
        v["selected"].is_null(),
        "the selected b must not be revealed: {v}"
    );

    // The legacy token keeps today's behaviour: every project, and the
    // omitted project resolves the selected one.
    let resp = post_call(
        r.addr,
        Some(TOKEN),
        r#"{"method":"list_projects","params":{}}"#,
    );
    assert_eq!(status_of(&resp), 200, "{resp}");
    let v = body_of(&resp);
    let listed = v["projects"].as_array().expect("a projects array");
    assert_eq!(listed.len(), 2, "{v}");
    let resp = post_call(
        r.addr,
        Some(TOKEN),
        r#"{"method":"project_status","params":{}}"#,
    );
    assert_eq!(status_of(&resp), 200, "{resp}");
    assert_eq!(body_of(&resp)["project"], "b");

    broadcaster.close();
}

/// GH-147 review: with no project selected, the stream without
/// `?project=` streams every registered project, so a scoped principal
/// is refused 403 when any registered project is outside its scope —
/// and allowed when its scope covers every registered project.
#[test]
fn a_scoped_principal_stream_without_a_selection_covers_every_registered_project() {
    let broadcaster = Arc::new(remote_api::EventBroadcaster::new());
    let r = Rig::with_broadcaster(broadcaster.clone());
    // Register "b", select it, then remove it: "a" stays registered
    // and nothing is selected.
    let b = project(r.dir(), "b");
    projects::add_project(&r.registry, "b", &b, false).unwrap();
    projects::use_project(&r.registry, "b", false).unwrap();
    projects::remove_project(&r.registry, "b", false).unwrap();
    let cfg_path = r.dir().join("a").join("fabricate.toml");
    let cfg_text = std::fs::read_to_string(&cfg_path).unwrap();
    std::fs::write(
        &cfg_path,
        format!(
            "{cfg_text}\n\
             [remote]\n\
             \n\
             [[remote.principals]]\n\
             id = \"scoped-all\"\n\
             token = \"scoped-all-token\"\n\
             role = \"viewer\"\n\
             projects = [\"a\"]\n\
             \n\
             [[remote.principals]]\n\
             id = \"scoped-none\"\n\
             token = \"scoped-none-token\"\n\
             role = \"viewer\"\n\
             projects = [\"c\"]\n"
        ),
    )
    .unwrap();

    // The scope covers every registered project: the stream without
    // `?project=` is allowed.
    let (head, reader) = open_stream(
        r.addr,
        "GET /api/v1/events/stream HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer scoped-all-token\r\n\r\n",
    );
    assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
    drop(reader);

    // The scope names no registered project: the registered "a" is
    // outside it, so the stream is refused with the uniform 403.
    let resp = raw_request_bounded(
        r.addr,
        "GET /api/v1/events/stream HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer scoped-none-token\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(status_of(&resp), 403, "{resp}");
    assert_eq!(body_of(&resp)["error"], "forbidden");

    broadcaster.close();
}

/// The acceptance test (GH-149, specs/health-observability.md):
/// `GET /healthz` and `GET /metrics` serve the selected project's state
/// behind the same bearer check as the feeds: `/healthz` answers 200
/// with scrubbed JSON (daemon `ok` and `version`, `system` with
/// cpu/ram/disk, `runners`, and the recent error-class inbox events),
/// `/metrics` answers 200 with the Prometheus text exposition (`# HELP`
/// and `# TYPE` lines, `fabricate_up 1`), neither body carries the
/// project's `[secrets]` value, and both answer 401 without a token.
#[test]
fn healthz_and_metrics_serve_scrubbed_state() {
    let r = Rig::new();
    let dir = r.dir();

    // A `[secrets]` entry in the selected project's config, backed by a
    // secret file: the server re-reads the config per request, so the
    // rewrite is picked up without a restart.
    let secret = "s3cr3t-health-value";
    let secret_file = dir.join("health-secret.txt");
    std::fs::write(&secret_file, format!("{secret}\n")).unwrap();
    let cfg_path = dir.join("a").join("fabricate.toml");
    let cfg_text = std::fs::read_to_string(&cfg_path).unwrap();
    std::fs::write(
        &cfg_path,
        format!(
            "{cfg_text}\n[secrets.health_secret]\nfile = \"{sec}\"\n",
            sec = secret_file.display()
        ),
    )
    .unwrap();

    // Seed the selected project's inbox: one error-class event whose
    // payload carries the raw secret, and one non-error event.
    let state_root = dir.join("a").join("state");
    let inbox = Inbox::open(&state_root).unwrap();
    inbox
        .emit(
            &Event::new(
                "deploy.failed",
                "deploy",
                json!({
                    "ticket": "GH-149",
                    "reason": format!("boom: token={secret} deploy-failed-marker"),
                }),
            )
            .unwrap(),
        )
        .unwrap();
    inbox
        .emit(&Event::new("spec.saved", "cli", json!({ "n": 1 })).unwrap())
        .unwrap();

    // GET /healthz: 200 scrubbed JSON.
    let resp = get_request(r.addr, "/healthz", Some(TOKEN));
    assert_eq!(status_of(&resp), 200, "{resp}");
    assert_eq!(
        header_of(&resp, "content-type"),
        "application/json",
        "{resp}"
    );
    let v = body_of(&resp);
    assert_eq!(v["ok"], true, "{v}");
    assert!(v["version"].is_string(), "{v}");
    let system = &v["system"];
    assert!(system.is_object(), "{v}");
    assert!(system["cpu"].is_object(), "{v}");
    assert!(system["ram"].is_object(), "{v}");
    assert!(system["disk"].is_object(), "{v}");
    assert!(v["runners"].is_array(), "{v}");
    let recent = v["recent_errors"]
        .as_array()
        .expect("a recent_errors array");
    assert!(!recent.is_empty(), "the seeded error event: {v}");
    let health = body_text(&resp);
    assert!(
        health.contains("deploy-failed-marker"),
        "the seeded error-class event is reported:\n{health}"
    );
    assert!(
        !health.contains("spec.saved"),
        "a non-error event is not a recent error:\n{health}"
    );
    assert!(
        health.contains("[redacted]"),
        "the secret is scrubbed:\n{health}"
    );
    assert!(
        !health.contains(secret),
        "the healthz body carries the raw secret:\n{health}"
    );

    // GET /metrics: 200 Prometheus text exposition.
    let resp = get_request(r.addr, "/metrics", Some(TOKEN));
    assert_eq!(status_of(&resp), 200, "{resp}");
    assert!(
        header_of(&resp, "content-type").starts_with("text/plain"),
        "a text content type: {resp}"
    );
    let metrics = body_text(&resp);
    assert!(metrics.contains("# HELP"), "{metrics}");
    assert!(metrics.contains("# TYPE"), "{metrics}");
    assert!(metrics.contains("fabricate_up 1"), "{metrics}");
    assert!(
        !metrics.contains(secret),
        "the metrics body carries the raw secret:\n{metrics}"
    );

    // Both endpoints sit behind the same bearer check: no token is 401.
    for path in ["/healthz", "/metrics"] {
        let resp = get_request(r.addr, path, None);
        assert_eq!(status_of(&resp), 401, "{resp}");
        assert_eq!(body_of(&resp)["error"], "unauthorized");
    }
}

/// The `/metrics` factory telemetry derives only from recorded state
/// (GH-149, specs/health-observability.md): the per-lane cycle times
/// carry the lane labels with the seeded claimed-to-finished durations,
/// the grill counters count the `plan.revise` and `plan.escalated`
/// rounds as rejected and the `plan.approved` rounds as approved with
/// the rejection rate over the decided rounds, the deploy counters
/// count the `deploy.done` and `deploy.failed` events and the rollbacks
/// count the merge-train deploy records' non-null `rollback_exit`, and
/// the advisories series classifies the QA records' deps findings by
/// keyword severity.
#[test]
fn metrics_expose_factory_telemetry_from_seeded_events() {
    let r = Rig::new();
    let dir = r.dir();
    let state_root = dir.join("a").join("state");
    let inbox = Inbox::open(&state_root).unwrap();

    // One claimed-to-finished job per lane, with fixed stamps: the code
    // lane cycles 1000 ms, the ci lane 2000 ms. The ids sort the claim
    // before its finish on every lane.
    let seeded = |id: &str, kind: &str, at_ms: u64, payload: Value| {
        inbox
            .emit(&Event {
                id: id.to_owned(),
                kind: kind.to_owned(),
                source: "test".to_owned(),
                payload,
                emitted_at_ms: at_ms,
            })
            .unwrap()
    };
    seeded(
        "ci-claim",
        "job.claimed",
        1_000,
        json!({ "lane": "ci", "event_id": "job-2", "slot": 0 }),
    );
    seeded(
        "ci-finish",
        "job.finished",
        3_000,
        json!({ "lane": "ci", "event_id": "job-2", "status": "ok" }),
    );
    seeded(
        "code-claim",
        "job.claimed",
        1_000,
        json!({ "lane": "code", "event_id": "job-1", "slot": 0 }),
    );
    seeded(
        "code-finish",
        "job.finished",
        2_000,
        json!({ "lane": "code", "event_id": "job-1", "status": "ok" }),
    );
    // The grill rounds: one approval, one revise, one escalation.
    seeded(
        "plan-approved",
        "plan.approved",
        4_000,
        json!({ "ticket": "GH-149" }),
    );
    seeded(
        "plan-revise",
        "plan.revise",
        4_001,
        json!({ "ticket": "GH-149" }),
    );
    seeded(
        "plan-escalated",
        "plan.escalated",
        4_002,
        json!({ "ticket": "GH-149" }),
    );
    // The deploy outcomes.
    seeded(
        "deploy-done",
        "deploy.done",
        4_003,
        json!({ "ticket": "GH-149" }),
    );
    seeded(
        "deploy-failed",
        "deploy.failed",
        4_004,
        json!({ "ticket": "GH-149" }),
    );

    // One merge-train deploy record whose target ran a rollback.
    let deploy_dir = state_root.join("state").join("merge-train").join("deploy");
    std::fs::create_dir_all(&deploy_dir).unwrap();
    let record = json!({
        "ticket": "GH-149",
        "number": 1,
        "commit": null,
        "ok": false,
        "exit_code": 1,
        "timed_out": false,
        "output": "the deploy failed",
        "targets": [{ "name": "prod", "ok": false, "reason": "boom", "rollback_exit": 0 }],
        "promotion_waiting": null,
    });
    std::fs::write(
        deploy_dir.join("1.json"),
        serde_json::to_string(&record).unwrap(),
    )
    .unwrap();

    // One QA record with the mixed-severity deps findings.
    let qa_dir = state_root.join("state").join("qa");
    std::fs::create_dir_all(&qa_dir).unwrap();
    let rec = QaRecord {
        request_id: "qa-000001".to_owned(),
        state: QaState::Passed,
        request: QaRequest {
            mode: QaMode::Land,
            r#ref: Some("metrics-seed".to_owned()),
            patch: None,
            jobs: vec!["ci".to_owned(), "deps".to_owned()],
            targets: vec![],
            project: "a".to_owned(),
        },
        slot: None,
        shared_with: None,
        verdict: Some("pass".to_owned()),
        commit: Some("ccc333".to_owned()),
        checks: None,
        excerpt: None,
        failures: None,
        impact: None,
        deps: Some(vec![
            QaDepsFinding {
                status: "finding".to_owned(),
                message: Some("RUSTSEC-2024-0001 critical: untrusted input".to_owned()),
                reason: None,
            },
            QaDepsFinding {
                status: "finding".to_owned(),
                message: Some("RUSTSEC-2024-0002 high: path traversal".to_owned()),
                reason: None,
            },
            QaDepsFinding {
                status: "finding".to_owned(),
                message: Some("RUSTSEC-2024-0003 medium: denial of service".to_owned()),
                reason: None,
            },
            QaDepsFinding {
                status: "finding".to_owned(),
                message: Some("RUSTSEC-2024-0004: unclassified advisory".to_owned()),
                reason: None,
            },
        ]),
        fuzz: None,
        repro_tests: None,
        testgen: None,
        eval: None,
        browser: None,
        grinder: None,
    };
    std::fs::write(
        qa_dir.join("qa-000001.json"),
        serde_json::to_string(&rec).unwrap(),
    )
    .unwrap();

    let resp = get_request(r.addr, "/metrics", Some(TOKEN));
    assert_eq!(status_of(&resp), 200, "{resp}");
    let metrics = body_text(&resp);

    // The per-lane cycle times carry the lane labels with the seeded
    // durations.
    for line in [
        "fabricate_lane_cycle_time_ms{lane=\"ci\",stat=\"count\"} 1",
        "fabricate_lane_cycle_time_ms{lane=\"ci\",stat=\"total_ms\"} 2000",
        "fabricate_lane_cycle_time_ms{lane=\"ci\",stat=\"min_ms\"} 2000",
        "fabricate_lane_cycle_time_ms{lane=\"ci\",stat=\"max_ms\"} 2000",
        "fabricate_lane_cycle_time_ms{lane=\"ci\",stat=\"mean_ms\"} 2000",
        "fabricate_lane_cycle_time_ms{lane=\"code\",stat=\"count\"} 1",
        "fabricate_lane_cycle_time_ms{lane=\"code\",stat=\"total_ms\"} 1000",
        "fabricate_lane_cycle_time_ms{lane=\"code\",stat=\"min_ms\"} 1000",
        "fabricate_lane_cycle_time_ms{lane=\"code\",stat=\"max_ms\"} 1000",
        "fabricate_lane_cycle_time_ms{lane=\"code\",stat=\"mean_ms\"} 1000",
    ] {
        assert!(metrics.contains(line), "missing {line}:\n{metrics}");
    }

    // The grill rounds: the revise and the escalation are rejected, the
    // approval approved, the rate 2/3 over the decided rounds.
    assert!(
        metrics.contains("fabricate_grill_rounds_total{result=\"rejected\"} 2"),
        "{metrics}"
    );
    assert!(
        metrics.contains("fabricate_grill_rounds_total{result=\"approved\"} 1"),
        "{metrics}"
    );
    let rate_line = metrics
        .lines()
        .find(|l| l.starts_with("fabricate_grill_rejection_rate "))
        .expect("the rejection rate line");
    let rate: f64 = rate_line
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    assert!(
        (rate - 2.0 / 3.0).abs() < 1e-9,
        "the rejection rate over the decided rounds: {rate}"
    );

    // The deploy outcomes and the rollback.
    assert!(
        metrics.contains("fabricate_deploys_total{result=\"pass\"} 1"),
        "{metrics}"
    );
    assert!(
        metrics.contains("fabricate_deploys_total{result=\"fail\"} 1"),
        "{metrics}"
    );
    assert!(metrics.contains("fabricate_rollbacks_total 1"), "{metrics}");

    // The advisories by severity, keyword-classified.
    for line in [
        "fabricate_advisories_total{severity=\"critical\"} 1",
        "fabricate_advisories_total{severity=\"high\"} 1",
        "fabricate_advisories_total{severity=\"medium\"} 1",
        "fabricate_advisories_total{severity=\"unknown\"} 1",
    ] {
        assert!(metrics.contains(line), "missing {line}:\n{metrics}");
    }
}

/// The remaining `/metrics` factory series derive from recorded state
/// (GH-149, specs/health-observability.md): the grinder baseline latency
/// and RSS from `grinder-baseline.json`, the latest `ran` grinder run's
/// bench regressions and hotspot count, the grinder security findings
/// folded into the advisories series, the flake rate over the QA records'
/// failure packets, the open tickets by stage, and the `/land` verdicts
/// from the `land.passed` and `land.failed` events. Missing or malformed
/// sources never fail the scrape.
#[test]
fn metrics_expose_grinder_flake_open_tickets_and_land_series() {
    let r = Rig::new();
    let dir = r.dir();
    let state_root = dir.join("a").join("state");
    let inbox = Inbox::open(&state_root).unwrap();

    let seeded = |id: &str, kind: &str, at_ms: u64, payload: Value| {
        inbox
            .emit(&Event {
                id: id.to_owned(),
                kind: kind.to_owned(),
                source: "test".to_owned(),
                payload,
                emitted_at_ms: at_ms,
            })
            .unwrap()
    };
    // The /land verdicts: two passed, one failed.
    seeded(
        "land-passed-1",
        "land.passed",
        5_000,
        json!({ "request_id": "qa-000010" }),
    );
    seeded(
        "land-passed-2",
        "land.passed",
        5_001,
        json!({ "request_id": "qa-000011" }),
    );
    seeded(
        "land-failed-1",
        "land.failed",
        5_002,
        json!({ "request_id": "qa-000012" }),
    );

    // The grinder baseline.
    let qa_dir = state_root.join("state").join("qa");
    std::fs::create_dir_all(&qa_dir).unwrap();
    std::fs::write(
        qa_dir.join("grinder-baseline.json"),
        r#"{"p50_latency_ms":100.0,"p95_latency_ms":200.0,"p99_latency_ms":300.0,"peak_rss_kb":5000.0,"cpu_pct":42.0}"#,
    )
    .unwrap();

    // The latest QA record whose grinder status is "ran": one bench
    // regression, three hotspots, one critical security finding, and
    // three failure packets (two flaky) for the flake rate.
    let rec = QaRecord {
        request_id: "qa-000010".to_owned(),
        state: QaState::Passed,
        request: QaRequest {
            mode: QaMode::Land,
            r#ref: Some("grinder-seed".to_owned()),
            patch: None,
            jobs: vec!["grinder".to_owned()],
            targets: vec![],
            project: "a".to_owned(),
        },
        slot: None,
        shared_with: None,
        verdict: Some("pass".to_owned()),
        commit: Some("ddd444".to_owned()),
        checks: None,
        excerpt: None,
        failures: Some(vec![
            QaFailure {
                file: Some("a.rs".to_owned()),
                line: Some(1),
                test: Some("t1".to_owned()),
                kind: "test".to_owned(),
                repro_cmd: vec![],
                new_vs_main: false,
                flaky: true,
            },
            QaFailure {
                file: Some("b.rs".to_owned()),
                line: Some(2),
                test: Some("t2".to_owned()),
                kind: "test".to_owned(),
                repro_cmd: vec![],
                new_vs_main: true,
                flaky: false,
            },
            QaFailure {
                file: None,
                line: None,
                test: None,
                kind: "check".to_owned(),
                repro_cmd: vec![],
                new_vs_main: false,
                flaky: true,
            },
        ]),
        impact: None,
        deps: None,
        fuzz: None,
        repro_tests: None,
        testgen: None,
        eval: None,
        browser: None,
        grinder: Some(QaGrinderResult {
            status: "ran".to_owned(),
            coverage_pct: Some(80.0),
            hotspots: Some(vec![
                "fn_a".to_owned(),
                "fn_b".to_owned(),
                "fn_c".to_owned(),
            ]),
            deep_calls: None,
            dry_dupes: None,
            bench_regressions: Some(vec![QaGrinderBenchRegression {
                metric: "p95_latency_ms".to_owned(),
                baseline: 200.0,
                actual: 230.0,
                pct: 15.0,
            }]),
            security_findings: Some(vec![QaGrinderSecurityFinding {
                check: "headers".to_owned(),
                message: "critical: missing header".to_owned(),
            }]),
            reason: None,
        }),
    };
    std::fs::write(
        qa_dir.join("qa-000010.json"),
        serde_json::to_string(&rec).unwrap(),
    )
    .unwrap();

    // One open ticket: a ticket record plus events that name it. The
    // last event's kind prefix is the stage.
    let tickets_dir = state_root.join("state").join("tickets");
    std::fs::create_dir_all(&tickets_dir).unwrap();
    std::fs::write(
        tickets_dir.join("GH-200.json"),
        serde_json::to_string(&json!({
            "ticket": "GH-200",
            "branch": "gh-200",
            "path": "/tmp/gh-200",
            "backend": "plain",
            "reason": "test",
            "base": null,
            "event_id": "gh-200-open",
        }))
        .unwrap(),
    )
    .unwrap();
    seeded(
        "gh-200-open",
        "ticket.opened",
        6_000,
        json!({ "ticket": "GH-200" }),
    );
    seeded(
        "gh-200-plan",
        "plan.approved",
        6_001,
        json!({ "ticket": "GH-200" }),
    );

    let resp = get_request(r.addr, "/metrics", Some(TOKEN));
    assert_eq!(status_of(&resp), 200, "{resp}");
    let metrics = body_text(&resp);

    // The grinder baseline latency and RSS.
    for line in [
        "fabricate_grinder_baseline_latency_ms{metric=\"p50_latency_ms\"} 100",
        "fabricate_grinder_baseline_latency_ms{metric=\"p95_latency_ms\"} 200",
        "fabricate_grinder_baseline_latency_ms{metric=\"p99_latency_ms\"} 300",
        "fabricate_grinder_baseline_rss_kb 5000",
    ] {
        assert!(metrics.contains(line), "missing {line}:\n{metrics}");
    }

    // The latest run's regression values.
    for line in [
        "fabricate_grinder_bench{metric=\"p95_latency_ms\",stat=\"baseline\"} 200",
        "fabricate_grinder_bench{metric=\"p95_latency_ms\",stat=\"actual\"} 230",
        "fabricate_grinder_bench{metric=\"p95_latency_ms\",stat=\"pct\"} 15",
    ] {
        assert!(metrics.contains(line), "missing {line}:\n{metrics}");
    }

    // The hotspot count.
    assert!(
        metrics.contains("fabricate_grinder_hotspots 3"),
        "{metrics}"
    );

    // The grinder security finding, keyword-classified as critical, joins
    // the advisories series.
    assert!(
        metrics.contains("fabricate_advisories_total{severity=\"critical\"} 1"),
        "{metrics}"
    );

    // The flake rate: two flaky of three failure packets.
    let rate_line = metrics
        .lines()
        .find(|l| l.starts_with("fabricate_flake_rate "))
        .expect("the flake rate line");
    let rate: f64 = rate_line
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    assert!((rate - 2.0 / 3.0).abs() < 1e-9, "the flake rate: {rate}");

    // The open ticket, by stage.
    assert!(
        metrics.contains("fabricate_open_tickets{stage=\"plan\"} 1"),
        "{metrics}"
    );

    // The /land verdicts.
    assert!(
        metrics.contains("fabricate_land_verdicts_total{result=\"passed\"} 2"),
        "{metrics}"
    );
    assert!(
        metrics.contains("fabricate_land_verdicts_total{result=\"failed\"} 1"),
        "{metrics}"
    );
}

/// Every line of the `remote-telemetry.jsonl` log beside the audit log
/// parses as JSON, carries ts, endpoint and principal, and no secret
/// value (GH-149, specs/health-observability.md); a directory standing
/// in for the log file never fails the request.
#[test]
fn jsonl_telemetry_log_lines_parse_without_secrets() {
    let r = Rig::new();
    let dir = r.dir();

    // A `[secrets]` entry in the selected project's config, backed by a
    // secret file: the server re-reads the config per request, so the
    // rewrite is picked up without a restart.
    let secret = "s3cr3t-telemetry-value";
    let secret_file = dir.join("telemetry-secret.txt");
    std::fs::write(&secret_file, format!("{secret}\n")).unwrap();
    let cfg_path = dir.join("a").join("fabricate.toml");
    let cfg_text = std::fs::read_to_string(&cfg_path).unwrap();
    std::fs::write(
        &cfg_path,
        format!(
            "{cfg_text}\n[secrets.telemetry_secret]\nfile = \"{sec}\"\n",
            sec = secret_file.display()
        ),
    )
    .unwrap();

    // Recorded data that reaches the log: one claimed-to-finished job on
    // a lane whose name is the secret (2000 ms), and one approved and one
    // revised grill round. The lane name carries the secret into the
    // telemetry line, so the scrub is actually exercised.
    let state_root = dir.join("a").join("state");
    let inbox = Inbox::open(&state_root).unwrap();
    let seeded = |id: &str, kind: &str, at_ms: u64, payload: Value| {
        inbox
            .emit(&Event {
                id: id.to_owned(),
                kind: kind.to_owned(),
                source: "test".to_owned(),
                payload,
                emitted_at_ms: at_ms,
            })
            .unwrap()
    };
    seeded(
        "tel-claim",
        "job.claimed",
        1_000,
        json!({ "lane": secret, "event_id": "job-1", "slot": 0 }),
    );
    seeded(
        "tel-finish",
        "job.finished",
        3_000,
        json!({ "lane": secret, "event_id": "job-1", "status": "ok" }),
    );
    seeded(
        "tel-approved",
        "plan.approved",
        4_000,
        json!({ "ticket": "GH-1" }),
    );
    seeded(
        "tel-revise",
        "plan.revise",
        4_001,
        json!({ "ticket": "GH-1" }),
    );

    // One hit on each endpoint: one telemetry line per request.
    for path in ["/healthz", "/metrics"] {
        let resp = get_request(r.addr, path, Some(TOKEN));
        assert_eq!(status_of(&resp), 200, "{resp}");
    }

    // The log beside the registry: every line parses as JSON, carries
    // ts, endpoint and principal, the factory telemetry matching the
    // seeded events, and no secret value.
    let log_path = dir.join("remote-telemetry.jsonl");
    let log = std::fs::read_to_string(&log_path).expect("the telemetry log is written");
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(lines.len(), 2, "one line per request:\n{log}");
    for (i, line) in lines.iter().enumerate() {
        let v: Value = serde_json::from_str(line).expect("a telemetry line parses: {line}");
        assert!(v["ts"].is_u64(), "line {i} carries ts: {line}");
        assert!(
            v["endpoint"].is_string(),
            "line {i} carries the endpoint: {line}"
        );
        assert!(
            v["principal"].is_string(),
            "line {i} carries the principal: {line}"
        );
        // The per-lane cycle times: the lane name is the secret, so it is
        // redacted to "[redacted]" in the log, and the durations match the
        // seeded claimed-to-finished job.
        let lane = &v["lanes"]["[redacted]"];
        assert_eq!(lane["count"], 1, "line {i}: {line}");
        assert_eq!(lane["total_ms"], 2000, "line {i}: {line}");
        assert_eq!(lane["min_ms"], 2000, "line {i}: {line}");
        assert_eq!(lane["max_ms"], 2000, "line {i}: {line}");
        assert_eq!(lane["mean_ms"], 2000, "line {i}: {line}");
        // The grill counters and the rejection rate over the decided
        // rounds: one approved, one revised (rejected), rate 1/2.
        assert_eq!(v["grill"]["approved"], 1, "line {i}: {line}");
        assert_eq!(v["grill"]["rejected"], 1, "line {i}: {line}");
        let rate = v["grill"]["rate"].as_f64().unwrap_or(f64::NAN);
        assert!((rate - 0.5).abs() < 1e-9, "line {i} rate: {rate}");
    }
    assert!(
        !log.contains(secret),
        "the telemetry log carries the raw secret:\n{log}"
    );

    // A directory standing in for the log file: the write fails and is
    // ignored, the requests still answer 200.
    std::fs::remove_file(&log_path).unwrap();
    std::fs::create_dir(&log_path).unwrap();
    for path in ["/healthz", "/metrics"] {
        let resp = get_request(r.addr, path, Some(TOKEN));
        assert_eq!(status_of(&resp), 200, "{resp}");
    }
}

/// `healthz_enabled = false` and `metrics_enabled = false` in the
/// selected project's `[remote]` section disable both probes to the
/// uniform 404 while the rest of the API keeps serving
/// (GH-149, specs/health-observability.md).
#[test]
fn healthz_and_metrics_disabled_by_config_return_404() {
    let r = Rig::new();
    let dir = r.dir();

    let cfg_path = dir.join("a").join("fabricate.toml");
    let cfg_text = std::fs::read_to_string(&cfg_path).unwrap();
    std::fs::write(
        &cfg_path,
        format!("{cfg_text}\n[remote]\nhealthz_enabled = false\nmetrics_enabled = false\n"),
    )
    .unwrap();

    for path in ["/healthz", "/metrics"] {
        let resp = get_request(r.addr, path, Some(TOKEN));
        assert_eq!(status_of(&resp), 404, "{resp}");
        assert_eq!(body_of(&resp)["error"], "not found");
    }

    // The rest of the API keeps serving.
    let resp = post_call(r.addr, Some(TOKEN), r#"{"method":"ping","params":{}}"#);
    assert_eq!(status_of(&resp), 200, "{resp}");
    assert_eq!(body_of(&resp)["ok"], true);
}

/// The probes resolve the selected project for the scope check
/// (GH-149, specs/health-observability.md): a principal scoped to another
/// project is refused 403 on both `/healthz` and `/metrics` when the
/// selected project is outside its scope, and a principal scoped to the
/// selected project gets 200 on both.
#[test]
fn healthz_and_metrics_scoped_principal_outside_scope_returns_403() {
    let r = Rig::new();
    let dir = r.dir();

    // Register a second project so a principal can be scoped to a
    // project other than the selected one ("a" stays selected).
    let b = project(dir, "b");
    projects::add_project(&r.registry, "b", &b, false).unwrap();

    let cfg_path = dir.join("a").join("fabricate.toml");
    let cfg_text = std::fs::read_to_string(&cfg_path).unwrap();
    std::fs::write(
        &cfg_path,
        format!(
            "{cfg_text}\n\
             [remote]\n\
             \n\
             [[remote.principals]]\n\
             id = \"scoped-other\"\n\
             token = \"scoped-other-token\"\n\
             role = \"viewer\"\n\
             projects = [\"b\"]\n\
             \n\
             [[remote.principals]]\n\
             id = \"scoped-sel\"\n\
             token = \"scoped-sel-token\"\n\
             role = \"viewer\"\n\
             projects = [\"a\"]\n"
        ),
    )
    .unwrap();

    // Scoped to "b", the selected project "a" is outside the scope: a
    // uniform 403 on both probes.
    for path in ["/healthz", "/metrics"] {
        let resp = get_request(r.addr, path, Some("scoped-other-token"));
        assert_eq!(status_of(&resp), 403, "{resp}");
        assert_eq!(body_of(&resp)["error"], "forbidden");
    }

    // Scoped to the selected project "a": 200 on both probes.
    for path in ["/healthz", "/metrics"] {
        let resp = get_request(r.addr, path, Some("scoped-sel-token"));
        assert_eq!(status_of(&resp), 200, "{resp}");
    }
}

/// With no project selected, the probes serve only the system state
/// (GH-149, specs/health-observability.md): an unscoped principal gets
/// the system-only 200, and a scoped principal (whose scope is a list of
/// projects) is refused 403 on both `/healthz` and `/metrics`, because
/// there is no selected project in its scope to serve.
#[test]
fn probes_with_no_project_selected_refuse_scoped_principals() {
    let r = Rig::new();
    let dir = r.dir();

    // Register "b", select it, then remove it: "a" stays registered and
    // nothing is selected.
    let b = project(dir, "b");
    projects::add_project(&r.registry, "b", &b, false).unwrap();
    projects::use_project(&r.registry, "b", false).unwrap();
    projects::remove_project(&r.registry, "b", false).unwrap();

    let cfg_path = dir.join("a").join("fabricate.toml");
    let cfg_text = std::fs::read_to_string(&cfg_path).unwrap();
    std::fs::write(
        &cfg_path,
        format!(
            "{cfg_text}\n\
             [remote]\n\
             \n\
             [[remote.principals]]\n\
             id = \"scoped-a\"\n\
             token = \"scoped-a-token\"\n\
             role = \"viewer\"\n\
             projects = [\"a\"]\n"
        ),
    )
    .unwrap();

    // The unscoped legacy token: the system-only 200 on both probes.
    for path in ["/healthz", "/metrics"] {
        let resp = get_request(r.addr, path, Some(TOKEN));
        assert_eq!(status_of(&resp), 200, "{resp}");
    }

    // A scoped principal, with no project selected: the uniform 403 on
    // both probes.
    for path in ["/healthz", "/metrics"] {
        let resp = get_request(r.addr, path, Some("scoped-a-token"));
        assert_eq!(status_of(&resp), 403, "{resp}");
        assert_eq!(body_of(&resp)["error"], "forbidden");
    }
}
