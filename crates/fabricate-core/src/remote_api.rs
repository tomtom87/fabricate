//! Remote HTTP control API (s48a): one authenticated JSON-RPC endpoint,
//! `POST /api/v1/call`, served over plain HTTP/1.1 with `std::net` (no
//! parser crate, no TLS). The bearer token is checked in constant time;
//! the token never appears in a response or a log line.
//!
//! [`serve_http`] blocks on `accept()` and hands every connection to its
//! own std thread: no timers, no polling (docs/RULES.md §1). The one
//! exception is the read timeout on each accepted connection, the same
//! boundary exception as the webhook server: a client that stalls without
//! finishing its request is closed instead of holding its handler thread
//! forever.
//!
//! [`call_remote`] / [`call_remote_with_auth`] are the built-in clients:
//! `http://` is spoken directly over `std::net::TcpStream` (one request,
//! one response); `https://` is spoken by shelling out to `curl`, with
//! the `Authorization` header passed on stdin through `--config -` so
//! the secret never appears in `argv`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};

use crate::gui_api;
use crate::remotes;

/// How long an accepted connection may stall before it is closed: the
/// socket-boundary read/write timeout (docs/RULES.md §1).
pub const DEFAULT_READ_TIMEOUT: Duration = Duration::new(30, 0);

/// How long the built-in client may wait for a connect to complete: the
/// socket-boundary connect timeout (docs/RULES.md §1).
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::new(5, 0);

/// A response longer than this is refused: the read is capped at one byte
/// past the limit, so an oversized answer is detected, not buffered.
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

/// A request body longer than this is refused (413) before a single body
/// byte is read.
pub const MAX_BODY_BYTES: usize = 256 * 1024;

/// A request line or a header line longer than this is refused (431).
const MAX_LINE: usize = 8 * 1024;
/// More headers than this is refused (431).
const MAX_HEADERS: usize = 64;

