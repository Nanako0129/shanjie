#!/usr/bin/env bash
# Publishes site/ (with staged WASM/model/data runtime assets) to the Cloudflare Pages
# project "bopomola-dev" (https://bopomola.dev).
#
# Configuration comes from the environment or an untracked regular file .deploy.env in
# the repo root (parsed with a strict allowlist — never sourced or evaluated).
# Pre-set environment variables strictly take precedence over .deploy.env.
#
# Required keys (environment or .deploy.env):
#   CF_KEYCHAIN_ITEM        Keychain service name holding the Cloudflare API token
#   CF_KEYCHAIN_ACCOUNT     Keychain account name for the item (-a)
#   CF_KEYCHAIN             Keychain path holding the item
#   SHANJIE_WASM_BUNDLE_DIR Directory with the built WASM/model bundle (or pass as $1)
#
# Optional key (environment or .deploy.env):
#   WRANGLER_BIN            Path to a pre-installed wrangler executable (must be v4.170.0)
#
# Usage:
#   scripts/deploy-site.sh [--dry-run] [wasm_bundle_dir]
set -euo pipefail

WRANGLER_VERSION="4.170.0"
CF_ACCOUNT_ID="2ce88ede6a612df9fd22b10c9b0a1348"
CF_PROJECT_NAME="bopomola-dev"
EXPECTED_PAGES_HEADER="https://bopomola-dev.pages.dev/*"

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd -P)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd -P)"

usage() {
  cat <<'EOF'
usage: scripts/deploy-site.sh [--dry-run] [wasm_bundle_dir]

Options:
  --dry-run   Validate config, stage site + WASM assets, and run _headers and
              hygiene gates, then exit 0 without touching Keychain, npm, or wrangler.
  -h, --help  Show this help text.
EOF
}

DRY_RUN=0
HAS_CLI_BUNDLE=0
CLI_WASM_BUNDLE_DIR=""

while [ "$#" -gt 0 ]; do
  case "$1" in
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    --)
      shift
      while [ "$#" -gt 0 ]; do
        if [ "$HAS_CLI_BUNDLE" -ne 0 ]; then
          echo "error: expected at most 1 positional argument (<wasm_bundle_dir>)" >&2
          exit 1
        fi
        HAS_CLI_BUNDLE=1
        CLI_WASM_BUNDLE_DIR="$1"
        shift
      done
      ;;
    -*)
      echo "error: unknown option: $1" >&2
      exit 1
      ;;
    *)
      if [ "$HAS_CLI_BUNDLE" -ne 0 ]; then
        echo "error: expected at most 1 positional argument (<wasm_bundle_dir>)" >&2
        exit 1
      fi
      HAS_CLI_BUNDLE=1
      CLI_WASM_BUNDLE_DIR="$1"
      shift
      ;;
  esac
done

load_deploy_env() {
  local env_file="$1"
  if [ -L "$env_file" ]; then
    echo "error: .deploy.env must not be a symlink: $env_file" >&2
    exit 1
  fi
  if [ ! -e "$env_file" ]; then
    return 0
  fi
  if [ ! -f "$env_file" ]; then
    echo "error: .deploy.env must be a regular file: $env_file" >&2
    exit 1
  fi

  local parsed
  parsed="$(
    python3 -I - "$env_file" <<'PY'
import os
import stat
import sys

ALLOWED_KEYS = {
    "CF_KEYCHAIN_ITEM",
    "CF_KEYCHAIN_ACCOUNT",
    "CF_KEYCHAIN",
    "SHANJIE_WASM_BUNDLE_DIR",
    "WRANGLER_BIN",
}
PATH_KEYS = {
    "CF_KEYCHAIN",
    "SHANJIE_WASM_BUNDLE_DIR",
    "WRANGLER_BIN",
}
FORBIDDEN_CHARS = set("$\x60;|&<>\\")


def die(msg: str) -> None:
    print(f"error: .deploy.env: {msg}", file=sys.stderr)
    sys.exit(1)


env_path = sys.argv[1]
try:
    lst = os.lstat(env_path)
except OSError as exc:
    die(f"cannot stat file: {exc}")

if stat.S_ISLNK(lst.st_mode):
    die("must not be a symlink")
if not stat.S_ISREG(lst.st_mode):
    die("must be a regular file")

flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0)
try:
    fd = os.open(env_path, flags)
