#!/bin/bash
# Acceptance checks 2, 3 and 6 of docs/spec/macos-shell.md §11 on a built app (CI runs this
# after scripts/build-app.sh). Read-only towards the system: the input source list is only read
# (TISCreateInputSourceList), never registered or enabled, and the app is never launched as an
# input method: it runs only with `--selftest` and with arguments it must refuse.
#
# docs/spec/install-and-update.md §2.1, §2.6, §6.1: the bundle is sandboxed, so check 6 creates the bundle ID's container on its first run, and for
# the shipping ID moves the user's learning data and preferences into it. Outside CI (CI is not `true`) check 6 therefore
# refuses a shipping-ID build and exits non-zero: an ad-hoc local build must not create the shipping container first.
# SKIP_RUN=1 runs checks 2 and 3 only, never executes the bundle, and exits 0 when they pass (any ID). Until CI has shown
# that a build without a migration list moves no data, run this locally only with SKIP_RUN=1 (docs/spec/install-and-update.md §2.6).
#
#   [EXPECTED_BUNDLE_ID=<id>] [SKIP_RUN=1] scripts/check-app.sh [app]
#
# EXPECTED_BUNDLE_ID defaults to the shipping ID; the folder and names follow from it (the table in docs/spec/install-and-update.md
# §2.1, the same as scripts/build-app.sh). The app defaults to build/<folder>.
#
# The Sparkle keys are compared with the production values below (docs/spec/install-and-update.md §10.2). An update
# test build (scripts/build-app.sh with SHANJIE_UPDATE_TEST_FEED and SHANJIE_UPDATE_TEST_KEY) passes only when the same two
# variables are set here, and never with the production key. The update build marker (Info.plist ShanjieUpdateBuild) must be
# `local` by default, `test` for an update test build, and `release` with SHANJIE_RELEASE_BUILD=1 (a build from release.yml).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
fail() { echo "error: $*" >&2; exit 1; }
SHIPPING_ID=com.nyanako.inputmethod.shanjie
ID="${EXPECTED_BUNDLE_ID:-$SHIPPING_ID}"
if [ "$ID" = "$SHIPPING_ID" ]; then
  NAME_ZH=善解輸入法 NAME_EN=BopoMola
else
  NAME_ZH=善解（開發版） NAME_EN="BopoMola (Dev)"
fi
APP="${1:-$ROOT/build/$NAME_ZH.app}"
BIN="$APP/Contents/MacOS/shanjie"
PLIST="$APP/Contents/Info.plist"
pb() { /usr/libexec/PlistBuddy -c "Print :$1" "${2:-$PLIST}" 2>/dev/null; }
MODE="$ID.zhuyin"
MIGRATION="$APP/Contents/Resources/container-migration.plist"
# Production Sparkle values, written out again rather than read from build-app.sh, so a wrong value there fails here.
SPARKLE_PUBLIC_KEY='cM3S7qQf78Hi2yH5gwD+nZm5T/6Vw05tD9ZWET3Rcew='
SPARKLE_FEED_URL='https://raw.githubusercontent.com/Nanako0129/BopoMola/main/appcast.xml'

# --- 2: Info.plist and Resources (one input mode, the folder and the zh-Hant / en names; with
# docs/spec/install-and-update.md §2.1: the migration list only for the shipping ID)
[ "$(basename "$APP")" = "$NAME_ZH.app" ] || fail "the bundle folder is not $NAME_ZH.app"
plutil -lint "$PLIST" >/dev/null || fail "Info.plist does not lint"
[ "$(pb CFBundleDevelopmentRegion)" = en ] || fail "CFBundleDevelopmentRegion"
[ "$(pb CFBundleName)" = "$NAME_EN" ] || fail "CFBundleName"
[ "$(pb CFBundleDisplayName)" = "$NAME_ZH" ] || fail "CFBundleDisplayName must equal the folder name"
[ "$(pb LSHasLocalizedDisplayName)" = true ] || fail "LSHasLocalizedDisplayName"
[ "$(pb CFBundleIdentifier)" = "$ID" ] || fail "bundle ID is not $ID"
[ "$(pb InputMethodConnectionName)" = "${ID}_Connection" ] || fail "InputMethodConnectionName"
if [ "$ID" = "$SHIPPING_ID" ]; then
  python3 -I -c 'import plistlib, sys; sys.exit(plistlib.load(open(sys.argv[1], "rb")) != {"Move": ["${ApplicationSupport}/shanjie"]})' \
    "$MIGRATION" 2>/dev/null || fail "container-migration.plist is not exactly Move = [\${ApplicationSupport}/shanjie]"
