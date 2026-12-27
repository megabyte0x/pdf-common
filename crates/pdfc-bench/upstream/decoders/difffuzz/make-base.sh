#!/bin/sh
# Extract the decoder crates as they were before PRs #31-#33 into ./base,
# renamed so they can sit next to the current crates.
set -e
cd "$(dirname "$0")"
COMMIT=${1:-6e70725}
REPO=$(git rev-parse --show-toplevel)
rm -rf base
for c in ccitt jbig2 jpx; do
  mkdir -p base/pdfc-$c-base
  git -C "$REPO" archive "$COMMIT" crates/pdfc-$c | tar -x -C base/pdfc-$c-base --strip-components=2
  printf '[package]\nname = "pdfc-%s-base"\nversion = "0.0.0"\nedition = "2024"\npublish = false\n\n[lib]\nname = "pdfc_%s_base"\n' $c $c > base/pdfc-$c-base/Cargo.toml
done
printf '\n[dependencies]\npdfc-ccitt = { package = "pdfc-ccitt-base", path = "../pdfc-ccitt-base" }\n' >> base/pdfc-jbig2-base/Cargo.toml