/// Constant-time byte comparison: the full length difference and every
/// byte are XORed into one accumulator, with no early return on a
/// mismatch, so the running time does not depend on where the first
/// difference is.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let (la, lb) = (a.len() as u64, b.len() as u64);
    let mut diff = 0u8;
    for shift in (0..64).step_by(8) {
        diff |= ((la >> shift) ^ (lb >> shift)) as u8;
    }
    for i in 0..a.len().min(b.len()) {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// Block on `accept()` and handle each connection on its own thread. Each
/// accepted stream gets a read timeout of `read_timeout`, the one allowed
/// exception at the listener boundary (docs/RULES.md §1).
pub fn serve_http(listener: TcpListener, registry: PathBuf, token: String, read_timeout: Duration) {
    for stream in listener.incoming().flatten() {
        // A stalled client must not hold its handler thread forever: a
        // read that times out is an I/O error, the thread ends and drops
        // the stream, which closes the connection.
        if let Err(e) = stream.set_read_timeout(Some(read_timeout)) {
            eprintln!("fabricated: cannot set the control read timeout: {e}");
        }
        let registry = registry.clone();
        let token = token.clone();
        std::thread::spawn(move || {
            let _ = handle_connection(stream, &registry, &token);
        });
    }
}

/// Handle one connection: read one request, write one response, and return
/// the status that was sent.
pub fn handle_connection(stream: TcpStream, registry: &Path, token: &str) -> std::io::Result<u16> {
    let mut conn = BufReader::new(stream);
    let outcome = match read_request(&mut conn) {
        Err(RequestError::Io(e)) => return Err(e),
        Err(RequestError::Bad) => json_response(400, &json!({ "error": "bad request" })),
        Err(RequestError::TooLarge) => json_response(413, &json!({ "error": "payload too large" })),
        Ok(req) => handle_request(&req, registry, token),
    };
    let mut stream = conn.into_inner();
    write_response(&mut stream, &outcome)?;
    Ok(outcome.status)
}

/// The request line, the headers (lower-cased names, trimmed values, in
/// arrival order) and the body, read in full.
struct Request {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    /// Case-insensitive lookup; the last value wins, empty when absent.
    fn header(&self, name: &str) -> &str {
        self.headers
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
            .unwrap_or("")
    }
}

enum RequestError {
    Io(std::io::Error),
    /// A malformed request line or header line (400).
    Bad,
    /// A line over 8 KiB, more than 64 headers, or a declared body past
    /// `MAX_BODY_BYTES` (413/431).
    TooLarge,
}

/// Read one HTTP/1.1 request: the request line, the headers and the body
/// (declared by `Content-Length`, bounded by `MAX_BODY_BYTES` before a
/// single body byte is read).
fn read_request(conn: &mut BufReader<TcpStream>) -> Result<Request, RequestError> {
    let line = read_line(conn, MAX_LINE)?;
    let mut parts = line.splitn(3, ' ');
    let (method, target, version) = (
        parts.next().unwrap_or(""),
        parts.next().unwrap_or(""),
        parts.next().unwrap_or(""),
    );
    if method.is_empty() || target.is_empty() || version != "HTTP/1.1" {
        return Err(RequestError::Bad);
    }
    let mut headers: Vec<(String, String)> = Vec::new();
    loop {
        let line = read_line(conn, MAX_LINE)?;
        if line.is_empty() {
            break;
        }
        if headers.len() >= MAX_HEADERS {
            return Err(RequestError::TooLarge);
        }
        let (name, value) = line.split_once(':').ok_or(RequestError::Bad)?;
        let name = name.trim();
        if name.is_empty() {
            return Err(RequestError::Bad);
        }
        headers.push((name.to_ascii_lowercase(), value.trim().to_owned()));
    }
    // Every `content-length` header must parse, and all of them must
    // agree: a conflicting pair is a malformed request (400).
    let mut len = 0u64;
    let mut seen = false;
    for (_, value) in headers.iter().filter(|(n, _)| n == "content-length") {
        let l = value.parse::<u64>().map_err(|_| RequestError::Bad)?;
        if seen && l != len {
            return Err(RequestError::Bad);
        }
        len = l;
        seen = true;
    }
    if len > MAX_BODY_BYTES as u64 {
        return Err(RequestError::TooLarge);
    }
    let mut body = vec![0u8; len as usize];
    conn.read_exact(&mut body).map_err(RequestError::Io)?;
    Ok(Request {
        method: method.to_owned(),
        target: target.to_owned(),
        headers,
        body,
    })
}

/// Read one LF-terminated line (a trailing CR is dropped) of at most `max`
/// bytes; EOF ends the line. A line past `max` is [`RequestError::TooLarge`].
fn read_line(conn: &mut BufReader<TcpStream>, max: usize) -> Result<String, RequestError> {
    let mut line: Vec<u8> = Vec::new();
    loop {
        let buf = conn.fill_buf().map_err(RequestError::Io)?;
        if buf.is_empty() {
            break;
        }
        match buf.iter().position(|&b| b == b'\n') {
            Some(i) => {
                if line.len() + i > max {
                    return Err(RequestError::TooLarge);
                }
                line.extend_from_slice(&buf[..i]);
                conn.consume(i + 1);
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                break;
            }
            None => {
                let n = buf.len();
                line.extend_from_slice(&buf[..n]);
                if line.len() > max {
                    return Err(RequestError::TooLarge);
                }
                conn.consume(n);
            }
        }
    }
    Ok(String::from_utf8_lossy(&line).into_owned())
}

/// One HTTP response: the status, the `Content-Type` and the body. Every
/// JSON-RPC answer is `application/json`; the L16b QA feeds are
/// `application/atom+xml` or `application/cloudevents-batch+json`.
struct Response {
    status: u16,
    content_type: &'static str,
    body: String,
}

/// A JSON answer: the shape of every non-feed response.
fn json_response(status: u16, body: &Value) -> Response {
    Response {
        status,
        content_type: "application/json",
        body: body.to_string(),
    }
}

/// The one per-request pipeline: the bearer check, the method and path
/// checks, the JSON body, and the dispatch. The order is fixed: an
/// unauthenticated request is answered 401 before the path is consulted,
/// so an unknown path cannot be probed without the token.
fn handle_request(req: &Request, registry: &Path, token: &str) -> Response {
    let provided = req
        .header("authorization")
        .strip_prefix("Bearer ")
        .unwrap_or("");
    // An empty server token refuses every request: a misconfigured
    // daemon must not open an unauthenticated control API.
    if token.is_empty() || !constant_time_eq(provided.as_bytes(), token.as_bytes()) {
        return json_response(401, &json!({ "error": "unauthorized" }));
    }
    let path = req.target.split('?').next().unwrap_or("");
    match path {
        // The two L16b QA feeds, behind the same bearer check: GET only.
        "/api/v1/feed.atom" | "/api/v1/notifications" if req.method == "GET" => {
            feed_response(path, registry)
        }
        "/api/v1/feed.atom" | "/api/v1/notifications" => {
            json_response(405, &json!({ "error": "method not allowed" }))
        }
        "/api/v1/call" if req.method == "POST" => {
            let parsed: Value = match serde_json::from_slice(&req.body) {
                Ok(v) => v,
                Err(e) => return json_response(400, &json!({ "error": format!("bad json: {e}") })),
            };
            let method = match parsed.get("method").and_then(Value::as_str) {
                Some(m) => m,
                None => return json_response(400, &json!({ "error": "missing method" })),
            };
            let params = parsed.get("params").cloned().unwrap_or_else(|| json!({}));
            match dispatch_method(registry, method, &params) {
                Ok(v) => json_response(200, &v),
                Err(DispatchError::NotFound(m)) => json_response(404, &json!({ "error": m })),
                Err(DispatchError::BadRequest(m)) => json_response(400, &json!({ "error": m })),
            }
        }
        "/api/v1/call" => json_response(405, &json!({ "error": "method not allowed" })),
        _ => json_response(404, &json!({ "error": "not found" })),
    }
}

/// The two L16b QA feeds: the selected project's finished records as an
/// Atom feed or a CloudEvents batch, re-read per request (specs/qa-http-feeds.md).
/// A missing registry, selection, config, or qa directory answers 200 with
/// an empty feed, never an error.
fn feed_response(path: &str, registry: &Path) -> Response {
    let (cfg, records) = match crate::qa::feed_source(registry) {
        Some(source) => source,
        None => (placeholder_feed_config(), Vec::new()),
    };
    let now = crate::qa::now_ms();
    let (body, content_type) = if path == "/api/v1/feed.atom" {
        (
            crate::qa::format_atom_feed(&cfg, &records, now),
            "application/atom+xml",
        )
    } else {
        (
            crate::qa::format_cloudevents_feed(&cfg, &records, now),
            "application/cloudevents-batch+json",
        )
    };
    Response {
        status: 200,
        content_type,
        body,
    }
}

/// The `[factory]`-only config the feeds fall back to when the selected
/// project's config or records cannot be read (the `probe_hardware`
/// pattern): no secrets to scrub, so the empty feed is scrubbed by
/// construction.
fn placeholder_feed_config() -> crate::config::Config {
    crate::config::Config::from_toml_str("[factory]\nname = \"feed\"\nstate_root = \"state\"\n")
        .expect("the placeholder feed config is valid")
}

/// A dispatch failure: `NotFound` answers 404, `BadRequest` answers 400.
enum DispatchError {
    NotFound(String),
    BadRequest(String),
}

/// The one method table of the remote control API: each method wraps a
/// `gui_api` function, so the remote answers exactly what the GUI and the
/// local CLI see.
fn dispatch_method(registry: &Path, method: &str, params: &Value) -> Result<Value, DispatchError> {
    let s = |key: &str| -> Result<&str, DispatchError> {
        params.get(key).and_then(Value::as_str).ok_or_else(|| {
            DispatchError::BadRequest(format!("missing or non-string parameter `{key}`"))
        })
    };
    let os = |key: &str| -> Option<&str> { params.get(key).and_then(Value::as_str) };
    let b = |key: &str| -> Result<bool, DispatchError> {
        params.get(key).and_then(Value::as_bool).ok_or_else(|| {
            DispatchError::BadRequest(format!("missing or non-boolean parameter `{key}`"))
        })
    };
    let any = |key: &str| -> Result<&Value, DispatchError> {
        params
            .get(key)
            .ok_or_else(|| DispatchError::BadRequest(format!("missing parameter `{key}`")))
    };
    let dry = |key: &str| params.get(key).and_then(Value::as_bool).unwrap_or(false);
    let call = |r: Result<Value, String>| -> Result<Value, DispatchError> {
        r.map_err(DispatchError::BadRequest)
    };
    Ok(match method {
        "ping" => json!({ "ok": true, "version": env!("CARGO_PKG_VERSION") }),
        "list_projects" => call(gui_api::list_projects(registry))?,
        "add_project" => call(gui_api::add_project(
            registry,
            s("name")?,
            Path::new(s("config")?),
        ))?,
        "remove_project" => call(gui_api::remove_project(registry, s("name")?))?,
        "use_project" => call(gui_api::use_project(registry, s("name")?))?,
        "project_status" => call(gui_api::project_status(registry, os("project")))?,
        "code_graph" => call(gui_api::code_graph(
            registry,
            os("project"),
            os("level")
                .or_else(|| os("crate"))
                .ok_or_else(|| DispatchError::BadRequest("missing parameter `level`".to_owned()))?,
        ))?,
        "get_config" => call(gui_api::get_config(registry, os("project")))?,
        "set_config" => call(gui_api::set_config(
            registry,
            os("project"),
            s("key")?,
            any("value")?,
            dry("dry_run"),
        ))?,
        "list_tickets" => call(gui_api::list_tickets(registry, os("project")))?,
        "get_ticket" => call(gui_api::get_ticket(registry, os("project"), s("ticket")?))?,
        "open_ticket" => call(gui_api::open_ticket(
            registry,
            os("project"),
            s("ticket")?,
            os("base"),
        ))?,
        "add_plugin" => call(gui_api::add_plugin(
            registry,
            os("project"),
            s("name")?,
            s("kind")?,
            s("source")?,
            os("version"),
            b("enabled")?,
            dry("dry_run"),
        ))?,
        "list_plugins" => call(gui_api::list_plugins(registry, os("project")))?,
        "set_plugin_enabled" => call(gui_api::set_plugin_enabled(
            registry,
            os("project"),
            s("name")?,
            b("enabled")?,
        ))?,
        "pm_brief" => call(gui_api::pm_brief(
            registry,
            os("project"),
            s("ticket")?,
            b("shareable")?,
        ))?,
        "pm_decide" => call(gui_api::pm_decide(
            registry,
            os("project"),
            s("ticket")?,
            s("decision")?,
            os("note"),
        ))?,
        "gate_resolve" => call(gui_api::gate_resolve(
            registry,
            os("project"),
            s("ticket")?,
            s("outcome")?,
            os("note"),
        ))?,
        "probe_hardware" => call(gui_api::probe_hardware())?,
        "probe_network" => call(gui_api::probe_network(
            os("targets"),
            params
                .get("include_lan")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        ))?,
        "wizard_check" => call(gui_api::wizard_check(registry, os("project")))?,
        "onboard_repo" => call(gui_api::onboard_repo(
            registry,
            s("name")?,
            Path::new(s("repo_path")?),
            os("state_root").map(Path::new),
            dry("dry_run"),
        ))?,
        "land.submit" => {
            let project = os("project");
            let mode = match params.get("mode") {
                None => crate::qa::QaMode::Land,
                Some(Value::String(m)) if m.as_str() == "check" => crate::qa::QaMode::Check,
                Some(Value::String(m)) if m.as_str() == "land" => crate::qa::QaMode::Land,
                Some(other) => {
                    return Err(DispatchError::BadRequest(format!(
                        "invalid `mode` {other}: use `check` or `land`"
                    )))
                }
            };
            let str_list = |key: &str| -> Result<Vec<String>, DispatchError> {
                let Some(value) = params.get(key) else {
                    return Ok(Vec::new());
                };
                let array = value.as_array().ok_or_else(|| {
                    DispatchError::BadRequest(format!(
                        "parameter `{key}` must be an array of strings"
                    ))
                })?;
                let mut out = Vec::with_capacity(array.len());
                for (i, entry) in array.iter().enumerate() {
                    let item = entry.as_str().ok_or_else(|| {
                        DispatchError::BadRequest(format!(
                            "parameter `{key}[{i}]` must be a string"
                        ))
                    })?;
                    out.push(item.to_owned());
                }
                Ok(out)
            };
            let (state_root, project_name) = crate::qa::project_state_root(registry, project)
                .map_err(DispatchError::BadRequest)?;
            let request = crate::qa::QaRequest {
                mode,
                r#ref: os("ref").map(str::to_owned),
                patch: os("patch").map(str::to_owned),
                jobs: str_list("jobs")?,
                targets: str_list("targets")?,
                project: project_name,
            };
            // Directly on the state root, never through the Unix-only
            // control socket: it works with no running daemon.
            let request_id = crate::qa::submit(&state_root, &request)
                .map_err(|e| DispatchError::BadRequest(e.to_string()))?;
            json!({ "request_id": request_id })
        }
        "land.status" => {
            let request_id = s("request_id")?;
            let (state_root, _) = crate::qa::project_state_root(registry, os("project"))
                .map_err(DispatchError::BadRequest)?;
            let record = crate::qa::read_record(&state_root, request_id)
                .map_err(DispatchError::BadRequest)?;
            serde_json::to_value(record).map_err(|e| DispatchError::BadRequest(e.to_string()))?
        }
        _ => return Err(DispatchError::NotFound(format!("unknown method: {method}"))),
    })
}

/// One HTTP/1.1 response: the status line, `Content-Type`,
/// `Content-Length` and `Connection: close`, then the body.
fn write_response(stream: &mut TcpStream, response: &Response) -> std::io::Result<()> {
    let mut out = String::new();
    out.push_str("HTTP/1.1 ");
    out.push_str(&response.status.to_string());
    out.push(' ');
    out.push_str(reason(response.status));
    out.push_str("\r\nContent-Type: ");
    out.push_str(response.content_type);
    out.push_str("\r\nContent-Length: ");
    out.push_str(&response.body.len().to_string());
    out.push_str("\r\nConnection: close\r\n\r\n");
    out.push_str(&response.body);
    stream.write_all(out.as_bytes())?;
    stream.flush()
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        _ => "Internal Server Error",
    }
}

