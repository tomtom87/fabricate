//! Creating a ticket's git worktree with the chosen backend.
//!
//! The backend is picked by [`crate::probe::choose_backend`]; this module
//! only runs it. A `Coworktree` request never silently becomes a plain one:
//! the caller chose, and a missing tool is an error it can report.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::probe::Backend;

#[derive(Debug, thiserror::Error)]
pub enum WorktreeError {
    #[error("bad worktree request: {0}")]
    BadRequest(String),
    #[error("cannot run `{program}`: {source}")]
    Spawn {
        program: String,
        #[source]
        source: std::io::Error,
    },
    #[error("{backend:?} worktree failed ({command}): {status}: {stderr}")]
    Failed {
        backend: Backend,
        command: String,
        status: String,
        stderr: String,
    },
}

/// The programs a worktree is made with.
#[derive(Debug, Clone)]
pub struct WorktreeTools {
    pub git: String,
    /// Resolved path to `git-coworktree`, if installed.
    pub coworktree: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy)]
pub struct WorktreeRequest<'a> {
    /// The repo's local clone.
    pub checkout: &'a Path,
    /// Where the new worktree goes. Must be absolute.
    pub path: &'a Path,
    pub branch: &'a str,
    /// Commit or ref to start the branch from; default is the checkout's HEAD.
    pub base: Option<&'a str>,
}

/// A ticket id that is safe as a directory name and a branch suffix:
/// 1-64 characters of letters, digits, `.`, `_`, `-`, starting with a letter
/// or digit, with no `..` and no trailing `.` or `.lock`.
pub fn ticket_branch(ticket: &str) -> Result<String, WorktreeError> {
    let bad = |why: &str| {
        Err(WorktreeError::BadRequest(format!(
            "ticket id `{ticket}`: {why}"
        )))
    };
    if ticket.is_empty() || ticket.len() > 64 {
        return bad("must be 1 to 64 characters");
    }
    if !ticket.starts_with(|c: char| c.is_ascii_alphanumeric()) {
        return bad("must start with a letter or digit");
    }
    if !ticket
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return bad("may only contain letters, digits, `.`, `_` and `-`");
    }
    if ticket.contains("..") || ticket.ends_with('.') || ticket.ends_with(".lock") {
        return bad("is not a valid ref name");
    }
    Ok(format!("fabricate/{ticket}"))
}

/// Refuse a ref argument that git could mistake for an option, or that has
/// whitespace or control characters. git validates the rest.
pub fn safe_arg(what: &str, s: &str) -> Result<(), WorktreeError> {
    if s.is_empty() || s.starts_with('-') || s.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(WorktreeError::BadRequest(format!("unsafe {what} `{s}`")));
    }
    Ok(())
}

/// Create the worktree. Plain runs `git -C <checkout> worktree add -b ...`;
/// coworktree runs `git-coworktree add -b ...` from inside the checkout,
/// which takes the same options.
pub fn add_worktree(
    backend: Backend,
    tools: &WorktreeTools,
    req: &WorktreeRequest,
) -> Result<(), WorktreeError> {
    if !req.path.is_absolute() {
        return Err(WorktreeError::BadRequest(format!(
            "worktree path {} must be absolute",
            req.path.display()
        )));
    }
    safe_arg("branch", req.branch)?;
    if let Some(base) = req.base {
        safe_arg("base ref", base)?;
    }

    let mut cmd = worktree_command(backend, tools, req.checkout, "add")?;
    cmd.args(["-b", req.branch]).arg(req.path);
    if let Some(base) = req.base {
        cmd.arg(base);
    }
    run(backend, cmd)
}

/// Remove a worktree created earlier. Plain runs `git -C <checkout>
/// worktree remove <path>`; coworktree runs `git-coworktree remove
/// <path>` from inside the checkout. Never `--force`: a dirty worktree
/// is an error with git's message, and the files stay. The branch is
/// left in the repository. A missing tool is an error, not a silent
/// fallback. The path must be absolute.
pub fn remove_worktree(
    backend: Backend,
    tools: &WorktreeTools,
    checkout: &Path,
    path: &Path,
) -> Result<(), WorktreeError> {
    if !path.is_absolute() {
        return Err(WorktreeError::BadRequest(format!(
            "worktree path {} must be absolute",
            path.display()
        )));
    }
    let mut cmd = worktree_command(backend, tools, checkout, "remove")?;
    cmd.arg(path);
    run(backend, cmd)
}

fn worktree_command(
    backend: Backend,
    tools: &WorktreeTools,
    checkout: &Path,
    subcmd: &str,
) -> Result<Command, WorktreeError> {
    match backend {
        Backend::Plain => {
            let mut c = Command::new(&tools.git);
            c.arg("-C").arg(checkout).args(["worktree", subcmd]);
            Ok(c)
        }
        Backend::Coworktree => {
            let tool = tools.coworktree.as_ref().ok_or_else(|| {
                WorktreeError::BadRequest("git-coworktree was chosen but is not installed".into())
            })?;
            let mut c = Command::new(tool);
            c.current_dir(checkout).arg(subcmd);
            Ok(c)
        }
    }
}

fn run(backend: Backend, mut cmd: Command) -> Result<(), WorktreeError> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    let command = format!(
        "{program} {}",
        cmd.get_args()
            .map(|a| a.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ")
    );
    let out = cmd
        .stdin(Stdio::null())
        .output()
        .map_err(|source| WorktreeError::Spawn { program, source })?;
    if out.status.success() {
        Ok(())
    } else {
        Err(WorktreeError::Failed {
            backend,
            command,
            status: out.status.to_string(),
            stderr: String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        })
    }
}
