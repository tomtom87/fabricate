#!/usr/bin/env bash
# Acceptance test for the --help / -h usage of examples/qwen-coder/qwen-planner.
# Run from the repo root:  bash examples/qwen-coder/test_planner_help.sh help
#
# A fake CLI (a temp script that records its invocation and exits 9) stands in
# for the Qwen Code CLI via QWEN_PLANNER_CMD, so any run of the CLI is
# detectable and fails.
set -u

test_name="${1:-}"
if [ "$test_name" != "help" ]; then
  echo "FAIL: unknown test name: ${test_name:-<none>} (want: help)" >&2
  exit 1
fi

here="$(cd "$(dirname "$0")" && pwd)"
planner="$here/qwen-planner"
if [ ! -x "$planner" ]; then
  echo "FAIL: $planner is missing or not executable" >&2
  exit 1
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

fail=0
ok() { echo "ok: $1"; }
bad() { echo "FAIL: $1" >&2; fail=1; }
check() { # check <name> <cmd...>
  local name="$1"
  shift
  if "$@"; then ok "$name"; else bad "$name"; fi
}

eq() { [ "$1" = "$2" ]; }
contains() { case "$1" in *"$2"*) return 0 ;; *) return 1 ;; esac; }
absent() { [ ! -e "$1" ]; }

# Fake CLI: record that it ran, then fail.
ran_file="$tmp/cli-ran"
fake="$tmp/fake-qwen"
cat > "$fake" <<EOF
#!/usr/bin/env bash
touch "$ran_file"
exit 9
EOF
chmod +x "$fake"

# check_help <flag>: exit 0, CLI not run, usage on stdout names the env vars.
check_help() {
  local flag="$1"
  local out rc before
  rm -f "$ran_file"
  out="$(QWEN_PLANNER_CMD="$fake" QWEN_PLANNER_ARGS="" \
    "$planner" "$flag" </dev/null 2>"$tmp/err.txt")"
  rc=$?
  before=$fail
  check "$flag exits 0" eq "$rc" 0
  check "$flag does not run the CLI" absent "$ran_file"
  check "$flag usage names QWEN_PLANNER_CMD" contains "$out" "QWEN_PLANNER_CMD"
  check "$flag usage names QWEN_PLANNER_ARGS" contains "$out" "QWEN_PLANNER_ARGS"
  check "$flag usage names QWEN_PLANNER_TASK" contains "$out" "QWEN_PLANNER_TASK"
  if [ "$fail" -ne "$before" ]; then
    { echo "--- stdout of $planner $flag ---"
      printf '%s\n' "$out"
      echo "--- stderr of $planner $flag ---"
      cat "$tmp/err.txt"
    } >&2
  fi
}

check_help --help
check_help -h

if [ "$fail" -eq 0 ]; then
  echo "ok"
  exit 0
fi
exit 1
