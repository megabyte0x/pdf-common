#!/usr/bin/env bash
# Runs encoding_bench (encoding_rs's benchmark suite, by its author) with
# pdfc-encoding twins of its one-shot decode and encode benchmarks.
# Usage: run.sh [WORKDIR]   (default: /tmp/encoding-upstream)
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../../../.." && pwd)
WORK=${1:-/tmp/encoding-upstream}
COMMIT=b57962bd56dafd6c9ccce98205c457d6aab6c217
TOOLCHAIN=${TOOLCHAIN:-1.100.1}

mkdir -p "$WORK"
cd "$WORK"
if [ ! -d encoding_bench ]; then
    git clone https://github.com/hsivonen/encoding_bench.git
fi
cd encoding_bench
git checkout -q -- . && git checkout -q "$COMMIT"
python3 "$HERE/patch_manifest.py" "$REPO"
cp "$HERE/pdfc_benches.rs" src/pdfc_benches.rs
printf '\n#[cfg(feature = "pdfc")]\nmod pdfc_benches;\n' >> src/lib.rs
cp "$REPO/Cargo.lock" Cargo.lock

export CARGO_TARGET_DIR="$WORK/target"
# encoding_bench uses the unstable libtest bencher (#![feature(test)]).
RUSTC_BOOTSTRAP=1 cargo "+$TOOLCHAIN" bench --offline --features self,pdfc -- \
    decode_to_string encode_to_vec | tee "$WORK/results.txt"
python3 "$HERE/summarize.py" "$WORK/results.txt"
