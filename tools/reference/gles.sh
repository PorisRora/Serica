#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# The renderer and EGL observer share a process. No display server is used.
set -euo pipefail
cd -- "$(dirname -- "$0")/../.."
root="$PWD"
mode=normal
case "${1:-}" in
    --build-only) mode=build; shift ;;
    --no-build) mode=run; shift ;;
esac
export TMPDIR="$root/build/tmp" TEMP="$root/build/tmp" TMP="$root/build/tmp"
export XDG_CACHE_HOME="$root/build/cache" MESA_SHADER_CACHE_DIR="$root/build/cache/mesa"
export CARGO_TARGET_DIR="$root/build/target" CARGO_HOME="$root/build/cargo" CARGO_NET_OFFLINE=true
export EGL_PLATFORM=surfaceless
export LP_NUM_THREADS="${LP_NUM_THREADS:-2}"
ulimit -c 0
mkdir -p "$TMPDIR" "$XDG_CACHE_HOME" "$MESA_SHADER_CACHE_DIR" "$root/build/reference"
if [[ "$mode" != run ]]; then
    bash "$root/tools/cargo.sh" build --locked --offline --release -p serica --features gles --example gles_diff
fi
if [[ "$mode" == build ]]; then exit 0; fi
probe="$CARGO_TARGET_DIR/release/examples/gles_diff"
if [[ ! -x "$probe" ]]; then printf '%s\n' 'Missing probe executable. Run the build step first.' >&2; exit 1; fi
if [[ "${1:-}" == '--help' || "${1:-}" == '-h' ]]; then exec "$probe" --help; fi
out="$(mktemp -d "$root/build/reference/gles-$(date -u +%Y%m%dT%H%M%SZ)-XXXXXX")"
printf 'report %s\n' "$out"
sha256sum "$probe" "$root/examples/gles_diff.rs" "$root"/tools/reference/gles_*.rs \
    | sed 's|  .*/|  |' > "$out/inputs.sha256"
status=0
"$probe" "$@" > "$out/frames.tsv" 2> "$out/driver.log" || status=$?
cat "$out/driver.log" >&2
printf '%s\n' "$status" > "$out/exit.txt"
if [[ -s "$out/frames.tsv" ]]; then
    awk -F '\t' 'NR==1 || $1=="route" || $1=="signature" || $1=="contains" || $1=="phase"' \
        "$out/frames.tsv" > "$out/groups.tsv"
    awk -F '\t' 'NR==1 || $1=="route"' "$out/groups.tsv"
fi
exit "$status"
