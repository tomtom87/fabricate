//! The remote HTTP control API (s48a): one authenticated JSON-RPC
//! endpoint, `POST /api/v1/call`, served over plain HTTP/1.1. These tests
//! bind a loopback listener, run `remote_api::serve_http` on a background
//! thread against a temp registry with one project, and drive it with raw
//! HTTP requests and the built-in `call_remote` client. The `gui_api`
//! remote functions are exercised end to end against the same server.

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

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
