#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Linux/WSL. The two implementations are separate executables.
set -euo pipefail
cd -- "$(dirname -- "$0")/../.."
root="$PWD"
build="$root/build/reference"
legacy="${SERICA_LEGACY_ROOT:?Set SERICA_LEGACY_ROOT to a separate local C++ reference checkout}"
jobs="${SERICA_COMPARE_JOBS:-2}"
export TMPDIR="$root/build/tmp" TMP="$root/build/tmp" TEMP="$root/build/tmp"
export XDG_CACHE_HOME="$root/build/cache" PYTHONDONTWRITEBYTECODE=1
export CCACHE_DIR="$root/build/cache/ccache"
export CARGO_TARGET_DIR="$root/build/target" CARGO_HOME="$root/build/cargo"
export CARGO_NET_OFFLINE=true
export LC_ALL=C.UTF-8
ulimit -c 0
mkdir -p "$TMPDIR" "$XDG_CACHE_HOME" "$build"
mode=normal
case "${1:-}" in
    --build-only) mode=build; shift ;;
    --no-build) mode=run; shift ;;
    --help|-h) exec python3 -B "$root/tools/reference/run.py" --help ;;
esac
if [[ $mode != run ]]; then
    if [[ ! -f "$legacy/CMakeLists.txt" || ! -f "$legacy/src/psb_compositor.hpp" ]]; then
        printf '%s\n' 'Point SERICA_LEGACY_ROOT at the read-only sibling Serica checkout.' >&2
        exit 1
    fi
    cmake -S "$legacy" -B "$build/legacy" -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_CXX_FLAGS_RELEASE="-O2 -DNDEBUG -ffp-contract=off" \
        -DSERICA_GLES=OFF -DSERICA_THIN_LTO=OFF -DSERICA_STRICT_CAPACITY_AUDIT=OFF
    cmake --build "$build/legacy" --target serica --parallel "$jobs"
    "${CXX:-c++}" -std=c++17 -O2 -ffp-contract=off -pthread -Wl,--wrap=time \
        -I"$legacy/include" -I"$legacy/src" "$root/tools/reference/oracle.cpp" \
        "$build/legacy/libserica.a" -o "$build/serica-oracle"
    bash "$root/tools/cargo.sh" build --locked --offline --release -p serica --example serica_diff
fi
if [[ $mode == build ]]; then exit 0; fi
exec python3 -B "$root/tools/reference/run.py" "$@"
