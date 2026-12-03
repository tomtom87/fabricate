//! Process identity: a pid and the time that process started.
//!
//! A pid alone is not an identity: the OS reuses them. The pair (pid, start
//! time) is, so a worker's claim record can tell the watchdog "this process,
//! and not whatever has the pid now". Reads `/proc` on Linux and `ps` on
//! other Unixes. Nothing here reads a clock or waits.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessId {
    pub pid: u32,
    /// An opaque string that is the same for one process for its whole life
    /// and differs between processes that share a pid over time. `None` when
    /// this platform could not say.
    pub start: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Liveness {
    /// The process exists, and it is the one recorded.
    Alive,
    /// No such process, or the pid now belongs to a different one.
    Gone,
    /// The process exists, but no start time was recorded, so it cannot be
    /// told from a reused pid. Never treat as dead.
    Unknown,
}

/// The start time of `pid`, or `None` if there is no such process (or this
/// platform cannot say).
pub fn start_time(pid: u32) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        // /proc/<pid>/stat: `pid (comm) state ... starttime ...`; comm may
        // hold spaces and parentheses, so split after the last `)`. Field 22
        // is starttime, in clock ticks since boot.
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let rest = &stat[stat.rfind(')')? + 1..];
        // `rest` starts at field 3 (state), so starttime is its 20th field.
        rest.split_whitespace().nth(19).map(str::to_owned)
    }
    #[cfg(not(target_os = "linux"))]
    {
        use std::process::{Command, Stdio};
        let out = Command::new("ps")
            .args(["-o", "lstart=", "-p", &pid.to_string()])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (out.status.success() && !s.is_empty()).then_some(s)
    }
}

/// Is there a process with this pid at all, whoever it is?
fn exists(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        std::path::Path::new(&format!("/proc/{pid}")).exists()
    }
    #[cfg(not(target_os = "linux"))]
    {
        use std::process::{Command, Stdio};
        // `kill -0` sends nothing; it only asks.
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
}

impl ProcessId {
    /// This process.
    pub fn current() -> ProcessId {
        ProcessId::of(std::process::id())
    }

    pub fn of(pid: u32) -> ProcessId {
        ProcessId {
            pid,
            start: start_time(pid),
        }
    }

    pub fn liveness(&self) -> Liveness {
        match (&self.start, start_time(self.pid)) {
            (Some(was), Some(now)) => {
                if *was == now {
                    Liveness::Alive
                } else {
                    Liveness::Gone
                }
            }
            (Some(_), None) => Liveness::Gone,
            (None, _) if !exists(self.pid) => Liveness::Gone,
            (None, _) => Liveness::Unknown,
        }
    }
}
