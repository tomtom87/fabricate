//! `fabricated`: thin binary over the [`fabricate_daemon`] library, which
//! holds the CLI logic so the `fabricate-watchdog` binary can share the
//! watchdog command.

fn main() -> std::process::ExitCode {
    fabricate_daemon::run_cli(std::env::args().skip(1).collect())
}
