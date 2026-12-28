//! The Fabricate desktop shell (s45c): a Tauri v2 window over the core.
//!
//! Every command forwards to `fabricate_core::gui_api` (one line each);
//! no business logic lives here. The project registry path is resolved
//! once at startup and held in Tauri state; when the lookup failed,
//! every command returns that error string. No timers.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, State};

/// The project registry path, resolved once in [`run`].
struct Registry(Result<PathBuf, String>);

/// The registry path, or the startup error cloned out of the state.
fn reg(state: &Registry) -> Result<&Path, String> {
    state
        .0
        .as_ref()
        .map(PathBuf::as_path)
        .map_err(|e| e.clone())
}

fn list_projects(registry: &Path) -> Result<Value, String> {
    fabricate_core::gui_api::list_projects(registry)
}

fn add_project(registry: &Path, name: &str, config: &Path) -> Result<Value, String> {
    fabricate_core::gui_api::add_project(registry, name, config)
}

fn remove_project(registry: &Path, name: &str) -> Result<Value, String> {
    fabricate_core::gui_api::remove_project(registry, name)
}

fn use_project(registry: &Path, name: &str) -> Result<Value, String> {
    fabricate_core::gui_api::use_project(registry, name)
}

fn project_status(registry: &Path, project: Option<&str>) -> Result<Value, String> {
    fabricate_core::gui_api::project_status(registry, project)
}

fn code_graph(registry: &Path, project: Option<&str>, level: &str) -> Result<Value, String> {
    fabricate_core::gui_api::code_graph(registry, project, level)
}

fn get_config(registry: &Path, project: Option<&str>) -> Result<Value, String> {
    fabricate_core::gui_api::get_config(registry, project)
}

fn set_config(
    registry: &Path,
    project: Option<&str>,
    key: &str,
    value: &Value,
    dry_run: bool,
) -> Result<Value, String> {
    fabricate_core::gui_api::set_config(registry, project, key, value, dry_run)
}

fn list_tickets(registry: &Path, project: Option<&str>) -> Result<Value, String> {
    fabricate_core::gui_api::list_tickets(registry, project)
}

fn get_ticket(registry: &Path, project: Option<&str>, ticket: &str) -> Result<Value, String> {
    fabricate_core::gui_api::get_ticket(registry, project, ticket)
}

fn open_ticket(
    registry: &Path,
    project: Option<&str>,
    ticket: &str,
    base: Option<&str>,
) -> Result<Value, String> {
    fabricate_core::gui_api::open_ticket(registry, project, ticket, base)
}

#[allow(clippy::too_many_arguments)]
fn add_plugin(
    registry: &Path,
    project: Option<&str>,
    name: &str,
    kind: &str,
    source: &str,
    version: Option<&str>,
    enabled: bool,
    dry_run: bool,
) -> Result<Value, String> {
    fabricate_core::gui_api::add_plugin(
        registry, project, name, kind, source, version, enabled, dry_run,
    )
}

fn list_plugins(registry: &Path, project: Option<&str>) -> Result<Value, String> {
    fabricate_core::gui_api::list_plugins(registry, project)
}

fn set_plugin_enabled(
    registry: &Path,
    project: Option<&str>,
    name: &str,
    enabled: bool,
) -> Result<Value, String> {
    fabricate_core::gui_api::set_plugin_enabled(registry, project, name, enabled)
}

fn pm_brief(
    registry: &Path,
    project: Option<&str>,
    ticket: &str,
    shareable: bool,
) -> Result<Value, String> {
    fabricate_core::gui_api::pm_brief(registry, project, ticket, shareable)
}

fn pm_decide(
    registry: &Path,
    project: Option<&str>,
    ticket: &str,
    decision: &str,
    note: Option<&str>,
) -> Result<Value, String> {
    fabricate_core::gui_api::pm_decide(registry, project, ticket, decision, note)
}

fn gate_resolve(
    registry: &Path,
    project: Option<&str>,
    ticket: &str,
    outcome: &str,
    note: Option<&str>,
) -> Result<Value, String> {
    fabricate_core::gui_api::gate_resolve(registry, project, ticket, outcome, note)
}

fn probe_hardware() -> Result<Value, String> {
    fabricate_core::gui_api::probe_hardware()
}

fn probe_network(targets: Option<String>, include_lan: Option<bool>) -> Result<Value, String> {
    fabricate_core::gui_api::probe_network(targets.as_deref(), include_lan.unwrap_or(false))
}

fn wizard_check(registry: &Path, project: Option<&str>) -> Result<Value, String> {
    fabricate_core::gui_api::wizard_check(registry, project)
}

fn onboard_repo(
    registry: &Path,
    name: &str,
    repo_path: &Path,
    state_root: Option<&Path>,
    dry_run: bool,
) -> Result<Value, String> {
    fabricate_core::gui_api::onboard_repo(registry, name, repo_path, state_root, dry_run)
}

fn list_remotes(registry: &Path) -> Result<Value, String> {
    fabricate_core::gui_api::list_remotes(registry)
}

fn add_remote(
    registry: &Path,
    name: &str,
    url: &str,
    auth_mode: fabricate_core::remotes::AuthMode,
    token_env: &str,
    basic_user_env: Option<&str>,
) -> Result<Value, String> {
    fabricate_core::gui_api::add_remote_with_auth(
        registry,
        name,
        url,
        auth_mode,
        token_env,
        basic_user_env,
    )
}

