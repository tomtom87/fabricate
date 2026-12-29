#!/usr/bin/env bash
# Acceptance test for examples/qwen-coder/remote-coder.
# Run from the repo root:  bash examples/qwen-coder/test-remote.sh
#
# A fake ssh (a temp script that ignores HOST and runs the command with
# bash -c locally in a scrubbed environment, so the "remote" is a local temp
# dir like a real one: only variables put on the remote command line arrive)
# stands in for ssh via REMOTE_CODER_SSH. The worktree is a linked worktree
# (git worktree add) of a temp git repo. The fake CMD records its stdin and
# FABRICATE_PHASE into check files in the remote dir, modifies one tracked
# file, creates one new file, deletes one tracked file, and exits with
# $FABRICATE_FAKE_RC (a FABRICATE_ variable, so it only arrives if the script
# forwards it).
set -u

here="$(cd "$(dirname "$0")" && pwd)"
coder="$here/remote-coder"
if [ ! -x "$coder" ]; then
  echo "FAIL: $coder is missing or not executable" >&2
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
absent() { [ ! -e "$1" ]; }
starts_with() { case "$1" in "$2"*) return 0 ;; *) return 1 ;; esac; }
no_cannot_stat() { ! grep -q "Cannot stat" "$tmp/err.txt"; }

# Scrub any inherited FABRICATE_* variables so the test is reliable no matter
# what environment it runs in; each run sets the variables it needs.
for v in $(compgen -v FABRICATE_); do unset "$v"; done

# --- fake ssh: ignore HOST, run the command locally -------------------------
fake_ssh="$tmp/fake-ssh"
mktemp_log="$tmp/mktemp.log"
cat > "$fake_ssh" <<'EOF'
#!/usr/bin/env bash
# fake ssh: $1 is the host (ignored), $2 the remote command; run it locally.
# Like real ssh, it reads its stdin and passes it on to bash -c for every
# call, so a call that does not redirect stdin would swallow the brief.
# Like real ssh, the remote command runs with a scrubbed environment (only
# PATH and HOME survive), so only variables the caller puts on the remote
# command line (env VAR=... cmd) reach it. The remote PATH is
# $FAKE_SSH_REMOTE_PATH if set, else $PATH (so the test can give the remote a
# different PATH than the factory host).
# Dirs created by `mktemp -d` are recorded in $FAKE_SSH_MKTEMP so the test
# can check they are cleaned up.
remote_path="${FAKE_SSH_REMOTE_PATH:-$PATH}"
in="$(mktemp)"
cat > "$in"
if [ "$2" = "mktemp -d" ]; then
  d="$(env -i PATH="$remote_path" HOME="$HOME" bash -c "$2" < "$in")"
  printf '%s\n' "$d" >> "$FAKE_SSH_MKTEMP"
  rm -f "$in"
  printf '%s\n' "$d"
  exit 0
fi
env -i PATH="$remote_path" HOME="$HOME" bash -c "$2" < "$in"
rc=$?
rm -f "$in"
exit "$rc"
EOF
chmod +x "$fake_ssh"

# --- temp git repo with a linked worktree -----------------------------------
repo="$tmp/repo"
git init -q "$repo"
git -C "$repo" config user.name test
git -C "$repo" config user.email test@example.com
printf 'base\n' > "$repo/modify.txt"
printf 'keep\n' > "$repo/keep.txt"
printf 'del\n' > "$repo/delete.txt"
git -C "$repo" add -A
git -C "$repo" commit -qm base

wt="$tmp/worktree"
git -C "$repo" worktree add -q "$wt"
gitfile_before="$(cat "$wt/.git")"

# --- fake CMD ----------------------------------------------------------------
fake_cmd="$tmp/fake-cmd"
cat > "$fake_cmd" <<'EOF'
#!/usr/bin/env bash
cat > "$FABRICATE_WORKTREE/stdin.txt"
printf '%s\n' "$FABRICATE_PHASE" > "$FABRICATE_WORKTREE/phase.txt"
printf '%s\n' "$FABRICATE_GRILL_ROUND" > "$FABRICATE_WORKTREE/grill.txt"
printf '%s\n' "$FABRICATE_CUSTOM" > "$FABRICATE_WORKTREE/custom.txt"
printf '%s\n' "$FABRICATE_WORKTREE" > "$FABRICATE_WORKTREE/worktree.txt"
printf 'changed\n' >> "$FABRICATE_WORKTREE/modify.txt"
printf 'new\n' > "$FABRICATE_WORKTREE/newfile.txt"
rm "$FABRICATE_WORKTREE/delete.txt"
exit "${FABRICATE_FAKE_RC:-0}"
EOF
chmod +x "$fake_cmd"

