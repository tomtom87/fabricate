//! Lane state: one JSON file per lane under `<state_root>/state/lanes/`.
//!
//! The daemon is the single writer. Files are replaced atomically (write a
//! temp file, then rename), so readers such as the GUI or the flow test
//! always see a whole document.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use std::sync::Arc;

use crate::config::LaneConfig;
use crate::event::Event;
use crate::lock::{LockError, WriterLock};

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
    #[error(transparent)]
    Lock(#[from] LockError),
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

/// Read-only view of lane state. Takes no lock and never writes, so it is
/// safe next to the running daemon. A lane with no file yet reads as empty.
#[derive(Debug, Clone)]
pub struct LaneReader {
    dir: PathBuf,
    lanes: Vec<LaneConfig>,
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> LaneError + '_ {
    move |source| LaneError::Io {
        path: path.to_path_buf(),
        source,
    }
}

impl LaneReader {
    pub fn new(state_root: &Path, lanes: &[LaneConfig]) -> Self {
        LaneReader {
            dir: state_root.join("state").join("lanes"),
            lanes: lanes.to_vec(),
        }
    }

    fn path(&self, lane: &str) -> PathBuf {
        self.dir.join(format!("{lane}.json"))
    }

    pub fn load(&self, lane: &str) -> Result<LaneState, LaneError> {
        let cfg = self
            .lanes
            .iter()
            .find(|l| l.name == lane)
            .ok_or_else(|| LaneError::UnknownLane(lane.to_owned()))?;
        let path = self.path(lane);
        match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).map_err(|e| LaneError::Corrupt {
                path,
                reason: e.to_string(),
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(LaneState {
                lane: cfg.name.clone(),
                slots: cfg.slots,
                queued: Vec::new(),
                running: Vec::new(),
            }),
            Err(e) => Err(io(&path)(e)),
        }
    }

    /// Every lane's state, in config order.
    pub fn snapshot(&self) -> Result<Vec<LaneState>, LaneError> {
        self.lanes.iter().map(|l| self.load(&l.name)).collect()
    }
}

/// The one writer of lane state. Opening it takes the [`WriterLock`], so a
/// second writer on the same state root fails to open instead of racing.
/// Clones share the lock; it is released when the last clone is dropped.
#[derive(Debug, Clone)]
pub struct LaneStore {
    reader: LaneReader,
    finished_dir: PathBuf,
    _lock: Arc<WriterLock>,
}

/// Write `value` atomically (see [`crate::atomic`]).
fn write_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), LaneError> {
    crate::atomic::write_json_atomic(path, value).map_err(io(path))
}

impl LaneStore {
    /// Take the writer lock, create missing lane files and sync `slots`
    /// from config. Existing queues are kept.
    pub fn open(state_root: &Path, lanes: &[LaneConfig]) -> Result<Self, LaneError> {
        let lock = WriterLock::acquire(state_root)?;
        let reader = LaneReader::new(state_root, lanes);
        fs::create_dir_all(&reader.dir).map_err(io(&reader.dir))?;
        let store = LaneStore {
            reader,
            finished_dir: state_root.join("state").join("finished"),
            _lock: Arc::new(lock),
        };
        store.sync(lanes)?;
        Ok(store)
    }

    /// Re-point the store at a new set of lane configs after a config
    /// reload: the writer lock is already held, so the files are re-synced
    /// in place instead of re-opening. Existing queues and running jobs
    /// are kept.
    pub fn reconfigure(&mut self, lanes: &[LaneConfig]) -> Result<(), LaneError> {
        self.reader.lanes = lanes.to_vec();
        self.sync(lanes)
    }

    /// Create missing lane files and sync `slots` from config. Existing
    /// queues are kept.
    fn sync(&self, lanes: &[LaneConfig]) -> Result<(), LaneError> {
        for lane in lanes {
            // Only write when something must change.
            if self.path(&lane.name).exists() {
                let mut s = self.load(&lane.name)?;
                if s.slots != lane.slots {
                    s.slots = lane.slots;
                    self.save(&s)?;
                }
            } else {
                self.save(&LaneState {
                    lane: lane.name.clone(),
                    slots: lane.slots,
                    queued: Vec::new(),
                    running: Vec::new(),
                })?;
            }
        }
        Ok(())
    }

    fn path(&self, lane: &str) -> PathBuf {
        self.reader.path(lane)
    }

    pub fn load(&self, lane: &str) -> Result<LaneState, LaneError> {
        self.reader.load(lane)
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

    /// Remove the jobs with the given event ids from `lane` in one atomic
    /// save, preserving the order of the remaining jobs. Writes nothing if
    /// none of the ids is present.
    pub fn remove_jobs(&self, lane: &str, event_ids: &[String]) -> Result<(), LaneError> {
        let mut state = self.load(lane)?;
        let before = state.queued.len() + state.running.len();
        state.queued.retain(|j| !event_ids.contains(&j.event_id));
        state
            .running
            .retain(|r| !event_ids.contains(&r.job.event_id));
        if state.queued.len() + state.running.len() == before {
            return Ok(());
        }
        self.save(&state)
    }

    /// Every lane's state, in config order.
    pub fn snapshot(&self) -> Result<Vec<LaneState>, LaneError> {
        self.reader.snapshot()
    }
}
