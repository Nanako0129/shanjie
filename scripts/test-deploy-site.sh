#!/usr/bin/env bash
# Offline security and functional regression tests for scripts/deploy-site.sh.
# Runs entirely inside an isolated temporary fake repo tree with stub stage-site-wasm.sh,
# security, npm, and wrangler binaries on PATH (zero Keychain access, zero network).
#
#   scripts/test-deploy-site.sh
set -euo pipefail

fail() { echo "FAIL: $*" >&2; exit 1; }

ROOT="$(cd "$(dirname "$0")/.." && pwd -P)"
REAL_DEPLOY="$ROOT/scripts/deploy-site.sh"
[ -f "$REAL_DEPLOY" ] || fail "missing $REAL_DEPLOY"

T="$(umask 077 && mktemp -d)"
trap 'rm -rf "$T"' EXIT

FAKE_HOME="$T/fake-home"
FAKE_BIN="$T/fake-bin"
FAKE_REPO="$T/repo"
FAKE_BUNDLE="$T/wasm-bundle"
LOGS="$T/logs"
FAKE_TOKEN="test-cf-token-do-not-leak-9f8e7d6c"

mkdir -p "$FAKE_HOME/keys" "$FAKE_HOME/wasm-bundle" "$FAKE_HOME/bin" \
  "$FAKE_BIN" "$FAKE_REPO/scripts" "$FAKE_REPO/site" "$FAKE_BUNDLE" "$LOGS"

cp "$REAL_DEPLOY" "$FAKE_REPO/scripts/deploy-site.sh"
chmod +x "$FAKE_REPO/scripts/deploy-site.sh"

