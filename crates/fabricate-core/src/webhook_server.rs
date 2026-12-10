//! Webhook server: one HTTP connection in, one inbox event out.
//!
//! [`handle_connection`] reads one HTTP/1.1 request by hand (no parser
//! crate), verifies the delivery with [`crate::webhook::translate`] and
//! answers with one response carrying `Connection: close`. [`serve`] blocks
//! on `accept()` and hands every connection to its own std thread: no
//! timers, no timeouts, no polling (docs/RULES.md §1). The secret and the
//! signature never appear in a response or a log line.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};

use crate::inbox::Inbox;
use crate::webhook::{translate, Delivery, WebhookError};

/// A request line or a header line longer than this is refused (431).
const MAX_LINE: usize = 8 * 1024;
/// More headers than this is refused (431).
const MAX_HEADERS: usize = 64;
/// A body longer than this is refused (413) before a single byte is read.
const MAX_BODY: u64 = 1024 * 1024;

/// Handle one connection: read one request, write one response, and return
/// the status that was sent.
pub fn handle_connection(
    stream: TcpStream,
    secret: &str,
    path: &str,
    inbox: &Inbox,
) -> std::io::Result<u16> {
    let mut conn = BufReader::new(stream);
    let outcome = match read_head(&mut conn) {
        Err(RequestError::TooLarge) => simple(431, None, "request header fields too large"),
        Err(RequestError::Bad) => simple(400, None, "bad request"),
        Err(RequestError::Io(e)) => return Err(e),
        Ok(head) => match route(&mut conn, head, secret, path, inbox) {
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

/// Block on `accept()` and handle each connection on its own thread.
pub fn serve(listener: TcpListener, secret: String, path: String, inbox: Inbox) {
    for stream in listener.incoming().flatten() {
        let secret = secret.clone();
        let path = path.clone();
        let inbox = inbox.clone();
        std::thread::spawn(move || {
            let _ = handle_connection(stream, &secret, &path, &inbox);
        });
    }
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

/// Method, path, length and signature checks, then the translate-and-emit
/// step. The body is read only after every check that can refuse it has
/// passed.
fn route(
    conn: &mut BufReader<TcpStream>,
    head: Head,
    secret: &str,
    path: &str,
    inbox: &Inbox,
) -> Result<Outcome, RequestError> {
    if head.method != "POST" {
        return Ok(simple(405, Some("POST"), "method not allowed"));
    }
    if head.target != path {
        return Ok(simple(404, None, "not found"));
    }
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
        Ok(Some(event)) => match inbox.emit(&event) {
            Ok(_) => Ok(Outcome {
                status: 202,
                allow: None,
                body: serde_json::json!({ "event_id": event.id }).to_string(),
            }),
            Err(_) => Ok(simple(500, None, "internal server error")),
        },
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
        _ => "Internal Server Error",
    }
}
