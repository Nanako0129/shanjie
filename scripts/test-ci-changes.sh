#!/usr/bin/env bash
# Tests scripts/ci-changes.sh (docs/spec/release-and-ci.md §1.2): each case feeds a list of paths and compares the three lines it prints,
# names and values (`run=… mac_core=… mac_app=…`, in that order).
# ci.yml's `changes` job runs this before it uses the script's output; any wrong case fails that job.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
fails=0
n=0
check() {   # check "<run> <mac_core> <mac_app>" path...
  local want=$1; shift
  local got
  local r c a
  read -r r c a <<< "$want"
  want="run=$r mac_core=$c mac_app=$a"
  got=$(printf '%s\n' "$@" | "$here/ci-changes.sh" | tr '\n' ' ' | sed 's/ $//')
  n=$((n + 1))
  if [ "$got" != "$want" ]; then
    echo "FAIL: [$*] -> '$got', expected '$want'"
    fails=$((fails + 1))
  fi
}
check_empty() {   # no input at all
  local got
  got=$("$here/ci-changes.sh" < /dev/null | tr '\n' ' ' | sed 's/ $//')
  n=$((n + 1))
  if [ "$got" != "run=true mac_core=true mac_app=true" ]; then echo "FAIL: [empty input] -> '$got', expected 'run=true mac_core=true mac_app=true'"; fails=$((fails + 1)); fi
}

check_no_trailing_nl() {   # last line without a trailing newline is still processed
  local got
  got=$(printf 'docs/x.md\ncore/src/lib.rs' | "$here/ci-changes.sh" | tr '\n' ' ' | sed 's/ $//')
  n=$((n + 1))
  if [ "$got" != "run=true mac_core=true mac_app=true" ]; then echo "FAIL: [no trailing nl] -> '$got', expected 'run=true mac_core=true mac_app=true'"; fails=$((fails + 1)); fi
}

# Documentation only: nothing runs.
check "false false false" docs/spec/x.md
check "false false false" site/data/bench.json eval/bench/kpi/v1.json README.md
check "false false false" macos/README.md windows/README.md
# The macOS shell only: swift and shell, not core.
check "true false true" macos/Sources/ShanjieKit/Shell.swift
check "true false true" macos/Tests/ShanjieKitTests/PackSwitchTests.swift docs/x.md
# Windows only: no macOS job.
check "true false false" windows/tip/src/lib.rs
check "true false false" scripts/windows/build-msi.ps1
check "true false true" macos/Sources/ShanjieKit/Shell.swift windows/host/src/main.rs
# Anything else with macos/: everything.
check "true true true" macos/Sources/ShanjieKit/Shell.swift core/src/lib.rs
check "true true true" macos/Sources/ShanjieKit/Shell.swift tools/build_probe.py
check "true true true" macos/Sources/ShanjieKit/Shell.swift Cargo.lock
check "true true true" macos/Sources/ShanjieKit/Shell.swift .github/workflows/ci.yml
check "true true true" macos/Sources/ShanjieKit/Shell.swift scripts/build-app.sh
check "true true true" windows/tip/src/lib.rs data/lexicon/names-add.tsv
check "true true true" LICENSES/x
check "true true true" LICENSES/data.md
check "true true true" eval/dev/user-reported.txt
# Prefix traps: only the whole folder names count.
check "true true true" macosx/a
check "true true true" windowsfoo/a
check "true true true" scripts/windowsx.sh
check "true true true" scripts/windows
# Blank lines are ignored; no paths at all means everything runs.
check "true false true" "" macos/a.swift ""
check "true true true" "" ""
check_empty
check_no_trailing_nl

if [ "$fails" -ne 0 ]; then echo "test-ci-changes: $fails of $n cases failed"; exit 1; fi
echo "test-ci-changes: $n cases passed"
