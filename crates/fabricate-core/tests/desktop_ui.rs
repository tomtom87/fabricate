//! The desktop UI acceptance test (merge-train-floor): it runs the whole
//! node UI suite, `node --test apps/desktop/ui/tests/lib.test.mjs`, from
//! the repo root and fails unless the node run exits 0, printing node's
//! output on failure.

use std::path::Path;
use std::process::Command;

#[test]
fn the_desktop_ui_test_suite_passes() {
    // The repo root: this crate sits in crates/fabricate-core.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = Command::new("node")
        .args(["--test", "apps/desktop/ui/tests/lib.test.mjs"])
        .current_dir(&root)
        .output()
        .expect("node is available on the factory host");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the node UI suite did not exit 0 (exit {:?}):\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}",
        output.status.code()
    );
}
