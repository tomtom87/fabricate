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

/// The dedicated lock directory: `$XDG_RUNTIME_DIR/fabricate/locks` when
/// `XDG_RUNTIME_DIR` is set and non-empty, otherwise
/// `std::env::temp_dir().join("fabricate-locks")`. Computing it creates
/// nothing.
fn lock_dir() -> PathBuf {
    match std::env::var("XDG_RUNTIME_DIR") {
        Ok(v) if !v.is_empty() => PathBuf::from(v).join("fabricate").join("locks"),
        _ => std::env::temp_dir().join("fabricate-locks"),
    }
}

/// Lexically resolve `.` (skip) and `..` (pop) components in the
/// absolute `path`; a `..` at the root stays at the root.
fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out: Vec<std::ffi::OsString> = Vec::new();
    for comp in path.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if out.len() > 1 {
                    out.pop();
                }
            }
            other => out.push(other.as_os_str().to_os_string()),
        }
    }
    out.iter().collect()
}

/// Normalize `path` so that different spellings of the same file map to
/// the same path, even when the file does not exist yet: make it
/// absolute; if it exists (or is a symlink), `canonicalize` it; otherwise
/// canonicalize the nearest existing ancestor and append the remaining
/// components, resolving `.` and `..` lexically; if nothing exists,
/// normalize the absolute path lexically.
fn normalize_for_lock(path: &Path) -> std::io::Result<PathBuf> {
    let mut abs = path.to_path_buf();
    if !abs.is_absolute() {
        abs = std::env::current_dir()?.join(abs);
    }
    if abs.is_symlink() || abs.exists() {
        return std::fs::canonicalize(&abs);
    }
    // Walk up to the nearest existing ancestor, remembering the
    // components left behind.
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = abs.clone();
    while !cur.is_dir() {
        match cur.file_name() {
            Some(name) => {
                rest.push(name.to_os_string());
                cur.pop();
            }
            None => return Ok(normalize_lexical(&abs)),
        }
    }
    let mut out = std::fs::canonicalize(&cur)?;
    for name in rest.into_iter().rev() {
        out.push(name);
    }
    Ok(normalize_lexical(&out))
}

/// The lock file for edits of `path`: in the dedicated lock directory
/// (see [`lock_dir`]), named `<hex>.lock` where `hex` is the sha256 of
/// the normalized target path (see [`normalize_for_lock`]), so every
/// spelling of the same file — including through symlinks — maps to the
/// same lock. Computing it creates nothing.
pub fn lock_path_for_edit(path: &Path) -> std::io::Result<PathBuf> {
    let normalized = normalize_for_lock(path)?;
    let hex = crate::sha256::sha256_hex(normalized.as_os_str().as_encoded_bytes());
    Ok(lock_dir().join(format!("{hex}.lock")))
}

/// Open the lock file for `path` ([`lock_path_for_edit`]; its parent
/// directory is created on demand, never truncated) and take the BLOCKING
/// exclusive `File::lock()` on it, returning the File. The lock is held
/// until the returned File is dropped. It serializes read-modify-write
/// edits of one file across threads and processes (an advisory lock);
/// readers do not take it.
pub fn lock_for_edit(path: &Path) -> std::io::Result<std::fs::File> {
    let lock = lock_path_for_edit(path)?;
    if let Some(parent) = lock.parent() {
        fs::create_dir_all(parent)?;
    }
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
/// renaming it over the normalized `path` (see
/// [`normalize_for_lock`]), so a path spelled through a symlink replaces
/// the symlink's target, not the symlink itself. If the write or the
/// rename fails, the temp file is removed (that removal's error is
/// ignored) and the original error is returned.
pub fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = temp_for(path);
    let target = normalize_for_lock(path)?;
    let result = (|| -> std::io::Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        fs::rename(&tmp, &target)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}
