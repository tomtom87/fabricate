#!/usr/bin/env bash
# Acceptance test for examples/qwen-coder/qwen-coder.
# Run from the repo root:  bash examples/qwen-coder/test.sh
#
# A fake CLI (a temp script that writes its argv, one per line, to a file and
# exits with $FAKE_RC) stands in for the Qwen Code CLI via QWEN_CODER_CMD.
set -u

here="$(cd "$(dirname "$0")" && pwd)"
coder="$here/qwen-coder"
if [ ! -x "$coder" ]; then
  echo "FAIL: $coder is missing or not executable" >&2
  exit 1
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

argv_file="$tmp/argv"
fake="$tmp/fake-qwen"
cat > "$fake" <<'EOF'
#!/usr/bin/env bash
printf '%s\n' "$@" > "$FAKE_ARGV"
exit "$FAKE_RC"
EOF
chmod +x "$fake"

brief_file="$tmp/brief.txt"
printf 'Make add(2,3) return 5.\n' > "$brief_file"
BRIEF_TEXT="Make add(2,3) return 5."
ACCEPT="tests/add.sh::test_add"

fail=0
ok() { echo "ok: $1"; }
bad() { echo "FAIL: $1" >&2; fail=1; }
check() { # check <name> <cmd...>
  local name="$1"
  shift
  if "$@"; then ok "$name"; else bad "$name"; fi
}

contains() { case "$1" in *"$2"*) return 0 ;; *) return 1 ;; esac; }
ends_with() { case "$1" in *"$2") return 0 ;; *) return 1 ;; esac; }
eq() { [ "$1" = "$2" ]; }
absent() { [ ! -e "$1" ]; }

# The prompt is the first argv element; it ends where the fixed flags begin.
prompt_of() { awk '/^--approval-mode$/ {exit} {print}' "$argv_file"; }

# The line after --approval-mode must be yolo.
has_yolo() {
  awk '
    /^--approval-mode$/ { expect = 1; next }
    expect { if ($0 == "yolo") { found = 1; exit } expect = 0 }
    END { exit found ? 0 : 1 }
  ' "$1"
}

# --- test phase: prompt content, fixed flags, extra args, exit code --------
rm -f "$argv_file"
err="$(FAKE_RC=7 FAKE_ARGV="$argv_file" QWEN_CODER_CMD="$fake" \
  QWEN_CODER_ARGS="--model qwen3 --max-turns 4" \
  FABRICATE_PHASE=test FABRICATE_ACCEPTANCE="$ACCEPT" \
  "$coder" < "$brief_file" 2>&1 >/dev/null)"
rc=$?
prompt="$(prompt_of)"
check "test phase returns the CLI exit code (7)" eq "$rc" 7
check "test phase ran the CLI" test -f "$argv_file"
check "test prompt says the acceptance test must FAIL" contains "$prompt" "FAILS"
check "test prompt names the acceptance test" contains "$prompt" "$ACCEPT"
check "test prompt ends with the brief" ends_with "$prompt" "$BRIEF_TEXT"
check "--approval-mode yolo is passed" has_yolo "$argv_file"
check "QWEN_CODER_ARGS are appended" eq "$(tail -n 4 "$argv_file")" "--model
qwen3
--max-turns
4"

# --- code phase -------------------------------------------------------------
rm -f "$argv_file"
FAKE_RC=0 FAKE_ARGV="$argv_file" QWEN_CODER_CMD="$fake" \
  QWEN_CODER_ARGS="" \
  FABRICATE_PHASE=code FABRICATE_ACCEPTANCE="$ACCEPT" \
  "$coder" < "$brief_file" >/dev/null 2>&1
rc=$?
prompt="$(prompt_of)"
check "code phase returns the CLI exit code (0)" eq "$rc" 0
check "code prompt says make the acceptance test pass" contains "$prompt" "pass"

# --- unknown phase: exit 2, CLI not run -------------------------------------
rm -f "$argv_file"
err="$(QWEN_CODER_CMD="$fake" QWEN_CODER_ARGS="" \
  FABRICATE_PHASE=deploy FABRICATE_ACCEPTANCE="$ACCEPT" \
  "$coder" < "$brief_file" 2>&1 >/dev/null)"
rc=$?
check "unknown phase exits 2" eq "$rc" 2
check "unknown phase does not run the CLI" absent "$argv_file"
check "unknown phase message on stderr" contains "$err" "qwen-coder: unknown FABRICATE_PHASE"

# --- missing phase: exit 2, CLI not run -------------------------------------
rm -f "$argv_file"
err="$(env -u FABRICATE_PHASE QWEN_CODER_CMD="$fake" QWEN_CODER_ARGS="" \
  FABRICATE_ACCEPTANCE="$ACCEPT" \
  "$coder" < "$brief_file" 2>&1 >/dev/null)"
rc=$?
check "missing phase exits 2" eq "$rc" 2
check "missing phase does not run the CLI" absent "$argv_file"

# --- empty brief: exit 2, CLI not run ----------------------------------------
rm -f "$argv_file"
err="$(QWEN_CODER_CMD="$fake" QWEN_CODER_ARGS="" \
  FABRICATE_PHASE=test FABRICATE_ACCEPTANCE="$ACCEPT" \
  "$coder" < /dev/null 2>&1 >/dev/null)"
rc=$?
check "empty brief exits 2" eq "$rc" 2
check "empty brief does not run the CLI" absent "$argv_file"
check "empty brief message on stderr" contains "$err" "qwen-coder: empty brief"

if [ "$fail" -eq 0 ]; then
  echo "ok"
  exit 0
fi
exit 1
