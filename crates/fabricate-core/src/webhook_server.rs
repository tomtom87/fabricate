//! Webhook server: one HTTP connection in, one inbox event out.
//!
//! [`handle_connection`] reads one HTTP/1.1 request by hand (no parser
//! crate), verifies the delivery with [`crate::webhook::translate`] and
//! answers with one response carrying `Connection: close`. [`serve`] blocks
//! on `accept()` and hands every connection to its own std thread: no
//! timers, no polling (docs/RULES.md §1). The one exception is the read
//! timeout on each accepted connection: a client that stalls without
//! finishing its request is closed instead of holding its handler thread
//! forever. The secret and the signature never appear in a response or a
//! log line.
//!
//! De-duplication: each accepted `X-GitHub-Delivery` id is remembered in
//! one small file under `seen_dir` (one file per id, holding the event id
//! it produced); a signed delivery whose id was already accepted is
//! answered 202 with the stored event id and writes no second inbox event.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use crate::inbox::Inbox;
use crate::webhook::{translate, Delivery, WebhookError};

/// A request line or a header line longer than this is refused (431).
const MAX_LINE: usize = 8 * 1024;
/// More headers than this is refused (431).
const MAX_HEADERS: usize = 64;
/// A body longer than this is refused (413) before a single byte is read.
const MAX_BODY: u64 = 1024 * 1024;
/// A delivery id longer than this is not remembered (treated like a
/// missing id).
const MAX_DELIVERY_ID: usize = 128;

/// How long an accepted connection may stall before it is closed: the
/// default for `[webhook] read_timeout_ms`.
pub const DEFAULT_READ_TIMEOUT: Duration = Duration::new(30, 0);

/// The most delivery records the seen store keeps: the default for
/// `[webhook] seen_limit`.
pub const DEFAULT_SEEN_LIMIT: usize = 1000;

/// One process-wide lock held across the seen-check, the emit and the
/// record, so two concurrent deliveries with the same id make one event.
static SEEN_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

/// The delivery context of one project: the signing secret, the inbox the
/// event lands in, and the de-dup store.
pub struct Target {
    pub secret: String,
    pub inbox: Inbox,
    pub seen_dir: PathBuf,
    pub seen_limit: usize,
}

/// A refusal the router sends without reading the body: status, optional
/// `Allow` header, small JSON body.
pub struct Reply {
    pub status: u16,
    pub allow: Option<&'static str>,
    pub body: String,
}

/// A refusal reply with a JSON body.
pub fn reply_error(status: u16, body: serde_json::Value) -> Reply {
    Reply {
        status,
        allow: None,
        body: body.to_string(),
    }
}

/// Handle one connection: read one request, write one response, and return
/// the status that was sent.
pub fn handle_connection(
    stream: TcpStream,
    secret: &str,
    path: &str,
    inbox: &Inbox,
    seen_dir: &Path,
    seen_limit: usize,
) -> std::io::Result<u16> {
    respond_head(stream, |conn, head| {
        route(conn, head, secret, path, inbox, seen_dir, seen_limit)
    })
}

/// Read one request head, answer it with `handle`, write the response, and
/// return the status that was sent. The one shared "head in, response out"
/// flow of [`handle_connection`] and [`serve_routed`]: head errors answer
/// 431/400, and a body the handler refused to read never is.
fn respond_head(
    stream: TcpStream,
    handle: impl FnOnce(&mut BufReader<TcpStream>, Head) -> Result<Outcome, RequestError>,
) -> std::io::Result<u16> {
    let mut conn = BufReader::new(stream);
    let outcome = match read_head(&mut conn) {
        Err(RequestError::TooLarge) => simple(431, None, "request header fields too large"),
        Err(RequestError::Bad) => simple(400, None, "bad request"),
        Err(RequestError::Io(e)) => return Err(e),
        Ok(head) => match handle(&mut conn, head) {
            Err(RequestError::Io(e)) => return Err(e),
            Err(RequestError::Bad) => simple(400, None, "bad content length"),
            // The body length is checked before the body is read, so this
            // arm cannot fire; refuse rather than panic if it ever does.
            Err(RequestError::TooLarge) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "request too large",
                ))
            }
            Ok(outcome) => outcome,
        },
    };
    let mut stream = conn.into_inner();
    write_response(&mut stream, outcome.status, outcome.allow, &outcome.body)?;
    Ok(outcome.status)
}

