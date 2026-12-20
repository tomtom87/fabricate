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

use fabricate_core::{gui_api, projects, remote_api};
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
fn call_remote_refuses_https_with_a_tunnel_hint() {
    let err =
        remote_api::call_remote("https://remote.example", "tok", "ping", json!({})).unwrap_err();
    assert!(err.contains("Tailscale"), "{err}");
    assert!(err.contains("SSH tunnel"), "{err}");
    assert!(err.contains("reverse proxy"), "{err}");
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