else
  [ ! -e "$MIGRATION" ] || fail "a non-shipping build carries container-migration.plist"
fi
[ "$(pb InputMethodServerControllerClass)" = ShanjieInputController ] || fail "InputMethodServerControllerClass"
[ "$(pb InputMethodServerDelegateClass)" = ShanjieInputController ] || fail "InputMethodServerDelegateClass"
[ "$(pb LSUIElement)" = true ] || fail "LSUIElement"
# Exactly one input mode: its entries are the only lines indented by one level.
[ "$(pb ComponentInputModeDict:tsInputModeListKey | grep -E '^    [^ }]' | sed 's/ = .*//')" = "    $MODE" ] \
  || fail "the input mode list is not exactly $MODE"
K="ComponentInputModeDict:tsInputModeListKey:$MODE"
[ "$(pb "$K:TISIntendedLanguage")" = zh-Hant ] || fail "mode: TISIntendedLanguage"
[ "$(pb "$K:tsInputModeScriptKey")" = smTradChinese ] || fail "mode: tsInputModeScriptKey"
[ "$(pb ComponentInputModeDict:tsVisibleInputModeOrderedArrayKey)" = "$(printf 'Array {\n    %s\n}' "$MODE")" ] || fail "visible mode list"
R="$APP/Contents/Resources"
for lp in "zh-Hant|$NAME_ZH" "en|$NAME_EN"; do
  IFS='|' read -r l name <<<"$lp"
  S="$R/$l.lproj/InfoPlist.strings"
  plutil -lint "$S" >/dev/null || fail "$l InfoPlist.strings does not lint"
  for k in CFBundleName CFBundleDisplayName "$MODE"; do
    [ "$(pb "$k" "$S")" = "$name" ] || fail "$l InfoPlist.strings: $k"
  done
done
for f in mcbpmf-data.txt overlay-add.tsv sandhi-add.tsv names-add.tsv lexicon-core.sjlx predidx-core.sjpi demote.tsv variant-order.tsv std-exempt.tsv rerank-protect.tsv word-boost.tsv digits.tsv mixed-words.tsv english.tsv models.tsv shanjie.tiff \
         packs/acg-add.tsv packs/acg-sources.tsv packs/acg.json packs/it-add.tsv packs/it-sources.tsv packs/it.json packs/beauty-add.tsv packs/beauty-sources.tsv packs/beauty.json packs/meme-add.tsv packs/meme-sources.tsv packs/meme.json packs/quotes-add.tsv packs/quotes.json LICENSES/LICENSE LICENSES/McBopomofo-MIT.txt LICENSES/data.md LICENSES/CC-BY-SA-4.0-attribution.txt \
         LICENSES/name-suggestion-index-BSD-3-Clause.txt LICENSES/Sparkle-MIT.txt LICENSES/colloquial-attribution.tsv LICENSES/MOE-dict-revised-terms.txt LICENSES/MOE-dict-concised-terms.txt; do
  [ -s "$R/$f" ] || fail "Resources/$f is missing or empty"