/// One auth mode from the GUI's lowercase strings: `bearer` (the
/// default), `basic` or `none`.
fn parse_auth_mode(mode: Option<&str>) -> Result<fabricate_core::remotes::AuthMode, String> {
    Ok(match mode {
        None | Some("bearer") => fabricate_core::remotes::AuthMode::Bearer,
        Some("basic") => fabricate_core::remotes::AuthMode::Basic,
        Some("none") => fabricate_core::remotes::AuthMode::None,
        Some(other) => {
            return Err(format!(
                "unknown auth mode {other:?}; use bearer, basic or none"
            ))
        }
    })
}

fn remove_remote(registry: &Path, name: &str) -> Result<Value, String> {
    fabricate_core::gui_api::remove_remote(registry, name)
}

fn test_remote(registry: &Path, name: &str) -> Result<Value, String> {
    fabricate_core::gui_api::test_remote(registry, name)
}

fn remote_call(
    registry: &Path,
    remote: &str,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    fabricate_core::gui_api::remote_call(registry, remote, method, params)
}

/// The external-link rule (s48b): only `https://github.com/` links with
/// a non-empty remainder, and no ASCII whitespace, control characters or
/// backslashes anywhere.
fn validate_github_url(url: &str) -> Result<(), String> {
    let rest = url
        .strip_prefix("https://github.com/")
        .ok_or_else(|| "must start with https://github.com/".to_owned())?;
    if rest.is_empty() {
        return Err("must name a path after https://github.com/".to_owned());
    }
    if url
        .chars()
        .any(|c| c.is_ascii_whitespace() || c.is_ascii_control())
    {
        return Err("must not contain whitespace or control characters".to_owned());
    }
    if url.contains('\\') {
        return Err("must not contain a backslash".to_owned());
    }
    Ok(())
}

/// Open a validated GitHub URL in the system browser. The opener is
/// spawned, not waited on: `xdg-open` on Linux, `open` on macOS,
/// `cmd /C start ""` on Windows.
fn open_external_url(url: &str) -> Result<Value, String> {
    validate_github_url(url)?;
    let (program, args): (&str, Vec<&str>) = if cfg!(target_os = "macos") {
        ("open", vec![url])
    } else if cfg!(target_os = "windows") {
        ("cmd", vec!["/C", "start", "", url])
    } else {
        ("xdg-open", vec![url])
    };
    std::process::Command::new(program)
        .args(args)
        .spawn()
        .map_err(|e| format!("cannot open {url} in the browser: {e}"))?;
    Ok(json!({ "opened": url }))
}

/// The resolved registry path, or the startup error.
#[tauri::command]
fn gui_registry_path(state: State<'_, Registry>) -> Result<Value, String> {
    reg(&state).map(|path| json!({ "path": path.to_string_lossy() }))
}

#[tauri::command]
fn gui_list_projects(state: State<'_, Registry>) -> Result<Value, String> {
    reg(&state).and_then(list_projects)
}

#[tauri::command]
fn gui_add_project(
    state: State<'_, Registry>,
    name: String,
    config: String,
) -> Result<Value, String> {
    reg(&state).and_then(|registry| add_project(registry, &name, Path::new(&config)))
}

#[tauri::command]
fn gui_remove_project(state: State<'_, Registry>, name: String) -> Result<Value, String> {
    reg(&state).and_then(|registry| remove_project(registry, &name))
}

#[tauri::command]
fn gui_use_project(state: State<'_, Registry>, name: String) -> Result<Value, String> {
    reg(&state).and_then(|registry| use_project(registry, &name))
}

#[tauri::command]
fn gui_project_status(
    state: State<'_, Registry>,
    project: Option<String>,
) -> Result<Value, String> {
    reg(&state).and_then(|registry| project_status(registry, project.as_deref()))
}

#[tauri::command]
fn gui_code_graph(
    state: State<'_, Registry>,
    project: Option<String>,
    level: String,
) -> Result<Value, String> {
    reg(&state).and_then(|registry| code_graph(registry, project.as_deref(), &level))
}

#[tauri::command]
fn gui_get_config(state: State<'_, Registry>, project: Option<String>) -> Result<Value, String> {
    reg(&state).and_then(|registry| get_config(registry, project.as_deref()))
}

#[tauri::command]
fn gui_set_config(
    state: State<'_, Registry>,
    project: Option<String>,
    key: String,
    value: Value,
    dry_run: bool,
) -> Result<Value, String> {
    reg(&state).and_then(|registry| set_config(registry, project.as_deref(), &key, &value, dry_run))
}

#[tauri::command]
fn gui_list_tickets(state: State<'_, Registry>, project: Option<String>) -> Result<Value, String> {
    reg(&state).and_then(|registry| list_tickets(registry, project.as_deref()))
}

#[tauri::command]
fn gui_get_ticket(
    state: State<'_, Registry>,
    project: Option<String>,
    ticket: String,
) -> Result<Value, String> {
    reg(&state).and_then(|registry| get_ticket(registry, project.as_deref(), &ticket))
}

