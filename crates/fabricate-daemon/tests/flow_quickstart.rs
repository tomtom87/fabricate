#![cfg(unix)]
//! Flow scenario F15: the no-GUI quickstart (docs/quickstart.md) works as
//! written. `scripts/quickstart.sh` runs it on a scratch factory made by
//! `scripts/quickstart-setup.sh` (spec lint, grill, code, gate, merge, the
//! review packet, a decision, close) and checks each step; a second case
//! does it with the daemon and a worker per lane running. A third checks
//! that every `fabricated` command in the document is a line in the script,
//! so the page cannot drift from what is tested. Real processes, real git,
//! a local bare remote, the scripted coder, reviewer and `gh` under
//! examples/quickstart/. See docs/flow/F15-quickstart.md.

mod common;

use std::path::PathBuf;
use std::process::Command;

use common::BIN;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn script(args: &[&str]) {
    let out = Command::new(root().join("scripts/quickstart.sh"))
        .args(args)
        .env("FABRICATED", BIN)
        .output()
        .unwrap();
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "quickstart {args:?} failed:\n{text}");
    assert!(text.contains("quickstart"), "{text}");
}

#[test]
fn f15_the_quickstart_runs_from_setup_to_a_decision() {
    script(&[]);
}

#[test]
fn f15_the_quickstart_runs_with_the_daemon_and_workers_live() {
    script(&["live"]);
}

#[test]
fn f15_every_command_in_the_page_is_a_line_in_the_script() {
    let page = std::fs::read_to_string(root().join("docs/quickstart.md")).unwrap();
    let script = std::fs::read_to_string(root().join("scripts/quickstart.sh")).unwrap();
    let mut in_block = false;
    let mut checked = 0;
    for line in page.lines() {
        if line.starts_with("```") {
            in_block = !in_block;
            continue;
        }
        let cmd = line.trim();
        if in_block && cmd.starts_with("fabricated ") {
            checked += 1;
            assert!(
                script.lines().any(|l| l.trim().starts_with(cmd)),
                "docs/quickstart.md has `{cmd}`, which scripts/quickstart.sh does not run"
            );
        }
    }
    assert!(checked >= 10, "only {checked} commands found in the page");
    // The files the page names exist.
    for f in [
        "scripts/quickstart-setup.sh",
        "scripts/quickstart.sh",
        "examples/quickstart/fabricate.toml",
        "examples/quickstart/settle",
        "examples/quickstart/tools/coder",
        "examples/quickstart/tools/reviewer",
        "examples/quickstart/tools/gh",
    ] {
        assert!(root().join(f).is_file(), "{f}");
    }
}