brief="$tmp/brief.txt"
printf 'Make add(2,3) return 5.\n' > "$brief"

# --- first run (non-review): CMD fails with 5, changes must still come back --
FABRICATE_FAKE_RC=5 \
  FAKE_SSH_MKTEMP="$mktemp_log" \
  REMOTE_CODER_SSH="$fake_ssh" \
  FABRICATE_PHASE=test FABRICATE_TICKET=T-1 FABRICATE_ATTEMPT=1 \
  FABRICATE_ACCEPTANCE=tests/add.sh \
  FABRICATE_CUSTOM='a b' \
  FABRICATE_WORKTREE="$wt" \
  "$coder" host -- "$fake_cmd" 'hello world' < "$brief" \
  >"$tmp/out.txt" 2>"$tmp/err.txt"
rc=$?
remote_dir="$(cat "$mktemp_log" 2>/dev/null)"

check "remote temp dir was created" starts_with "$remote_dir" "/"
check "exit code 5 is returned" eq "$rc" 5
check "local modified file came back" eq "$(cat "$wt/modify.txt")" "$(printf 'base\nchanged')"
check "local new file came back" eq "$(cat "$wt/newfile.txt")" "new"
check "local deleted file is gone" absent "$wt/delete.txt"
check "stdin brief reached CMD" eq "$(cat "$wt/stdin.txt")" "Make add(2,3) return 5."
check "brief reached CMD byte-for-byte" cmp -s "$wt/stdin.txt" "$brief"
check "no Cannot stat in stderr" no_cannot_stat
check "FABRICATE_PHASE reached CMD" eq "$(cat "$wt/phase.txt")" "test"
check "FABRICATE_GRILL_ROUND not set in non-review run" eq "$(cat "$wt/grill.txt")" ""
check "FABRICATE_CUSTOM reached CMD" eq "$(cat "$wt/custom.txt")" "a b"
check "FABRICATE_WORKTREE seen by CMD is the remote dir" eq "$(cat "$wt/worktree.txt")" "$remote_dir"
check "remote temp dir is gone afterwards" absent "$remote_dir"
check "local .git file is untouched" eq "$(cat "$wt/.git")" "$gitfile_before"

# --- usage errors: exit 2, message on stderr starting with remote-coder: -----
err="$("$coder" 2>&1 >/dev/null)"; rc=$?
check "no HOST exits 2" eq "$rc" 2
check "no HOST message" starts_with "$err" "remote-coder:"

err="$("$coder" host 2>&1 >/dev/null)"; rc=$?
check "no -- exits 2" eq "$rc" 2
check "no -- message" starts_with "$err" "remote-coder:"

err="$("$coder" host -- 2>&1 >/dev/null)"; rc=$?
check "no CMD exits 2" eq "$rc" 2
check "no CMD message" starts_with "$err" "remote-coder:"

# --- second run: gitignored files are not shipped, .fabricate/ is -----------
printf 'target/\n.fabricate/\n' >> "$wt/.gitignore"
mkdir -p "$wt/target" "$wt/.fabricate"
printf 'huge\n' > "$wt/target/huge.bin"
printf '*\n' > "$wt/.fabricate/.gitignore"
printf 'the brief file\n' > "$wt/.fabricate/brief.md"
printf 'untracked\n' > "$wt/untracked.txt"

fake_cmd2="$tmp/fake-cmd2"
cat > "$fake_cmd2" <<'EOF'
#!/usr/bin/env bash
cd "$FABRICATE_WORKTREE"
for p in target/huge.bin keep.txt untracked.txt .fabricate/brief.md .gitignore; do
  if [ -e "$p" ]; then echo "present $p"; else echo "absent $p"; fi
done > listing.txt
# .git: step 3's git init creates a .git directory here, so -e would always
# be true; a regular .git file means the linked worktree's .git file arrived.
if [ -f .git ]; then echo "present .git" >> listing.txt; else echo "absent .git" >> listing.txt; fi
if [ -e .fabricate/brief.md ]; then
  cp .fabricate/brief.md brief-copy.txt