/// Block on `accept()` and handle each connection on its own thread
/// ([`accept_loop`]).
///
/// `seen_dir` is the de-dup store (`<state_root>/webhook/seen`), created on
/// start; when it cannot be created, deliveries are simply not
/// de-duplicated (none is lost).
pub fn serve(
    listener: TcpListener,
    secret: String,
    path: String,
    inbox: Inbox,
    seen_dir: &Path,
    seen_limit: usize,
    read_timeout: Duration,
) {
    if let Err(e) = std::fs::create_dir_all(seen_dir) {
        eprintln!("fabricated: cannot create the webhook seen dir {seen_dir:?}: {e}");
    }
    let seen_dir = seen_dir.to_path_buf();
    accept_loop(listener, read_timeout, move |stream| {
        let _ = handle_connection(stream, &secret, &path, &inbox, &seen_dir, seen_limit);
    });
}

/// The one accept loop of [`serve`] and [`serve_routed`]: block on
/// `accept()` and hand each connection to `handler` on its own thread.
///
/// Each accepted stream gets a read timeout of `read_timeout`: a client
/// that stalls without finishing its request is closed instead of holding
/// its handler thread forever — the one exception to the no-timers rule,
/// at the listener boundary only (docs/RULES.md §1).
fn accept_loop(
    listener: TcpListener,
    read_timeout: Duration,
    handler: impl Fn(TcpStream) + Send + Sync + 'static,
) {
    let handler = Arc::new(handler);
    for stream in listener.incoming().flatten() {
        // A stalled client must not hold its handler thread forever: a
        // read that times out is an I/O error, the thread ends and drops
        // the stream, which closes the connection.
        if let Err(e) = stream.set_read_timeout(Some(read_timeout)) {
            eprintln!("fabricated: cannot set the webhook read timeout: {e}");
        }
        let handler = Arc::clone(&handler);
        std::thread::spawn(move || handler(stream));
    }
}

/// Block on `accept()` and route each connection on its own thread
/// ([`accept_loop`]), the multiplexed listener: `route(method, target)`
/// decides which project a request is for on every well-formed head.
///
/// A non-POST is answered 405 with `Allow: POST` before `route` is
/// consulted, so an unknown or broken project cannot change the answer.
/// When `route` refuses, its [`Reply`] is sent without reading the body;
/// when it names a [`Target`], a POST is handed to the shared [`deliver`].
/// Each target's `seen_dir` is created on demand; when it cannot be
/// created, deliveries are simply not de-duplicated (none is lost), as
/// [`serve`] does at start.
pub fn serve_routed<F>(listener: TcpListener, read_timeout: Duration, route: F)
where
    F: Fn(&str, &str) -> Result<Target, Reply> + Send + Sync + 'static,
{
    let route = Arc::new(route);
    accept_loop(listener, read_timeout, move |stream| {
        let _ = respond_head(stream, |conn, head| {
            if head.method != "POST" {
                return Ok(simple(405, Some("POST"), "method not allowed"));
            }
            match route(&head.method, &head.target) {
                Err(reply) => Ok(Outcome {
                    status: reply.status,
                    allow: reply.allow,
                    body: reply.body,
                }),
                Ok(target) => {
                    let _ = std::fs::create_dir_all(&target.seen_dir);
                    deliver(
                        conn,
                        &head,
                        &target.secret,
                        &target.inbox,
                        &target.seen_dir,
                        target.seen_limit,
                    )
                }
            }
        });
    });
}

/// The request line and the headers, before the body.
struct Head {
    method: String,
    target: String,
    /// Lower-cased names, trimmed values, in arrival order.
    headers: Vec<(String, String)>,
}