# Default valid fake _headers in fake repo site/.
reset_site() {
  rm -rf "$FAKE_REPO/site"
  mkdir -p "$FAKE_REPO/site"
  cat > "$FAKE_REPO/site/_headers" <<'EOF'
https://bopomola-dev.pages.dev/*
  X-Robots-Tag: noindex

/*
  X-Content-Type-Options: nosniff
EOF
  printf '<!doctype html><title>ok</title>\n' > "$FAKE_REPO/site/index.html"
}

reset_logs() {
  rm -rf "$LOGS"
  mkdir -p "$LOGS"
}

reset_deploy_env() {
  rm -rf "$FAKE_REPO/.deploy.env"
}

# Stub stage-site-wasm.sh: validates invocation contract (--out <dir> -- <bundle>)
# and copies fake repo site/ into <dir>. Supports injecting hygiene hazards via
# marker files inside <bundle> without adding any backdoor env var to deploy-site.sh.
cat > "$FAKE_REPO/scripts/stage-site-wasm.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd -P)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd -P)"

[ "${1:-}" = "--out" ] || { echo "stub stage error: expected --out" >&2; exit 1; }
OUT_DIR="${2:-}"
[ "${3:-}" = "--" ] || { echo "stub stage error: expected -- before bundle dir" >&2; exit 1; }
BUNDLE_DIR="${4:-}"
[ -n "$OUT_DIR" ] && [ -n "$BUNDLE_DIR" ] && [ "$#" -eq 4 ] || { echo "stub stage error: bad args" >&2; exit 1; }
[ -d "$BUNDLE_DIR" ] || { echo "stub stage error: missing bundle dir" >&2; exit 1; }

if [ -n "${TEST_LOG_DIR:-}" ]; then
  printf 'stage\n' >> "$TEST_LOG_DIR/calls.log"
  printf 'out=%s\nbundle=%s\n' "$OUT_DIR" "$BUNDLE_DIR" > "$TEST_LOG_DIR/stage.log"
fi

mkdir -p "$OUT_DIR"
cp -R "$REPO_ROOT/site/." "$OUT_DIR/"

if [ -f "$BUNDLE_DIR/inject-dotfile" ]; then
  printf 'secret\n' > "$OUT_DIR/.hidden-file"
fi
if [ -f "$BUNDLE_DIR/inject-symlink" ]; then
  ln -s "$OUT_DIR/index.html" "$OUT_DIR/evil-link"
fi
if [ -f "$BUNDLE_DIR/inject-wrangler" ]; then
  printf 'name = "bad"\n' > "$OUT_DIR/wrangler.toml"
fi
EOF
chmod +x "$FAKE_REPO/scripts/stage-site-wasm.sh"

# Stub security binary on PATH (never touches macOS Keychain).
cat > "$FAKE_BIN/security" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
if [ -n "${TEST_LOG_DIR:-}" ]; then
  printf 'security\n' >> "$TEST_LOG_DIR/calls.log"
  printf '%s\n' "$@" > "$TEST_LOG_DIR/security-args.log"
fi
if [ "${TEST_SECURITY_EMPTY:-0}" = "1" ]; then
  exit 0
fi
printf '%s\n' "${TEST_FAKE_TOKEN:-missing-test-token}"
EOF
chmod +x "$FAKE_BIN/security"

# Helper to generate a stub wrangler executable with a chosen --version output.
make_wrangler_stub() {
  local dest="$1"
  local ver_line="$2"
  cat > "$dest" <<EOF
#!/usr/bin/env bash
set -euo pipefail
VER_LINE='${ver_line}'
EOF
  cat >> "$dest" <<'EOF'
cwd="$(pwd -P)"
cwd_entries="$(ls -A "$cwd" | wc -l | tr -d ' ')"
cwd_mode="$(stat -f '%Lp' "$cwd" 2>/dev/null || stat -c '%a' "$cwd")"

if [ "${1:-}" = "--version" ]; then
  if [ -n "${TEST_LOG_DIR:-}" ]; then
    printf 'wrangler:--version\n' >> "$TEST_LOG_DIR/calls.log"
    {
      printf 'cwd=%s\n' "$cwd"
      printf 'cwd_entries=%s\n' "$cwd_entries"
      printf 'cwd_mode=%s\n' "$cwd_mode"
      printf 'token_set=%s\n' "${CLOUDFLARE_API_TOKEN+yes}"
      printf 'account_set=%s\n' "${CLOUDFLARE_ACCOUNT_ID+yes}"
    } > "$TEST_LOG_DIR/wrangler-version.log"
  fi
  printf '%s\n' "$VER_LINE"
  exit 0
fi

if [ -n "${TEST_LOG_DIR:-}" ]; then
  printf 'wrangler:deploy\n' >> "$TEST_LOG_DIR/calls.log"
  printf '%s\n' "$@" > "$TEST_LOG_DIR/wrangler-deploy-args.log"
  {
    printf 'cwd=%s\n' "$cwd"
    printf 'cwd_entries=%s\n' "$cwd_entries"
    printf 'cwd_mode=%s\n' "$cwd_mode"
    printf 'account_id=%s\n' "${CLOUDFLARE_ACCOUNT_ID:-}"
    printf 'token_matched=%s\n' "$([ "${CLOUDFLARE_API_TOKEN:-}" = "${TEST_FAKE_TOKEN:-}" ] && echo yes || echo no)"
  } > "$TEST_LOG_DIR/wrangler-deploy-env.log"
fi
echo "stub wrangler deploy ok"
EOF
  chmod +x "$dest"
}

STUB_WRANGLER_GOOD="$T/stub-wrangler-good"
STUB_WRANGLER_GOOD_MULTILINE="$T/stub-wrangler-good-multiline"
STUB_WRANGLER_BAD="$T/stub-wrangler-bad"
STUB_WRANGLER_SPOOF="$T/stub-wrangler-spoof"
STUB_WRANGLER_SPOOF_ML1="$T/stub-wrangler-spoof-ml1"
STUB_WRANGLER_SPOOF_ML2="$T/stub-wrangler-spoof-ml2"
make_wrangler_stub "$STUB_WRANGLER_GOOD" " ⛅️ wrangler 4.170.0"
make_wrangler_stub "$STUB_WRANGLER_GOOD_MULTILINE" "$(printf '\n ⛅️ wrangler 4.170.0\n────────────────────')"
make_wrangler_stub "$STUB_WRANGLER_BAD" " ⛅️ wrangler 4.169.0"
make_wrangler_stub "$STUB_WRANGLER_SPOOF" " ⛅️ wrangler 4.169.0 (update available 4.170.0)"
make_wrangler_stub "$STUB_WRANGLER_SPOOF_ML1" "$(printf ' ⛅️ wrangler 4.169.0\nplease upgrade to wrangler 4.170.0')"
make_wrangler_stub "$STUB_WRANGLER_SPOOF_ML2" "$(printf ' ⛅️ wrangler 4.169.0\n4.170.0')"
make_wrangler_stub "$FAKE_HOME/bin/home-wrangler" "4.170.0"

# Stub npm binary on PATH (never touches network; creates stub wrangler under --prefix).
cat > "$FAKE_BIN/npm" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
cwd="$(pwd -P)"
cwd_entries="$(ls -A "$cwd" | wc -l | tr -d ' ')"
cwd_mode="$(stat -f '%Lp' "$cwd" 2>/dev/null || stat -c '%a' "$cwd")"

prefix=""
prev=""
for arg in "$@"; do
  if [ "$prev" = "--prefix" ]; then
    prefix="$arg"
    break
  fi
  prev="$arg"
done
[ -n "$prefix" ] || { echo "stub npm error: missing --prefix" >&2; exit 1; }

if [ -n "${TEST_LOG_DIR:-}" ]; then
  printf 'npm:install\n' >> "$TEST_LOG_DIR/calls.log"
  printf '%s\n' "$@" > "$TEST_LOG_DIR/npm-args.log"
  {
    printf 'cwd=%s\n' "$cwd"
    printf 'cwd_entries=%s\n' "$cwd_entries"
    printf 'cwd_mode=%s\n' "$cwd_mode"
    printf 'prefix=%s\n' "$prefix"
    printf 'ignore_scripts_env=%s\n' "${npm_config_ignore_scripts:-}"
    printf 'token_set=%s\n' "${CLOUDFLARE_API_TOKEN+yes}"
    printf 'account_set=%s\n' "${CLOUDFLARE_ACCOUNT_ID+yes}"
  } > "$TEST_LOG_DIR/npm-env.log"
fi

mkdir -p "$prefix/node_modules/.bin"
cp "$TEST_WRANGLER_TEMPLATE" "$prefix/node_modules/.bin/wrangler"
chmod +x "$prefix/node_modules/.bin/wrangler"
echo "stub npm install ok"
EOF
chmod +x "$FAKE_BIN/npm"

# Run fake repo's deploy-site.sh with a scrubbed environment.
run_deploy() {
  env -i \
    PATH="$FAKE_BIN:/usr/bin:/bin:/usr/sbin:/sbin:/opt/homebrew/bin" \
    HOME="$FAKE_HOME" \
    TMPDIR="$T" \
    TEST_LOG_DIR="$LOGS" \
    TEST_FAKE_TOKEN="$FAKE_TOKEN" \
    TEST_WRANGLER_TEMPLATE="$STUB_WRANGLER_GOOD" \
    "$@"
}

expect_fail() {
  local label="$1"
  shift
  local rc=0
  "$@" > "$T/case.out" 2> "$T/case.err" || rc=$?
  [ "$rc" -ne 0 ] || fail "$label: expected non-zero exit, got 0 (out=$(cat "$T/case.out"))"
}

expect_ok() {
  local label="$1"
  shift
  local rc=0
  "$@" > "$T/case.out" 2> "$T/case.err" || rc=$?
  [ "$rc" -eq 0 ] || fail "$label: expected exit 0, got $rc (err=$(cat "$T/case.err"))"
}

assert_grep() {
  local label="$1" pattern="$2" file="$3"
  grep -qxF -- "$pattern" "$file" || fail "$label: missing exact line '$pattern' in $file (got: $(cat "$file"))"
}

# ---------------------------------------------------------------------------
# 1. Valid --dry-run (no Keychain, no npm, no wrangler invoked)
# ---------------------------------------------------------------------------
reset_site
reset_logs
reset_deploy_env
expect_ok "valid --dry-run" run_deploy \
  CF_KEYCHAIN_ITEM=test-item \
  CF_KEYCHAIN_ACCOUNT=test-account \
  CF_KEYCHAIN=/dev/null \
  "$FAKE_REPO/scripts/deploy-site.sh" --dry-run "$FAKE_BUNDLE"
assert_grep "dry-run calls stage" "stage" "$LOGS/calls.log"
[ "$(wc -l < "$LOGS/calls.log" | tr -d ' ')" -eq 1 ] \
  || fail "dry-run must not call security, npm, or wrangler (calls: $(cat "$LOGS/calls.log"))"

# CLI help, unknown flag, and extra positional arg checks
expect_ok "--help" run_deploy "$FAKE_REPO/scripts/deploy-site.sh" --help
expect_fail "unknown flag" run_deploy "$FAKE_REPO/scripts/deploy-site.sh" --bogus-flag
expect_fail "extra positional args" run_deploy \
  CF_KEYCHAIN_ITEM=a CF_KEYCHAIN_ACCOUNT=b CF_KEYCHAIN=/dev/null \
  "$FAKE_REPO/scripts/deploy-site.sh" --dry-run "$FAKE_BUNDLE" "$FAKE_BUNDLE"

# ---------------------------------------------------------------------------
# 2. .deploy.env: matching '...' & "..." unwrapping + leading ~/ expansion
# ---------------------------------------------------------------------------
reset_site
reset_logs
reset_deploy_env
cat > "$FAKE_REPO/.deploy.env" <<'EOF'
# Leading comment
   # Indented comment

CF_KEYCHAIN_ITEM='~/literal item'
CF_KEYCHAIN_ACCOUNT="acct name"
CF_KEYCHAIN="~/keys/test.kc"
SHANJIE_WASM_BUNDLE_DIR=~/wasm-bundle
WRANGLER_BIN='~/bin/home-wrangler'
EOF
expect_ok "quotes and tilde expansion" run_deploy "$FAKE_REPO/scripts/deploy-site.sh"
# shellcheck disable=SC2088
assert_grep "non-path ~/ stays literal and single quotes unwrapped" "~/literal item" "$LOGS/security-args.log"
assert_grep "double quotes unwrapped" "acct name" "$LOGS/security-args.log"
assert_grep "path key ~/ expanded" "$FAKE_HOME/keys/test.kc" "$LOGS/security-args.log"
assert_grep "bundle ~/ expanded" "bundle=$FAKE_HOME/wasm-bundle" "$LOGS/stage.log"

# ---------------------------------------------------------------------------
# 3. External env precedence over .deploy.env (and CLI arg over env)
# ---------------------------------------------------------------------------
reset_site
reset_logs
reset_deploy_env
cat > "$FAKE_REPO/.deploy.env" <<EOF
CF_KEYCHAIN_ITEM=from-file-item
CF_KEYCHAIN_ACCOUNT=from-file-account
CF_KEYCHAIN=$FAKE_HOME/keys/from-file.kc
SHANJIE_WASM_BUNDLE_DIR=$FAKE_HOME/wasm-bundle
WRANGLER_BIN=$STUB_WRANGLER_BAD
EOF
expect_ok "external env precedence" run_deploy \
  CF_KEYCHAIN_ITEM=from-env-item \
  CF_KEYCHAIN_ACCOUNT=from-env-account \
  CF_KEYCHAIN="$FAKE_HOME/keys/from-env.kc" \
  SHANJIE_WASM_BUNDLE_DIR="$FAKE_BUNDLE" \
  WRANGLER_BIN="$STUB_WRANGLER_GOOD" \
  "$FAKE_REPO/scripts/deploy-site.sh"
assert_grep "env item wins" "from-env-item" "$LOGS/security-args.log"
assert_grep "env account wins" "from-env-account" "$LOGS/security-args.log"
assert_grep "env keychain wins" "$FAKE_HOME/keys/from-env.kc" "$LOGS/security-args.log"
assert_grep "env bundle wins" "bundle=$FAKE_BUNDLE" "$LOGS/stage.log"

# Positional CLI bundle argument overrides both env SHANJIE_WASM_BUNDLE_DIR and .deploy.env
CLI_BUNDLE="$T/cli-wasm-bundle"
mkdir -p "$CLI_BUNDLE"
reset_logs
expect_ok "CLI positional arg overrides env and .deploy.env" run_deploy \
  CF_KEYCHAIN_ITEM=from-env-item \
  CF_KEYCHAIN_ACCOUNT=from-env-account \
  CF_KEYCHAIN="$FAKE_HOME/keys/from-env.kc" \
  SHANJIE_WASM_BUNDLE_DIR="$FAKE_BUNDLE" \
  WRANGLER_BIN="$STUB_WRANGLER_GOOD" \
  "$FAKE_REPO/scripts/deploy-site.sh" --dry-run "$CLI_BUNDLE"
assert_grep "CLI bundle overrides env and .deploy.env" "bundle=$CLI_BUNDLE" "$LOGS/stage.log"

# External empty env var also overrides .deploy.env and fails closed on required check
expect_fail "empty external CF_KEYCHAIN_ACCOUNT overrides .deploy.env" run_deploy \
  CF_KEYCHAIN_ACCOUNT="" \
  "$FAKE_REPO/scripts/deploy-site.sh" --dry-run

# ---------------------------------------------------------------------------
# 4. Quote rejections: unclosed, mismatched, embedded quotes
# ---------------------------------------------------------------------------
reset_site
for bad_line in \
  "CF_KEYCHAIN_ITEM='unclosed" \
  'CF_KEYCHAIN_ITEM="unclosed' \
  'CF_KEYCHAIN_ITEM="mismatched'\''' \
  "CF_KEYCHAIN_ITEM='mismatched\"" \
  "CF_KEYCHAIN_ITEM='embed'ded'" \
  "CF_KEYCHAIN_ITEM='embed\"ded'" \
  'CF_KEYCHAIN_ITEM="embed"ded"' \
  "CF_KEYCHAIN_ITEM=\"embed'ded\"" \
  "CF_KEYCHAIN_ITEM=unquoted'quote" \
  'CF_KEYCHAIN_ITEM=unquoted"quote' \
  'CF_KEYCHAIN_ITEM="trailing"junk' \
  "CF_KEYCHAIN_ITEM=" \
  "CF_KEYCHAIN_ITEM=''" \
  'CF_KEYCHAIN_ITEM=""' \
  "NO_EQUALS_LINE"; do
  reset_logs
  reset_deploy_env
  cat > "$FAKE_REPO/.deploy.env" <<EOF
$bad_line
CF_KEYCHAIN_ACCOUNT=acct
CF_KEYCHAIN=/dev/null
SHANJIE_WASM_BUNDLE_DIR=$FAKE_BUNDLE
EOF
  expect_fail "reject malformed line [$bad_line]" run_deploy "$FAKE_REPO/scripts/deploy-site.sh" --dry-run
done

# ---------------------------------------------------------------------------
# 5. Injection & metacharacter / control-char rejection (assert sentinel NOT created)
# ---------------------------------------------------------------------------
SENTINEL="$T/pwned-sentinel"
rm -f "$SENTINEL"

# shellcheck disable=SC2016
for inj_line in \
  'CF_KEYCHAIN_ITEM=$HOME' \
  "CF_KEYCHAIN_ITEM=\$(touch $SENTINEL)" \
  "CF_KEYCHAIN_ITEM=\"\$(touch $SENTINEL)\"" \
  "CF_KEYCHAIN_ITEM='\`touch $SENTINEL\`'" \
  "CF_KEYCHAIN_ITEM=\`touch $SENTINEL\`" \
  "CF_KEYCHAIN_ITEM=ok;touch $SENTINEL" \
  "CF_KEYCHAIN_ITEM=ok|cat" \
  "CF_KEYCHAIN_ITEM=ok&id" \
  "CF_KEYCHAIN_ITEM=ok<in" \
  "CF_KEYCHAIN_ITEM=ok>out" \
  'CF_KEYCHAIN_ITEM=ok\escape'; do
  reset_logs
  reset_deploy_env
  printf '%s\nCF_KEYCHAIN_ACCOUNT=acct\nCF_KEYCHAIN=/dev/null\nSHANJIE_WASM_BUNDLE_DIR=%s\n' \
    "$inj_line" "$FAKE_BUNDLE" > "$FAKE_REPO/.deploy.env"
  expect_fail "reject injection [$inj_line]" run_deploy "$FAKE_REPO/scripts/deploy-site.sh" --dry-run
  [ ! -e "$SENTINEL" ] || fail "command injection executed! sentinel exists for [$inj_line]"
done

# Control characters (CR, TAB, 0x01, 0x7f, NUL) in .deploy.env
for ctrl_case in cr tab soh del nul; do
  reset_logs
  reset_deploy_env
  python3 - "$FAKE_REPO/.deploy.env" "$FAKE_BUNDLE" "$ctrl_case" <<'PY'
import sys
path, bundle, kind = sys.argv[1], sys.argv[2], sys.argv[3]
ch = {"cr": b"\r", "tab": b"\t", "soh": b"\x01", "del": b"\x7f", "nul": b"\x00"}[kind]
data = (
    b"CF_KEYCHAIN_ITEM=bad" + ch + b"val\n"
    b"CF_KEYCHAIN_ACCOUNT=acct\n"
    b"CF_KEYCHAIN=/dev/null\n"
    b"SHANJIE_WASM_BUNDLE_DIR=" + bundle.encode() + b"\n"
)
with open(path, "wb") as fh:
    fh.write(data)
PY
  expect_fail "reject control char [$ctrl_case]" run_deploy "$FAKE_REPO/scripts/deploy-site.sh" --dry-run
done

# CR on a comment-only line (CRLF comment + LF assignments) must also be rejected
reset_logs
reset_deploy_env
python3 - "$FAKE_REPO/.deploy.env" "$FAKE_BUNDLE" <<'PY'
import sys
path, bundle = sys.argv[1], sys.argv[2]
data = (
    b"# comment with CRLF\r\n"
    b"CF_KEYCHAIN_ITEM=item\n"
    b"CF_KEYCHAIN_ACCOUNT=acct\n"
    b"CF_KEYCHAIN=/dev/null\n"
    b"SHANJIE_WASM_BUNDLE_DIR=" + bundle.encode() + b"\n"
)
with open(path, "wb") as fh:
    fh.write(data)
PY
expect_fail "reject CR on comment line" run_deploy "$FAKE_REPO/scripts/deploy-site.sh" --dry-run
grep -qi "carriage return" "$T/case.err" \
  || fail "CR comment test failed for wrong reason: $(cat "$T/case.err")"

# ---------------------------------------------------------------------------
# 6. Unknown key and duplicate key rejection
# ---------------------------------------------------------------------------
for bad_key_line in \
  "UNKNOWN_KEY=value" \
  "export CF_KEYCHAIN_ITEM=value" \
  "CLOUDFLARE_API_TOKEN=secret" \
  " CF_KEYCHAIN_ITEM=leading-space"; do
  reset_logs
  reset_deploy_env
  cat > "$FAKE_REPO/.deploy.env" <<EOF
$bad_key_line
CF_KEYCHAIN_ITEM=item
CF_KEYCHAIN_ACCOUNT=acct
CF_KEYCHAIN=/dev/null
SHANJIE_WASM_BUNDLE_DIR=$FAKE_BUNDLE
EOF
  expect_fail "reject unknown key [$bad_key_line]" run_deploy "$FAKE_REPO/scripts/deploy-site.sh" --dry-run
done

# Duplicate allowed keys must fail closed (never silent last-wins)
reset_logs
reset_deploy_env
cat > "$FAKE_REPO/.deploy.env" <<EOF
CF_KEYCHAIN_ITEM=first-item
CF_KEYCHAIN_ITEM=second-item
CF_KEYCHAIN_ACCOUNT=acct
CF_KEYCHAIN=/dev/null
SHANJIE_WASM_BUNDLE_DIR=$FAKE_BUNDLE
EOF
expect_fail "reject duplicate allowed key" run_deploy "$FAKE_REPO/scripts/deploy-site.sh" --dry-run
grep -qF "duplicate key 'CF_KEYCHAIN_ITEM'" "$T/case.err" \
  || fail "duplicate key test missing expected message: $(cat "$T/case.err")"

# ---------------------------------------------------------------------------
# 7. Symlink and non-regular .deploy.env rejection
# ---------------------------------------------------------------------------
VALID_TARGET="$T/real-deploy.env"
cat > "$VALID_TARGET" <<EOF
CF_KEYCHAIN_ITEM=item
CF_KEYCHAIN_ACCOUNT=acct
CF_KEYCHAIN=/dev/null
SHANJIE_WASM_BUNDLE_DIR=$FAKE_BUNDLE
EOF

reset_deploy_env
ln -s "$VALID_TARGET" "$FAKE_REPO/.deploy.env"
expect_fail "reject symlink .deploy.env" run_deploy \
  CF_KEYCHAIN_ITEM=item \
  CF_KEYCHAIN_ACCOUNT=acct \
  CF_KEYCHAIN=/dev/null \
  SHANJIE_WASM_BUNDLE_DIR="$FAKE_BUNDLE" \
  "$FAKE_REPO/scripts/deploy-site.sh" --dry-run
grep -qi "symlink" "$T/case.err" \
  || fail "symlink .deploy.env failed for wrong reason: $(cat "$T/case.err")"

reset_deploy_env
ln -s "$T/does-not-exist" "$FAKE_REPO/.deploy.env"
expect_fail "reject dangling symlink .deploy.env" run_deploy \
  CF_KEYCHAIN_ITEM=item \
  CF_KEYCHAIN_ACCOUNT=acct \
  CF_KEYCHAIN=/dev/null \
  SHANJIE_WASM_BUNDLE_DIR="$FAKE_BUNDLE" \
  "$FAKE_REPO/scripts/deploy-site.sh" --dry-run
grep -qi "symlink" "$T/case.err" \
  || fail "dangling symlink .deploy.env failed for wrong reason: $(cat "$T/case.err")"

reset_deploy_env
mkdir -p "$FAKE_REPO/.deploy.env"
expect_fail "reject directory .deploy.env" run_deploy \
  CF_KEYCHAIN_ITEM=item \
  CF_KEYCHAIN_ACCOUNT=acct \
  CF_KEYCHAIN=/dev/null \
  SHANJIE_WASM_BUNDLE_DIR="$FAKE_BUNDLE" \
  "$FAKE_REPO/scripts/deploy-site.sh" --dry-run
grep -qi "regular file" "$T/case.err" \
  || fail "directory .deploy.env failed for wrong reason: $(cat "$T/case.err")"
reset_deploy_env

# ---------------------------------------------------------------------------
# 8. Missing CF_KEYCHAIN_ACCOUNT, leading '-' CF_KEYCHAIN, and missing/non-dir SHANJIE_WASM_BUNDLE_DIR
# ---------------------------------------------------------------------------
reset_site
reset_logs
expect_fail "reject CF_KEYCHAIN starting with '-'" run_deploy \
  CF_KEYCHAIN_ITEM=item \
  CF_KEYCHAIN_ACCOUNT=acct \
  CF_KEYCHAIN=-g \
  WRANGLER_BIN="$STUB_WRANGLER_GOOD" \
  "$FAKE_REPO/scripts/deploy-site.sh" "$FAKE_BUNDLE"
grep -qF "must not start with '-'" "$T/case.err" \
  || fail "leading '-' CF_KEYCHAIN failed for wrong reason: $(cat "$T/case.err")"
if [ -f "$LOGS/calls.log" ] && grep -qxF "security" "$LOGS/calls.log"; then
  fail "security was invoked despite CF_KEYCHAIN starting with '-'"
fi

expect_fail "missing CF_KEYCHAIN_ACCOUNT" run_deploy \
  CF_KEYCHAIN_ITEM=item \
  CF_KEYCHAIN=/dev/null \
  SHANJIE_WASM_BUNDLE_DIR="$FAKE_BUNDLE" \
  "$FAKE_REPO/scripts/deploy-site.sh" --dry-run

expect_fail "missing SHANJIE_WASM_BUNDLE_DIR" run_deploy \
  CF_KEYCHAIN_ITEM=item \
  CF_KEYCHAIN_ACCOUNT=acct \
  CF_KEYCHAIN=/dev/null \
  "$FAKE_REPO/scripts/deploy-site.sh" --dry-run

expect_fail "non-existent SHANJIE_WASM_BUNDLE_DIR" run_deploy \
  CF_KEYCHAIN_ITEM=item \
  CF_KEYCHAIN_ACCOUNT=acct \
  CF_KEYCHAIN=/dev/null \
  "$FAKE_REPO/scripts/deploy-site.sh" --dry-run "$T/no-such-dir"

printf 'not-a-dir\n' > "$T/not-a-dir"
expect_fail "file as SHANJIE_WASM_BUNDLE_DIR" run_deploy \
  CF_KEYCHAIN_ITEM=item \
  CF_KEYCHAIN_ACCOUNT=acct \
  CF_KEYCHAIN=/dev/null \
  "$FAKE_REPO/scripts/deploy-site.sh" --dry-run "$T/not-a-dir"

# ---------------------------------------------------------------------------
# 9. SEC-5 _headers gate rejection
# ---------------------------------------------------------------------------
reset_site
cat > "$FAKE_REPO/site/_headers" <<'EOF'
/*
  X-Content-Type-Options: nosniff
EOF
expect_fail "missing bopomola-dev.pages.dev in _headers" run_deploy \
  CF_KEYCHAIN_ITEM=item \
  CF_KEYCHAIN_ACCOUNT=acct \
  CF_KEYCHAIN=/dev/null \
  "$FAKE_REPO/scripts/deploy-site.sh" --dry-run "$FAKE_BUNDLE"

cat > "$FAKE_REPO/site/_headers" <<'EOF'
https://bopomola-dev.pages.dev/* extra-suffix
  X-Robots-Tag: noindex
EOF
expect_fail "inexact bopomola-dev.pages.dev line in _headers" run_deploy \
  CF_KEYCHAIN_ITEM=item \
  CF_KEYCHAIN_ACCOUNT=acct \
  CF_KEYCHAIN=/dev/null \
  "$FAKE_REPO/scripts/deploy-site.sh" --dry-run "$FAKE_BUNDLE"

# ---------------------------------------------------------------------------
# 10. SEC-4 hygiene gate rejection: dotfile, symlink, wrangler.* in staged dist
# ---------------------------------------------------------------------------
reset_site
for hazard in inject-dotfile inject-symlink inject-wrangler; do
  BAD_BUNDLE="$T/bundle-$hazard"
  mkdir -p "$BAD_BUNDLE"
  touch "$BAD_BUNDLE/$hazard"
  expect_fail "hygiene gate rejects $hazard" run_deploy \
    CF_KEYCHAIN_ITEM=item \
    CF_KEYCHAIN_ACCOUNT=acct \
    CF_KEYCHAIN=/dev/null \
    "$FAKE_REPO/scripts/deploy-site.sh" --dry-run "$BAD_BUNDLE"
done

# ---------------------------------------------------------------------------
# 11. Explicit WRANGLER_BIN wrong-version & spoof-version rejection (before Keychain)
# ---------------------------------------------------------------------------
reset_site
for bad_w in \
  "$STUB_WRANGLER_BAD" \
  "$STUB_WRANGLER_SPOOF" \
  "$STUB_WRANGLER_SPOOF_ML1" \
  "$STUB_WRANGLER_SPOOF_ML2"; do
  reset_logs
  expect_fail "reject wrong wrangler version ($bad_w)" run_deploy \
    CF_KEYCHAIN_ITEM=item \
    CF_KEYCHAIN_ACCOUNT=acct \
    CF_KEYCHAIN=/dev/null \
    WRANGLER_BIN="$bad_w" \
    "$FAKE_REPO/scripts/deploy-site.sh" "$FAKE_BUNDLE"
  if grep -qxF "security" "$LOGS/calls.log"; then
    fail "security was invoked despite wrangler version mismatch ($bad_w)"
  fi
done

# Realistic multi-line wrangler@4.170.0 banner (leading blank line + rule line) is accepted
reset_logs
expect_ok "accept realistic multi-line wrangler@4.170.0 banner" run_deploy \
  CF_KEYCHAIN_ITEM=item \
  CF_KEYCHAIN_ACCOUNT=acct \
  CF_KEYCHAIN="$FAKE_HOME/keys/e2e.kc" \
  WRANGLER_BIN="$STUB_WRANGLER_GOOD_MULTILINE" \
  "$FAKE_REPO/scripts/deploy-site.sh" "$FAKE_BUNDLE"

# Non-executable WRANGLER_BIN rejected before Keychain
NON_EXEC="$T/non-exec-wrangler"
printf '#!/bin/sh\necho 4.170.0\n' > "$NON_EXEC"
chmod 0644 "$NON_EXEC"
reset_logs
expect_fail "reject non-executable WRANGLER_BIN" run_deploy \
  CF_KEYCHAIN_ITEM=item \
  CF_KEYCHAIN_ACCOUNT=acct \
  CF_KEYCHAIN=/dev/null \
  WRANGLER_BIN="$NON_EXEC" \
  "$FAKE_REPO/scripts/deploy-site.sh" "$FAKE_BUNDLE"
if [ -f "$LOGS/calls.log" ] && grep -qxF "security" "$LOGS/calls.log"; then
  fail "security was invoked despite non-executable WRANGLER_BIN"
fi

# ---------------------------------------------------------------------------
# 12. Explicit WRANGLER_BIN stub end-to-end deploy
# ---------------------------------------------------------------------------
reset_site
reset_logs
reset_deploy_env
expect_ok "explicit WRANGLER_BIN deploy" run_deploy \
  CLOUDFLARE_API_TOKEN="poisoned-preexisting-token" \
  CLOUDFLARE_ACCOUNT_ID="poisoned-preexisting-account" \
  CF_KEYCHAIN_ITEM="cf-item-e2e" \
  CF_KEYCHAIN_ACCOUNT="cf-acct-e2e" \
  CF_KEYCHAIN="$FAKE_HOME/keys/e2e.kc" \
  WRANGLER_BIN="$STUB_WRANGLER_GOOD" \
  "$FAKE_REPO/scripts/deploy-site.sh" "$FAKE_BUNDLE"

# Exact ordering: stage -> wrangler:--version -> security -> wrangler:deploy (no npm)
expected_calls="$(printf 'stage\nwrangler:--version\nsecurity\nwrangler:deploy\n')"
[ "$(cat "$LOGS/calls.log")" = "$expected_calls" ] \
  || fail "unexpected call order for explicit WRANGLER_BIN: $(cat "$LOGS/calls.log")"

# security called with explicit -s, -a, -w
expected_sec="$(printf 'find-generic-password\n-s\ncf-item-e2e\n-a\ncf-acct-e2e\n-w\n%s\n' "$FAKE_HOME/keys/e2e.kc")"
[ "$(cat "$LOGS/security-args.log")" = "$expected_sec" ] \
  || fail "unexpected security args: $(cat "$LOGS/security-args.log")"

# wrangler --version ran in empty 0700 cwd with credentials unset
assert_grep "version cwd empty" "cwd_entries=0" "$LOGS/wrangler-version.log"
assert_grep "version cwd 0700" "cwd_mode=700" "$LOGS/wrangler-version.log"
assert_grep "version token unset" "token_set=" "$LOGS/wrangler-version.log"
assert_grep "version account unset" "account_set=" "$LOGS/wrangler-version.log"

# wrangler pages deploy args, fixed account ID, empty cwd != repo root, token passed via env
dist_out="$(sed -n 's/^out=//p' "$LOGS/stage.log")"
deploy_cwd="$(sed -n 's/^cwd=//p' "$LOGS/wrangler-deploy-env.log")"
[ "$deploy_cwd" != "$FAKE_REPO" ] || fail "wrangler ran in repo root"
assert_grep "deploy cwd empty" "cwd_entries=0" "$LOGS/wrangler-deploy-env.log"
assert_grep "deploy cwd 0700" "cwd_mode=700" "$LOGS/wrangler-deploy-env.log"
assert_grep "deploy account id" "account_id=2ce88ede6a612df9fd22b10c9b0a1348" "$LOGS/wrangler-deploy-env.log"
assert_grep "deploy token passed" "token_matched=yes" "$LOGS/wrangler-deploy-env.log"

expected_deploy_args="$(printf 'pages\ndeploy\n%s\n--project-name\nbopomola-dev\n--branch\nmain\n--commit-dirty=true\n' "$dist_out")"
[ "$(cat "$LOGS/wrangler-deploy-args.log")" = "$expected_deploy_args" ] \
  || fail "unexpected wrangler deploy args: $(cat "$LOGS/wrangler-deploy-args.log")"

# Fake token must NEVER appear in stdout or stderr
if grep -qF "$FAKE_TOKEN" "$T/case.out" "$T/case.err"; then
  fail "fake token leaked into stdout/stderr"
fi

# Temp dirs created by deploy-site.sh must be cleaned up on exit
[ ! -e "$(dirname "$dist_out")" ] || fail "STAGE_PARENT was not cleaned up: $(dirname "$dist_out")"
[ ! -e "$deploy_cwd" ] || fail "WRANGLER_CWD was not cleaned up: $deploy_cwd"

# Empty token from Keychain must fail closed before deploy
reset_logs
expect_fail "empty Keychain token rejected" run_deploy \
  TEST_SECURITY_EMPTY=1 \
  CF_KEYCHAIN_ITEM="cf-item-e2e" \
  CF_KEYCHAIN_ACCOUNT="cf-acct-e2e" \
  CF_KEYCHAIN="$FAKE_HOME/keys/e2e.kc" \
  WRANGLER_BIN="$STUB_WRANGLER_GOOD" \
  "$FAKE_REPO/scripts/deploy-site.sh" "$FAKE_BUNDLE"
if grep -qxF "wrangler:deploy" "$LOGS/calls.log"; then
  fail "wrangler deploy was invoked with empty token"
fi

# ---------------------------------------------------------------------------
# 13. WRANGLER_BIN-unset stub-npm fallback end-to-end
# ---------------------------------------------------------------------------
reset_site
reset_logs
reset_deploy_env
expect_ok "npm fallback deploy" run_deploy \
  CLOUDFLARE_API_TOKEN="poisoned-token-before-npm" \
  CLOUDFLARE_ACCOUNT_ID="poisoned-account-before-npm" \
  CF_KEYCHAIN_ITEM="cf-item-npm" \
  CF_KEYCHAIN_ACCOUNT="cf-acct-npm" \
  CF_KEYCHAIN="$FAKE_HOME/keys/npm.kc" \
  "$FAKE_REPO/scripts/deploy-site.sh" "$FAKE_BUNDLE"

# Exact ordering: stage -> npm:install -> wrangler:--version -> security -> wrangler:deploy
expected_npm_calls="$(printf 'stage\nnpm:install\nwrangler:--version\nsecurity\nwrangler:deploy\n')"
[ "$(cat "$LOGS/calls.log")" = "$expected_npm_calls" ] \
  || fail "unexpected call order for npm fallback: $(cat "$LOGS/calls.log")"

# Verify npm flags, env, empty cwd, and unset Cloudflare credentials
npm_cwd="$(sed -n 's/^cwd=//p' "$LOGS/npm-env.log")"
npm_prefix="$(sed -n 's/^prefix=//p' "$LOGS/npm-env.log")"
[ "$npm_cwd" != "$FAKE_REPO" ] || fail "npm ran in repo root"
assert_grep "npm cwd empty" "cwd_entries=0" "$LOGS/npm-env.log"
assert_grep "npm cwd 0700" "cwd_mode=700" "$LOGS/npm-env.log"
assert_grep "npm_config_ignore_scripts=true" "ignore_scripts_env=true" "$LOGS/npm-env.log"
assert_grep "npm CLOUDFLARE_API_TOKEN unset" "token_set=" "$LOGS/npm-env.log"
assert_grep "npm CLOUDFLARE_ACCOUNT_ID unset" "account_set=" "$LOGS/npm-env.log"

assert_grep "npm install subcommand" "install" "$LOGS/npm-args.log"
assert_grep "npm --ignore-scripts" "--ignore-scripts" "$LOGS/npm-args.log"
assert_grep "npm --no-save" "--no-save" "$LOGS/npm-args.log"
assert_grep "npm --prefix" "--prefix" "$LOGS/npm-args.log"
assert_grep "npm --no-audit" "--no-audit" "$LOGS/npm-args.log"
assert_grep "npm --no-fund" "--no-fund" "$LOGS/npm-args.log"
assert_grep "npm pinned wrangler@4.170.0" "wrangler@4.170.0" "$LOGS/npm-args.log"

# Verify wrangler --version and pages deploy after npm install
assert_grep "npm-wrangler version token unset" "token_set=" "$LOGS/wrangler-version.log"
assert_grep "npm-wrangler version account unset" "account_set=" "$LOGS/wrangler-version.log"
assert_grep "npm-wrangler deploy account id" "account_id=2ce88ede6a612df9fd22b10c9b0a1348" "$LOGS/wrangler-deploy-env.log"
assert_grep "npm-wrangler deploy token matched" "token_matched=yes" "$LOGS/wrangler-deploy-env.log"
assert_grep "npm-wrangler deploy project" "bopomola-dev" "$LOGS/wrangler-deploy-args.log"
assert_grep "npm-fallback security -a" "-a" "$LOGS/security-args.log"
assert_grep "npm-fallback security account" "cf-acct-npm" "$LOGS/security-args.log"

if grep -qF "$FAKE_TOKEN" "$T/case.out" "$T/case.err"; then
  fail "fake token leaked into stdout/stderr in npm fallback"
fi

# Verify all temp directories (including WRANGLER_PREFIX) were cleaned up on exit
dist_out_npm="$(sed -n 's/^out=//p' "$LOGS/stage.log")"
[ ! -e "$npm_prefix" ] || fail "WRANGLER_PREFIX was not cleaned up: $npm_prefix"
[ ! -e "$npm_cwd" ] || fail "WRANGLER_CWD was not cleaned up: $npm_cwd"
[ ! -e "$(dirname "$dist_out_npm")" ] || fail "STAGE_PARENT was not cleaned up: $(dirname "$dist_out_npm")"

echo "deploy-site.sh: ok"
