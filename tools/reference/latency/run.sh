#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Linux x86_64. The old library is only linked to the separate measurement driver.
set -euo pipefail
cd -- "$(dirname -- "$0")/../../.."
[[ $(uname -sm) == 'Linux x86_64' ]] || { echo 'Linux x86_64 only' >&2; exit 1; }
out="$PWD/build/reference/latency"
source_dir="$PWD/tools/reference/latency"
legacy="${SERICA_LEGACY_ROOT:?Set SERICA_LEGACY_ROOT to a separate local C++ reference checkout}"
export TMPDIR="$PWD/build/tmp" TMP="$PWD/build/tmp" TEMP="$PWD/build/tmp" XDG_CACHE_HOME="$PWD/build/cache"
export PYTHONDONTWRITEBYTECODE=1
mkdir -p "$out" "$TMPDIR" "$XDG_CACHE_HOME"
ulimit -c 0
bash tools/reference/compare.sh --build-only
bash tools/cargo.sh build --offline --locked --release --lib --features gles
"${CXX:-c++}" -std=c++17 -O2 -ffp-contract=off -pthread -Wl,--wrap=time \
    -I"$legacy/include" -I"$legacy/src" "$source_dir/plan.cpp" "$PWD/build/reference/legacy/libserica.a" -o "$out/legacy"
rustc --edition=2021 -O -C overflow-checks=true -C lto=thin -C codegen-units=1 \
    -L "dependency=$PWD/build/target/release/deps" --extern "serica=$PWD/build/target/release/libserica.rlib" \
    "$source_dir/plan.rs" -o "$out/rust"
if [[ ${1:-} != --build-only ]]; then python3 -B "$source_dir/run.py" "$@"; fi
