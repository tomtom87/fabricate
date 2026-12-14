//! The inbox contract: the stable on-disk way to hand the factory an event.
//!
//! ```text
//! <state_root>/inbox/
//!   tmp/        writers stage files here, then rename into events/
//!   events/     pending: event-<id>.json, processed in id order
//!   processed/  routed events, kept as the audit trail
//!   rejected/   unroutable or malformed events, plus <name>.reason.txt
//! ```
//!
//! Writers must write to `tmp/` and `rename` into `events/`, so a watcher
//! never sees a half-written file.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::event::Event;

#[derive(Debug, thiserror::Error)]
pub enum InboxError {
    #[error("inbox I/O on {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("malformed event file {path}: {reason}")]
    Malformed { path: PathBuf, reason: String },
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> InboxError + '_ {
    move |source| InboxError::Io {
        path: path.to_path_buf(),
        source,
    }
}

#[derive(Debug, Clone)]
pub struct Inbox {
    root: PathBuf,
}

impl Inbox {
    /// Open (and create if needed) the inbox under `state_root`.
    pub fn open(state_root: &Path) -> Result<Self, InboxError> {
        let inbox = Inbox {
            root: state_root.join("inbox"),
        };
        for dir in [
            inbox.events_dir(),
            inbox.processed_dir(),
            inbox.rejected_dir(),
            inbox.tmp_dir(),
        ] {
            fs::create_dir_all(&dir).map_err(io(&dir))?;
        }
        Ok(inbox)
    }

    /// Attach to the inbox under `state_root` without creating anything:
    /// the same [`Inbox`] as [`open`], for read-only views. Missing
    /// directories read as empty ([`history`], [`rejected_count`]).
    pub fn attach(state_root: &Path) -> Self {
        Inbox {
            root: state_root.join("inbox"),
        }
    }

    pub fn events_dir(&self) -> PathBuf {
        self.root.join("events")
    }
    pub fn processed_dir(&self) -> PathBuf {
        self.root.join("processed")
    }
    pub fn rejected_dir(&self) -> PathBuf {
        self.root.join("rejected")
    }
    pub fn tmp_dir(&self) -> PathBuf {
        self.root.join("tmp")
    }

    /// Atomically drop an event into `events/`.
    pub fn emit(&self, event: &Event) -> Result<PathBuf, InboxError> {
        let name = event.file_name();
        let tmp = self.tmp_dir().join(&name);
        let dest = self.events_dir().join(&name);
        let body = serde_json::to_vec_pretty(event).map_err(|e| InboxError::Malformed {
            path: tmp.clone(),
            reason: e.to_string(),
        })?;
        {
            let mut f = fs::File::create(&tmp).map_err(io(&tmp))?;
            f.write_all(&body).map_err(io(&tmp))?;
            f.sync_all().map_err(io(&tmp))?;
        }
        fs::rename(&tmp, &dest).map_err(io(&dest))?;
        Ok(dest)
    }

    /// Whether a path is a pending event file under this contract.
    pub fn is_event_file(path: &Path) -> bool {
        path.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("event-") && n.ends_with(".json"))
    }

    /// Pending event files in id (emit) order.
    pub fn pending(&self) -> Result<Vec<PathBuf>, InboxError> {
        let dir = self.events_dir();
        let mut files: Vec<PathBuf> = fs::read_dir(&dir)
            .map_err(io(&dir))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_file() && Self::is_event_file(p))
            .collect();
        files.sort();
        Ok(files)
    }

    /// Every readable event file in `events/` and `processed/`, sorted by
    /// event id ascending (emit order). Unreadable or malformed files are
    /// skipped silently; a missing directory counts as empty.
    pub fn history(&self) -> Result<Vec<Event>, InboxError> {
        let mut events = Vec::new();
        for dir in [self.events_dir(), self.processed_dir()] {
            let Ok(rd) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in rd.filter_map(Result::ok) {
                let path = entry.path();
                if !path.is_file() || !Self::is_event_file(&path) {
                    continue;
                }
                if let Ok(event) = self.read(&path) {
                    events.push(event);
                }
            }
        }
        events.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(events)
    }

    /// The number of event files in `rejected/`; 0 if unreadable.
    pub fn rejected_count(&self) -> usize {
        match fs::read_dir(self.rejected_dir()) {
            Ok(rd) => rd
                .filter_map(Result::ok)
                .filter(|e| e.path().is_file() && Self::is_event_file(&e.path()))
                .count(),
            Err(_) => 0,
        }
    }

    pub fn read(&self, path: &Path) -> Result<Event, InboxError> {
        let text = fs::read_to_string(path).map_err(io(path))?;
        let event: Event = serde_json::from_str(&text).map_err(|e| InboxError::Malformed {
            path: path.to_path_buf(),
            reason: e.to_string(),
        })?;
        event.validate().map_err(|e| InboxError::Malformed {
            path: path.to_path_buf(),
            reason: e.to_string(),
        })?;
        Ok(event)
    }

    pub fn mark_processed(&self, path: &Path) -> Result<PathBuf, InboxError> {
        self.move_to(path, &self.processed_dir())
    }

    pub fn mark_rejected(&self, path: &Path, reason: &str) -> Result<PathBuf, InboxError> {
        let dest = self.move_to(path, &self.rejected_dir())?;
        let reason_path = dest.with_extension("reason.txt");
        fs::write(&reason_path, format!("{reason}\n")).map_err(io(&reason_path))?;
        Ok(dest)
    }

    fn move_to(&self, path: &Path, dir: &Path) -> Result<PathBuf, InboxError> {
        let name = path.file_name().ok_or_else(|| InboxError::Malformed {
            path: path.to_path_buf(),
            reason: "no file name".into(),
        })?;
        let dest = dir.join(name);
        fs::rename(path, &dest).map_err(io(&dest))?;
        Ok(dest)
    }
}