except OSError as exc:
    die(f"cannot open file safely: {exc}")

try:
    fst = os.fstat(fd)
    if not stat.S_ISREG(fst.st_mode):
        die("must be a regular file")
    with os.fdopen(fd, "rb") as fh:
        fd = -1
        raw = fh.read()
finally:
    if fd != -1:
        os.close(fd)

if b"\x00" in raw:
    die("contains NUL byte")
if b"\r" in raw:
    die("carriage return (CR) is not allowed")

try:
    text = raw.decode("utf-8")
except UnicodeDecodeError as exc:
    die(f"invalid UTF-8: {exc}")

values = {}
for lineno, line in enumerate(text.split("\n"), 1):
    stripped = line.lstrip(" \t")
    if stripped == "" or stripped.startswith("#"):
        continue
    if "=" not in line:
        die(f"line {lineno}: missing '='")
    key, raw_val = line.split("=", 1)
    if key not in ALLOWED_KEYS:
        die(f"line {lineno}: unknown or disallowed key '{key}'")
    if raw_val == "":
        die(f"line {lineno}: empty value for '{key}'")

    if raw_val[0] in ("'", '"'):
        quote = raw_val[0]
        if len(raw_val) < 2 or raw_val[-1] != quote:
            die(f"line {lineno}: unclosed or mismatched quote for '{key}'")
        val = raw_val[1:-1]
    else:
        val = raw_val

    if "'" in val or '"' in val:
        die(f"line {lineno}: embedded or unmatched quote in '{key}'")
    if val == "" or val.strip(" ") == "":
        die(f"line {lineno}: empty value for '{key}'")

    for ch in val:
        code = ord(ch)
        if code <= 0x1F or code == 0x7F:
            die(f"line {lineno}: forbidden control character in '{key}'")
        if ch in FORBIDDEN_CHARS:
            die(f"line {lineno}: forbidden character '{ch}' in '{key}'")

    if key in PATH_KEYS and val.startswith("~/"):
        home = os.environ.get("HOME", "")
        if not home:
            die(f"line {lineno}: HOME must be set to expand ~/ in '{key}'")
        if any(ord(c) <= 0x1F or ord(c) == 0x7F for c in home):
            die(f"line {lineno}: HOME contains control character")
        val = home.rstrip("/") + "/" + val[2:]

    if key in values:
        die(f"line {lineno}: duplicate key '{key}'")
    values[key] = val

for key, val in values.items():
    print(f"{key}={val}")
PY
  )"

  local line key val
  while IFS= read -r line; do
    [ -n "$line" ] || continue
    key="${line%%=*}"
    val="${line#*=}"
    case "$key" in
      CF_KEYCHAIN_ITEM)
        [ -n "${CF_KEYCHAIN_ITEM+x}" ] || CF_KEYCHAIN_ITEM="$val"
        ;;
      CF_KEYCHAIN_ACCOUNT)
        [ -n "${CF_KEYCHAIN_ACCOUNT+x}" ] || CF_KEYCHAIN_ACCOUNT="$val"
        ;;
      CF_KEYCHAIN)
        [ -n "${CF_KEYCHAIN+x}" ] || CF_KEYCHAIN="$val"
        ;;
      SHANJIE_WASM_BUNDLE_DIR)
        [ -n "${SHANJIE_WASM_BUNDLE_DIR+x}" ] || SHANJIE_WASM_BUNDLE_DIR="$val"
        ;;
      WRANGLER_BIN)
        [ -n "${WRANGLER_BIN+x}" ] || WRANGLER_BIN="$val"
        ;;
      *)
        echo "error: internal parser returned unexpected key: $key" >&2
        exit 1
        ;;
    esac
  done <<< "$parsed"
}