/// The built-in client: one `POST <prefix>/api/v1/call` to `url` with the
/// bearer `token`, `params` as the JSON-RPC params, and the JSON body of
/// the answer.
pub fn call_remote(url: &str, token: &str, method: &str, params: Value) -> Result<Value, String> {
    call_remote_with_auth(
        url,
        &remotes::ResolvedAuth::Bearer(token.to_owned()),
        method,
        params,
    )
}

/// The built-in client with explicit credentials: `http://` is spoken
/// directly over `std::net` (this crate has no TLS); `https://` is spoken
/// by shelling out to `curl`, with the `Authorization` header passed on
/// stdin through `--config -` so the secret never appears in `argv`.
/// Control characters in the URL or the credentials are refused before
/// anything is sent, so a value cannot inject a header.
pub fn call_remote_with_auth(
    url: &str,
    auth: &remotes::ResolvedAuth,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    if url.chars().any(|c| c.is_control()) {
        return Err("the url must not contain control characters".to_owned());
    }
    reject_control_chars(auth)?;
    if url.starts_with("https://") {
        return call_remote_https(url, auth, method, params);
    }
    call_remote_http(url, auth, method, params)
}

/// Control characters in the credentials would inject headers on the
/// wire; refuse them, naming the value, never echoing it.
fn reject_control_chars(auth: &remotes::ResolvedAuth) -> Result<(), String> {
    let check = |what: &str, value: &str| {
        if value.chars().any(|c| c.is_control()) {
            Err(format!("{what} must not contain control characters"))
        } else {
            Ok(())
        }
    };
    match auth {
        remotes::ResolvedAuth::None => Ok(()),
        remotes::ResolvedAuth::Bearer(token) => check("the bearer token", token),
        remotes::ResolvedAuth::Basic { user, password } => {
            check("the basic user", user)?;
            check("the basic password", password)
        }
    }
}

