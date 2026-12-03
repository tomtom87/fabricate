//! Ticket lanes: one record per opened ticket, `state/tickets/<ticket>.json`.
//!
//! A ticket's lane is its record plus its git worktree. The record says
//! which backend made the worktree and why, so the floor view and a person
//! can see it. Only the dispatcher (the single writer) saves records;
//! [`TicketReader`] is lock-free and read-only.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::atomic::write_json_atomic;
use crate::probe::Backend;

#[derive(Debug, thiserror::Error)]
pub enum TicketError {
    #[error("ticket state I/O on {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("corrupt ticket record {path}: {reason}")]
    Corrupt { path: PathBuf, reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketRecord {
    pub ticket: String,
    pub branch: String,
    pub path: PathBuf,
    /// The backend that made the worktree.
    pub backend: Backend,
    /// Why that backend was chosen.
    pub reason: String,
    pub base: Option<String>,
    /// The `ticket.opened` event that opened it; sorts in open order.
    pub event_id: String,
}

fn dir(state_root: &Path) -> PathBuf {
    state_root.join("state").join("tickets")
}

fn read_record(path: &Path) -> Result<TicketRecord, TicketError> {
    let text = fs::read_to_string(path).map_err(|source| TicketError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    serde_json::from_str(&text).map_err(|e| TicketError::Corrupt {
        path: path.to_path_buf(),
        reason: e.to_string(),
    })
}

/// Save a record. Crate-private: only the dispatcher, which holds the
/// writer lock, may write ticket state.
pub(crate) fn save(state_root: &Path, rec: &TicketRecord) -> Result<(), TicketError> {
    let d = dir(state_root);
    let io = |path: PathBuf| move |source| TicketError::Io { path, source };
    fs::create_dir_all(&d).map_err(io(d.clone()))?;
    let path = d.join(format!("{}.json", rec.ticket));
    write_json_atomic(&path, rec).map_err(io(path))
}

/// Drop a record. Crate-private: only the dispatcher, which holds the
/// writer lock, may write ticket state. Missing is not an error, so a
/// close can finish cleaning up after a crash between the worktree
/// removal and this delete.
pub(crate) fn remove(state_root: &Path, ticket: &str) -> Result<(), TicketError> {
    let path = dir(state_root).join(format!("{ticket}.json"));
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(TicketError::Io { path, source }),
    }
}

#[derive(Debug, Clone)]
pub struct TicketReader {
    dir: PathBuf,
}

impl TicketReader {
    pub fn new(state_root: &Path) -> Self {
        TicketReader {
            dir: dir(state_root),
        }
    }

    pub fn get(&self, ticket: &str) -> Result<Option<TicketRecord>, TicketError> {
        let path = self.dir.join(format!("{ticket}.json"));
        if !path.is_file() {
            return Ok(None);
        }
        read_record(&path).map(Some)
    }

    /// All tickets, in the order they were opened.
    pub fn list(&self) -> Result<Vec<TicketRecord>, TicketError> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(source) => {
                return Err(TicketError::Io {
                    path: self.dir.clone(),
                    source,
                })
            }
        };
        let mut out = Vec::new();
        for e in entries.filter_map(Result::ok) {
            let p = e.path();
            let is_record = p.extension().is_some_and(|x| x == "json")
                && !p
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with('.'));
            if is_record {
                out.push(read_record(&p)?);
            }
        }
        out.sort_by(|a, b| a.event_id.cmp(&b.event_id));
        Ok(out)
    }
}
