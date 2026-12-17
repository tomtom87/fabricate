//! Whole-file writes: readers (the GUI, `state`, tests) never see a half
//! file. Each write goes to a temp file next to the target, named
//! `.<file>.<pid>.<n>.tmp` (unique per process and per call, so
//! concurrent writers never collide), and is renamed over the target.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

/// Per-process counter for unique temp file names.
static NEXT: AtomicU64 = AtomicU64::new(0);

/// The temp file for `path` in this process: `.<file>.<pid>.<n>.tmp`,
/// with a fresh `n` on every call.
fn temp_for(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    path.with_file_name(format!(".{}.{}.{}.tmp", name, std::process::id(), n))
}

/// Open the sibling lock file `.<file>.lock` next to `path` (created when
/// missing, never truncated) and take the BLOCKING exclusive
/// `File::lock()` on it, returning the File. The lock is held until the
/// returned File is dropped. It serializes read-modify-write edits of one
/// file across threads and processes (an advisory lock); readers do not
/// take it.
pub fn lock_for_edit(path: &Path) -> std::io::Result<std::fs::File> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let lock = path.with_file_name(format!(".{}.lock", name));
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock)?;
    file.lock()?;
    Ok(file)
}

/// Write `value` as pretty JSON by writing a temp file next to `path` and
/// renaming it over `path`.
pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    let body = serde_json::to_vec_pretty(value).map_err(std::io::Error::other)?;
    write_bytes_atomic(path, &body)
}

/// Write `bytes` to `path` by writing a temp file — named
/// `.<file>.<pid>.<n>.tmp`, unique per process and per call — and
/// renaming it over `path`. If the write or the rename fails, the temp
/// file is removed (that removal's error is ignored) and the original
/// error is returned.
pub fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = temp_for(path);
    let result = (|| -> std::io::Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}
