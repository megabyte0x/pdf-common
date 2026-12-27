#!/bin/bash
# Tesseract's own recognition benchmark (benchmark/lstm/README.md in the
# Tesseract 5.5.5 source, "Recognition time"): 36 pages, 12 times each of
# phototest.tif, eurotext.tif and 8087_054.3B.tif from the tesseract-ocr/test
# repository, recognized by one `tesseract pages.txt out --tessdata-dir
# MODELS -l eng --oem 1` process. Here the same list also goes through
# pdfc-ocr (as PGM, which it reads; it has no TIFF decoder), alternating
# runs, and the text of each image is compared with the ground truth.
#
# Usage: run.sh <test-images-dir> <tessdata-dir> <work-dir> [rounds]
# Needs: tesseract on PATH, python3 with Pillow (TIFF -> PGM), cargo.
set -euo pipefail
images=$1 models=$2 work=$3 rounds=${4:-5}
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$work"
check() { echo "$2  $1" | sha256sum -c --quiet - || { echo "checksum mismatch: $1" >&2; exit 1; }; }
check "$images/phototest.tif" d2241a1eb6d6cd2eb6544b8e228c2862c852b7467d16ed636caa32179b780692
check "$images/eurotext.tif" 7b9bd14aba7d5e30df686fbb6f71782a97f48f81b32dc201a1b75afe6de747d6
check "$images/8087_054.3B.tif" dab6db0f4c32296f313c7f1e7e139b13d7c69be65c64d6016f85ea67ebca9102
check "$models/eng.traineddata" 7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2

names="phototest eurotext 8087_054.3B"
for n in $names; do
  python3 -I -c 'import sys; from PIL import Image; Image.open(sys.argv[1]).convert("L").save(sys.argv[2])' \
    "$images/$n.tif" "$work/$n.pgm"
done
: > "$work/pages-tif.txt"; : > "$work/pages-pgm.txt"
for _ in $(seq 12); do
  for n in $names; do
    echo "$images/$n.tif" >> "$work/pages-tif.txt"
    echo "$work/$n.pgm" >> "$work/pages-pgm.txt"
  done
done

export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$work/target}
(cd "$here" && cargo build --release --locked --quiet)
ours=$CARGO_TARGET_DIR/release/pdfc-ocr-upstream-bench
export OMP_THREAD_LIMIT=1

seconds() { local s; s=$(date +%s.%N); "$@" > /dev/null 2>&1; echo "$(date +%s.%N) - $s" | bc; }
for r in $(seq "$rounds"); do
  t1=$(seconds tesseract "$work/pages-tif.txt" "$work/tess-tif" --tessdata-dir "$models" -l eng --oem 1)
  t2=$(seconds tesseract "$work/pages-pgm.txt" "$work/tess-pgm" --tessdata-dir "$models" -l eng --oem 1)
  t3=$("$ours" run "$models/eng.traineddata" "$work/pages-pgm.txt" "$work/ours" | awk '{print $4}')
  echo "round $r: tesseract-tif $t1 s, tesseract-pgm $t2 s, pdfc-ocr-pgm $t3 s ($(uptime | sed 's/.*load/load/'))"
done

echo "accuracy (character error rate, lower is better):"
for i in 0 1 2; do
  n=$(echo $names | cut -d' ' -f$((i + 1)))
  tesseract "$images/$n.tif" "$work/tess-$n" --tessdata-dir "$models" -l eng --oem 1 > /dev/null 2>&1
  tesseract "$work/$n.pgm" "$work/tess-pgm-$n" --tessdata-dir "$models" -l eng --oem 1 > /dev/null 2>&1
  if [ -f "$images/$n.txt" ]; then
    echo "  $n vs truth: tesseract(tif) $("$ours" cer "$work/tess-$n.txt" "$images/$n.txt")," \
      "tesseract(pgm) $("$ours" cer "$work/tess-pgm-$n.txt" "$images/$n.txt")," \
      "pdfc-ocr $("$ours" cer "$work/ours/$i.txt" "$images/$n.txt")"
  else
    echo "  $n (no ground truth) pdfc-ocr vs tesseract(tif): $("$ours" cer "$work/ours/$i.txt" "$work/tess-$n.txt")"
  fi
done
