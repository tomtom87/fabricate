//! Fixtures shared by core tests. Unix only (fake tools are shell scripts).
#![cfg(unix)]
#![allow(dead_code)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Write an executable shell script `name` in `dir`.
///
/// Tests run on several threads, and any `fork` while this file is open for
/// writing leaves a child holding the write handle until it execs; executing
/// the script in that window fails with "text file busy". So the script is
/// run once before it is returned, retrying while that is the error. Once
/// one run succeeds nothing has the file open for writing any more. Scripts
/// passed here must be harmless to run with no arguments.
pub fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    for _ in 0..10_000 {
        match Command::new(&p).output() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::yield_now();
            }
            _ => return p,
        }
    }
    panic!("{} stayed busy", p.display());
}
