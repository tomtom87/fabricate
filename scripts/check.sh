#!/usr/bin/env bash
# Local gate: the same checks CI runs. Run before every push.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
echo "check: ok"