#[tauri::command]
fn gui_open_ticket(
    state: State<'_, Registry>,
    project: Option<String>,
    ticket: String,
    base: Option<String>,
) -> Result<Value, String> {
    reg(&state)
        .and_then(|registry| open_ticket(registry, project.as_deref(), &ticket, base.as_deref()))
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn gui_add_plugin(
    state: State<'_, Registry>,
    project: Option<String>,
    name: String,
    kind: String,
    source: String,
    version: Option<String>,
    enabled: bool,
    dry_run: bool,
) -> Result<Value, String> {
    reg(&state).and_then(|registry| {
        add_plugin(
            registry,
            project.as_deref(),
            &name,
            &kind,
            &source,
            version.as_deref(),
            enabled,
            dry_run,
        )
    })
}

#[tauri::command]
fn gui_list_plugins(state: State<'_, Registry>, project: Option<String>) -> Result<Value, String> {
    reg(&state).and_then(|registry| list_plugins(registry, project.as_deref()))
}

#[tauri::command]
fn gui_set_plugin_enabled(
    state: State<'_, Registry>,
    project: Option<String>,
    name: String,
    enabled: bool,
) -> Result<Value, String> {
    reg(&state)
        .and_then(|registry| set_plugin_enabled(registry, project.as_deref(), &name, enabled))
}

#[tauri::command]
fn gui_pm_brief(
    state: State<'_, Registry>,
    project: Option<String>,
    ticket: String,
    shareable: bool,
) -> Result<Value, String> {
    reg(&state).and_then(|registry| pm_brief(registry, project.as_deref(), &ticket, shareable))
}

#[tauri::command]
fn gui_pm_decide(
    state: State<'_, Registry>,
    project: Option<String>,
    ticket: String,
    decision: String,
    note: Option<String>,
) -> Result<Value, String> {
    reg(&state).and_then(|registry| {
        pm_decide(
            registry,
            project.as_deref(),
            &ticket,
            &decision,
            note.as_deref(),
        )
    })
}

#[tauri::command]
fn gui_gate_resolve(
    state: State<'_, Registry>,
    project: Option<String>,
    ticket: String,
    outcome: String,
    note: Option<String>,
) -> Result<Value, String> {
    reg(&state).and_then(|registry| {
        gate_resolve(
            registry,
            project.as_deref(),
            &ticket,
            &outcome,
            note.as_deref(),
        )
    })
}

#[tauri::command]
fn gui_probe_hardware() -> Result<Value, String> {
    probe_hardware()
}

#[tauri::command]
fn gui_probe_network(targets: Option<String>, include_lan: Option<bool>) -> Result<Value, String> {
    probe_network(targets, include_lan)
}

#[tauri::command]
fn gui_wizard_check(state: State<'_, Registry>, project: Option<String>) -> Result<Value, String> {
    reg(&state).and_then(|registry| wizard_check(registry, project.as_deref()))
}

#[tauri::command]
fn gui_onboard_repo(
    state: State<'_, Registry>,
    name: String,
    repo_path: String,
    state_root: Option<String>,
    dry_run: bool,
) -> Result<Value, String> {
    let state_root = state_root.filter(|s| !s.is_empty()).map(PathBuf::from);
    reg(&state).and_then(|registry| {
        onboard_repo(
            registry,
            &name,
            Path::new(&repo_path),
            state_root.as_deref(),
            dry_run,
        )
    })
}

#[tauri::command]
fn gui_list_remotes(state: State<'_, Registry>) -> Result<Value, String> {
    reg(&state).and_then(list_remotes)
}

#[tauri::command]
fn gui_add_remote(
    state: State<'_, Registry>,
    name: String,
    url: String,
    token_env: String,
    auth_mode: Option<String>,
    basic_user_env: Option<String>,
) -> Result<Value, String> {
    let mode = parse_auth_mode(auth_mode.as_deref())?;
    reg(&state).and_then(|registry| {
        add_remote(
            registry,
            &name,
            &url,
            mode,
            &token_env,
            basic_user_env.as_deref(),
        )
    })
}

#[tauri::command]
fn gui_remove_remote(state: State<'_, Registry>, name: String) -> Result<Value, String> {
    reg(&state).and_then(|registry| remove_remote(registry, &name))
}

#[tauri::command]
fn gui_test_remote(state: State<'_, Registry>, name: String) -> Result<Value, String> {
    reg(&state).and_then(|registry| test_remote(registry, &name))
}

#[tauri::command]
fn gui_test_remote_draft(
    url: String,
    auth_mode: Option<String>,
    token_env: Option<String>,
    basic_user_env: Option<String>,
) -> Result<Value, String> {
    let mode = parse_auth_mode(auth_mode.as_deref())?;
    fabricate_core::gui_api::test_remote_draft(
        &url,
        mode,
        token_env.as_deref().unwrap_or(""),
        basic_user_env.as_deref(),
    )
}

#[tauri::command]
fn gui_remote_call(
    state: State<'_, Registry>,
    remote: String,
    method: String,
    params: Value,
) -> Result<Value, String> {
    reg(&state).and_then(|registry| remote_call(registry, &remote, &method, params))
}

#[tauri::command]
fn gui_open_external_url(url: String) -> Result<Value, String> {
    open_external_url(&url)
}

// ---------------------------------------------------------------------------
// The live SSE bridge (sse-desktop-bridge, GH-141): the desktop shell
// reads the remote's live SSE stream in Rust and forwards it to the
// webview through the gui_events_* commands and the fabricate://sse-*
// events. The reader is a plain function over a connected TcpStream, so
// the end-to-end test drives it against a loopback listener. Blocking
// reads only: no timers, no polling, no sleeps.
// ---------------------------------------------------------------------------

/// The active reader's socket plus its generation, held in Tauri managed
/// state. The generation is bumped on every subscribe and unsubscribe, so
/// a reader thread that started for an older generation stores its socket
/// only while its generation is still current — otherwise it shuts its own
/// socket down and exits without emitting further events.
pub struct ActiveStream(pub Mutex<ActiveSlot>);

/// The managed slot: the active reader's socket (if any) and the
/// generation it belongs to.
pub struct ActiveSlot {
    /// The active reader's socket, if any.
    pub socket: Option<TcpStream>,
    /// Bumped on every subscribe and unsubscribe.
    pub generation: u64,
}

/// Store `socket` in `state` only if `generation` is still the current
/// one. When the generation has moved on (a newer subscribe or
/// unsubscribe), the socket is shut down and `false` is returned so the
/// caller exits without emitting further events.
fn store_if_current(state: &Mutex<ActiveSlot>, generation: u64, socket: TcpStream) -> bool {
    let mut slot = state.lock().unwrap();
    if slot.generation != generation {
        let _ = socket.shutdown(Shutdown::Both);
        return false;
    }
    slot.socket = Some(socket);
    true
}

/// The stream request: the request line plus the `Host`,
/// `Authorization` and `Last-Event-ID` headers (the last two only when
/// given), blank-line terminated.
pub fn stream_request(
    authority: &str,
    prefix: &str,
    project: &str,
    auth: Option<&str>,
    last_event_id: Option<&str>,
) -> String {
    let mut request = format!(
        "GET {prefix}/api/v1/events/stream?project={project} HTTP/1.1\r\nHost: {authority}\r\n"
    );
    if let Some(auth) = auth {
        request.push_str(&format!("Authorization: {auth}\r\n"));
    }
    if let Some(last_event_id) = last_event_id {
        request.push_str(&format!("Last-Event-ID: {last_event_id}\r\n"));
    }
    request.push_str("\r\n");
    request
}

/// The `fabricate://sse-closed` payload.
fn closed_payload(subscription: &Value, error: &str) -> Value {
    json!({ "subscription": subscription, "error": error })
}

/// One step of the [`ChunkDecoder`] state machine, held as an owned
/// copy so a feed never holds a borrow of the state across a mutation.
enum ChunkStep {
    /// Accumulating the hex chunk size (up to its CRLF).
    Size,
    /// Body bytes of the current chunk still to emit.
    Body(usize),
    /// CRLF bytes after the current chunk still to consume.
    End(usize),
}

/// Incremental chunked-body decoding over hex chunk sizes: chunks split
/// across reads are reassembled. `step` is `None` once the terminating
/// `0` chunk has been seen and the body is over.
pub struct ChunkDecoder {
    /// Wire bytes not yet consumed by the state machine.
    pending: Vec<u8>,
    step: Option<ChunkStep>,
    /// Body bytes decoded but not yet returned.
    out: Vec<u8>,
}

impl Default for ChunkDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl ChunkDecoder {
    pub fn new() -> Self {
        Self {
            pending: Vec::new(),
            step: Some(ChunkStep::Size),
            out: Vec::new(),
        }
    }

    /// Feed raw wire bytes; returns the body bytes decoded by this feed.
    pub fn feed(&mut self, input: &[u8]) -> Vec<u8> {
        self.pending.extend_from_slice(input);
        // Each step is taken out (an owned copy) so the mutation of
        // `self.step` in the arms holds no borrow of it.
        while let Some(step) = self.step.take() {
            match step {
                ChunkStep::Size => {
                    let Some(pos) = self.pending.windows(2).position(|w| w == b"\r\n") else {
                        self.step = Some(ChunkStep::Size);
                        break;
                    };
                    let hex = std::str::from_utf8(&self.pending[..pos]).unwrap_or("");
                    let size = usize::from_str_radix(hex.trim(), 16).unwrap_or(0);
                    self.pending.drain(..pos + 2);
                    self.step = if size == 0 {
                        None
                    } else {
                        Some(ChunkStep::Body(size))
                    };
                }
                ChunkStep::Body(left) => {
                    let n = left.min(self.pending.len());
                    if n == 0 {
                        self.step = Some(ChunkStep::Body(left));
                        break;
                    }
                    self.out.extend_from_slice(&self.pending[..n]);
                    self.pending.drain(..n);
                    let left = left - n;
                    self.step = if left == 0 {
                        Some(ChunkStep::End(2))
                    } else {
                        Some(ChunkStep::Body(left))
                    };
                }
                ChunkStep::End(left) => {
                    let n = left.min(self.pending.len());
                    if n == 0 {
                        self.step = Some(ChunkStep::End(left));
                        break;
                    }
                    self.pending.drain(..n);
                    let left = left - n;
                    self.step = if left == 0 {
                        Some(ChunkStep::Size)
                    } else {
                        Some(ChunkStep::End(left))
                    };
                }
            }
        }
        std::mem::take(&mut self.out)
    }
}

/// Pull the complete blank-line-terminated SSE frames out of `buffer`,
/// returning their raw text (trailing blank line included) in order and
/// keeping the trailing partial frame in `buffer` for the next read.
pub fn split_sse_frames(buffer: &mut Vec<u8>) -> Vec<String> {
    let mut frames = Vec::new();
    while let Some(pos) = buffer.windows(2).position(|w| w == b"\n\n") {
        let frame = buffer[..pos + 2].to_vec();
        buffer.drain(..pos + 2);
        frames.push(String::from_utf8_lossy(&frame).into_owned());
    }
    frames
}

/// A buffered reader over a `TcpStream`: `read_head` stops at the blank
/// line and keeps any body bytes already read, so the chunked body is
/// not lost; `read` serves the kept bytes before the socket.
struct BodyReader<'a> {
    stream: &'a mut TcpStream,
    buf: Vec<u8>,
    pos: usize,
}