done
# The models: the bundled models.tsv is the list (docs/spec/models.md §1.3), checked both ways against the files.
"$(dirname "$0")/check-models.sh" bundle "$R" "$ROOT" || exit 1
cmp -s "$R/models.tsv" "$(dirname "$0")/../data/models.tsv" || fail "Resources/models.tsv differs from data/models.tsv"
# lexicon-core.sjlx is optional for the core too (without it the engine builds the lexicon from the texts, and nothing says so; docs/spec/lexicon-binary.md
# §7): rebuilt here from the repository's texts by the same evaluation CLI in a fresh folder, it must equal the bundle's byte for byte.
cargo build --release --locked -p cli --bin shanjie-eval --manifest-path "$ROOT/Cargo.toml" >/dev/null 2>&1 || fail "cannot build shanjie-eval (cargo build --release --locked -p cli --bin shanjie-eval)"
LEXBIN_TMP="$(mktemp -d)"
trap 'rm -rf "$LEXBIN_TMP"' EXIT
"$ROOT/target/release/shanjie-eval" lexbin build --lexicon "$ROOT/data/lexicon" --out "$LEXBIN_TMP/lexicon-core.sjlx" 2>/dev/null || fail "shanjie-eval lexbin build failed on data/lexicon"
cmp -s "$R/lexicon-core.sjlx" "$LEXBIN_TMP/lexicon-core.sjlx" || fail "Resources/lexicon-core.sjlx differs from the one rebuilt from data/lexicon"
# predidx-core.sjpi likewise (docs/spec/prediction-index-binary.md §5: without it the engine builds the index at run time, and nothing says so). It binds
# the .sjlx and data/lm/bigram.sjlm, so it is rebuilt from a folder of links to data/lexicon (minus the two binaries) plus the .sjlx rebuilt above, and the
# model is first checked against its recorded hash: an index rebuilt from another model would match nothing and say so only as a difference.
(cd "$ROOT" && shasum -a 256 -c data/bigram.sjlm.sha256 >/dev/null 2>&1) || fail "data/lm/bigram.sjlm does not match data/bigram.sjlm.sha256"
PREDIDX_SRC="$LEXBIN_TMP/lexicon"
mkdir "$PREDIDX_SRC"
for f in "$ROOT"/data/lexicon/*; do
  case "$(basename "$f")" in lexicon-core.sjlx|predidx-core.sjpi) ;; *) ln -s "$f" "$PREDIDX_SRC/" ;; esac
done
cp "$LEXBIN_TMP/lexicon-core.sjlx" "$PREDIDX_SRC/"
"$ROOT/target/release/shanjie-eval" predidx build --lexicon "$PREDIDX_SRC" --lm "$ROOT/data/lm/bigram.sjlm" --out "$LEXBIN_TMP/predidx-core.sjpi" 2>/dev/null || fail "shanjie-eval predidx build failed on data/lexicon and data/lm/bigram.sjlm"
cmp -s "$R/predidx-core.sjpi" "$LEXBIN_TMP/predidx-core.sjpi" || fail "Resources/predidx-core.sjpi differs from the one rebuilt from data/lexicon and data/lm/bigram.sjlm"
# digits.tsv is optional for the core (a missing table turns the feature off without a word), so the bundle must carry exactly the repo's.
cmp -s "$R/digits.tsv" "$(dirname "$0")/../data/lexicon/digits.tsv" || fail "Resources/digits.tsv differs from data/lexicon/digits.tsv"
# So is mixed-words.tsv (a missing or bad table leaves the mixed words out of the candidate list without a word).
cmp -s "$R/mixed-words.tsv" "$(dirname "$0")/../data/lexicon/mixed-words.tsv" || fail "Resources/mixed-words.tsv differs from data/lexicon/mixed-words.tsv"
# So is word-boost.tsv (docs/spec/decoder.md §4.8: without it the decoder lifts no school abbreviation, and nothing says so).
cmp -s "$R/word-boost.tsv" "$(dirname "$0")/../data/lexicon/word-boost.tsv" || fail "Resources/word-boost.tsv differs from data/lexicon/word-boost.tsv"
grep -q '^word-boost.tsv:' "$R/LICENSES/CC-BY-SA-4.0-attribution.txt" || fail "the attribution file does not list word-boost.tsv"
grep -q 'predidx-core.sjpi' "$R/LICENSES/CC-BY-SA-4.0-attribution.txt" || fail "the attribution file does not list predidx-core.sjpi"
# So is english.tsv (without it the closing-key comparison of docs/spec/english-mixed.md §16 never happens, and nothing says so).
cmp -s "$R/english.tsv" "$(dirname "$0")/../data/lexicon/english.tsv" || fail "Resources/english.tsv differs from data/lexicon/english.tsv"
# The app icon (docs/spec/macos-shell.md §1.4): compiled by actool, named in Info.plist.
for f in Assets.car AppIcon.icns; do [ -s "$R/$f" ] || fail "Resources/$f (the app icon) is missing or empty"; done
for k in CFBundleIconName CFBundleIconFile; do [ "$(pb "$k")" = AppIcon ] || fail "Info.plist $k is not AppIcon"; done
# The word pack manifests (docs/spec/lexicon-and-packs.md §4.1, §4.2, §7.2): every file one lists is there with the SHA-256 it
# records, and the attribution file names the ACG pack. quotes-add.tsv holds the checked quotes, so the
# non-empty test above covers it, and the manifest must name it.
python3 - "$R/packs" <<'PY' || fail "packs/acg.json or packs/quotes.json does not match the pack files"
import hashlib, json, os, sys
d = sys.argv[1]
# Explicit exits, not assert: PYTHONOPTIMIZE strips asserts and the check would pass vacuously.
for manifest, required in (("acg.json", "acg-add.tsv"), ("quotes.json", "quotes-add.tsv"), ("it.json", "it-add.tsv"), ("beauty.json", "beauty-add.tsv"), ("meme.json", "meme-add.tsv")):     # quotes: docs/spec/lexicon-and-packs.md §7.2, §4.1, §4.2; IT+AI: docs/spec/lexicon-and-packs.md §4.2, §4.3; beauty: docs/spec/lexicon-and-packs.md §4.4, §8.3; meme: docs/spec/lexicon-and-packs.md §4.4, §9.3
    files = json.load(open(os.path.join(d, manifest), encoding="utf-8"))["files"]
    if required not in files:
        sys.exit(required + " is not in " + manifest)
    for name, meta in files.items():
        data = open(os.path.join(d, name), "rb").read()
        if hashlib.sha256(data).hexdigest() != meta["sha256"] or len(data) != meta["bytes"]:
            sys.exit(name + " does not match " + manifest)
PY
grep -q 'packs/acg-add.tsv' "$R/LICENSES/CC-BY-SA-4.0-attribution.txt" || fail "the attribution file does not list packs/acg-add.tsv"
grep -q 'packs/it-add.tsv' "$R/LICENSES/CC-BY-SA-4.0-attribution.txt" || fail "the attribution file does not list packs/it-add.tsv"
grep -q '^packs/meme-add.tsv:' "$R/LICENSES/CC-BY-SA-4.0-attribution.txt" || fail "the attribution file has no packs/meme-add.tsv paragraph"
grep -q '政府資料開放授權條款' "$R/LICENSES/CC-BY-SA-4.0-attribution.txt" || fail "the attribution file does not carry the Open Government Data License notice for the IT+AI pack"
# docs/spec/lexicon-and-packs.md §2.14: the `補詞` rows take CC-CEDICT's Traditional headwords, which needs the publisher, the license, the version date, the URL and the scope.
for k in 'CC-CEDICT' 'MDBG' 'CC BY-SA 4.0' '2026-11-30' 'https://www.mdbg.net/chinese/dictionary?page=cc-cedict' 'only the Traditional headwords'; do
  grep -qF "$k" "$R/LICENSES/CC-BY-SA-4.0-attribution.txt" || fail "the attribution file does not carry '$k' for CC-CEDICT"
done
# docs/spec/lexicon-and-packs.md §2.7: the `萌典補詞` rows carry the headwords of the Ministry of Education's 《重編國語辭典修訂本》 (CC BY-ND 3.0 Taiwan). The four strings
# are checked inside the overlay-add.tsv paragraph only (from its `overlay-add.tsv:` line up to the next paragraph head, packs/acg-add.tsv:); other paragraphs already
# carry some of them, so a grep over the whole file would pass without this paragraph saying it.
OVL="$(awk '/^overlay-add\.tsv:/{p=1; print; next} /^packs\/acg-add\.tsv:/{p=0} p' "$R/LICENSES/CC-BY-SA-4.0-attribution.txt")"
[ -n "$OVL" ] || fail "the attribution file has no overlay-add.tsv paragraph"
for k in '教育部' '重編國語辭典修訂本' 'CC BY-ND 3.0' '萌典補詞'; do
  printf '%s\n' "$OVL" | grep -qF "$k" || fail "the overlay-add.tsv paragraph of the attribution file does not carry '$k' for the 萌典補詞 rows"
done
# The names layer (docs/spec/models.md §3.5, §8.1): the bundled file is the committed one, and the attribution file names it with its three
# sources, the name-suggestion-index notice in full among them.
cmp -s "$R/names-add.tsv" "$ROOT/data/lexicon/names-add.tsv" || fail "Resources/names-add.tsv differs from data/lexicon/names-add.tsv"
# The reading term's exemptions (docs/spec/decoder.md §5): the core refuses to load a model without them, and the bundled file is the committed one.
cmp -s "$R/std-exempt.tsv" "$ROOT/data/lexicon/std-exempt.tsv" || fail "Resources/std-exempt.tsv differs from data/lexicon/std-exempt.tsv"
grep -q 'std-exempt.tsv' "$R/LICENSES/CC-BY-SA-4.0-attribution.txt" || fail "the attribution file does not list std-exempt.tsv"
# The rerank-protect words (docs/spec/lexicon-and-packs.md §2.12): the core refuses to load without them, and the bundled file is the committed one.
cmp -s "$R/rerank-protect.tsv" "$ROOT/data/lexicon/rerank-protect.tsv" || fail "Resources/rerank-protect.tsv differs from data/lexicon/rerank-protect.tsv"
# The courtesy note for the school names (the VanguardLexicon school-name list as a candidate source): its commit and license name.
for s in 'd2b587032607cbfb483e807c68ac551d298a521c' '木蘭寬鬆許可證第 2 版'; do
  grep -qF "$s" "$R/LICENSES/CC-BY-SA-4.0-attribution.txt" || fail "the attribution file does not have the school-name list note: $s"
done
for s in 'names-add.tsv' 'name-suggestion-index' '32 categories under' 'ac22bfd445b729b567070c1b0900be6d0c6ef924' 'Wikipedia contributors' '政府資料開放授權條款' 'Redistribution and use in source and binary forms' \
         '教育部統計處' '6091' '6089' \
         '國營臺灣鐵路股份有限公司' '33425' \
         '內政部國土測繪中心' '73225' '73226' '73230' '73233' \
         '臺北大眾捷運股份有限公司' '131734' '臺北市政府捷運工程局' '121140' \
         '桃園市政府桃園捷運公司' '128394' '臺中捷運股份有限公司' '144164' \
         '高雄市政府捷運工程局' '88233' '102184' \
         '衛生福利部中央健康保險署' '39280' '39281' '39282' \
         '勞動部勞工保險局' '6271' '國防部軍醫局' '136354' \
         '金融監督管理委員會' '6041' '金融監督管理委員會證券期貨局' '18419' '25036' '28568' '28567' '20765' '11545' \
         '金融監督管理委員會銀行局' '28775' '金融監督管理委員會保險局' '7186' \
         '文化部' '6242' '6244' '文化部影視及流行音樂產業局' '22213' \
         '原住民族委員會' '164242' '164266' '交通部觀光署' '38257' '7777' '經濟部產業發展署' '6848' \
         '農業部林業及自然保育署' '71520' '37675' '內政部國家公園署' '9963' '9968' \
         '臺北市市場處' '121594' '桃園市政府經濟發展局' '25965' '桃園市政府地政局' '46397' \
         '臺中市政府經濟發展局' '85028' '臺南市政府' '140066' '臺南市政府經濟發展局' '53634' '臺南市政府地政局' '53421' \
         '高雄市政府經濟發展局' '47005' '新北市政府地政局' '125432' '123714'; do
  grep -qF "$s" "$R/LICENSES/CC-BY-SA-4.0-attribution.txt" || fail "the attribution file does not have: $s"
done
# The models (hashes against data/*.sha256, and each is a row of models.tsv) are checked by check-models.sh above; the attribution file names each.
grep -q 'tinylm.sjtl' "$R/LICENSES/CC-BY-SA-4.0-attribution.txt" || fail "the attribution file does not list tinylm.sjtl"
# The colloquial table (docs/spec/semantic-rerank.md §4.6, §4.7): the bundled table and attribution list are the ones recorded in git.
# The selftest (step 6 below, `--selftest`) then shows the term in effect on a sentence the shipping rerank gets wrong.
for pair in "colloquial-attribution.tsv:$R/LICENSES/colloquial-attribution.tsv"; do
  recorded="$(awk 'NR == 1 { print $1 }' "$ROOT/data/${pair%%:*}.sha256")"
  [[ "$recorded" =~ ^[0-9a-f]{64}$ ]] || fail "data/${pair%%:*}.sha256 holds no SHA-256"
  [ "$(shasum -a 256 "${pair#*:}" | awk '{ print $1 }')" = "$recorded" ] || fail "${pair#*:} does not match data/${pair%%:*}.sha256"
done
# The Kneser-Ney side file (docs/spec/models.md §3.5, §8.1): against the hash recorded in git, like tinylm.sjtl; the bundled selftest then
# shows the small model paired with it (a mismatch would leave 語意校正 off).
grep -q 'kn.sjkn' "$R/LICENSES/CC-BY-SA-4.0-attribution.txt" || fail "the attribution file does not list kn.sjkn"
# Sparkle's keys, verbatim (docs/spec/install-and-update.md §2.2, §3.7, §7.2–§7.4). A key missing from Info.plist reads as empty and fails.
WANT_FEED="$SPARKLE_FEED_URL"; WANT_KEY="$SPARKLE_PUBLIC_KEY"; WANT_BUILD=local
[ "${SHANJIE_RELEASE_BUILD:-}" != 1 ] || WANT_BUILD=release
if [ -n "${SHANJIE_UPDATE_TEST_FEED:-}${SHANJIE_UPDATE_TEST_KEY:-}" ]; then
  [ -n "${SHANJIE_UPDATE_TEST_FEED:-}" ] && [ -n "${SHANJIE_UPDATE_TEST_KEY:-}" ] || fail "SHANJIE_UPDATE_TEST_FEED and SHANJIE_UPDATE_TEST_KEY go together"
  [ "$SHANJIE_UPDATE_TEST_KEY" != "$SPARKLE_PUBLIC_KEY" ] || fail "an update test build must not carry the production key"
  [ "$WANT_BUILD" = local ] || fail "SHANJIE_RELEASE_BUILD and the update test variables exclude each other"
  WANT_FEED="$SHANJIE_UPDATE_TEST_FEED"; WANT_KEY="$SHANJIE_UPDATE_TEST_KEY"; WANT_BUILD="test"
  echo "note: checking an UPDATE TEST BUILD (test feed and key); it must never ship"
fi
# plutil -expect checks the type too: a string "true" is not the boolean Sparkle reads.
sparkle_key() {  # sparkle_key <key> <type> <value>
  [ "$(plutil -extract "$1" raw -expect "$2" -o - "$PLIST" 2>/dev/null)" = "$3" ] || fail "Info.plist $1 is not the $2 $3"
}
# Only a release or an update test build starts the updater (Updates.runsUpdater); a local build never reads the feed.
sparkle_key ShanjieUpdateBuild string "$WANT_BUILD"
sparkle_key SUFeedURL string "$WANT_FEED"
sparkle_key SUPublicEDKey string "$WANT_KEY"
sparkle_key SURequireSignedFeed bool true
sparkle_key SUVerifyUpdateBeforeExtraction bool true
sparkle_key SUAllowsAutomaticUpdates bool false
sparkle_key SUEnableAutomaticChecks bool false
# docs/spec/install-and-update.md §2.2, §2.3, §3.6: the installer service off (the install is 善解更新.app's), the downloader service never set.
sparkle_key SUEnableInstallerLauncherService bool false
! pb SUEnableDownloaderService >/dev/null || fail "Info.plist sets SUEnableDownloaderService"
sparkle_key SUEnableSystemProfiling bool false
# An EdDSA public key is 32 bytes: 44 base64 characters ending in one '='; an empty or placeholder value fails.
[[ "$(pb SUPublicEDKey)" =~ ^[A-Za-z0-9+/]{43}=$ ]] || fail "SUPublicEDKey is not a 44-character base64 key"
! pb SUEnableJavaScript >/dev/null || fail "Info.plist sets SUEnableJavaScript"
# Sparkle's licence (MIT, with the third-party notices its LICENSE carries): the bundled copy is the committed one.
cmp -s "$R/LICENSES/Sparkle-MIT.txt" "$ROOT/LICENSES/Sparkle-MIT.txt" || fail "Resources/LICENSES/Sparkle-MIT.txt differs from LICENSES/Sparkle-MIT.txt"
grep -q 'EXTERNAL LICENSES' "$R/LICENSES/Sparkle-MIT.txt" || fail "Sparkle-MIT.txt lacks the third-party notices"
# The Ministry of Education's notices of use for the two dictionaries (docs/spec/decoder.md §8.7): the bundled copies are the committed ones, whole.
for f in MOE-dict-revised-terms.txt MOE-dict-concised-terms.txt; do
  cmp -s "$R/LICENSES/$f" "$ROOT/LICENSES/$f" || fail "Resources/LICENSES/$f differs from LICENSES/$f"
done
# The trigram tables (trigram-core; the formal profile's trigram.sjt3 and the chat profile's trigram-chat.sjt3): both listed in the attribution file.
grep -q 'trigram.sjt3' "$R/LICENSES/CC-BY-SA-4.0-attribution.txt" || fail "the attribution file does not list trigram.sjt3"
grep -q 'trigram-chat.sjt3' "$R/LICENSES/CC-BY-SA-4.0-attribution.txt" || fail "the attribution file does not list trigram-chat.sjt3"
echo "check 2: ok"

# --- 3: signature: valid, exactly the three App Sandbox entitlements on the app (docs/spec/install-and-update.md §2.3,
# scripts/check-entitlements.sh), and the layout and permissions of docs/spec/install-and-update.md §2.4, §2.5, §7.2, the same assertions as
# release.yml's verify() except Team and hardened runtime: the ad-hoc build has no runtime (scripts/build-app.sh: library
# validation refuses the ad-hoc Sparkle.framework) and no Team.
# No XPC service anywhere (the system has nothing to remember by path), looked for first: a stray one also breaks the seals.
[ -z "$(find "$APP" -name '*.xpc')" ] || fail "the bundle contains an .xpc"
codesign --verify --strict --deep "$APP" || fail "codesign --verify --strict --deep"
"$ROOT/scripts/check-entitlements.sh" "$APP" || fail "entitlements"
# Contents/Helpers holds exactly 善解更新.app, whose Info.plist has no feed, key or SUEnable* key (Sparkle reads them from the
# host) and which is not LSUIElement. The input method's framework (Contents/Frameworks/Updater) has no Autoupdate or
# Updater.app, the helper's (its own Contents/Frameworks) has both. Both frameworks and the helper carry no entitlements; a
# path that is gone fails rather than reading as "no entitlements".
[ "$(ls -A "$APP/Contents/Helpers" 2>/dev/null)" = 善解更新.app ] || fail "Contents/Helpers is not exactly 善解更新.app"
HELPER="$APP/Contents/Helpers/善解更新.app"
HPLIST="$HELPER/Contents/Info.plist"
plutil -lint "$HPLIST" >/dev/null || fail "the helper's Info.plist does not lint"
[ "$(pb CFBundleIdentifier "$HPLIST")" = "$ID.updater" ] || fail "the helper's bundle ID is not $ID.updater"
HKEY="$(python3 -I -c 'import plistlib, sys
d = plistlib.load(open(sys.argv[1], "rb"))
print(" ".join(sorted(k for k in d if k in ("SUFeedURL", "SUPublicEDKey", "LSUIElement") or k.startswith("SUEnable"))))' "$HPLIST")" \
  || fail "the helper's Info.plist cannot be read"
[ -z "$HKEY" ] || fail "the helper's Info.plist sets $HKEY"
[ -x "$HELPER/Contents/MacOS/$(pb CFBundleExecutable "$HPLIST")" ] || fail "the helper's executable is missing"
# Sparkle's dialogs in Chinese (build-app.sh): the helper lists zh-Hant and allows the framework's own localizations.
pb CFBundleLocalizations "$HPLIST" | grep -qx '    zh-Hant' || fail "the helper's CFBundleLocalizations lacks zh-Hant"
[ "$(plutil -extract CFBundleAllowMixedLocalizations raw -expect bool -o - "$HPLIST" 2>/dev/null)" = true ] \
  || fail "the helper's CFBundleAllowMixedLocalizations is not true"
SPARKLE="$APP/Contents/Frameworks/Updater/Sparkle.framework"
HSPARKLE="$HELPER/Contents/Frameworks/Sparkle.framework"
[ -z "$(find "$SPARKLE" \( -name Autoupdate -o -name Updater.app \))" ] \
  || fail "the input method's Sparkle.framework contains Autoupdate or Updater.app"
for code in "$SPARKLE" "$HSPARKLE" "$HSPARKLE/Versions/B/Autoupdate" "$HSPARKLE/Versions/B/Updater.app" "$HELPER"; do
  [ -e "$code" ] || fail "$code is missing"
  codesign --verify --strict "$code" || fail "codesign --verify --strict: $code"
  ENT="$(codesign -d --entitlements - "$code" 2>/dev/null || true)"
  [ -z "$ENT" ] || fail "$code carries entitlements"
done
# Permissions (docs/spec/install-and-update.md §2.4: a zip extracted under umask 077 once gave 0700 bundles): a root-owned copy in
# /Library must be readable and runnable by every user and changeable by nobody else. Symlinks are left out of the write
# check: their own mode is not used.
# Symbolic links are left out: macOS ignores a link's own mode, and ditto -x creates links with the extracting umask
# (release.yml extracts under umask 077, so every link in the checked copy is lrwx------; dry run 2026-10-20).
BAD=$(find "$APP" ! -type l ! -perm -o+r -print -quit)
[ -z "$BAD" ] || fail "a file in the bundle lacks o+r: $BAD"
[ -z "$(find "$APP" -type d ! -perm -o+x)" ] || fail "a directory in the bundle lacks o+x"
[ -z "$(find "$APP" -type f -perm -u+x ! -perm -o+x)" ] || fail "an executable in the bundle lacks o+x"
[ -z "$(find "$APP" ! -type l \( -perm -g+w -o -perm -o+w \))" ] || fail "a file in the bundle is writable by group or others"
[ -z "$(find "$APP" \( -perm -u+s -o -perm -g+s \))" ] || fail "a file in the bundle is setuid or setgid"
# Contract ITEM-E §3.7 F9(a): the test-only tinylm-force-route-a feature must never ship in the app binary.
# Capture `nm` first so `set -o pipefail` + `grep -q` SIGPIPE can never fail open, and fail closed if `nm` fails.
NM_OUT="$(nm "$BIN")" || fail "nm failed on $BIN"
if grep -q 'SHANJIE_FORCE_ROUTE_A' <<< "$NM_OUT"; then
  fail "the executable carries SHANJIE_FORCE_ROUTE_A (built with tinylm-force-route-a)"
fi
echo "check 3: ok"

if [ "${SKIP_RUN:-}" = 1 ]; then
  echo "check 6: skipped (SKIP_RUN=1; the bundle was not run)"
  exit 0
fi
if [ "${CI:-}" != true ] && [ "$ID" = "$SHIPPING_ID" ]; then
  fail "check 6 refused: running a shipping-ID build outside CI would create ~/Library/Containers/$SHIPPING_ID from an ad-hoc signature and move the learning data and preferences into it (docs/spec/install-and-update.md §2.1, §2.6, §6.1). Use SKIP_RUN=1 for checks 2 and 3."
fi

# --- 6: selftest and refused arguments, with no side effects. The sandbox container the first run creates is not part of
# this comparison; CI checks it before and after separately (docs/spec/install-and-update.md §10.2).
snapshot() {
  ls -laR "$HOME/Library/Input Methods" 2>&1 || true
  shasum -a 256 "$HOME/Library/Preferences/com.nyanako.inputmethod.shanjie.plist" 2>&1 || true
  swift - <<'EOF'
import Carbon
let all = TISCreateInputSourceList(nil, true)?.takeRetainedValue() as? [TISInputSource] ?? []
func prop(_ s: TISInputSource, _ k: CFString) -> String {
    guard let p = TISGetInputSourceProperty(s, k) else { return "-" }
    let v = Unmanaged<AnyObject>.fromOpaque(p).takeUnretainedValue()
    return (v as? String) ?? ((v as? Bool).map { $0 ? "1" : "0" } ?? "?")
}
for s in all {
    print(prop(s, kTISPropertyInputSourceID), prop(s, kTISPropertyInputModeID), prop(s, kTISPropertyInputSourceIsEnabled))
}
EOF
}
BEFORE="$(snapshot)"
[ -n "$BEFORE" ] || fail "empty system snapshot"

"$BIN" --selftest || fail "--selftest exited $?"
for args in "foo" "--selftest x" "install x" "--SELFTEST" "-selftest" "Install" "--install" ""; do
  rc=0
  if [ -z "$args" ]; then "$BIN" "" 2>/dev/null || rc=$?; else read -ra A <<<"$args"; "$BIN" "${A[@]}" 2>/dev/null || rc=$?; fi
  [ "$rc" -ne 0 ] || fail "arguments '$args' were accepted"
done

AFTER="$(snapshot)"
[ "$BEFORE" = "$AFTER" ] || fail "Input Methods, the preferences file or the input source list changed"
echo "check 6: ok"
