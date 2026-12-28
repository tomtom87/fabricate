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

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

use crate::config::RemoteRole;
use crate::event::Event;
use crate::gui_api;
use crate::inbox::Inbox;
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

/// A resolved principal (GH-147): who it is, what it may do, and the
/// token that authenticates it (never logged). An empty `projects`
/// scope means every project.
struct Principal {
    name: String,
    role: RemoteRole,
    projects: Vec<String>,
    token: String,
}

/// The principals the server authenticates, re-read per request: the
/// legacy token (when set) as a super-admin with all projects, plus
/// every `[[remote.principals]]` entry of the registered projects'
/// configs. A registry or config that does not load is skipped: the
/// server still serves the principals it could load.
fn load_principals(registry: &Path, legacy_token: &str) -> Vec<Principal> {
    let mut out = Vec::new();
    if !legacy_token.is_empty() {
        out.push(Principal {
            name: "legacy".to_owned(),
            role: RemoteRole::SuperAdmin,
            projects: Vec::new(),
            token: legacy_token.to_owned(),
        });
    }
    let Ok(reg) = crate::projects::load(registry) else {
        return out;
    };
    for p in &reg.projects {
        let Ok(cfg) = crate::config::Config::load_resolved(&p.config) else {
            continue;
        };
        for entry in &cfg.remote.principals {
            let Some(token) = entry.token.clone().or_else(|| {
                entry
                    .token_env
                    .as_deref()
                    .and_then(|v| std::env::var(v).ok())
            }) else {
                continue;
            };
            if token.is_empty() {
                continue;
            }
            out.push(Principal {
                name: entry
                    .name
                    .clone()
                    .or_else(|| entry.id.clone())
                    .unwrap_or_default(),
                role: entry.role,
                projects: entry.projects.clone(),
                token,
            });
        }
    }
    out
}

/// The principal whose token matches `provided`, comparing in constant
/// time against every candidate (no early return, so the running time
/// does not depend on which candidate matches).
fn authenticate<'a>(provided: &str, principals: &'a [Principal]) -> Option<&'a Principal> {
    let mut match_idx = None;
    for (i, p) in principals.iter().enumerate() {
        if constant_time_eq(provided.as_bytes(), p.token.as_bytes()) {
            match_idx = Some(i);
        }
    }
    match_idx.map(|i| &principals[i])
}

/// Whether `role` may call `method`: cumulative tiers. The stream, the
/// two feeds and the two probes are open to every role, so they take no
/// role check.
fn role_allows(role: RemoteRole, method: &str) -> bool {
    match role {
        RemoteRole::Viewer => matches!(
            method,
            "ping"
                | "list_projects"
                | "project_status"
                | "code_graph"
                | "get_config"
                | "list_tickets"
                | "get_ticket"
                | "list_plugins"
                | "pm_brief"
                | "land.status"
                | "probe_hardware"
                | "probe_network"
                | "wizard_check"
        ),
        RemoteRole::Agent => {
            role_allows(RemoteRole::Viewer, method)
                || matches!(method, "claim" | "heartbeat" | "finish" | "emit")
        }
        RemoteRole::Operator => {
            role_allows(RemoteRole::Agent, method)
                || matches!(
                    method,
                    "open_ticket" | "pm_decide" | "gate_resolve" | "land.submit"
                )
        }
        RemoteRole::SuperAdmin => {
            role_allows(RemoteRole::Operator, method)
                || matches!(
                    method,
                    "add_project"
                        | "remove_project"
                        | "use_project"
                        | "set_config"
                        | "add_plugin"
                        | "set_plugin_enabled"
                        | "onboard_repo"
                )
        }
    }
}

/// Whether `principal` may touch `project`: `None` has no project to
/// scope; an empty scope allows any project (including `*`); a
/// non-empty scope allows only the listed projects and always refuses
/// `*`.
fn scope_allows(principal: &Principal, project: Option<&str>) -> bool {
    match project {
        None => true,
        Some("*") => principal.projects.is_empty(),
        Some(name) => principal.projects.is_empty() || principal.projects.iter().any(|p| p == name),
    }
}

/// Whether `method` resolves a project from the registry when
/// `params.project` is omitted (the selected one): the methods whose
/// dispatch takes an optional `project` parameter.
fn method_resolves_project(method: &str) -> bool {
    matches!(
        method,
        "project_status"
            | "code_graph"
            | "get_config"
            | "set_config"
            | "list_tickets"
            | "get_ticket"
            | "open_ticket"
            | "add_plugin"
            | "list_plugins"
            | "set_plugin_enabled"
            | "pm_brief"
            | "pm_decide"
            | "gate_resolve"
            | "wizard_check"
            | "land.submit"
            | "land.status"
    )
}

/// The effective targets of one request for the scope check: the
/// explicit project when given (a call's `params.project`, the
/// stream's `?project=`, possibly `*`), else what the request resolves
/// to — the selected project for a call that resolves one and for the
/// feeds and the probes, the selected project or every registered
/// project for a stream with no `?project=`. Empty when the request
/// resolves no project at all.
fn effective_targets(
    registry: &Path,
    is_call: bool,
    is_stream: bool,
    is_feed: bool,
    method: &str,
    explicit: Option<&str>,
) -> Vec<String> {
    if let Some(p) = explicit {
        return vec![p.to_owned()];
    }
    if !is_stream && !is_feed && !(is_call && method_resolves_project(method)) {
        return Vec::new();
    }
    let reg = crate::projects::load(registry).unwrap_or_default();
    if is_stream {
        // No `?project=`: the selected project, or every registered
        // one when nothing is selected.
        return match reg.selected {
            Some(name) => vec![name],
            None => reg.projects.iter().map(|p| p.name.clone()).collect(),
        };
    }
    // A call that resolves a project, or a feed: the selected project,
    // or nothing when none is selected (the feed answers an empty
    // feed, the call "no project selected", as before).
    reg.selected.into_iter().collect()
}

/// The `list_projects` answer of a scoped principal: only the projects
/// in its scope are listed, `counts.total` counts them, and `selected`
/// is cleared when it names a project outside the scope, so the answer
/// reveals nothing about the projects the principal cannot see.
fn list_projects_scoped(body: Value, scope: &[String]) -> Value {
    let Some(projects) = body.get("projects").and_then(Value::as_array) else {
        return body;
    };
    let in_scope = |p: &Value| {
        p.get("name")
            .and_then(Value::as_str)
            .is_some_and(|n| scope.iter().any(|s| s == n))
    };
    let kept: Vec<Value> = projects.iter().filter(|p| in_scope(p)).cloned().collect();
    let total = kept.len();
    let mut out = body;
    out["projects"] = Value::Array(kept);
    out["counts"]["total"] = json!(total);
    if out
        .get("selected")
        .and_then(Value::as_str)
        .is_some_and(|s| !scope.iter().any(|x| x == s))
    {
        out["selected"] = Value::Null;
    }
    out
}

/// The one clock: whole seconds since the Unix epoch (docs/RULES.md §1:
/// never `Instant::now` or `Duration::from_`).
fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Auth failures within the window, per client IP.
const RATE_LIMIT_MAX_FAILURES: u32 = 5;
const RATE_LIMIT_WINDOW_SECS: u64 = 60;

