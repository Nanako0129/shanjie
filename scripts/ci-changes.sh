#!/usr/bin/env bash
# Decides which of ci.yml's test jobs have anything to test (docs/spec/release-and-ci.md §1.2). Reads the changed paths on stdin, one per line,
# and prints three lines:
#   run=…       whether the test jobs run at all (macOS, Linux, Windows): true unless every path is documentation (docs/, specs included), the
#               website (site/, its data files included) or a cross-version benchmark record (eval/bench/results/ and eval/bench/kpi/, read only
#               by `tools/bench.py` and `tools/kpi.py`, which CI never runs), which no build or test reads. LICENSES/ is bundled into the app
#               (scripts/build-app.sh), so it always counts.
#   mac_core=…  whether a pull request also runs the three macOS `core` jobs (the release tests of core and cli)
#   mac_app=…   whether a pull request also runs the macOS `swift` and `shell` jobs
# The last two only narrow a pull request: ci.yml runs every macOS job on a push to main whenever run=true. A path that counts for `run` turns
# both on, except: macos/* turns on only mac_app (core and cli read nothing under macos/); windows/* and scripts/windows/* turn on neither
# (no macOS job reads them; the Windows crates are tested on Linux and Windows). Every other path, including tools/ (cli/tests run
# tools/build_probe.py), turns both on. A documentation path (the second case) turns on nothing, wherever it is.
# No input means everything runs: an empty or unreadable diff never skips the tests. scripts/test-ci-changes.sh tests these rules.
#
#   git diff --name-only BASE...HEAD | scripts/ci-changes.sh >> "$GITHUB_OUTPUT"
set -euo pipefail

run=false
mac_core=false
mac_app=false
seen=false
while IFS= read -r f || [ -n "$f" ]; do
  [ -n "$f" ] || continue
  seen=true
  case "$f" in
    LICENSES/*) run=true; mac_core=true; mac_app=true ;;
    docs/* | docs/spec/* | site/* | site/data/* | scripts/deploy-site.sh | *.md | eval/bench/results/* | eval/bench/kpi/*) ;;
    macos/*) run=true; mac_app=true ;;
    windows/* | scripts/windows/*) run=true ;;
    *) run=true; mac_core=true; mac_app=true ;;
  esac
done
if [ "$seen" = false ]; then run=true; mac_core=true; mac_app=true; fi
echo "run=$run"
echo "mac_core=$mac_core"
echo "mac_app=$mac_app"
