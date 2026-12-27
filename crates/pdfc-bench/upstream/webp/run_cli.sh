#!/bin/sh
# libwebp's own tools against the matching pdfc-webp harnesses, run as
# separate processes, alternating, RUNS times per input.
#   LIBWEBP_EXAMPLES  directory holding upstream's dwebp and cwebp
#   BIN               directory holding pdfc_dwebp and pdfc_cwebp
#   RUNS              repetitions (default 30)
# Arguments: the .webp files to decode, then "--", then the .ppm files to
# encode. Prints one TSV line per run and tool.
set -eu
RUNS=${RUNS:-30}
U=${LIBWEBP_EXAMPLES:?}
B=${BIN:?}
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
printf 'task\tfile\ttool\trun\tseconds\tbytes\n'
mode=decode
for f in "$@"; do
  if [ "$f" = "--" ]; then mode=encode; continue; fi
  name=$(basename "$f")
  i=1
  while [ "$i" -le "$RUNS" ]; do
    if [ "$mode" = decode ]; then
      for mt in "" "-mt"; do
        t=$("$U/dwebp" "$f" -v $mt -ppm -o "$TMP/out.ppm" 2>&1 | sed -n 's/^Time to decode picture: \(.*\)s$/\1/p')
        printf 'decode%s\t%s\tdwebp\t%s\t%s\t\n' "$mt" "$name" "$i" "$t"
        t=$("$B/pdfc_dwebp" "$f" -v $mt | sed -n 's/^Time to decode picture: \(.*\)s$/\1/p')
        printf 'decode%s\t%s\tpdfc_dwebp\t%s\t%s\t\n' "$mt" "$name" "$i" "$t"
      done
    else
      for q in "-q 75" "-lossless"; do
        t=$("$U/cwebp" "$f" -v $q -o "$TMP/ref.webp" 2>&1 | sed -n 's/^Time to encode picture: \(.*\)s$/\1/p')
        printf 'encode%s\t%s\tcwebp\t%s\t%s\t%s\n' "$q" "$name" "$i" "$t" "$(wc -c < "$TMP/ref.webp")"
        t=$("$B/pdfc_cwebp" "$f" -v $q -o "$TMP/ours.webp" | sed -n 's/^Time to encode picture: \(.*\)s$/\1/p')
        printf 'encode%s\t%s\tpdfc_cwebp\t%s\t%s\t%s\n' "$q" "$name" "$i" "$t" "$(wc -c < "$TMP/ours.webp")"
      done
    fi
    i=$((i + 1))
  done
done