impl Head {
    /// Case-insensitive lookup; the last value wins, empty when absent.
    fn get(&self, name: &str) -> &str {
        self.headers
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
            .unwrap_or("")
    }
}

/// The one response to send: status, optional `Allow` header, small JSON
/// (or empty) body.
struct Outcome {
    status: u16,
    allow: Option<&'static str>,
    body: String,
}

fn simple(status: u16, allow: Option<&'static str>, error: &str) -> Outcome {
    Outcome {
        status,
        allow,
        body: serde_json::json!({ "error": error }).to_string(),
    }
}

enum RequestError {
    Io(std::io::Error),
    /// A line over 8 KiB or more than 64 headers (431).
    TooLarge,
    /// Malformed request line or header line (400).
    Bad,
}

fn read_head(conn: &mut BufReader<TcpStream>) -> Result<Head, RequestError> {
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
    Ok(Head {
        method: method.to_owned(),
        target: target.to_owned(),
        headers,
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

/// Method and path checks for the single-project listener, then the
/// shared [`deliver`].
fn route(
    conn: &mut BufReader<TcpStream>,
    head: Head,
    secret: &str,
    path: &str,
    inbox: &Inbox,
    seen_dir: &Path,
    seen_limit: usize,
) -> Result<Outcome, RequestError> {
    if head.method != "POST" {
        return Ok(simple(405, Some("POST"), "method not allowed"));
    }
    if head.target != path {
        return Ok(simple(404, None, "not found"));
    }
    deliver(conn, &head, secret, inbox, seen_dir, seen_limit)
}

/// Length and signature checks, then the translate, de-duplicate and emit
/// step — the one shared per-delivery handling of the single-project and
/// the multiplexed listener. The body is read only after every check that
/// can refuse it has passed.
fn deliver(
    conn: &mut BufReader<TcpStream>,
    head: &Head,
    secret: &str,
    inbox: &Inbox,
    seen_dir: &Path,
    seen_limit: usize,
) -> Result<Outcome, RequestError> {
    let raw = head.get("content-length");
    if raw.is_empty() {
        return Ok(simple(411, None, "length required"));
    }
    let len = raw.parse::<u64>().map_err(|_| RequestError::Bad)?;
    if len > MAX_BODY {
        return Ok(simple(413, None, "payload too large"));
    }
    let mut body = vec![0u8; len as usize];
    conn.read_exact(&mut body).map_err(RequestError::Io)?;

    let delivery = Delivery {
        event: head.get("x-github-event").to_owned(),
        id: head.get("x-github-delivery").to_owned(),
        signature: head.get("x-hub-signature-256").to_owned(),
        body,
    };
    match translate(secret, &delivery) {
        Err(WebhookError::BadSignature) | Err(WebhookError::NoSecret) => {
            Ok(simple(401, None, "unauthorized"))
        }
        Err(WebhookError::BadBody) => Ok(simple(400, None, "bad body")),
        Ok(None) => Ok(Outcome {
            status: 204,
            allow: None,
            body: String::new(),
        }),
        Ok(Some(event)) => {
            // One process-wide lock across the check, the emit and the
            // record, so two concurrent deliveries with the same id make
            // one event.
            let _guard = SEEN_LOCK
                .get_or_init(Mutex::default)
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            // A missing or unsafe id is not de-duplicated: no file is read
            // or written, and the id never ends up in a path.
            let dedup = safe_id(&delivery.id);
            if dedup {
                let seen_file = seen_dir.join(&delivery.id);
                if let Ok(stored) = std::fs::read_to_string(&seen_file) {
                    // Already accepted: 202 with the stored event id, and
                    // no second inbox event.
                    return Ok(Outcome {
                        status: 202,
                        allow: None,
                        body: serde_json::json!({
                            "event_id": stored.trim(),
                            "duplicate": true
                        })
                        .to_string(),
                    });
                }
            }
            match inbox.emit(&event) {
                Ok(_) => {
                    // Emit first, then record: a crash between the emit
                    // and the record can still duplicate one event; this
                    // order favours not losing events. A record that fails
                    // still answers 202, because the event is already in
                    // the inbox.
                    if dedup {
                        let _ = record_seen(seen_dir, seen_limit, &delivery.id, &event.id);
                    }
                    Ok(Outcome {
                        status: 202,
                        allow: None,
                        body: serde_json::json!({ "event_id": event.id }).to_string(),
                    })
                }
                Err(_) => Ok(simple(500, None, "internal server error")),
            }
        }
    }
}

/// Whether `id` may be remembered as a file name under `seen_dir`: 1 to
/// 128 chars of `[A-Za-z0-9_-]`. Anything else — an empty id, path
/// separators, dots, an id that is too long — is treated like a missing
/// id: not de-duplicated and never used in a path.
fn safe_id(id: &str) -> bool {
    (1..=MAX_DELIVERY_ID).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Remember that delivery id `delivery_id` produced `event_id`: write the
/// event id to a temp name in `seen_dir` and rename it over
/// `seen_dir/<delivery_id>`, so a reader never sees a half-written file.
/// Then prune the store back down to `seen_limit` records. The caller holds
/// the seen lock, so no other record is written or pruned in between.
fn record_seen(
    seen_dir: &Path,
    seen_limit: usize,
    delivery_id: &str,
    event_id: &str,
) -> std::io::Result<()> {
    let tmp = seen_dir.join(format!(".{delivery_id}.tmp"));
    std::fs::write(&tmp, event_id)?;
    std::fs::rename(&tmp, seen_dir.join(delivery_id))?;
    prune_seen(seen_dir, delivery_id, seen_limit);
    Ok(())
}

/// Prune the seen store down to `limit` records, keeping the most recent by
/// modified time. `keep` (the delivery id just recorded) is never removed,
/// even when its mtime ties or `limit` is 1. The candidates are the other
/// regular files whose name does not start with `.` — temp files are never
/// touched. When the store holds more than `limit` records, the oldest
/// candidates are removed, ordered by modified time ascending, ties broken
/// by name ascending. Best-effort: every I/O error (read_dir, metadata,
/// remove_file) is ignored, so a failed prune never changes the 202 answer.
fn prune_seen(seen_dir: &Path, keep: &str, limit: usize) {
    let mut candidates: Vec<(SystemTime, String)> = Vec::new();
    let entries = match std::fs::read_dir(seen_dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || name == keep {
            continue;
        }
        let metadata = match entry.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        if !metadata.is_file() {
            continue;
        }
        let mtime = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        candidates.push((mtime, name));
    }
    // The just-recorded id occupies one of the `limit` slots: prune only
    // when the other records already fill them.
    if candidates.len() < limit {
        return;
    }
    let to_remove = candidates.len() + 1 - limit;
    // Oldest first; ties broken by name ascending.
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    for (_, name) in candidates.into_iter().take(to_remove) {
        let _ = std::fs::remove_file(seen_dir.join(&name));
    }
}

fn write_response(
    stream: &mut TcpStream,
    status: u16,
    allow: Option<&str>,
    body: &str,
) -> std::io::Result<()> {
    let mut out = String::new();
    out.push_str("HTTP/1.1 ");
    out.push_str(&status.to_string());
    out.push(' ');
    out.push_str(reason(status));
    out.push_str("\r\n");
    if let Some(allow) = allow {
        out.push_str("Allow: ");
        out.push_str(allow);
        out.push_str("\r\n");
    }
    if status != 204 {
        out.push_str("Content-Type: application/json\r\n");
        out.push_str("Content-Length: ");
        out.push_str(&body.len().to_string());
        out.push_str("\r\n");
    }
    out.push_str("Connection: close\r\n\r\n");
    out.push_str(body);
    stream.write_all(out.as_bytes())?;
    stream.flush()
}

fn reason(status: u16) -> &'static str {
    match status {
        202 => "Accepted",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        411 => "Length Required",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    }
}