load_deploy_env "$REPO_ROOT/.deploy.env"

if [ "$HAS_CLI_BUNDLE" -ne 0 ]; then
  SHANJIE_WASM_BUNDLE_DIR="$CLI_WASM_BUNDLE_DIR"
fi

if [ -z "${CF_KEYCHAIN_ITEM:-}" ]; then
  echo "error: CF_KEYCHAIN_ITEM is required (set in environment or .deploy.env)" >&2
  exit 1
fi
if [ -z "${CF_KEYCHAIN_ACCOUNT:-}" ]; then
  echo "error: CF_KEYCHAIN_ACCOUNT is required (set in environment or .deploy.env)" >&2
  exit 1
fi
if [ -z "${CF_KEYCHAIN:-}" ]; then
  echo "error: CF_KEYCHAIN is required (set in environment or .deploy.env)" >&2
  exit 1
fi
case "$CF_KEYCHAIN" in
  -*)
    echo "error: CF_KEYCHAIN must not start with '-': $CF_KEYCHAIN" >&2
    exit 1
    ;;
esac
if [ -z "${SHANJIE_WASM_BUNDLE_DIR:-}" ]; then
  echo "error: SHANJIE_WASM_BUNDLE_DIR is required (pass <wasm_bundle_dir>, set in environment, or put in .deploy.env)" >&2
  exit 1
fi
if [ ! -d "$SHANJIE_WASM_BUNDLE_DIR" ]; then
  echo "error: SHANJIE_WASM_BUNDLE_DIR does not exist or is not a directory: $SHANJIE_WASM_BUNDLE_DIR" >&2
  exit 1
fi

STAGE_SCRIPT="$REPO_ROOT/scripts/stage-site-wasm.sh"
if [ ! -f "$STAGE_SCRIPT" ] || [ ! -x "$STAGE_SCRIPT" ]; then
  echo "error: missing executable staging script: $STAGE_SCRIPT" >&2
  exit 1
fi

STAGE_PARENT=""
WRANGLER_CWD=""
WRANGLER_PREFIX=""
cleanup() {
  [ -n "${STAGE_PARENT:-}" ] && rm -rf "$STAGE_PARENT" || true
  [ -n "${WRANGLER_CWD:-}" ] && rm -rf "$WRANGLER_CWD" || true
  [ -n "${WRANGLER_PREFIX:-}" ] && rm -rf "$WRANGLER_PREFIX" || true
}
trap 'exit 130' INT
trap 'exit 143' TERM
trap cleanup EXIT

STAGE_PARENT="$(umask 077 && mktemp -d)"
chmod 0700 "$STAGE_PARENT"
WRANGLER_CWD="$(umask 077 && mktemp -d)"
chmod 0700 "$WRANGLER_CWD"
WRANGLER_PREFIX="$(umask 077 && mktemp -d)"
chmod 0700 "$WRANGLER_PREFIX"

DIST_DIR="$STAGE_PARENT/dist"
"$STAGE_SCRIPT" --out "$DIST_DIR" -- "$SHANJIE_WASM_BUNDLE_DIR"

if [ -L "$DIST_DIR" ] || [ ! -d "$DIST_DIR" ]; then
  echo "error: staged dist directory is missing or is a symlink: $DIST_DIR" >&2
  exit 1
fi

# SEC-5 gate: ensure the pages.dev preview/default hostname carries its noindex header rule.
HEADERS_FILE="$DIST_DIR/_headers"
if [ -L "$HEADERS_FILE" ] || [ ! -f "$HEADERS_FILE" ]; then
  echo "error: staged dist is missing regular _headers file: $HEADERS_FILE" >&2
  exit 1
