#!/bin/sh
# Runs the whole of docs/quickstart.md on a scratch factory and checks what
# each step does. Needs a built `fabricated` (FABRICATED=path/to/fabricated,
# default target/release/fabricated). Every `fabricated ...` line in the
# quickstart's code blocks is a line here (tests/quickstart.rs checks that).
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
FABRICATED=${FABRICATED:-$here/target/release/fabricated}
[ -x "$FABRICATED" ] || { echo "quickstart: no binary at $FABRICATED (cargo build --release -p fabricate-daemon)" >&2; exit 2; }
PATH="$(dirname "$FABRICATED"):$PATH"
export PATH
demo=$(mktemp -d)
trap 'rm -rf "$demo"' EXIT
log="$demo/.out"
step() { echo "== $*"; }
saw() { grep -q -- "$1" "$log" || { echo "quickstart: expected \"$1\" in:" >&2; cat "$log" >&2; exit 1; }; }

"$here/scripts/quickstart-setup.sh" "$demo/factory-demo" >/dev/null
cd "$demo/factory-demo"

if [ "${1:-}" = live ]; then
  # The same factory with the daemon and one worker per lane running at once,
  # reacting to events as they arrive. (The polling here is this checking
  # script waiting to look; the factory itself has no timers.)
  pids=""
  trap 'kill $pids 2>/dev/null || true; rm -rf "$demo"' EXIT
  fabricated run >"$demo/run.log" &
  pids="$!"
  fabricated work specs >"$demo/work-specs.log" &
  pids="$pids $!"
  fabricated work grill >"$demo/work-grill.log" &
  pids="$pids $!"
  fabricated work coder >"$demo/work-coder.log" &
  pids="$pids $!"
  fabricated work gate >"$demo/work-gate.log" &
  pids="$pids $!"
  fabricated work merge >"$demo/work-merge.log" &
  pids="$pids $!"
  fabricated work plant-manager >"$demo/work-plant-manager.log" &
  pids="$pids $!"
  fabricated open T-1 >/dev/null
  fabricated emit spec.saved --payload '{"spec":"specs/add.md"}' >/dev/null
  fabricated emit plan.saved --payload '{"plan":"plans/add.md"}' >/dev/null
  tries=0
  until fabricated state | grep -q '"status":"awaiting"'; do
    tries=$((tries + 1))
    [ "$tries" -gt 300 ] && { echo "quickstart live: no review after 30s" >&2; exit 1; }
    sleep 0.1
  done
  fabricated pm decide T-1 approve --by you | tee "$log"
  saw '"kind":"pm.approved"'
  echo "quickstart live: ok"
  exit 0
fi

step "look at the machine"
fabricated probe | tee "$log"
saw '"backend":"plain"'

step "open a ticket"
fabricated open T-1 | tee "$log"
fabricated drain | tee -a "$log"
saw '"outcome":"ticket_opened"'
ls worktrees

step "spec: lint"
fabricated lint checkout/specs/add.md | tee "$log"
saw '"clean":true'
fabricated emit spec.saved --payload '{"spec":"specs/add.md"}' >/dev/null
./settle | tee "$log"
saw 'spec-lint: spec.linted'

step "plan: grill"
fabricated emit plan.saved --payload '{"plan":"plans/add.md"}' >/dev/null
./settle | tee "$log"
saw 'grill: plan.approved'
saw 'code: code.done'
saw 'gate: gate.passed'
saw 'merge: pr.opened'
saw 'plant-manager: pm.review.requested'

step "the review packet"
ls factory/state/plant-manager/T-1 | tee "$log"
saw 'packet.json'
saw 'briefing.md'
fabricated pm brief T-1 | tee "$log" >/dev/null
saw '# Plant Manager review: T-1'
saw 'fabricated pm decide T-1 approve'
cat tools/gh.log | tee "$log" >/dev/null
saw 'pr create'

step "decide"
fabricated pm decide T-1 approve --note "adds two numbers, as specced" --by you | tee "$log"
saw '"kind":"pm.approved"'
./settle
fabricated state | tee "$log" >/dev/null
saw '"status":"approved"'
git -C checkout log --oneline fabricate/T-1 | tee "$log"
saw 'T-1: Add two numbers'

step "close the ticket"
fabricated close T-1 >/dev/null
fabricated drain | tee "$log"
saw '"outcome":"ticket_closed"'

step "is the factory healthy?"
fabricated watchdog | tee "$log"
saw '"watchdog":"ok"'

echo "quickstart: ok"
