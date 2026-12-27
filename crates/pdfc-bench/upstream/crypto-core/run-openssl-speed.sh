#!/bin/sh
# Interleaves `openssl speed -evp` (OpenSSL's own benchmark) with the
# pdfc-crypto mirror in ./speed, per algorithm and buffer size, and prints
# MB/s (10^6 bytes per CPU second) for both and the ratio. See README.md.
#
# Usage: run-openssl-speed.sh [seconds-per-run] [rounds]
set -eu
SECONDS_PER_RUN=${1:-2}
ROUNDS=${2:-3}
OPENSSL=${OPENSSL:-/opt/refs/bin/openssl}
HERE=$(cd "$(dirname "$0")" && pwd)
OURS=${OURS:-$HERE/speed/target/release/pdfc-crypto-speed}
SIZES="16 64 256 1024 8192 16384 1048576 4194304"

rate() { sed -n 's/^+F:[0-9]*:[^:]*:\([0-9.]*\)$/\1/p'; }

printf '%-20s %9s %12s %12s %7s\n' algorithm bytes "openssl MB/s" "ours MB/s" ratio
for alg in md5 sha256 sha512 aes-256-cbc-decrypt; do
  for n in $SIZES; do
    best_ref=0; best_ours=0
    i=0
    while [ "$i" -lt "$ROUNDS" ]; do
      if [ "$alg" = aes-256-cbc-decrypt ]; then
        r=$("$OPENSSL" speed -mr -evp aes-256-cbc -decrypt -bytes "$n" -seconds "$SECONDS_PER_RUN" 2>/dev/null | rate)
      else
        r=$("$OPENSSL" speed -mr -evp "$alg" -bytes "$n" -seconds "$SECONDS_PER_RUN" 2>/dev/null | rate)
      fi
      o=$("$OURS" "$alg" "$n" "$SECONDS_PER_RUN" | rate)
      best_ref=$(echo "$r $best_ref" | awk '{print ($1 > $2) ? $1 : $2}')
      best_ours=$(echo "$o $best_ours" | awk '{print ($1 > $2) ? $1 : $2}')
      i=$((i + 1))
    done
    echo "$alg $n $best_ref $best_ours" | awk '{printf "%-20s %9d %12.0f %12.0f %6.2fx\n", $1, $2, $3/1e6, $4/1e6, $4/$3}'
  done
done
