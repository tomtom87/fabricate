//! Fetching one issue into the state root, shared by `fabricated issue` and
//! the webhook-started fetch, so both write the identical file.

use std::path::PathBuf;

use crate::atomic::write_bytes_atomic;
use crate::config::Config;
use crate::forge::{forge_for, RepoRef};

/// Read issue `number` of the configured `[repo]` through the forge and
/// write it to `<state_root>/issues/<number>.md`. Returns the file path and
/// the issue title. The `String` error is the message `fabricated issue`
/// prints; a forge error writes nothing.
pub fn fetch_issue_file(
    cfg: &Config,
    number: u64,
    ticket: &str,
) -> Result<(PathBuf, String), String> {
    let repo = cfg
        .repo
        .as_ref()
        .ok_or("no [repo] is configured".to_owned())?;
    let forge = forge_for(cfg).map_err(|e| e.to_string())?;
    let ref_ = RepoRef {
        owner: repo.owner.clone(),
        name: repo.name.clone(),
    };
    let got = forge.issue(&ref_, number).map_err(|e| e.to_string())?;
    let dir = cfg.factory.state_root.join("issues");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = dir.join(format!("{number}.md"));
    let labels = if got.labels.is_empty() {
        "none".to_owned()
    } else {
        got.labels.join(", ")
    };
    let text = format!(
        "# {}\n\nIssue: {number}\nTicket: {ticket}\nLabels: {labels}\n\n{}\n",
        got.title, got.body
    );
    write_bytes_atomic(&file, text.as_bytes()).map_err(|e| e.to_string())?;
    Ok((file, got.title))
}