fi
if ! grep -qxF -- "$EXPECTED_PAGES_HEADER" "$HEADERS_FILE"; then
  echo "error: staged _headers missing required rule: $EXPECTED_PAGES_HEADER" >&2
  exit 1
fi

# SEC-4 hygiene gate: refuse symlinks, dotfiles, or stray wrangler config files in dist.
bad_entries="$(find "$DIST_DIR" \( -type l -o -name '.*' -o -name 'wrangler.*' \))"
if [ -n "$bad_entries" ]; then
  echo "error: staged dist failed hygiene gate (found symlink, dotfile, or wrangler.*):" >&2
  printf '%s\n' "$bad_entries" >&2
  exit 1
fi

if [ "$DRY_RUN" -eq 1 ]; then
  echo "dry-run ok: staged dist passed _headers and hygiene gates"
  exit 0
fi

# SEC-3: prepare pinned wrangler@4.170.0 without Cloudflare credentials before touching Keychain.
if [ -n "${WRANGLER_BIN:-}" ]; then
  if [ ! -f "$WRANGLER_BIN" ] || [ ! -x "$WRANGLER_BIN" ]; then
    echo "error: WRANGLER_BIN must be an executable file: $WRANGLER_BIN" >&2
    exit 1
  fi
  if [[ "$WRANGLER_BIN" != /* ]]; then
    WRANGLER_BIN="$(cd "$(dirname "$WRANGLER_BIN")" && pwd -P)/$(basename "$WRANGLER_BIN")"
  fi
else
  (
    cd "$WRANGLER_CWD"
    env -u CLOUDFLARE_API_TOKEN -u CLOUDFLARE_ACCOUNT_ID \
      npm_config_ignore_scripts=true \
      npm install --ignore-scripts --no-save --prefix "$WRANGLER_PREFIX" --no-audit --no-fund "wrangler@${WRANGLER_VERSION}"
  )
  WRANGLER_BIN="$WRANGLER_PREFIX/node_modules/.bin/wrangler"
  if [ ! -f "$WRANGLER_BIN" ] || [ ! -x "$WRANGLER_BIN" ]; then
    echo "error: prepared wrangler binary is missing or not executable: $WRANGLER_BIN" >&2
    exit 1
  fi
fi

wrangler_ver="$(
  cd "$WRANGLER_CWD"
  env -u CLOUDFLARE_API_TOKEN -u CLOUDFLARE_ACCOUNT_ID "$WRANGLER_BIN" --version
)"
wrangler_first_line=""
while IFS= read -r ver_line; do
  case "$ver_line" in
    *[![:space:]]*)
      wrangler_first_line="$ver_line"
      break
      ;;
  esac
done <<< "$wrangler_ver"
ver_escaped="${WRANGLER_VERSION//./\\.}"
if ! printf '%s\n' "$wrangler_first_line" | grep -Eq -- "^([^0-9]*wrangler[[:space:]]+|[[:space:]]*)${ver_escaped}([^0-9A-Za-z._-]|$)"; then
  echo "error: expected wrangler ${WRANGLER_VERSION}, got: ${wrangler_ver}" >&2
  exit 1
fi

token="$(security find-generic-password -s "$CF_KEYCHAIN_ITEM" -a "$CF_KEYCHAIN_ACCOUNT" -w "$CF_KEYCHAIN")"
if [ -z "$token" ]; then
  echo "error: Keychain returned an empty Cloudflare API token" >&2
  exit 1
fi

(
  cd "$WRANGLER_CWD"
  CLOUDFLARE_ACCOUNT_ID="$CF_ACCOUNT_ID" \
  CLOUDFLARE_API_TOKEN="$token" \
  "$WRANGLER_BIN" pages deploy "$DIST_DIR" \
    --project-name "$CF_PROJECT_NAME" \
    --branch main \
    --commit-dirty=true
)
unset token