/// Per-client-IP auth-failure rate limiting: after
/// `RATE_LIMIT_MAX_FAILURES` failures within the window the server
/// answers 429 instead of 401. Per server instance, never a
/// process-wide static, so parallel servers and tests never interfere.
struct RateLimiter {
    failures: Mutex<HashMap<String, Vec<u64>>>,
}

impl RateLimiter {
    fn new() -> Self {
        Self {
            failures: Mutex::new(HashMap::new()),
        }
    }

    /// Whether `ip` is over its failure budget in the current window.
    fn is_limited(&self, ip: &str) -> bool {
        let mut map = self.failures.lock().unwrap();
        let failures = map.entry(ip.to_owned()).or_default();
        let cutoff = now_secs().saturating_sub(RATE_LIMIT_WINDOW_SECS);
        failures.retain(|t| *t >= cutoff);
        failures.len() as u32 >= RATE_LIMIT_MAX_FAILURES
    }

    /// Record one auth failure for `ip` in the current window.
    fn record_failure(&self, ip: &str) {
        let mut map = self.failures.lock().unwrap();
        let failures = map.entry(ip.to_owned()).or_default();
        let cutoff = now_secs().saturating_sub(RATE_LIMIT_WINDOW_SECS);
        failures.retain(|t| *t >= cutoff);
        failures.push(now_secs());
    }
}

/// Whether `method` changes state: the operator and super-admin tiers
/// plus the worker actions.
fn is_mutating(method: &str) -> bool {
    matches!(
        method,
        "open_ticket"
            | "pm_decide"
            | "gate_resolve"
            | "land.submit"
            | "add_project"
            | "remove_project"
            | "use_project"
            | "set_config"
            | "add_plugin"
            | "set_plugin_enabled"
            | "onboard_repo"
            | "claim"
            | "heartbeat"
            | "finish"
            | "emit"
    )
}

/// The wire name of a role (the `super-admin` tier is named exactly
/// `super-admin`).
fn role_str(role: RemoteRole) -> &'static str {
    match role {
        RemoteRole::Viewer => "viewer",
        RemoteRole::Agent => "agent",
        RemoteRole::Operator => "operator",
        RemoteRole::SuperAdmin => "super-admin",
    }
}

/// One JSONL log, beside the registry: the registry's parent directory
/// (when non-empty) joined with `file`, else `file` itself.
fn jsonl_log_path(registry: &Path, file: &str) -> PathBuf {
    match registry.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.join(file),
        _ => PathBuf::from(file),
    }
}

/// The named project's resolved config, when it is registered and loads.
fn project_config(registry: &Path, project: &str) -> Option<crate::config::Config> {
    let reg = crate::projects::load(registry).ok()?;
    let p = reg.projects.iter().find(|p| p.name == project)?;
    crate::config::Config::load_resolved(&p.config).ok()
}

/// Append one scrubbed JSON line to the named JSONL log beside the
/// registry. The line is scrubbed of the project's secret values. A
/// write failure is ignored: the log never breaks the request.
fn append_jsonl(registry: &Path, file: &str, project: Option<&str>, entry: &Value) {
    let cfg = match project {
        Some(name) => project_config(registry, name).unwrap_or_else(placeholder_feed_config),
        None => placeholder_feed_config(),
    };
    let line = crate::worker::scrub_secrets(&cfg, &entry.to_string());
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(jsonl_log_path(registry, file))
    {
        let _ = writeln!(f, "{line}");
    }
}

/// Append one audit entry (scrubbed of the project's secret values) to
/// the audit log. The entry carries only the ip, principal name, role,
/// method, project, ts and kind, never a token. A write failure is
/// ignored: the audit never breaks the request.
fn audit(registry: &Path, project: Option<&str>, entry: &Value) {
    append_jsonl(registry, "remote-audit.jsonl", project, entry)
}

/// Append one telemetry line — ts, endpoint, principal, role, project,
/// ok, the fault reason when a derivation failed, and the factory
/// telemetry (the per-lane cycle times and the grill counters with the
/// rate) when a project was served — to the `remote-telemetry.jsonl` log
/// beside the audit log (specs/health-observability.md). A write failure
/// is ignored: telemetry never breaks the request.
fn telemetry(
    registry: &Path,
    project: Option<&str>,
    endpoint: &str,
    principal: &Principal,
    ok: bool,
    fault: Option<&str>,
    tel: Option<&ProbeTelemetry>,
) {
    let mut entry = json!({
        "ts": now_secs(),
        "endpoint": endpoint,
        "principal": principal.name,
        "role": role_str(principal.role),
        "project": project,
        "ok": ok,
    });
    if let Some(fault) = fault {
        entry["fault"] = json!(fault);
    }
    if let Some(tel) = tel {
        let t = tel.json();
        entry["lanes"] = t["lanes"].clone();
        entry["grill"] = t["grill"].clone();
    }
    append_jsonl(registry, "remote-telemetry.jsonl", project, &entry)
}

/// Fail-closed bind check (GH-147): refuse a non-loopback bind when auth
/// is not configured; `Ok` otherwise.
pub fn check_bind(addr: &str, auth_configured: bool) -> Result<(), String> {
    if !auth_configured && !addr_is_loopback(addr) {
        return Err(format!(
            "refusing to bind {addr}: it is not loopback and no auth is configured"
        ));
    }
    Ok(())
}

