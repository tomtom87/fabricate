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
    #[error("job `{event_id}` is not running on lane `{lane}`")]
    NotRunning { lane: String, event_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub event_id: String,
    pub kind: String,
    pub source: String,
}

/// A job holding a slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunningJob {
    #[serde(flatten)]
    pub job: Job,
    /// Which of the lane's slots (0-based) the job holds.
    pub slot: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FinishStatus {
    Ok,
    Failed,
}

/// The durable record of a job that released its slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinishedJob {
    pub lane: String,
    #[serde(flatten)]
    pub job: Job,
    pub slot: u32,
    pub status: FinishStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaneState {
    pub lane: String,
    pub slots: u32,
    pub queued: Vec<Job>,
    /// Jobs holding a slot. Absent in state files written before slots.
    #[serde(default)]
    pub running: Vec<RunningJob>,
}

#[derive(Debug, Clone)]
pub struct LaneStore {
    dir: PathBuf,
    finished_dir: PathBuf,
    lanes: Vec<LaneConfig>,
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> LaneError + '_ {
    move |source| LaneError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// Write `value` as JSON by temp file + rename, so readers see whole files.
fn write_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), LaneError> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
    let tmp = path.with_file_name(format!(".{}.tmp", name.unwrap_or_default()));
    let body = serde_json::to_vec_pretty(value).map_err(|e| LaneError::Corrupt {
        path: path.to_path_buf(),
        reason: e.to_string(),
    })?;
    {
        let mut f = fs::File::create(&tmp).map_err(io(&tmp))?;
        f.write_all(&body).map_err(io(&tmp))?;
        f.sync_all().map_err(io(&tmp))?;
    }
    fs::rename(&tmp, path).map_err(io(path))
}

impl LaneStore {
    /// Open the store, creating missing lane files and syncing `slots`
    /// from config. Existing queues are kept.
    pub fn open(state_root: &Path, lanes: &[LaneConfig]) -> Result<Self, LaneError> {
        let dir = state_root.join("state").join("lanes");
        fs::create_dir_all(&dir).map_err(io(&dir))?;
        let store = LaneStore {
            dir,
            finished_dir: state_root.join("state").join("finished"),
            lanes: lanes.to_vec(),
        };
        for lane in lanes {
            // Only write when something must change, so opening the store
            // (e.g. `fabricated state`) never races the daemon's writes.
            if store.path(&lane.name).exists() {
                let mut s = store.load(&lane.name)?;
                if s.slots != lane.slots {
                    s.slots = lane.slots;
                    store.save(&s)?;
                }
            } else {
                store.save(&LaneState {
                    lane: lane.name.clone(),
                    slots: lane.slots,
                    queued: Vec::new(),
                    running: Vec::new(),
                })?;
            }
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
        write_atomic(&self.path(&state.lane), state)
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

    /// Move the oldest queued job into the lowest free slot, if there is
    /// both a queued job and a free slot. The caller learns about a freed
    /// slot or a new job from an event; this never waits for either.
    pub fn claim_next(&self, lane: &str) -> Result<Option<RunningJob>, LaneError> {
        let mut state = self.load(lane)?;
        if state.queued.is_empty() || state.running.len() >= state.slots as usize {
            return Ok(None);
        }
        let slot = (0..state.slots)
            .find(|s| state.running.iter().all(|r| r.slot != *s))
            .expect("fewer running jobs than slots leaves a free slot");
        let job = state.queued.remove(0);
        let run = RunningJob { job, slot };
        state.running.push(run.clone());
        self.save(&state)?;
        Ok(Some(run))
    }

    /// Release a running job's slot and record how it ended.
    pub fn finish(
        &self,
        lane: &str,
        event_id: &str,
        status: FinishStatus,
    ) -> Result<FinishedJob, LaneError> {
        let mut state = self.load(lane)?;
        let idx = state
            .running
            .iter()
            .position(|r| r.job.event_id == event_id)
            .ok_or_else(|| LaneError::NotRunning {
                lane: lane.to_owned(),
                event_id: event_id.to_owned(),
            })?;
        let run = state.running.remove(idx);
        let fin = FinishedJob {
            lane: lane.to_owned(),
            job: run.job,
            slot: run.slot,
            status,
        };
        // Record first: a crash between the two writes leaves the job
        // running (retryable), never silently lost.
        let dir = self.finished_dir.join(lane);
        fs::create_dir_all(&dir).map_err(io(&dir))?;
        write_atomic(&dir.join(format!("{event_id}.json")), &fin)?;
        self.save(&state)?;
        Ok(fin)
    }

    /// Every lane's state, in config order.
    pub fn snapshot(&self) -> Result<Vec<LaneState>, LaneError> {
        self.lanes.iter().map(|l| self.load(&l.name)).collect()
    }
}
