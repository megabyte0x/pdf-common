#!/bin/sh
# Runs libjpeg-turbo's tjbench and pdfc-tjbench alternately on the same
# inputs. Usage: run.sh <libjpeg-turbo source dir> <bench input dir> [rounds]
#   <bench input dir> holds letter.ppm (the jpeg bench's 1700x2200 page) and
#   the jpeg_decode bench's files: baseline-420.jpg, gray.jpg,
#   progressive-420.jpg (see README.md).
# tjbench must be the 3.2.2 build on PATH; LD_LIBRARY_PATH must find its
# libturbojpeg. Each run: 1 s warm-up, 3 s timed, one thread.
set -eu
SRC=$1
IN=$2
ROUNDS=${3:-3}
OURS=${PDFC_TJBENCH:-$(dirname "$0")/target/release/pdfc-tjbench}
T=$SRC/testimages
W="-warmup 1 -benchtime 3"
pair() { # $1 = tjbench args, $2 = pdfc-tjbench args
  i=0
  while [ $i -lt "$ROUNDS" ]; do
    echo "## tjbench $1"
    # shellcheck disable=SC2086
    tjbench $1 $W -quiet -nowrite | tail -n +4
    echo "## pdfc-tjbench $2"
    # shellcheck disable=SC2086
    "$OURS" $2 $W | tail -n +2
    i=$((i + 1))
  done
}
# libjpeg-turbo's own test images, its default compress-then-decompress test
# at quality 95 (tjbench tests 4:2:0, 4:2:2 and 4:4:4 for colour input).
for img in vgl_5674_0098.png vgl_6434_0018a.bmp vgl_6548_0026a.bmp testorig.ppm; do
  pair "$T/$img 95 -pixelformat rgb" "$T/$img 95"
done
# The jpeg bench's page: baseline and progressive, optimized tables, 4:4:4.
for q in 65 85 97; do
  pair "$IN/letter.ppm $q -pixelformat rgb -subsamp 444 -optimize -componly" "$IN/letter.ppm $q -subsamp 444 -optimize -componly"
done
for q in 65 85; do
  pair "$IN/letter.ppm $q -pixelformat rgb -subsamp 444 -progressive -componly" "$IN/letter.ppm $q -subsamp 444 -progressive -componly"
done
# The jpeg_decode bench's files, decompress only.
pair "$IN/gray.jpg -pixelformat gray" "$IN/gray.jpg"
pair "$IN/baseline-420.jpg -pixelformat rgb" "$IN/baseline-420.jpg"
pair "$IN/progressive-420.jpg -pixelformat rgb" "$IN/progressive-420.jpg"
pair "$IN/baseline-420.jpg -pixelformat rgb -scale 1/8" "$IN/baseline-420.jpg -scale 1/8"
# pdfc-jpeg's default for large images: one thread per core (tjbench has
# no threads; its rows above are the comparison).
for f in gray.jpg baseline-420.jpg progressive-420.jpg; do
  i=0
  while [ $i -lt "$ROUNDS" ]; do
    echo "## pdfc-tjbench $IN/$f -threads 0"
    # shellcheck disable=SC2086
    "$OURS" "$IN/$f" -threads 0 $W | tail -n +2
    i=$((i + 1))
  done
done