/// Whether `addr` (a `host` or `host:port`, IPv6 bracketed) is loopback:
/// `localhost` is; a non-IP hostname is not (the safe default).
fn addr_is_loopback(addr: &str) -> bool {
    let host = match addr.rsplit_once(':') {
        Some((h, port)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => h,
        _ => addr,
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host == "localhost" {
        return true;
    }
    host.parse::<std::net::IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(false)
}

/// The maximum number of concurrent SSE stream clients per server
/// instance: a connection that cannot claim a slot is refused 503.
pub const MAX_STREAM_CLIENTS: usize = 32;

/// The most recent events a reconnecting client gets replayed: older
/// matching events are dropped, the live loop picks up from there.
const MAX_REPLAY_EVENTS: usize = 200;

/// The state behind the broadcaster's lock.
struct BroadcasterState {
    generation: u64,
    closed: bool,
}

/// A pure-Rust event broadcaster: a generation counter and a closed flag
/// behind one mutex, with a condvar so stream waiters block on a change
/// instead of polling (docs/RULES.md §1). `notify` bumps the generation;
/// `close` wakes every waiter with the closed flag set.
pub struct EventBroadcaster {
    state: Mutex<BroadcasterState>,
    changed: Condvar,
}

impl EventBroadcaster {
    /// A fresh broadcaster: generation 0, open.
    pub fn new() -> Self {
        Self {
            state: Mutex::new(BroadcasterState {
                generation: 0,
                closed: false,
            }),
            changed: Condvar::new(),
        }
    }

    /// Bump the generation and wake every waiting stream.
    pub fn notify(&self) {
        {
            let mut st = self.state.lock().unwrap();
            st.generation += 1;
        }
        self.changed.notify_all();
    }

    /// Close the broadcaster: every waiting stream wakes and exits.
    pub fn close(&self) {
        {
            let mut st = self.state.lock().unwrap();
            st.closed = true;
        }
        self.changed.notify_all();
    }

    /// The current generation.
    pub fn generation(&self) -> u64 {
        self.state.lock().unwrap().generation
    }

    /// Block until the generation passes `since` or the broadcaster is
    /// closed; returns whether it is still open. A spurious wakeup or a
    /// poisoned lock simply re-checks the state.
    pub fn wait_for_change(&self, since: u64) -> bool {
        let mut st = self.state.lock().unwrap();
        while st.generation == since && !st.closed {
            st = self.changed.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        !st.closed
    }
}

impl Default for EventBroadcaster {
    fn default() -> Self {
        Self::new()
    }
}

/// A claimed stream-client slot: the active count is bumped on claim and
/// dropped on drop, so the slot is released whatever ends the stream.
struct StreamSlot {
    clients: Arc<AtomicUsize>,
}

impl StreamSlot {
    /// Claim one of the `MAX_STREAM_CLIENTS` slots with a
    /// compare-exchange loop; `None` when the server is full.
    fn claim(clients: &Arc<AtomicUsize>) -> Option<Self> {
        let mut current = clients.load(Ordering::Acquire);
        loop {
            if current >= MAX_STREAM_CLIENTS {
                return None;
            }
            match clients.compare_exchange(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Some(StreamSlot {
                        clients: clients.clone(),
                    })
                }
                Err(actual) => current = actual,
            }
        }
    }
}

impl Drop for StreamSlot {
    fn drop(&mut self) {
        self.clients.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Block on `accept()` and handle each connection on its own thread,
/// waking the SSE streams through `broadcaster`. Each accepted stream
/// gets a read timeout of `read_timeout`, the one allowed exception at
/// the listener boundary (docs/RULES.md §1). The active stream client
/// counter is per server instance, never a process-wide static, so
/// parallel servers (and tests) never interfere with each other.
pub fn serve_http_with_broadcaster(
    listener: TcpListener,
    registry: PathBuf,
    token: String,
    read_timeout: Duration,
    broadcaster: Arc<EventBroadcaster>,
) {
    let clients = Arc::new(AtomicUsize::new(0));
    let rate_limiter = Arc::new(RateLimiter::new());
    for stream in listener.incoming().flatten() {
        // A stalled client must not hold its handler thread forever: a
        // read that times out is an I/O error, the thread ends and drops
        // the stream, which closes the connection.
        if let Err(e) = stream.set_read_timeout(Some(read_timeout)) {
            eprintln!("fabricated: cannot set the control read timeout: {e}");
        }
        let registry = registry.clone();
        let token = token.clone();
        let broadcaster = broadcaster.clone();
        let clients = clients.clone();
        let rate_limiter = rate_limiter.clone();
        std::thread::spawn(move || {
            let _ = handle_connection_with(
                stream,
                &registry,
                &token,
                &broadcaster,
                &clients,
                &rate_limiter,
            );
        });
    }
}

/// [`serve_http_with_broadcaster`] with a fresh, private broadcaster:
/// the backwards-compatible entry point for servers that do not push.
pub fn serve_http(listener: TcpListener, registry: PathBuf, token: String, read_timeout: Duration) {
    serve_http_with_broadcaster(
        listener,
        registry,
        token,
        read_timeout,
        Arc::new(EventBroadcaster::new()),
    );
}

/// Handle one connection: read one request, write one response, and
/// return the status that was sent. A private broadcaster and client
/// counter stand in for the server's, so the stream endpoint behaves
/// exactly as it does behind [`serve_http_with_broadcaster`].
pub fn handle_connection(stream: TcpStream, registry: &Path, token: &str) -> std::io::Result<u16> {
    let broadcaster = EventBroadcaster::new();
    let clients = Arc::new(AtomicUsize::new(0));
    let rate_limiter = Arc::new(RateLimiter::new());
    handle_connection_with(
        stream,
        registry,
        token,
        &broadcaster,
        &clients,
        &rate_limiter,
    )
}

/// The one connection pipeline with the server's broadcaster, client
/// counter and rate limiter.
fn handle_connection_with(
    stream: TcpStream,
    registry: &Path,
    token: &str,
    broadcaster: &EventBroadcaster,
    clients: &Arc<AtomicUsize>,
    rate_limiter: &Arc<RateLimiter>,
) -> std::io::Result<u16> {
    let mut conn = BufReader::new(stream);
    let outcome = match read_request(&mut conn) {
        Err(RequestError::Io(e)) => return Err(e),
        Err(RequestError::Bad) => {
            Outcome::Response(json_response(400, &json!({ "error": "bad request" })))
        }
        Err(RequestError::TooLarge) => {
            Outcome::Response(json_response(413, &json!({ "error": "payload too large" })))
        }
        Ok(req) => handle_request(
            &req,
            registry,
            token,
            broadcaster,
            clients,
            rate_limiter,
            conn.get_mut(),
        ),
    };
    let status = outcome.status();
    if let Outcome::Response(response) = &outcome {
        let mut stream = conn.into_inner();
        write_response(&mut stream, response)?;
    }
    Ok(status)
}

/// What one request produced: a fixed response to write after the
/// handler returns, or an SSE stream that was served inline (the head
/// and every chunk already written and flushed).
enum Outcome {
    Response(Response),
    Streamed(u16),
}

impl Outcome {
    fn status(&self) -> u16 {
        match self {
            Outcome::Response(r) => r.status,
            Outcome::Streamed(s) => *s,
        }
    }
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

/// The one per-request pipeline: the principal authentication (401/429),
/// the role and scope checks (403), the JSON body, and the dispatch.
/// The order is fixed: an unauthenticated request is answered 401 before
/// the path is consulted, so an unknown path cannot be probed without a
/// token.
fn handle_request(
    req: &Request,
    registry: &Path,
    token: &str,
    broadcaster: &EventBroadcaster,
    clients: &Arc<AtomicUsize>,
    rate_limiter: &RateLimiter,
    stream: &mut TcpStream,
) -> Outcome {
    let ip = stream
        .peer_addr()
        .map(|a| a.ip().to_string())
        .unwrap_or_default();
    let provided = req
        .header("authorization")
        .strip_prefix("Bearer ")
        .unwrap_or("");
    // A missing or unknown token: a uniform 401 (no `Server:` header —
    // `write_response` sends none), or a 429 after repeated failures
    // from one client IP within the window. With an empty legacy token
    // and no principals every request is refused: a misconfigured
    // daemon must not open an unauthenticated control API.
    let principals = load_principals(registry, token);
    let Some(principal) = authenticate(provided, &principals) else {
        if rate_limiter.is_limited(&ip) {
            audit(
                registry,
                None,
                &json!({
                    "kind": "auth_failure",
                    "ip": ip,
                    "rate_limited": true,
                    "ts": now_secs(),
                }),
            );
            return Outcome::Response(json_response(429, &json!({ "error": "too many requests" })));
        }
        rate_limiter.record_failure(&ip);
        audit(
            registry,
            None,
            &json!({
                "kind": "auth_failure",
                "ip": ip,
                "ts": now_secs(),
            }),
        );
        return Outcome::Response(json_response(401, &json!({ "error": "unauthorized" })));
    };
    let path = req.target.split('?').next().unwrap_or("");
    let is_call = path == "/api/v1/call" && req.method == "POST";
    let is_stream = path == "/api/v1/events/stream" && req.method == "GET";
    let is_feed =
        matches!(path, "/api/v1/feed.atom" | "/api/v1/notifications") && req.method == "GET";
    let is_probe = matches!(path, "/healthz" | "/metrics") && req.method == "GET";
    // A call: parse the body and extract the method first, so bad json
    // and a missing method are answered 400 before the role and scope
    // checks run.
    let (parsed, method) = if is_call {
        let parsed: Value = match serde_json::from_slice(&req.body) {
            Ok(v) => v,
            Err(e) => {
                return Outcome::Response(json_response(
                    400,
                    &json!({ "error": format!("bad json: {e}") }),
                ))
            }
        };
        let method = match parsed.get("method").and_then(Value::as_str) {
            Some(m) => m.to_owned(),
            None => {
                return Outcome::Response(json_response(400, &json!({ "error": "missing method" })))
            }
        };
        (parsed, method)
    } else {
        (Value::Null, String::new())
    };
    // The project the request targets: `params.project` of a call,
    // `?project=` of the stream (possibly `*`), none for the feeds.
    let target_project: Option<String> = if is_call {
        parsed
            .get("params")
            .and_then(|p| p.get("project"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    } else if is_stream {
        query_param(req, "project")
    } else {
        None
    };
    // The role check applies to a call for a known method only: the
    // tiers are cumulative and super-admin is the top tier, so the
    // known methods are exactly the ones `dispatch_method` handles. An
    // unknown method skips both checks and falls through to the
    // dispatch's 404.
    let known_method = is_call && role_allows(RemoteRole::SuperAdmin, &method);
    if known_method && !role_allows(principal.role, &method) {
        audit(
            registry,
            target_project.as_deref(),
            &json!({
                "kind": "denied",
                "reason": "role",
                "ip": ip,
                "principal": principal.name,
                "role": role_str(principal.role),
                "method": method,
                "project": target_project,
                "ts": now_secs(),
            }),
        );
        return Outcome::Response(json_response(403, &json!({ "error": "forbidden" })));
    }
    // The scope check applies to the stream, the feeds, the probes and
    // to a call for a known method: a scoped principal is refused
    // before the project's existence is resolved, so the body never
    // reveals whether it exists. When the project is omitted, the
    // effective targets are what the request resolves to — the selected
    // project for a call that resolves one and for the feeds and the
    // probes, the selected project (or every registered one) for the
    // stream — and any of them outside the scope is refused.
    let targets = if is_stream || is_feed || is_probe || known_method {
        effective_targets(
            registry,
            is_call,
            is_stream,
            is_feed || is_probe,
            &method,
            target_project.as_deref(),
        )
    } else {
        Vec::new()
    };
    // A probe with no project selected serves only system state, so a
    // scoped principal (whose scope is a list of projects) is refused:
    // there is no selected project in its scope to serve.
    let probe_refused = is_probe && targets.is_empty() && !principal.projects.is_empty();
    if probe_refused
        || targets
            .iter()
            .any(|t| !scope_allows(principal, Some(t.as_str())))
    {
        let audit_project = target_project.clone().or_else(|| targets.first().cloned());
        audit(
            registry,
            audit_project.as_deref(),
            &json!({
                "kind": "denied",
                "reason": "scope",
                "ip": ip,
                "principal": principal.name,
                "role": role_str(principal.role),
                "method": if is_stream {
                    "events/stream"
                } else if is_feed || is_probe {
                    path
                } else {
                    method.as_str()
                },
                "project": audit_project,
                "ts": now_secs(),
            }),
        );
        return Outcome::Response(json_response(403, &json!({ "error": "forbidden" })));
    }
    match path {
        // The two L16b QA feeds, behind the same bearer check: GET only.
        "/api/v1/feed.atom" | "/api/v1/notifications" if req.method == "GET" => {
            Outcome::Response(feed_response(path, registry))
        }
        "/api/v1/feed.atom" | "/api/v1/notifications" => Outcome::Response(json_response(
            405,
            &json!({ "error": "method not allowed" }),
        )),
        // The health and metrics probes (specs/health-observability.md),
        // behind the same bearer check: GET only.
        "/healthz" | "/metrics" if req.method == "GET" => {
            Outcome::Response(probe_response(path, registry, principal))
        }
        "/healthz" | "/metrics" => Outcome::Response(json_response(
            405,
            &json!({ "error": "method not allowed" }),
        )),
        // The SSE stream of inbox events, behind the same bearer check:
        // GET only.
        "/api/v1/events/stream" if req.method == "GET" => {
            handle_stream(req, registry, broadcaster, clients, stream)
        }
        "/api/v1/events/stream" => Outcome::Response(json_response(
            405,
            &json!({ "error": "method not allowed" }),
        )),
        "/api/v1/call" if req.method == "POST" => {
            let params = parsed.get("params").cloned().unwrap_or_else(|| json!({}));
            let (status, body, ok): (u16, Value, bool) =
                match dispatch_method(registry, &method, &params) {
                    Ok(v) => (200, v, true),
                    Err(DispatchError::NotFound(m)) => (404, json!({ "error": m }), false),
                    Err(DispatchError::BadRequest(m)) => (400, json!({ "error": m }), false),
                };
            // A scoped principal sees only its own projects: the
            // `list_projects` result is filtered to the scope rather
            // than refused, so it reveals nothing about the projects
            // the principal cannot see.
            let body =
                if status == 200 && method == "list_projects" && !principal.projects.is_empty() {
                    list_projects_scoped(body, &principal.projects)
                } else {
                    body
                };
            if is_mutating(&method) {
                audit(
                    registry,
                    target_project.as_deref(),
                    &json!({
                        "kind": "mutating_call",
                        "ip": ip,
                        "principal": principal.name,
                        "role": role_str(principal.role),
                        "method": method,
                        "project": target_project,
                        "ok": ok,
                        "ts": now_secs(),
                    }),
                );
            }
            Outcome::Response(json_response(status, &body))
        }
        "/api/v1/call" => Outcome::Response(json_response(
            405,
            &json!({ "error": "method not allowed" }),
        )),
        _ => Outcome::Response(json_response(404, &json!({ "error": "not found" }))),
    }
}

/// The SSE stream endpoint (GH-137, pillar 2): `GET /api/v1/events/stream`
/// with an optional `?project=<name>` or `?project=*` filter. The bearer
/// check ran before the path was consulted. The answer is chunked: the
/// 200 head, one replay frame per missed event (filtered by
/// `Last-Event-ID`, bounded to the most recent 200), then one frame per
/// new inbox event — woken by the broadcaster, never by a timer.
fn handle_stream(
    req: &Request,
    registry: &Path,
    broadcaster: &EventBroadcaster,
    clients: &Arc<AtomicUsize>,
    stream: &mut TcpStream,
) -> Outcome {
    // Resolve the project filter against the registry: `*` streams every
    // registered project, a name streams that one (404 when
    // unregistered), and an absent filter streams the selected project —
    // or every registered one when nothing is selected, answering an
    // empty stream when the registry is missing or empty.
    let reg = crate::projects::load(registry).unwrap_or_default();
    let filter = query_param(req, "project");
    let targets: Vec<crate::projects::ProjectEntry> = match filter.as_deref() {
        Some("*") => reg.projects.clone(),
        Some(name) => match reg.projects.iter().find(|p| p.name == name) {
            Some(p) => vec![p.clone()],
            None => {
                return Outcome::Response(json_response(
                    404,
                    &json!({ "error": format!("unknown project {name}") }),
                ))
            }
        },
        None => match reg.selected.as_deref() {
            Some(name) => reg
                .projects
                .iter()
                .find(|p| p.name == name)
                .cloned()
                .into_iter()
                .collect(),
            None => reg.projects.clone(),
        },
    };
    // Claim a bounded stream-client slot; the guard releases it on drop,
    // whatever ends the stream.
    let Some(_slot) = StreamSlot::claim(clients) else {
        return Outcome::Response(json_response(
            503,
            &json!({ "error": "too many stream clients" }),
        ));
    };
    // Each target's state root and scrub config, re-read per connection:
    // a project whose config does not load has no known state root and
    // no events to stream.
    let mut sources: Vec<StreamSource> = Vec::new();
    for p in &targets {
        if let Ok(cfg) = crate::config::Config::load_resolved(&p.config) {
            sources.push(StreamSource {
                name: p.name.clone(),
                state_root: cfg.factory.state_root.clone(),
                cfg,
            });
        }
    }
    let head = "HTTP/1.1 200 OK\r\n\
                Content-Type: text/event-stream\r\n\
                Cache-Control: no-cache\r\n\
                Transfer-Encoding: chunked\r\n\
                \r\n";
    if stream.write_all(head.as_bytes()).is_err() || stream.flush().is_err() {
        return Outcome::Streamed(200);
    }
    let last_id = req.header("last-event-id");
    // Read the generation before scanning the history: a notify that
    // lands between the scan and the wait then sees a stale generation
    // and wakes the loop for one more scan, so no event is missed.
    let mut gen = broadcaster.generation();
    let mut all: Vec<(String, Event)> = Vec::new();
    for s in &sources {
        if let Ok(events) = Inbox::attach(&s.state_root).history() {
            for e in events {
                all.push((s.name.clone(), e));
            }
        }
    }
    all.sort_by(|a, b| a.1.id.cmp(&b.1.id).then_with(|| a.0.cmp(&b.0)));
    // Every id this connection has seen, so the live loop never re-sends
    // a replayed or older event.
    let mut seen: HashSet<(String, String)> =
        all.iter().map(|(n, e)| (n.clone(), e.id.clone())).collect();
    let matching: Vec<&(String, Event)> = if last_id.is_empty() {
        all.iter().collect()
    } else {
        all.iter()
            .filter(|(_, e)| e.id.as_str() > last_id)
            .collect()
    };
    let replay: Vec<&(String, Event)> = if matching.len() > MAX_REPLAY_EVENTS {
        matching[matching.len() - MAX_REPLAY_EVENTS..].to_vec()
    } else {
        matching
    };
    let mut ok = true;
    for (name, event) in replay {
        if let Some(cfg) = sources.iter().find(|s| &s.name == name).map(|s| &s.cfg) {
            if !write_sse_frame(stream, name, event, cfg) {
                ok = false;
                break;
            }
        }
    }
    if !ok {
        return Outcome::Streamed(200);
    }
    loop {
        // Scan for events that landed since the last scan.
        let mut fresh: Vec<(String, Event)> = Vec::new();
        for s in &sources {
            if let Ok(events) = Inbox::attach(&s.state_root).history() {
                for e in events {
                    let name = s.name.clone();
                    if !seen.contains(&(name.clone(), e.id.clone()))
                        && (last_id.is_empty() || e.id.as_str() > last_id)
                    {
                        fresh.push((name, e));
                    }
                }
            }
        }
        fresh.sort_by(|a, b| a.1.id.cmp(&b.1.id).then_with(|| a.0.cmp(&b.0)));
        for (name, event) in fresh {
            seen.insert((name.clone(), event.id.clone()));
            if let Some(cfg) = sources.iter().find(|s| s.name == name).map(|s| &s.cfg) {
                if !write_sse_frame(stream, &name, &event, cfg) {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            break;
        }
        if !broadcaster.wait_for_change(gen) {
            break;
        }
        gen = broadcaster.generation();
    }
    Outcome::Streamed(200)
}

/// One streamed project: its name, the state root its inbox lives under,
/// and the config whose `[secrets.*]` values the frames are scrubbed of.
struct StreamSource {
    name: String,
    state_root: PathBuf,
    cfg: crate::config::Config,
}

/// Write one SSE event as one HTTP/1.1 chunk and flush: the frame's
/// `id:`, `event:` and `data:` lines, the data scrubbed of every
/// `[secrets.*]` value of the project's config. `false` when the client
/// is gone.
fn write_sse_frame(
    stream: &mut TcpStream,
    name: &str,
    event: &Event,
    cfg: &crate::config::Config,
) -> bool {
    let frame = sse_frame(name, event, cfg);
    let chunk = format!("{:x}\r\n{frame}\r\n", frame.len());
    stream.write_all(chunk.as_bytes()).is_ok() && stream.flush().is_ok()
}

/// The SSE frame of one event: `id:`, `event:` and the scrubbed `data:`
/// JSON, blank-line terminated. The `summary` is the compact JSON of the
/// payload, so any payload field survives the round trip — and the scrub
/// reaches it.
fn sse_frame(name: &str, event: &Event, cfg: &crate::config::Config) -> String {
    let mut data = json!({
        "project": name,
        "kind": event.kind,
        "ticket": event
            .payload
            .get("ticket")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        "ts_ms": event.emitted_at_ms,
        "summary": event.payload.to_string(),
    });
    // The QA and land verdicts name their request, so the client can
    // correlate the frame with a `land.status` answer.
    if matches!(
        event.kind.as_str(),
        "qa.finished" | "land.passed" | "land.failed"
    ) {
        if let Some(request_id) = event.payload.get("request_id") {
            data["request_id"] = request_id.clone();
        }
    }
    let scrubbed = crate::worker::scrub_secrets(cfg, &data.to_string());
    format!(
        "id: {}\nevent: {}\ndata: {}\n\n",
        event.id, event.kind, scrubbed
    )
}

/// The value of the `name` query parameter of the request target, if
/// present (the first occurrence wins; no percent-decoding — project
/// names need none).
fn query_param(req: &Request, name: &str) -> Option<String> {
    let query = req.target.split_once('?')?.1;
    query.split('&').find_map(|pair| {
        pair.split_once('=')
            .and_then(|(k, v)| (k == name).then(|| v.to_owned()))
    })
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

/// The selected project's name, resolved config and state root, re-read
/// per request: `None` when the registry, the selection or the config
/// cannot be loaded.
fn selected_probe_source(registry: &Path) -> Option<(String, crate::config::Config, PathBuf)> {
    let reg = crate::projects::load(registry).ok()?;
    let name = reg.selected.clone()?;
    let config_path = crate::projects::resolve(&reg, None).ok()?;
    let cfg = crate::config::Config::load_resolved(&config_path).ok()?;
    let state_root = cfg.factory.state_root.clone();
    Some((name, cfg, state_root))
}

/// The health and metrics probes (specs/health-observability.md):
/// `GET /healthz` answers the daemon status, the system state, the
/// runner state and the recent error-class events as scrubbed JSON, and
/// `GET /metrics` answers the Prometheus text exposition derived only
/// from recorded state. Both sit behind the same bearer, role and
/// project-scope checks as the feeds (the selected project), are open
/// to every authenticated role, and are disabled to the uniform 404 by
/// the selected project's `[remote] healthz_enabled` /
/// `metrics_enabled` (absent or `true` serves). Every request appends
/// one telemetry line; a telemetry write failure never fails the
/// request.
fn probe_response(path: &str, registry: &Path, principal: &Principal) -> Response {
    let Some((project, cfg, state_root)) = selected_probe_source(registry) else {
        return probe_system_only(path, registry, principal);
    };
    let enabled = match path {
        "/healthz" => cfg.remote.healthz_enabled.unwrap_or(true),
        _ => cfg.remote.metrics_enabled.unwrap_or(true),
    };
    if !enabled {
        telemetry(
            registry,
            Some(project.as_str()),
            path,
            principal,
            false,
            Some("disabled"),
            None,
        );
        return json_response(404, &json!({ "error": "not found" }));
    }
    let events = Inbox::attach(&state_root).history().unwrap_or_default();
    let tel = ProbeTelemetry::from_events(&events);
    let (body, fault) = if path == "/healthz" {
        (
            healthz_value(&state_root, registry, &events).to_string(),
            None,
        )
    } else {
        metrics_text(&state_root, registry, &cfg, &events, &tel)
    };
    let body = crate::worker::scrub_secrets(&cfg, &body);
    telemetry(
        registry,
        Some(project.as_str()),
        path,
        principal,
        true,
        fault.as_deref(),
        Some(&tel),
    );
    Response {
        status: 200,
        content_type: if path == "/healthz" {
            "application/json"
        } else {
            "text/plain; version=0.0.4; charset=utf-8"
        },
        body,
    }
}

/// No selected project: the probes answer with the system state only —
/// no project events or metrics, and no read of the registry's parent
/// directory as a state root (a placeholder config has no secrets to
/// scrub, and the parent is not a state root to read). The system state
/// is probed on the registry's parent directory, so the disk gauge still
/// reports the filesystem the state would live on.
fn probe_system_only(path: &str, registry: &Path, principal: &Principal) -> Response {
    let dir = registry.parent().map(Path::to_path_buf).unwrap_or_default();
    let body = if path == "/healthz" {
        json!({
            "ok": true,
            "version": env!("CARGO_PKG_VERSION"),
            "system": crate::hardware::system_state(&dir),
        })
        .to_string()
    } else {
        let mut out = String::new();
        out.push_str("# HELP fabricate_up Whether the /metrics scrape succeeded.\n");
        out.push_str("# TYPE fabricate_up gauge\n");
        out.push_str("fabricate_up 1\n");
        system_gauges(&mut out, &dir);
        out
    };
    telemetry(
        registry,
        None,
        path,
        principal,
        true,
        None,
        Some(&ProbeTelemetry::from_events(&[])),
    );
    Response {
        status: 200,
        content_type: if path == "/healthz" {
            "application/json"
        } else {
            "text/plain; version=0.0.4; charset=utf-8"
        },
        body,
    }
}

/// The `/healthz` body: the daemon `ok` and `version`, the system state
/// on the state root, the runner state of the selected project's QA
/// records, and the recent error-class inbox events (capped).
fn healthz_value(state_root: &Path, registry: &Path, events: &[Event]) -> Value {
    let system = crate::hardware::system_state(state_root);
    let records = crate::qa::feed_source(registry)
        .map(|(_, records)| records)
        .unwrap_or_default();
    let runners: Vec<Value> = records
        .iter()
        .map(|rec| {
            json!({
                "request_id": rec.request_id,
                "state": rec.state,
                "mode": rec.request.mode,
                "verdict": rec.verdict,
            })
        })
        .collect();
    let errors: Vec<&Event> = events.iter().filter(|e| is_error_event(e)).collect();
    const MAX_RECENT_ERRORS: usize = 20;
    let start = errors.len().saturating_sub(MAX_RECENT_ERRORS);
    let recent_errors: Vec<Value> = errors[start..]
        .iter()
        .map(|e| {
            json!({
                "kind": e.kind,
                "ticket": e
                    .payload
                    .get("ticket")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                "ts_ms": e.emitted_at_ms,
                "summary": e.payload,
            })
        })
        .collect();
    json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "system": system,
        "runners": runners,
        "recent_errors": recent_errors,
    })
}

/// Whether the event is one of the error classes the health probe
/// reports: the failed deploys, gates, code runs and plan rounds, and
/// the non-ok job finishes.
fn is_error_event(e: &Event) -> bool {
    matches!(
        e.kind.as_str(),
        "deploy.failed" | "gate.failed" | "code.failed" | "plan.revise" | "plan.escalated"
    ) || (e.kind == "job.finished" && e.payload.get("status") != Some(&json!("ok")))
}

/// The `/metrics` body: the Prometheus text exposition derived only from
/// recorded state — the system gauges, the project coverage percent,
/// the advisories by severity, the deploy outcomes and rollbacks, the
/// /land verdicts, the per-lane cycle times, the grill round counts with
/// the rejection rate, the grinder bench, the flake rate and the open
/// tickets by stage. The second return is the fault reason when a
/// derivation failed.
fn metrics_text(
    state_root: &Path,
    registry: &Path,
    cfg: &crate::config::Config,
    events: &[Event],
    tel: &ProbeTelemetry,
) -> (String, Option<String>) {
    let mut fault = None;
    let mut out = String::new();
    prom_gauge(
        &mut out,
        "fabricate_up",
        "Whether the fabricate daemon is up.",
        1.0,
    );

    system_gauges(&mut out, state_root);

    // The coverage percent, from the project status when it derives.
    match crate::project_view::project_status(cfg) {
        Ok(status) => {
            if let Some(percent) = status["coverage"]["project"]["percent"].as_f64() {
                prom_gauge(
                    &mut out,
                    "fabricate_coverage_percent",
                    "The project coverage percent.",
                    percent,
                );
            }
        }
        Err(e) => fault = Some(format!("coverage: {e}")),
    }

    // The QA records: the advisories, the flake rate and the latest
    // grinder run all derive from them.
    let records = crate::qa::feed_source(registry)
        .map(|(_, records)| records)
        .unwrap_or_default();
    let grinder_rec = records
        .iter()
        .rev()
        .find(|r| r.grinder.as_ref().is_some_and(|g| g.status == "ran"));

    // The advisories by severity, from the QA records' deps findings and
    // the latest grinder run's security findings.
    let mut severities: std::collections::BTreeMap<&'static str, u64> =
        std::collections::BTreeMap::new();
    for rec in &records {
        for finding in rec.deps.as_deref().unwrap_or_default() {
            if finding.status == "finding" {
                let severity = finding
                    .message
                    .as_deref()
                    .map(advisory_severity)
                    .unwrap_or("unknown");
                *severities.entry(severity).or_default() += 1;
            }
        }
    }
    if let Some(rec) = grinder_rec {
        if let Some(findings) = &rec
            .grinder
            .as_ref()
            .expect("a ran grinder record")
            .security_findings
        {
            for finding in findings {
                let severity = advisory_severity(&finding.message);
                *severities.entry(severity).or_default() += 1;
            }
        }
    }
    if !severities.is_empty() {
        out.push_str(
            "# HELP fabricate_advisories_total The dependency and security advisories by severity.\n",
        );
        out.push_str("# TYPE fabricate_advisories_total counter\n");
        for (severity, count) in &severities {
            out.push_str(&format!(
                "fabricate_advisories_total{{severity=\"{severity}\"}} {count}\n"
            ));
        }
    }

    // The deploy outcomes from the events, the rollbacks from the
    // merge-train deploy records.
    let deploy_pass = events.iter().filter(|e| e.kind == "deploy.done").count();
    let deploy_fail = events.iter().filter(|e| e.kind == "deploy.failed").count();
    let rollbacks = count_rollbacks(state_root);
    out.push_str("# HELP fabricate_deploys_total The deploy outcomes.\n");
    out.push_str("# TYPE fabricate_deploys_total counter\n");
    out.push_str(&format!(
        "fabricate_deploys_total{{result=\"pass\"}} {deploy_pass}\n"
    ));
    out.push_str(&format!(
        "fabricate_deploys_total{{result=\"fail\"}} {deploy_fail}\n"
    ));
    out.push_str("# HELP fabricate_rollbacks_total The deploys that ran a rollback.\n");
    out.push_str("# TYPE fabricate_rollbacks_total counter\n");
    out.push_str(&format!("fabricate_rollbacks_total {rollbacks}\n"));

    // The /land verdicts from the land events.
    let land_passed = events.iter().filter(|e| e.kind == "land.passed").count();
    let land_failed = events.iter().filter(|e| e.kind == "land.failed").count();
    out.push_str("# HELP fabricate_land_verdicts_total The /land verdicts by result.\n");
    out.push_str("# TYPE fabricate_land_verdicts_total counter\n");
    out.push_str(&format!(
        "fabricate_land_verdicts_total{{result=\"passed\"}} {land_passed}\n"
    ));
    out.push_str(&format!(
        "fabricate_land_verdicts_total{{result=\"failed\"}} {land_failed}\n"
    ));

    // The per-lane cycle times, from the claimed-to-finished durations.
    if !tel.lanes.is_empty() {
        out.push_str(
            "# HELP fabricate_lane_cycle_time_ms The job cycle time per lane, in milliseconds.\n",
        );
        out.push_str("# TYPE fabricate_lane_cycle_time_ms gauge\n");
        for (lane, d) in &tel.lanes {
            let line = |stat: &str, value: f64| {
                format!(
                    "fabricate_lane_cycle_time_ms{{lane=\"{}\",stat=\"{stat}\"}} {value}\n",
                    prom_label(lane)
                )
            };
            out.push_str(&line("count", d.count as f64));
            out.push_str(&line("total_ms", d.total_ms as f64));
            if let Some(v) = d.min_ms {
                out.push_str(&line("min_ms", v as f64));
            }
            if let Some(v) = d.max_ms {
                out.push_str(&line("max_ms", v as f64));
            }
            if let Some(v) = d.mean_ms {
                out.push_str(&line("mean_ms", v as f64));
            }
        }
    }

    // The grill rounds, with the rejection rate over the decided rounds.
    out.push_str("# HELP fabricate_grill_rounds_total The grill plan rounds by outcome.\n");
    out.push_str("# TYPE fabricate_grill_rounds_total counter\n");
    out.push_str(&format!(
        "fabricate_grill_rounds_total{{result=\"rejected\"}} {}\n",
        tel.grill_rejected
    ));
    out.push_str(&format!(
        "fabricate_grill_rounds_total{{result=\"approved\"}} {}\n",
        tel.grill_approved
    ));
    out.push_str(
        "# HELP fabricate_grill_rejection_rate The rejected grill rounds over the decided rounds.\n",
    );
    out.push_str("# TYPE fabricate_grill_rejection_rate gauge\n");
    out.push_str(&format!(
        "fabricate_grill_rejection_rate {}\n",
        tel.rejection_rate()
    ));

    // The grinder bench baseline, from the saved baseline file.
    let baseline = std::fs::read_to_string(
        state_root
            .join("state")
            .join("qa")
            .join("grinder-baseline.json"),
    )
    .ok()
    .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    .and_then(|v| v.as_object().cloned());
    if let Some(b) = &baseline {
        out.push_str(
            "# HELP fabricate_grinder_baseline_latency_ms The grinder bench baseline latency, in milliseconds.\n",
        );
        out.push_str("# TYPE fabricate_grinder_baseline_latency_ms gauge\n");
        for metric in ["p50_latency_ms", "p95_latency_ms", "p99_latency_ms"] {
            if let Some(v) = b.get(metric).and_then(Value::as_f64) {
                out.push_str(&format!(
                    "fabricate_grinder_baseline_latency_ms{{metric=\"{metric}\"}} {}\n",
                    fmt_metric(v)
                ));
            }
        }
        if let Some(v) = b.get("peak_rss_kb").and_then(Value::as_f64) {
            prom_gauge(
                &mut out,
                "fabricate_grinder_baseline_rss_kb",
                "The grinder bench baseline peak RSS, in KiB.",
                v,
            );
        }
    }

    // The latest grinder run's bench regressions and hotspot count.
    if let Some(rec) = grinder_rec {
        let g = rec.grinder.as_ref().unwrap();
        if let Some(regressions) = &g.bench_regressions {
            if !regressions.is_empty() {
                out.push_str(
                    "# HELP fabricate_grinder_bench The latest grinder run's bench values against the baseline.\n",
                );
                out.push_str("# TYPE fabricate_grinder_bench gauge\n");
                for reg in regressions {
                    let metric = prom_label(&reg.metric);
                    out.push_str(&format!(
                        "fabricate_grinder_bench{{metric=\"{metric}\",stat=\"baseline\"}} {}\n",
                        fmt_metric(reg.baseline)
                    ));
                    out.push_str(&format!(
                        "fabricate_grinder_bench{{metric=\"{metric}\",stat=\"actual\"}} {}\n",
                        fmt_metric(reg.actual)
                    ));
                    out.push_str(&format!(
                        "fabricate_grinder_bench{{metric=\"{metric}\",stat=\"pct\"}} {}\n",
                        fmt_metric(reg.pct)
                    ));
                }
            }
        }
        if let Some(hotspots) = &g.hotspots {
            prom_gauge(
                &mut out,
                "fabricate_grinder_hotspots",
                "The latest grinder run's hotspot count.",
                hotspots.len() as f64,
            );
        }
    }

    // The flake rate over the QA records' failure packets.
    let mut flaky = 0u64;
    let mut total_failures = 0u64;
    for rec in &records {
        if let Some(failures) = &rec.failures {
            for f in failures {
                total_failures += 1;
                if f.flaky {
                    flaky += 1;
                }
            }
        }
    }
    let flake_rate = if total_failures == 0 {
        0.0
    } else {
        flaky as f64 / total_failures as f64
    };
    prom_gauge(
        &mut out,
        "fabricate_flake_rate",
        "The flaky failures over all failure packets.",
        flake_rate,
    );

    // The open tickets by stage.
    if let Ok(entries) = crate::ticket_view::list(cfg) {
        let mut by_stage: std::collections::BTreeMap<String, u64> =
            std::collections::BTreeMap::new();
        for e in &entries {
            if e["open"] == json!(true) {
                let stage = e["stage"].as_str().unwrap_or("unknown").to_owned();
                *by_stage.entry(stage).or_default() += 1;
            }
        }
        if !by_stage.is_empty() {
            out.push_str("# HELP fabricate_open_tickets The open tickets by stage.\n");
            out.push_str("# TYPE fabricate_open_tickets gauge\n");
            for (stage, count) in &by_stage {
                out.push_str(&format!(
                    "fabricate_open_tickets{{stage=\"{}\"}} {count}\n",
                    prom_label(stage)
                ));
            }
        }
    }

    (out, fault)
}

/// The system gauges of the `/metrics` exposition: the CPU, RAM and disk
/// capacity of the machine serving `dir` (the same non-benchmarking probe
/// the health endpoint reports).
fn system_gauges(out: &mut String, dir: &Path) {
    let system = crate::hardware::system_state(dir);
    prom_gauge(
        out,
        "fabricate_system_cpu_logical_cores",
        "The logical CPU cores.",
        system.cpu.logical_cores as f64,
    );
    if let Some(cores) = system.cpu.physical_cores {
        prom_gauge(
            out,
            "fabricate_system_cpu_physical_cores",
            "The physical CPU cores.",
            cores as f64,
        );
    }
    if let Some(total) = system.ram.total_mib {
        prom_gauge(
            out,
            "fabricate_system_ram_total_mib",
            "The total RAM in MiB.",
            total as f64,
        );
    }
    if let Some(available) = system.ram.available_mib {
        prom_gauge(
            out,
            "fabricate_system_ram_available_mib",
            "The available RAM in MiB.",
            available as f64,
        );
    }
    if let Some(total) = system.disk.total_gib {
        prom_gauge(
            out,
            "fabricate_system_disk_total_gib",
            "The total disk GiB where the state root lives.",
            total as f64,
        );
    }
    if let Some(free) = system.disk.free_gib {
        prom_gauge(
            out,
            "fabricate_system_disk_free_gib",
            "The free disk GiB where the state root lives.",
            free as f64,
        );
    }
}

/// The rollbacks counted from the merge-train deploy records: one per
/// `targets` entry with a non-null `rollback_exit`. A missing,
/// unreadable or malformed record counts nothing.
fn count_rollbacks(state_root: &Path) -> u64 {
    let dir = state_root.join("state").join("merge-train").join("deploy");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return 0;
    };
    let mut rollbacks = 0u64;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(record) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if let Some(targets) = record.get("targets").and_then(Value::as_array) {
            for target in targets {
                if target.get("rollback_exit").is_some_and(|v| !v.is_null()) {
                    rollbacks += 1;
                }
            }
        }
    }
    rollbacks
}

/// The keyword class of one deps finding: `critical`, `high`, `medium`
/// or `low` when the message names it, `unknown` otherwise.
fn advisory_severity(message: &str) -> &'static str {
    let m = message.to_ascii_lowercase();
    if m.contains("critical") {
        "critical"
    } else if m.contains("high") {
        "high"
    } else if m.contains("medium") {
        "medium"
    } else if m.contains("low") {
        "low"
    } else {
        "unknown"
    }
}

/// The factory telemetry the probes derive from the recorded events: the
/// per-lane cycle times (the claimed-to-finished durations, the same
/// definitions as `/metrics`) and the grill round counts with the
/// rejection rate over the decided rounds. `/metrics` exposes it and the
/// `remote-telemetry.jsonl` log carries it on a successful probe, so both
/// read this one derivation.
struct ProbeTelemetry {
    /// lane -> its claimed-to-finished durations.
    lanes: std::collections::BTreeMap<String, crate::metrics::Durations>,
    /// The `plan.revise` and `plan.escalated` rounds.
    grill_rejected: u64,
    /// The `plan.approved` rounds.
    grill_approved: u64,
}

impl ProbeTelemetry {
    fn from_events(events: &[Event]) -> Self {
        let m = crate::metrics::summarize(events, 0, None);
        let lanes = m
            .lanes
            .into_iter()
            .map(|(lane, lm)| (lane, lm.durations))
            .collect();
        let grill_rejected = events
            .iter()
            .filter(|e| matches!(e.kind.as_str(), "plan.revise" | "plan.escalated"))
            .count() as u64;
        let grill_approved = events.iter().filter(|e| e.kind == "plan.approved").count() as u64;
        Self {
            lanes,
            grill_rejected,
            grill_approved,
        }
    }

    /// The rejection rate over the decided rounds; 0.0 when none.
    fn rejection_rate(&self) -> f64 {
        let decided = self.grill_rejected + self.grill_approved;
        if decided == 0 {
            0.0
        } else {
            self.grill_rejected as f64 / decided as f64
        }
    }

    /// The JSON the telemetry log carries: the per-lane cycle times and
    /// the grill counters with the rate.
    fn json(&self) -> Value {
        json!({
            "lanes": serde_json::to_value(&self.lanes).unwrap_or(Value::Null),
            "grill": {
                "rejected": self.grill_rejected,
                "approved": self.grill_approved,
                "rate": self.rejection_rate(),
            },
        })
    }
}

/// A metric value as Prometheus text: whole numbers without a decimal
/// point, other values with their shortest representation.
fn fmt_metric(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

/// One unlabelled `# HELP`/`# TYPE` gauge pair and its value line.
fn prom_gauge(out: &mut String, name: &str, help: &str, value: f64) {
    out.push_str(&format!(
        "# HELP {name} {help}\n# TYPE {name} gauge\n{name} {value}\n"
    ));
}

/// Escape a Prometheus label value: the backslash, the double quote and
/// the newline.
fn prom_label(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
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
        403 => "Forbidden",
        404 => "Not Found",
        429 => "Too Many Requests",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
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
