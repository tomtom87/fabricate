#!/usr/bin/env bash
# Acceptance test for examples/qwen-coder/qwen-reviewer.
# Run from the repo root:  bash examples/qwen-coder/test-reviewer.sh
#
# A fake CLI (a temp script that prints $FAKE_OUT to stdout, records its argv
# in $FAKE_ARGV, and exits with $FAKE_RC) stands in for the Qwen Code CLI via
# QWEN_REVIEWER_CMD.
set -u

here="$(cd "$(dirname "$0")" && pwd)"
reviewer="$here/qwen-reviewer"
if [ ! -x "$reviewer" ]; then
  echo "FAIL: $reviewer is missing or not executable" >&2
  exit 1
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

fake="$tmp/fake-qwen"
cat > "$fake" <<'EOF'
#!/usr/bin/env bash
printf '%s\n' "$@" > "$FAKE_ARGV"
printf '%s\n' "$FAKE_OUT"
exit "${FAKE_RC:-0}"
EOF
chmod +x "$fake"

input_file="$tmp/input.txt"
printf 'Review round 1.\n' > "$input_file"
INPUT_TEXT="Review round 1."
INSTRUCTION="Review the plan against the spec and the real code in this directory. Do not edit any file. Reply with ONLY one JSON object {\"pass\": boolean, \"objections\": [string]}; pass only if the plan will satisfy the spec's acceptance test and every objection is fixed."

fail=0
ok() { echo "ok: $1"; }
bad() { echo "FAIL: $1" >&2; fail=1; }
check() { # check <name> <cmd...>
  local name="$1"
  shift
  if "$@"; then ok "$name"; else bad "$name"; fi
}

contains() { case "$1" in *"$2"*) return 0 ;; *) return 1 ;; esac; }
eq() { [ "$1" = "$2" ]; }

# --- no round: exit 0, no output, CLI not run --------------------------------
out="$(FAKE_RC=0 FAKE_OUT='{"pass": true, "objections": []}' FAKE_ARGV="$tmp/argv1" \
  QWEN_REVIEWER_CMD="$fake" "$reviewer" < "$input_file" 2>"$tmp/err1")"
rc=$?
check "no round exits 0" eq "$rc" 0
check "no round prints nothing on stdout" eq "$out" ""
check "no round prints nothing on stderr" eq "$(cat "$tmp/err1")" ""
check "no round does not run the CLI" test ! -e "$tmp/argv1"

# --- plain JSON passes through ------------------------------------------------
rm -f "$tmp/argv2"
out="$(FABRICATE_GRILL_ROUND=1 FAKE_RC=0 FAKE_OUT='{"pass": true, "objections": []}' FAKE_ARGV="$tmp/argv2" \
  QWEN_REVIEWER_CMD="$fake" "$reviewer" < "$input_file" 2>"$tmp/err2")"
rc=$?
check "plain JSON exits 0" eq "$rc" 0
check "plain JSON passes through, compact" eq "$out" '{"pass":true,"objections":[]}'
# The prompt is the first argv element; it ends where the fixed flags begin.
check "argv is the prompt plus --approval-mode yolo" eq "$(cat "$tmp/argv2")" \
  "$INSTRUCTION
## Input
$INPUT_TEXT

--approval-mode
yolo"

# --- JSON in a ``` fence, prose before and after, is extracted ---------------
fenced='Here is my verdict after reading the code:

```json
{"pass": false, "objections": ["step 2 calls remove_worktree, which does not exist"]}
```

Hope that helps!'
out="$(FABRICATE_GRILL_ROUND=1 FAKE_RC=0 FAKE_OUT="$fenced" FAKE_ARGV="$tmp/argv3" \
  QWEN_REVIEWER_CMD="$fake" "$reviewer" < "$input_file" 2>"$tmp/err3")"
rc=$?
check "fenced JSON exits 0" eq "$rc" 0
check "fenced JSON is extracted from the prose" eq "$out" \
  '{"pass":false,"objections":["step 2 calls remove_worktree, which does not exist"]}'

# --- two objects: the last wins ----------------------------------------------
two='First guess: {"pass": true, "objections": []}
After checking the code again: {"pass": false, "objections": ["the test file is not listed"]}'
out="$(FABRICATE_GRILL_ROUND=1 FAKE_RC=0 FAKE_OUT="$two" FAKE_ARGV="$tmp/argv4" \
  QWEN_REVIEWER_CMD="$fake" "$reviewer" < "$input_file" 2>"$tmp/err4")"
rc=$?
check "two objects exits 0" eq "$rc" 0
check "two objects: the last wins" eq "$out" \
  '{"pass":false,"objections":["the test file is not listed"]}'

# --- no valid object: exit 1, nothing on stdout -------------------------------
out="$(FABRICATE_GRILL_ROUND=1 FAKE_RC=0 FAKE_OUT='I think the plan looks fine overall.' FAKE_ARGV="$tmp/argv5" \
  QWEN_REVIEWER_CMD="$fake" "$reviewer" < "$input_file" 2>"$tmp/err5")"
rc=$?
err="$(cat "$tmp/err5")"
check "no valid object exits 1" eq "$rc" 1
check "no valid object prints nothing on stdout" eq "$out" ""
check "no valid object reason is one stderr line" eq "$(wc -l < "$tmp/err5")" 1
check "no valid object reason names the reviewer" contains "$err" "qwen-reviewer"

# --- CLI exit code passes through ---------------------------------------------
out="$(FABRICATE_GRILL_ROUND=1 FAKE_RC=7 FAKE_OUT='boom' FAKE_ARGV="$tmp/argv6" \
  QWEN_REVIEWER_CMD="$fake" "$reviewer" < "$input_file" 2>"$tmp/err6")"
rc=$?
check "CLI exit 7 passes through" eq "$rc" 7

# --- empty stdin with a round: exit 2, CLI not run ----------------------------
out="$(FABRICATE_GRILL_ROUND=1 FAKE_RC=0 FAKE_OUT='{}' FAKE_ARGV="$tmp/argv7" \
  QWEN_REVIEWER_CMD="$fake" "$reviewer" < /dev/null 2>"$tmp/err7")"
rc=$?
err="$(cat "$tmp/err7")"
check "empty stdin exits 2" eq "$rc" 2
check "empty stdin does not run the CLI" test ! -e "$tmp/argv7"
check "empty stdin message on stderr" contains "$err" "qwen-reviewer: empty prompt"

if [ "$fail" -eq 0 ]; then
  echo "ok"
  exit 0
fi
exit 1
