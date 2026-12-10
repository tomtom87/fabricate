#!/usr/bin/env bash
# Acceptance test for examples/qwen-coder/qwen-planner.
# Run from the repo root:  bash examples/qwen-coder/test-planner.sh
#
# A fake CLI (a temp script that prints its argv, one per line, to stdout and
# exits with $FAKE_RC) stands in for the Qwen Code CLI via QWEN_PLANNER_CMD.
set -u

here="$(cd "$(dirname "$0")" && pwd)"
planner="$here/qwen-planner"
if [ ! -x "$planner" ]; then
  echo "FAIL: $planner is missing or not executable" >&2
  exit 1
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

fake="$tmp/fake-qwen"
cat > "$fake" <<'EOF'
#!/usr/bin/env bash
printf '%s\n' "$@"
exit "$FAKE_RC"
EOF
chmod +x "$fake"

input_file="$tmp/input.txt"
printf 'Write the spec for add(a, b).\n' > "$input_file"
INPUT_TEXT="Write the spec for add(a, b)."
INSTRUCTION="Reply with ONLY the spec in the format below, as markdown, no commentary. Do not edit any file."

fail=0
ok() { echo "ok: $1"; }
bad() { echo "FAIL: $1" >&2; fail=1; }
check() { # check <name> <cmd...>
  local name="$1"
  shift
  if "$@"; then ok "$name"; else bad "$name"; fi
}

contains() { case "$1" in *"$2"*) return 0 ;; *) return 1 ;; esac; }
not_contains() { case "$1" in *"$2"*) return 1 ;; *) return 0 ;; esac; }
starts_with() { case "$1" in "$2"*) return 0 ;; *) return 1 ;; esac; }
ends_with() { case "$1" in *"$2") return 0 ;; *) return 1 ;; esac; }
eq() { [ "$1" = "$2" ]; }

# The prompt is the first argv element; it ends where the fixed flags begin.
prompt_of() { awk '/^--approval-mode$/ {exit} {print}'; }

# --- normal run: exact stdout, prompt content, exit code --------------------
out="$(FAKE_RC=7 QWEN_PLANNER_CMD="$fake" \
  QWEN_PLANNER_ARGS="--exclude-tools=write_file,edit --model qwen3" \
  "$planner" < "$input_file" 2>/dev/null)"
rc=$?
prompt="$(printf '%s\n' "$out" | prompt_of)"
check "returns the CLI exit code (7)" eq "$rc" 7
# The blank line after the input is its trailing newline: the stdin text is
# passed verbatim, so the prompt ends with it.
check "stdout is exactly the fake's argv output" eq "$out" \
  "$INSTRUCTION
## Input
$INPUT_TEXT

--approval-mode
yolo
--exclude-tools=write_file,edit
--model
qwen3"
check "prompt contains the instruction line" contains "$prompt" "$INSTRUCTION"
check "prompt has the ## Input line" contains "$prompt" "## Input"
check "prompt ends with the stdin text" ends_with "$prompt" "$INPUT_TEXT"

# --- no extra args: stdout stops after yolo ---------------------------------
out="$(FAKE_RC=0 QWEN_PLANNER_CMD="$fake" \
  QWEN_PLANNER_ARGS="" \
  "$planner" < "$input_file" 2>/dev/null)"
rc=$?
check "no QWEN_PLANNER_ARGS returns the CLI exit code (0)" eq "$rc" 0
check "no QWEN_PLANNER_ARGS leaves no trailing words" eq "$out" \
  "$INSTRUCTION
## Input
$INPUT_TEXT

--approval-mode
yolo"

# --- QWEN_PLANNER_TASK replaces the instruction line --------------------------
out="$(FAKE_RC=0 QWEN_PLANNER_CMD="$fake" \
  QWEN_PLANNER_ARGS="" \
  QWEN_PLANNER_TASK="Write the plan." \
  "$planner" < "$input_file" 2>/dev/null)"
rc=$?
prompt="$(printf '%s\n' "$out" | prompt_of)"
check "QWEN_PLANNER_TASK returns the CLI exit code (0)" eq "$rc" 0
check "QWEN_PLANNER_TASK prompt starts with the task" starts_with "$prompt" "Write the plan."
check "QWEN_PLANNER_TASK replaces the default instruction" not_contains "$prompt" "$INSTRUCTION"
check "QWEN_PLANNER_TASK keeps the ## Input line" contains "$prompt" "## Input"
check "QWEN_PLANNER_TASK keeps the stdin text" contains "$prompt" "$INPUT_TEXT"

# An empty QWEN_PLANNER_TASK (like unset) keeps the default instruction.
out="$(FAKE_RC=0 QWEN_PLANNER_CMD="$fake" \
  QWEN_PLANNER_ARGS="" \
  QWEN_PLANNER_TASK="" \
  "$planner" < "$input_file" 2>/dev/null)"
prompt="$(printf '%s\n' "$out" | prompt_of)"
check "empty QWEN_PLANNER_TASK keeps the default instruction" contains "$prompt" "$INSTRUCTION"

# --- empty stdin: exit 2, CLI not run ----------------------------------------
out="$(FAKE_RC=9 QWEN_PLANNER_CMD="$fake" \
  QWEN_PLANNER_ARGS="" \
  "$planner" < /dev/null 2>"$tmp/err")"
rc=$?
err="$(cat "$tmp/err")"
check "empty stdin exits 2" eq "$rc" 2
check "empty stdin does not run the CLI" eq "$out" ""
check "empty stdin message on stderr" contains "$err" "qwen-planner: empty prompt"

if [ "$fail" -eq 0 ]; then
  echo "ok"
  exit 0
fi
exit 1