impl<'a> BodyReader<'a> {
    fn new(stream: &'a mut TcpStream) -> Self {
        Self {
            stream,
            buf: Vec::new(),
            pos: 0,
        }
    }

    /// Read until the blank line: the head bytes (delimiter included),
    /// with any following bytes kept for the body.
    fn read_head(&mut self) -> Option<Vec<u8>> {
        loop {
            if let Some(pos) = self.buf[self.pos..]
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
            {
                let end = self.pos + pos + 4;
                let head = self.buf[self.pos..end].to_vec();
                self.pos = end;
                self.compact();
                return Some(head);
            }
            let mut chunk = [0u8; 4096];
            match self.stream.read(&mut chunk) {
                Ok(0) | Err(_) => return None,
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
            }
        }
    }

    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.pos < self.buf.len() {
            let n = (self.buf.len() - self.pos).min(out.len());
            out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
            self.pos += n;
            self.compact();
            return Ok(n);
        }
        self.compact();
        self.stream.read(out)
    }

    fn compact(&mut self) {
        if self.pos > 0 {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
    }
}

/// Read the response head of the connected `stream` and, on `200`, its
/// chunked SSE body: `fabricate://sse-connected` with the exact
/// `subscription`, one `fabricate://sse-frame` per complete frame (the
/// raw text, trailing blank line included), and a final
/// `fabricate://sse-closed` when the stream ends or a read fails.
/// Blocking reads only.
pub fn read_sse_stream(stream: &mut TcpStream, subscription: &Value, emit: &impl Fn(&str, Value)) {
    let mut reader = BodyReader::new(stream);
    let head = match reader.read_head() {
        Some(head) => head,
        None => {
            emit(
                "fabricate://sse-closed",
                closed_payload(
                    subscription,
                    "the connection closed before the response head",
                ),
            );
            return;
        }
    };
    let head_text = String::from_utf8_lossy(&head);
    let status_line = head_text.lines().next().unwrap_or("");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok());
    if status != Some(200) {
        emit(
            "fabricate://sse-closed",
            closed_payload(
                subscription,
                &format!("the stream request was answered: {status_line}"),
            ),
        );
        return;
    }
    emit(
        "fabricate://sse-connected",
        json!({ "subscription": subscription }),
    );
    let mut decoder = ChunkDecoder::new();
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buffer.extend_from_slice(&decoder.feed(&chunk[..n]));
                for frame in split_sse_frames(&mut buffer) {
                    emit(
                        "fabricate://sse-frame",
                        json!({ "subscription": subscription, "frame": frame }),
                    );
                }
            }
            Err(e) => {
                emit(
                    "fabricate://sse-closed",
                    closed_payload(subscription, &format!("reading the stream failed: {e}")),
                );
                return;
            }
        }
    }
    emit(
        "fabricate://sse-closed",
        closed_payload(subscription, "the stream ended"),
    );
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

