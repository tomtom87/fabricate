//! The single-writer lock: one process at a time may write lane state.
//!
//! It is an exclusive OS file lock on `<state_root>/state/writer.lock`, held
//! for as long as the [`WriterLock`] lives. The OS drops it when the process
//! exits, even if it was killed, so there is no stale lock to clean up and
//! nothing that expires on a timer.
//!
//! Anything that only reads (`state`) or only adds to the inbox (`emit`,
//! `finish`) does not take it: the inbox is written by atomic rename and lane
//! files are replaced atomically, so those are safe next to the writer.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum LockError {
    #[error(
        "lane state is already being written by another fabricated process{} (lock: {}); \
         `emit`, `finish` and `state` are safe to run alongside it",
        holder.map(|p| format!(" (pid {p})")).unwrap_or_default(),
        path.display()
    )]
    Held { path: PathBuf, holder: Option<u32> },
    #[error("cannot take the writer lock {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

#[derive(Debug)]
pub struct WriterLock {
    // Held only to keep the OS lock; released when this is dropped.
    file: File,
}

impl WriterLock {
    /// Take the writer lock for `state_root`, or fail at once if another
    /// process holds it. Never waits.
    pub fn acquire(state_root: &Path) -> Result<Self, LockError> {
        let dir = state_root.join("state");
        let path = dir.join("writer.lock");
        let io = |source| LockError::Io {
            path: path.clone(),
            source,
        };
        fs::create_dir_all(&dir).map_err(io)?;
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(io)?;
        match file.try_lock() {
            Ok(()) => {
                // Record who holds it, for the message a second writer sees.
                file.set_len(0).map_err(io)?;
                write!(file, "{}", std::process::id()).map_err(io)?;
                file.flush().map_err(io)?;
                Ok(WriterLock { file })
            }
            Err(TryLockError::WouldBlock) => {
                let mut text = String::new();
                let _ = file.read_to_string(&mut text);
                Err(LockError::Held {
                    path,
                    holder: text.trim().parse().ok(),
                })
            }
            Err(TryLockError::Error(e)) => Err(io(e)),
        }
    }
}

impl Drop for WriterLock {
    fn drop(&mut self) {
        // `flock` is held on the open file description, and a forked child
        // duplicates our fd between `fork()` and `execve()`, so `close()`
        // alone would keep the lock alive until the child execs.
        let _ = self.file.unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A forked child briefly holds a duplicate fd of the lock file between
    /// `fork()` and `execve()`; while that duplicate is open, `close()` alone
    /// does not release the `flock`. Dropping the lock must release it
    /// explicitly, so the next `acquire` succeeds at once.
    #[test]
    fn drop_releases_lock_even_if_descriptor_was_duplicated() {
        let dir = tempfile::tempdir().unwrap();
        let lock = WriterLock::acquire(dir.path()).unwrap();
        // A duplicate fd to the same open file description, as a forked
        // child holds briefly before `execve()`.
        let _dup = lock.file.try_clone().unwrap();
        drop(lock);
        // The lock is gone even though the duplicate fd is still open.
        WriterLock::acquire(dir.path()).unwrap();
    }
}
