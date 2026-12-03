//! Lane state: one JSON file per lane under `<state_root>/state/lanes/`.
//!
//! The daemon is the single writer. Files are replaced atomically (write a
//! temp file, then rename), so readers such as the GUI or the flow test
//! always see a whole document.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::LaneConfig;
use crate::event::Event;

#[derive(Debug, thiserror::Error)]
pub enum LaneError {
    #[error("unknown lane `{0}`")]
    UnknownLane(String),
    #[error("lane state I/O on {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("corrupt lane state {path}: {reason}")]
    Corrupt { path: PathBuf, reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub event_id: String,
    pub kind: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaneState {
    pub lane: String,
    pub slots: u32,
    pub queued: Vec<Job>,
}

#[derive(Debug, Clone)]
pub struct LaneStore {
    dir: PathBuf,
    lanes: Vec<LaneConfig>,
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> LaneError + '_ {
    move |source| LaneError::Io {
        path: path.to_path_buf(),
        source,
    }
}

impl LaneStore {
    /// Open the store, creating missing lane files and syncing `slots`
    /// from config. Existing queues are kept.
    pub fn open(state_root: &Path, lanes: &[LaneConfig]) -> Result<Self, LaneError> {
        let dir = state_root.join("state").join("lanes");
        fs::create_dir_all(&dir).map_err(io(&dir))?;
        let store = LaneStore {
            dir,
            lanes: lanes.to_vec(),
        };
        for lane in lanes {
            let state = if store.path(&lane.name).exists() {
                let mut s = store.load(&lane.name)?;
                s.slots = lane.slots;
                s
            } else {
                LaneState {
                    lane: lane.name.clone(),
                    slots: lane.slots,
                    queued: Vec::new(),
                }
            };
            store.save(&state)?;
        }
        Ok(store)
    }

    fn path(&self, lane: &str) -> PathBuf {
        self.dir.join(format!("{lane}.json"))
    }

    fn known(&self, lane: &str) -> Result<(), LaneError> {
        if self.lanes.iter().any(|l| l.name == lane) {
            Ok(())
        } else {
            Err(LaneError::UnknownLane(lane.to_owned()))
        }
    }

    pub fn load(&self, lane: &str) -> Result<LaneState, LaneError> {
        self.known(lane)?;
        let path = self.path(lane);
        let text = fs::read_to_string(&path).map_err(io(&path))?;
        serde_json::from_str(&text).map_err(|e| LaneError::Corrupt {
            path,
            reason: e.to_string(),
        })
    }

    fn save(&self, state: &LaneState) -> Result<(), LaneError> {
        let path = self.path(&state.lane);
        let tmp = self.dir.join(format!(".{}.json.tmp", state.lane));
        let body = serde_json::to_vec_pretty(state).map_err(|e| LaneError::Corrupt {
            path: path.clone(),
            reason: e.to_string(),
        })?;
        {
            let mut f = fs::File::create(&tmp).map_err(io(&tmp))?;
            f.write_all(&body).map_err(io(&tmp))?;
            f.sync_all().map_err(io(&tmp))?;
        }
        fs::rename(&tmp, &path).map_err(io(&path))
    }

    /// Queue a job for `event` on `lane`. Returns `None` if that event is
    /// already queued there, so a replayed event never duplicates work.
    pub fn enqueue(&self, lane: &str, event: &Event) -> Result<Option<Job>, LaneError> {
        let mut state = self.load(lane)?;
        if state.queued.iter().any(|j| j.event_id == event.id) {
            return Ok(None);
        }
        let job = Job {
            event_id: event.id.clone(),
            kind: event.kind.clone(),
            source: event.source.clone(),
        };
        state.queued.push(job.clone());
        self.save(&state)?;
        Ok(Some(job))
    }

    /// Every lane's state, in config order.
    pub fn snapshot(&self) -> Result<Vec<LaneState>, LaneError> {
        self.lanes.iter().map(|l| self.load(&l.name)).collect()
    }
}