/// The `http://` leg: validate and resolve the authority, connect with
/// the socket-boundary connect timeout, send one request, and read one
/// response capped at `MAX_RESPONSE_BYTES`.
fn call_remote_http(
    url: &str,
    auth: &remotes::ResolvedAuth,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    let (authority, host, port, prefix) = parse_url(url)?;
    // The port is validated as 1..=65535 by `validate_authority`, so
    // this parse cannot fail for a validated url.
    let port: u16 = port
        .parse()
        .map_err(|e| format!("the port of {authority} is invalid: {e}"))?;
    let addrs = (host.as_str(), port)
        .to_socket_addrs()
        .map_err(|e| format!("cannot resolve {authority}: {e}"))?;
    let mut connected = None;
    let mut last_err = String::new();
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, DEFAULT_CONNECT_TIMEOUT) {
            Ok(stream) => {
                connected = Some(stream);
                break;
            }
            Err(e) => last_err = e.to_string(),
        }
    }
    let mut stream =
        connected.ok_or_else(|| format!("cannot connect to {authority}: {last_err}"))?;
    stream
        .set_read_timeout(Some(DEFAULT_READ_TIMEOUT))
        .map_err(|e| format!("cannot set the read timeout: {e}"))?;
    stream
        .set_write_timeout(Some(DEFAULT_READ_TIMEOUT))
        .map_err(|e| format!("cannot set the write timeout: {e}"))?;
    let body = json!({ "method": method, "params": params }).to_string();
    let request = format!(
        "POST {prefix}/api/v1/call HTTP/1.1\r\nHost: {authority}\r\n{}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        authorization_header(auth),
        body.len()
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("cannot send the request to {authority}: {e}"))?;
    // The read is capped one byte past the limit, so an oversized answer
    // is detected, not buffered.
    let mut buf = Vec::new();
    let mut capped = stream.take(MAX_RESPONSE_BYTES as u64 + 1);
    capped
        .read_to_end(&mut buf)
        .map_err(|e| format!("cannot read the response from {authority}: {e}"))?;
    if buf.len() > MAX_RESPONSE_BYTES {
        return Err(format!(
            "the response from {authority} is larger than {MAX_RESPONSE_BYTES} bytes"
        ));
    }
    parse_response(&buf)
}