fi
EOF
chmod +x "$fake_cmd2"

FABRICATE_WORKTREE="$wt" \
  FAKE_SSH_MKTEMP="$mktemp_log" \
  REMOTE_CODER_SSH="$fake_ssh" \
  "$coder" host -- "$fake_cmd2" < "$brief" \
  >"$tmp/out2.txt" 2>"$tmp/err2.txt"
rc=$?

check "second run exits 0" eq "$rc" 0
check "listing.txt came back" test -e "$wt/listing.txt"
check "gitignored target/huge.bin was not shipped" grep -q '^absent target/huge\.bin$' "$wt/listing.txt"
check "tracked keep.txt was shipped" grep -q '^present keep\.txt$' "$wt/listing.txt"
check "untracked untracked.txt was shipped" grep -q '^present untracked\.txt$' "$wt/listing.txt"
check ".fabricate/brief.md was shipped" grep -q '^present \.fabricate/brief\.md$' "$wt/listing.txt"
check ".git was not shipped" grep -q '^absent \.git$' "$wt/listing.txt"
printf 'the brief file\n' > "$tmp/brief-expected.txt"
check "brief-copy.txt equals the brief byte-for-byte" cmp -s "$wt/brief-copy.txt" "$tmp/brief-expected.txt"
check "local target/huge.bin still exists" test -e "$wt/target/huge.bin"

# --- third run (grill review): the factory-host report is appended ---------
# A distinctive tool (pytest) is available only on the factory side: a shim in
# a factory-only PATH dir. The fake ssh's remote command gets a different PATH
# (FAKE_SSH_REMOTE_PATH) without that dir, so pytest is missing on the remote
# while the commands the wrapper needs still work.
factory_bin="$tmp/factory-bin"
mkdir -p "$factory_bin"
printf '#!/usr/bin/env bash\nexit 0\n' > "$factory_bin/pytest"
chmod +x "$factory_bin/pytest"
orig_path="$PATH"

fake_cmd3="$tmp/fake-cmd3"
cat > "$fake_cmd3" <<'EOF'
#!/usr/bin/env bash
cat > "$FABRICATE_WORKTREE/stdin3.txt"
printf '%s\n' "$FABRICATE_GRILL_ROUND" > "$FABRICATE_WORKTREE/grill3.txt"
EOF
chmod +x "$fake_cmd3"

brief3="$tmp/brief3.txt"
printf 'Review the plan.\n' > "$brief3"

MY_SECRET=topsecretvalue123 \
  FAKE_SSH_MKTEMP="$mktemp_log" \
  FAKE_SSH_REMOTE_PATH="$orig_path" \
  REMOTE_CODER_SSH="$fake_ssh" \
  PATH="$factory_bin:$orig_path" \
  FABRICATE_PHASE=review FABRICATE_GRILL_ROUND=2 \
  FABRICATE_WORKTREE="$wt" \
  "$coder" host -- "$fake_cmd3" < "$brief3" \
  >"$tmp/out3.txt" 2>"$tmp/err3.txt"
rc=$?

check "review run exits 0" eq "$rc" 0
check "FABRICATE_GRILL_ROUND forwarded in review run" eq "$(cat "$wt/grill3.txt")" "2"
check "reviewer sees Factory host section" grep -q '^## Factory host$' "$wt/stdin3.txt"
check "reviewer sees pytest available (factory side)" grep -q '^pytest: available$' "$wt/stdin3.txt"
check "reviewer sees instruction to judge tools on the factory host" grep -q 'Judge tool availability from this report' "$wt/stdin3.txt"
check "reviewer sees the original prompt" grep -q 'Review the plan.' "$wt/stdin3.txt"
if cmp -s <(head -c "$(wc -c < "$brief3")" "$wt/stdin3.txt") "$brief3"; then
  ok "original brief bytes are preserved at the start of the reviewer input"
else
  bad "original brief bytes are preserved at the start of the reviewer input"
fi
# The secret env var must not reach the reviewer input (brief + report).
check "secret env var does not reach the reviewer input" bash -c '! grep -q topsecretvalue123 "$1"' _ "$wt/stdin3.txt"

if [ "$fail" -eq 0 ]; then
  echo "ok"
  exit 0
fi
exit 1
