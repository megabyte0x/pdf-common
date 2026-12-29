#!/bin/sh
# Downloads PDF 2.0 test files that are not part of this repository into
# target/pdf20-corpus (or the directory given as the first argument):
# the PDF Association's PDF 2.0 examples and its rendering difference cases.
# Each collection keeps its own licence; read it before redistributing.
# The test `pdf20_corpus` (crates/pdfc-ops/tests) picks the folder up.
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
dest=${1:-"$root/target/pdf20-corpus"}
mkdir -p "$dest"

fetch() {
    name=$1
    branch=$2
    if [ -d "$dest/$name" ]; then
        echo "$name: already there"
        return
    fi
    archive="$dest/$name.zip"
    curl --fail --silent --show-error --location --max-time 300 \
        --output "$archive" \
        "https://codeload.github.com/pdf-association/$name/zip/refs/heads/$branch"
    mkdir -p "$dest/$name"
    unzip -q -o "$archive" -d "$dest/$name"
    rm -f "$archive"
    echo "$name: $(find "$dest/$name" -name '*.pdf' | wc -l) PDF files"
}

fetch pdf20examples master
fetch pdf-differences main