/// The `Authorization` header line (with its CRLF) for `auth`; empty when
/// the mode is `none`, so no `Authorization` header is sent at all.
fn authorization_header(auth: &remotes::ResolvedAuth) -> String {
    match auth {
        remotes::ResolvedAuth::None => String::new(),
        remotes::ResolvedAuth::Bearer(token) => format!("Authorization: Bearer {token}\r\n"),
        remotes::ResolvedAuth::Basic { user, password } => {
            let b64 = base64_encode(format!("{user}:{password}").as_bytes());
            format!("Authorization: Basic {b64}\r\n")
        }
    }
}

/// The `https://` leg: shell out to `curl` (this crate has no TLS). The
/// JSON body goes on the command line via `--data-raw`; the
/// `Authorization` header goes ONLY on stdin through `--config -`, so
/// the secret never appears in `argv`.
fn call_remote_https(
    url: &str,
    auth: &remotes::ResolvedAuth,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    let url = remotes::validate_url(url).map_err(|e| format!("the url is invalid: {e}"))?;
    let body = json!({ "method": method, "params": params }).to_string();
    let config = match auth {
        remotes::ResolvedAuth::None => None,
        remotes::ResolvedAuth::Bearer(token) => {
            Some(format!("header = \"Authorization: Bearer {token}\"\n"))
        }
        remotes::ResolvedAuth::Basic { user, password } => {
            let b64 = base64_encode(format!("{user}:{password}").as_bytes());
            Some(format!("header = \"Authorization: Basic {b64}\"\n"))
        }
    };
    let mut cmd = std::process::Command::new("curl");
    cmd.arg("-sS")
        .arg("--connect-timeout")
        .arg("5")
        .arg("--max-time")
        .arg("30")
        .arg("-i")
        .arg("-X")
        .arg("POST")
        .arg("-H")
        .arg("Content-Type: application/json")
        .arg("--data-raw")
        .arg(&body);
    if config.is_some() {
        cmd.arg("--config").arg("-");
    }
    cmd.arg(&url);
    let mut child = cmd
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "https remotes require curl, which was not found on PATH".to_owned()
            } else {
                format!("cannot run curl: {e}")
            }
        })?;
    if let Some(config) = config {
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(config.as_bytes())
                .map_err(|e| format!("cannot pass the header to curl: {e}"))?;
        }
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("curl failed: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("curl failed: {stderr}"));
    }
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    parse_response(stdout.as_bytes())
}

