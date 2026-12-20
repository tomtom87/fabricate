//! `fabricate-watchdog`: the outside watchdog (docs/watchdog.md) as its own
//! binary, for an external health check (systemd timer, cron) to run.
//!
//! It accepts the same global flags as `fabricated` before the command
//! (`--config <fabricate.toml> | --project <name>`), then the same watchdog
//! flags (`[--requeue] [--max-age SECS] [--pending-grace SECS]`). It loads
//! the config exactly the way `fabricated` does and runs the same watchdog
//! command, so its stdout, stderr and exit codes match
//! `fabricated ... watchdog`. Any other argument is an error.

use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage: fabricate-watchdog [--config <fabricate.toml> | --project <name>] [--requeue] [--max-age SECS] [--pending-grace SECS]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match real_main(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("fabricate-watchdog: {e}");
            ExitCode::FAILURE
        }
    }
}

fn real_main(args: &[String]) -> fabricate_daemon::Res<()> {
    let mut config: Option<PathBuf> = None;
    let mut project: Option<String> = None;
    let mut rest = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--config" => config = Some(it.next().ok_or(USAGE)?.into()),
            "--project" => project = Some(it.next().ok_or(USAGE)?.into()),
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            // The watchdog flags (--requeue, --max-age, --pending-grace) and
            // anything else are handed to the shared watchdog command, which
            // parses the flags, rejects unknown args and foreign subcommands,
            // and prints the report.
            _ => rest.push(a.clone()),
        }
    }
    fabricate_daemon::run_watchdog(config, project, &rest)
}