/// Split an `http://` remote URL into the authority (for the `Host`
/// header and the connect) and the path prefix (leading `/` kept,
/// trailing `/` trimmed).
fn split_http_url(url: &str) -> Result<(String, String), String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| "the remote url must start with http://".to_owned())?;
    let (authority, prefix) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    if authority.is_empty() {
        return Err("the remote url must name a host".to_owned());
    }
    let mut prefix = prefix.to_owned();
    while prefix.ends_with('/') {
        prefix.pop();
    }
    Ok((authority.to_owned(), prefix))
}

/// Subscribe the live SSE stream for `subscription` (`{remote, project}`):
/// stop the previous reader, resolve the remote's credentials, and spawn
/// a thread that connects, sends the stream request and forwards the
/// frames to the webview. The token never reaches the webview or a log.
#[tauri::command]
fn gui_events_subscribe(
    subscription: Value,
    last_event_id: Option<String>,
    registry: State<'_, Registry>,
    active: State<'_, Arc<ActiveStream>>,
    app: AppHandle,
) -> Result<Value, String> {
    let active = Arc::clone(active.inner());
    // Bump the generation and stop the previous reader, whatever it is.
    // The new reader owns the bumped generation and stores its socket only
    // while that generation is still current.
    let my_gen = {
        let mut slot = active.0.lock().unwrap();
        slot.generation += 1;
        let my_gen = slot.generation;
        if let Some(prev) = slot.socket.take() {
            let _ = prev.shutdown(Shutdown::Both);
        }
        my_gen
    };
    let remote = subscription
        .get("remote")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if remote.is_empty() {
        return Err(
            "live streaming needs a remote host: the desktop app has no local control HTTP endpoint configured"
                .to_owned(),
        );
    }
    let project = subscription
        .get("project")
        .and_then(Value::as_str)
        .unwrap_or("*")
        .to_owned();
    let registry = reg(&registry)?;
    let remotes_path = fabricate_core::remotes::remotes_path_for_registry(registry);
    let entry = fabricate_core::remotes::get_remote(&remotes_path, &remote)?;
    if entry.url.starts_with("https://") {
        return Err(format!(
            "remote {} uses an https:// url, but live streaming reads http:// remotes directly over a plain socket",
            entry.name
        ));
    }
    let (authority, prefix) = split_http_url(&entry.url)
        .map_err(|e| format!("remote {} has an invalid url: {e}", entry.name))?;
    let auth = fabricate_core::remotes::resolve_auth(&entry)?;
    let auth_header: Option<String> = match auth {
        fabricate_core::remotes::ResolvedAuth::None => None,
        fabricate_core::remotes::ResolvedAuth::Bearer(token) => Some(format!("Bearer {token}")),
        fabricate_core::remotes::ResolvedAuth::Basic { user, password } => {
            let b64 = base64_encode(format!("{user}:{password}").as_bytes());
            Some(format!("Basic {b64}"))
        }
    };
    thread::spawn(move || {
        let mut sock = match TcpStream::connect(&authority) {
            Ok(sock) => sock,
            Err(e) => {
                let _ = app.emit(
                    "fabricate://sse-closed",
                    closed_payload(
                        &subscription,
                        &format!("cannot connect to {authority}: {e}"),
                    ),
                );
                return;
            }
        };
        // Hold the socket in the state so gui_events_unsubscribe can
        // shut it down and end the reader's blocked read — but only while
        // this reader's generation is still current. A newer subscribe or
        // unsubscribe has already taken over otherwise, so shut this
        // (stale) socket down and exit without emitting further events.
        if let Ok(stored) = sock.try_clone() {
            if !store_if_current(&active.0, my_gen, stored) {
                let _ = sock.shutdown(Shutdown::Both);
                return;
            }
        }
        let request = stream_request(
            &authority,
            &prefix,
            &project,
            auth_header.as_deref(),
            last_event_id.as_deref(),
        );
        if sock.write_all(request.as_bytes()).is_err() {
            let _ = app.emit(
                "fabricate://sse-closed",
                closed_payload(
                    &subscription,
                    &format!("cannot send the stream request to {authority}"),
                ),
            );
            return;
        }
        let emit = |name: &str, payload: Value| {
            let _ = app.emit(name, payload);
        };
        read_sse_stream(&mut sock, &subscription, &emit);
    });
    Ok(json!({ "ok": true }))
}