/// Base64 (standard alphabet, with `=` padding) over `input`, from the
/// standard library only.
fn base64_encode(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[(n >> 18 & 63) as usize] as char);
        out.push(ALPHABET[(n >> 12 & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[(n >> 6 & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Split `url` into the authority (as written, for the `Host` header), the
/// host, the port (default 80) and the path prefix (trailing `/` trimmed).
/// Bracketed IPv6 hosts (`[::1]:8080`) are supported; the authority is
/// validated by `remotes::validate_authority`.
fn parse_url(url: &str) -> Result<(String, String, String, String), String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| "the url must start with http://".to_owned())?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    if authority.is_empty() {
        return Err("the url must name a host".to_owned());
    }
    remotes::validate_authority(authority)
        .map_err(|e| format!("the url has an invalid authority: {e}"))?;
    let (host, port) = remotes::split_authority(authority);
    if host.is_empty() {
        return Err("the url must name a host".to_owned());
    }
    let prefix = path.trim_end_matches('/').to_owned();
    Ok((authority.to_owned(), host, port, prefix))
}

/// The response of one request: the status line, the headers and the body.
/// A 2xx status parses the body as JSON; anything else extracts the
/// `error` string of the JSON body, if there is one.
fn parse_response(buf: &[u8]) -> Result<Value, String> {
    let text =
        String::from_utf8(buf.to_vec()).map_err(|_| "the response is not utf-8".to_owned())?;
    let (head, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| "the response has no body".to_owned())?;
    let first = head.lines().next().unwrap_or("");
    let mut parts = first.splitn(3, ' ');
    let _version = parts.next().unwrap_or("");
    let status: u16 = parts
        .next()
        .unwrap_or("")
        .parse()
        .map_err(|_| "the response has no status code".to_owned())?;
    if (200..300).contains(&status) {
        serde_json::from_str(body).map_err(|e| format!("the response body is not json: {e}"))
    } else {
        let msg = serde_json::from_str::<Value>(body)
            .ok()
            .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_else(|| "no error message".to_owned());
        Err(format!("remote HTTP {status}: {msg}"))
    }
}
