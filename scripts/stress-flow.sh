#!/usr/bin/env bash
# Repeat the daemon flow scenarios under parallel load to catch flakes.
#   scripts/stress-flow.sh [RUNS_PER_WORKER] [WORKERS] [cargo test filter...]
# Set STRESS_PKG to test another crate (default fabricate-daemon).
# Defaults: 25 runs x 8 workers = 200 runs. Exits non-zero if any run fails.
set -euo pipefail
cd "$(dirname "$0")/.."
runs=${1:-25}
workers=${2:-8}
shift $(( $# > 2 ? 2 : $# )) || true
cargo test -q -p "${STRESS_PKG:-fabricate-daemon}" --no-run >/dev/null 2>&1
tmp=$(mktemp -d)
for w in $(seq 1 "$workers"); do
  (
    fails=0
    for _ in $(seq 1 "$runs"); do
      cargo test -q -p "${STRESS_PKG:-fabricate-daemon}" "$@" >/dev/null 2>&1 || fails=$((fails + 1))
    done
    echo "$fails" > "$tmp/$w"
  ) &
done
wait
total=0
for w in $(seq 1 "$workers"); do total=$((total + $(cat "$tmp/$w"))); done
rm -rf "$tmp"
echo "stress-flow: $((runs * workers)) runs ($workers workers x $runs), failures: $total"
[ "$total" -eq 0 ]