/// Shut down the active reader's socket so its blocked read ends and the
/// reader thread exits.
#[tauri::command]
fn gui_events_unsubscribe(
    subscription: Value,
    active: State<'_, Arc<ActiveStream>>,
) -> Result<Value, String> {
    // The single active slot is shut down whatever it reads; the
    // subscription is part of the UI contract, not a key into the state.
    let _ = subscription;
    // Bump the generation so a reader still connecting for an older
    // generation does not store its socket over this unsubscribe, and
    // shut down the active socket so its blocked read ends.
    let mut slot = active.0.lock().unwrap();
    slot.generation += 1;
    if let Some(sock) = slot.socket.take() {
        let _ = sock.shutdown(Shutdown::Both);
    }
    Ok(json!({ "ok": true }))
}

/// Build and run the desktop app: the registry path is resolved once,
/// managed as Tauri state, and the event loop starts.
pub fn run() {
    let registry = Registry(fabricate_core::projects::registry_path_from_env());
    tauri::Builder::default()
        .manage(registry)
        .manage(Arc::new(ActiveStream(Mutex::new(ActiveSlot {
            socket: None,
            generation: 0,
        }))))
        .invoke_handler(tauri::generate_handler![
            gui_registry_path,
            gui_list_projects,
            gui_add_project,
            gui_remove_project,
            gui_use_project,
            gui_project_status,
            gui_code_graph,
            gui_get_config,
            gui_set_config,
            gui_list_tickets,
            gui_get_ticket,
            gui_open_ticket,
            gui_add_plugin,
            gui_list_plugins,
            gui_set_plugin_enabled,
            gui_pm_brief,
            gui_pm_decide,
            gui_gate_resolve,
            gui_probe_hardware,
            gui_probe_network,
            gui_wizard_check,
            gui_onboard_repo,
            gui_list_remotes,
            gui_add_remote,
            gui_remove_remote,
            gui_test_remote,
            gui_test_remote_draft,
            gui_remote_call,
            gui_open_external_url,
            gui_events_subscribe,
            gui_events_unsubscribe
        ])
        .run(tauri::generate_context!())
        .expect("error while running the tauri application");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_error_propagates_as_err() {
        let state = Registry(Err("no registry".to_owned()));
        assert_eq!(reg(&state), Err("no registry".to_owned()));
    }

    #[test]
    fn list_projects_on_a_missing_registry_is_empty() {
        let dir = tempfile::tempdir().expect("tempdir");
        let registry = dir.path().join("projects.toml");
        let value = list_projects(&registry).expect("a missing registry is empty");
        assert_eq!(value["projects"], json!([]));
    }

    #[test]
    fn ticket_and_plugin_commands_forward_cleanly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("a");
        std::fs::create_dir_all(root.join("checkout")).expect("checkout");
        let cfg = root.join("fabricate.toml");
        std::fs::write(
            &cfg,
            "[factory]\nname = \"a\"\nstate_root = \"state\"\n\n\
             [repo]\nforge = \"github\"\nowner = \"o\"\nname = \"n\"\ncheckout = \"checkout\"\n",
        )
        .expect("write config");
        let registry = dir.path().join("projects.toml");
        fabricate_core::projects::add_project(&registry, "a", &cfg, false).expect("register a");

        assert_eq!(
            list_tickets(&registry, None).expect("list_tickets"),
            json!([])
        );

        let opened = open_ticket(&registry, None, "GH-1", None).expect("open_ticket");
        assert_eq!(opened["kind"], json!("ticket.opened"));
        assert_eq!(opened["ticket"], json!("GH-1"));
        assert!(open_ticket(&registry, None, "   ", None).is_err());

        let detail = get_ticket(&registry, None, "GH-1").expect("get_ticket");
        assert_eq!(detail["ticket"], json!("GH-1"));
        assert_eq!(detail["issue_number"], json!(1));

        let before = std::fs::read(&cfg).expect("read config");
        assert!(add_plugin(&registry, None, "gh", "github", "o/n", None, true, true).is_ok());
        assert_eq!(
            std::fs::read(&cfg).expect("read config"),
            before,
            "a dry run writes nothing"
        );
        assert!(add_plugin(&registry, None, "gh", "github", "o/n", None, true, false).is_ok());
        let plugins = list_plugins(&registry, None).expect("list_plugins");
        assert!(
            plugins["plugins"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["name"] == "gh"),
            "{plugins}"
        );
    }

    #[test]
    fn github_url_validation_accepts_repo_issue_and_pull_links() {
        assert!(validate_github_url("https://github.com/tomtom87/fabricate").is_ok());
        assert!(validate_github_url("https://github.com/o/n/issues/1").is_ok());
        assert!(validate_github_url("https://github.com/o/n/pull/2").is_ok());
    }

    #[test]
    fn github_url_validation_rejects_other_schemes_hosts_and_bad_chars() {
        for bad in [
            "http://github.com/o/n",
            "https://github.com.evil.com/o/n",
            "https://evil.com/o/n",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "https://github.com/",
            "https://github.com/o n",
            "https://github.com/o\nn",
            "https://github.com/o\\n",
        ] {
            assert!(validate_github_url(bad).is_err(), "{bad} must be rejected");
        }
    }

    #[test]
    fn remote_registry_round_trips_without_secrets() {
        let dir = tempfile::tempdir().expect("tempdir");
        let registry = dir.path().join("projects.toml");

        let initial = list_remotes(&registry).expect("list_remotes");
        assert_eq!(initial["remotes"], json!([]));

        let added = add_remote(
            &registry,
            "staging",
            "http://100.1.2.3:7742",
            fabricate_core::remotes::AuthMode::Bearer,
            "FABRICATE_REMOTE_TOKEN",
            None,
        )
        .expect("add_remote");
        assert_eq!(added["added"]["name"], json!("staging"));

        let listed = list_remotes(&registry).expect("list_remotes");
        let remotes = listed["remotes"].as_array().expect("a remotes list");
        assert_eq!(remotes.len(), 1);
        assert_eq!(remotes[0]["name"], json!("staging"));
        assert_eq!(remotes[0]["url"], json!("http://100.1.2.3:7742"));
        assert_eq!(remotes[0]["auth_mode"], json!("bearer"));
        assert_eq!(remotes[0]["token_env"], json!("FABRICATE_REMOTE_TOKEN"));
        assert_eq!(remotes[0]["basic_user_env"], json!(null));
        // 100.1.x is outside the Tailscale CGNAT range 100.64-127.x.
        assert_eq!(remotes[0]["private_route"], json!(false));
        // The entry carries the variable names and booleans, never a
        // secret value: exactly the seven documented keys.
        let mut keys: Vec<&str> = remotes[0]
            .as_object()
            .expect("an entry object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "auth_mode",
                "basic_user_env",
                "name",
                "private_route",
                "token_env",
                "token_set",
                "url"
            ],
            "no secret value may be listed"
        );
        assert!(matches!(remotes[0]["token_set"], Value::Bool(_)));

        let removed = remove_remote(&registry, "staging").expect("remove_remote");
        assert_eq!(removed["removed"]["name"], json!("staging"));
        let after = list_remotes(&registry).expect("list_remotes");
        assert_eq!(after["remotes"], json!([]));
    }

    #[test]
    fn the_stream_request_carries_project_bearer_and_last_event_id_only_when_given() {
        let request = stream_request("host:8080", "", "alpha", Some("Bearer tok"), Some("42"));
        assert!(
            request.starts_with("GET /api/v1/events/stream?project=alpha HTTP/1.1\r\n"),
            "{request}"
        );
        assert!(request.contains("Host: host:8080\r\n"), "{request}");
        assert!(
            request.contains("Authorization: Bearer tok\r\n"),
            "{request}"
        );
        assert!(request.contains("Last-Event-ID: 42\r\n"), "{request}");
        assert!(request.ends_with("\r\n\r\n"), "{request}");

        let request = stream_request("host:8080", "", "beta", None, None);
        assert!(
            request.starts_with("GET /api/v1/events/stream?project=beta HTTP/1.1\r\n"),
            "{request}"
        );
        assert!(!request.contains("Authorization"), "{request}");
        assert!(!request.contains("Last-Event-ID"), "{request}");

        let request = stream_request("host:8080", "/base", "gamma", None, None);
        assert!(
            request.starts_with("GET /base/api/v1/events/stream?project=gamma HTTP/1.1\r\n"),
            "{request}"
        );
    }

    #[test]
    fn split_http_url_keeps_the_leading_path_slash() {
        let (authority, prefix) = split_http_url("http://host:8080/base/").expect("split");
        assert_eq!(authority, "host:8080");
        assert_eq!(prefix, "/base");

        let (authority, prefix) = split_http_url("http://host:8080").expect("split");
        assert_eq!(authority, "host:8080");
        assert_eq!(prefix, "");
    }

    #[test]
    fn chunked_body_split_across_reads_decodes_to_the_original_bytes() {
        let original = b"id: 1\nevent: a\ndata: {\"x\":1}\n\nid: 2\nevent: b\ndata: {\"x\":2}\n\n";
        let mut wire = Vec::new();
        let half = original.len() / 2;
        wire.extend(format!("{:x}\r\n", half).as_bytes());
        wire.extend(&original[..half]);
        wire.extend(b"\r\n");
        let rest = original.len() - half;
        wire.extend(format!("{:x}\r\n", rest).as_bytes());
        wire.extend(&original[half..]);
        wire.extend(b"\r\n");
        wire.extend(b"0\r\n\r\n");

        // Byte by byte.
        let mut decoder = ChunkDecoder::new();
        let mut decoded = Vec::new();
        for byte in wire.iter() {
            decoded.extend_from_slice(&decoder.feed(&[*byte]));
        }
        assert_eq!(decoded, original, "byte-by-byte");

        // In awkward slices.
        let mut decoder = ChunkDecoder::new();
        let mut decoded = Vec::new();
        let mut pos = 0;
        for size in [1usize, 3, 7, 5, 1000] {
            if pos >= wire.len() {
                break;
            }
            let end = (pos + size).min(wire.len());
            decoded.extend_from_slice(&decoder.feed(&wire[pos..end]));
            pos = end;
        }
        assert_eq!(decoded, original, "awkward slices");
    }

    #[test]
    fn frame_splitting_keeps_the_incomplete_trailing_frame() {
        let complete = "id: 1\nevent: a\ndata: {\"x\":1}\n\n";
        let partial = "id: 2\nevent: b\nda";
        let mut buffer = format!("{complete}{partial}").into_bytes();
        let frames = split_sse_frames(&mut buffer);
        assert_eq!(frames, vec![complete.to_owned()]);
        assert_eq!(
            buffer,
            partial.as_bytes().to_vec(),
            "the trailing partial frame stays in the buffer"
        );
    }

    #[test]
    fn shutting_down_the_stored_socket_ends_a_blocked_reader() {
        let listener =
            std::net::TcpListener::bind("127.0.0.1:0").expect("bind a loopback listener");
        let authority = listener.local_addr().expect("the listener address");
        // The loopback remote: answer the 200 head, then hold the
        // connection open without sending any body, so the reader
        // blocks on its read.
        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept the reader");
            sock.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                 Transfer-Encoding: chunked\r\n\r\n",
            )
            .expect("write the 200 head");
            // Hold the connection open until the reader's socket is
            // shut down; the one-byte read blocks, then ends on it.
            let mut buf = [0u8; 1];
            let _ = sock.read(&mut buf);
        });
        let mut client = TcpStream::connect(authority).expect("connect to the loopback remote");
        let stored = client.try_clone().expect("clone the socket for the state");
        // The managed state, shaped like ActiveStream: the active socket.
        let state = Mutex::new(Some(stored));
        let (tx, rx) = std::sync::mpsc::channel::<(String, Value)>();
        let subscription = json!({ "remote": "staging", "project": "alpha" });
        let reader = thread::spawn(move || {
            let emit = |name: &str, payload: Value| {
                let _ = tx.send((name.to_owned(), payload));
            };
            read_sse_stream(&mut client, &subscription, &emit);
        });
        // The reader is connected and now blocked on its body read.
        let (connected_name, _) = rx.recv().expect("the connected event");
        assert_eq!(connected_name, "fabricate://sse-connected");
        // Shut down the stored socket: the blocked read ends and the
        // reader exits with a final sse-closed.
        let sock = state.lock().unwrap().take().expect("the active socket");
        let _ = sock.shutdown(Shutdown::Both);
        let events: Vec<(String, Value)> = rx.into_iter().collect();
        let (last_name, last) = events.last().expect("a final event");
        assert_eq!(last_name, "fabricate://sse-closed");
        assert!(
            last["error"]
                .as_str()
                .is_some_and(|error| !error.is_empty()),
            "the closed payload names why the stream ended: {last:?}"
        );
        reader.join().expect("the reader thread panicked");
        server.join().expect("the server thread panicked");
    }

    #[test]
    fn store_if_current_stores_only_the_current_generation() {
        let listener =
            std::net::TcpListener::bind("127.0.0.1:0").expect("bind a loopback listener");
        let authority = listener.local_addr().expect("the listener address");

        // The generation matches: the socket is stored. Connect first so
        // the accept below returns immediately (the kernel queues the
        // completed handshake).
        let client = TcpStream::connect(authority).expect("connect");
        let _server = listener.accept().expect("accept").0;
        let state = Mutex::new(ActiveSlot {
            socket: None,
            generation: 5,
        });
        let stored = client.try_clone().expect("clone the socket");
        assert!(
            store_if_current(&state, 5, stored),
            "the current generation stores"
        );
        assert!(
            state.lock().unwrap().socket.is_some(),
            "the socket is stored"
        );

        // The generation has moved on: the stale socket is not stored, the
        // stored socket is untouched, and the stale socket is shut down.
        let stale = TcpStream::connect(authority).expect("connect the stale reader");
        let (mut server, _) = listener.accept().expect("accept the stale reader");
        state.lock().unwrap().generation += 1; // a newer subscribe/unsubscribe
        let stored = stale.try_clone().expect("clone the stale socket");
        assert!(
            !store_if_current(&state, 5, stored),
            "a stale generation does not store"
        );
        assert!(
            state.lock().unwrap().socket.is_some(),
            "the stored socket is untouched"
        );
        // The stale socket was shut down: the server side sees the close.
        let mut probe = [0u8; 1];
        assert_eq!(
            server.read(&mut probe).expect("read the stale close"),
            0,
            "the stale socket is shut down"
        );
    }
}
