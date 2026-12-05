#!/bin/sh
# docs/spec/prediction-index-binary.md §7: core/tests/engine_predict.rs, pack_layer.rs, engine_digits.rs and engine_auto_english.rs once more
# with the always-on lexicon and the core part of the prediction index mapped. The tests take their checkout from SHANJIE_TEST_ROOT: here a
# folder of links to this checkout, whose data/lexicon also holds lexicon-core.sjlx and predidx-core.sjpi built from it (the two files never
# go into the checkout's data/lexicon). Each file has a test that fails when its engines did not map the index.
#
#   scripts/test-predidx-mapped.sh [cargo test arguments after --]
set -eu

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
cargo build --release --locked -p cli --bin shanjie-eval
T="$(mktemp -d)"
trap 'rm -rf "$T"' EXIT
mkdir -p "$T/data/lexicon"
for f in "$ROOT"/*; do
    [ "$(basename "$f")" = data ] || ln -s "$f" "$T/"
done
for f in "$ROOT"/data/*; do
    [ "$(basename "$f")" = lexicon ] || ln -s "$f" "$T/data/"
done
for f in "$ROOT"/data/lexicon/*; do
    ln -s "$f" "$T/data/lexicon/"
done
target/release/shanjie-eval lexbin build --lexicon "$T/data/lexicon" --out "$T/data/lexicon/lexicon-core.sjlx"
target/release/shanjie-eval predidx build --lexicon "$T/data/lexicon" --lm "$ROOT/data/lm/bigram.sjlm" --out "$T/data/lexicon/predidx-core.sjpi"
SHANJIE_TEST_ROOT="$T" cargo test --release --locked -p core --test engine_predict --test pack_layer --test engine_digits --test engine_auto_english "$@"
