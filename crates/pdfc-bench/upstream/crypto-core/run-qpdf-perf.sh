#!/bin/sh
# Times qpdf 12.4.4 and pdfc-core the way qpdf's own `performance_check`
# script does: wall time of the whole process, one discarded warm-up run,
# then the mean of N runs, per input file. Two commands:
#   load : `qpdf --show-npages in.pdf`  vs  `pdfc-core-qpdf-cli --show-npages in.pdf`
#   copy : `qpdf in.pdf out.pdf`        vs  `pdfc-core-qpdf-cli in.pdf out.pdf`
#          (performance_check's "no arguments" test)
# The two programs alternate run by run, so both see the same machine load.
#
# Usage: run-qpdf-perf.sh <dir-with-pdfs> [iterations]
set -eu
DIR=$1
N=${2:-50}
QPDF=${QPDF:-/opt/refs/bin/qpdf}
HERE=$(cd "$(dirname "$0")" && pwd)
OURS=${OURS:-$HERE/qpdf-cli/target/release/pdfc-core-qpdf-cli}
OUT=$(mktemp -d)
trap 'rm -rf "$OUT"' EXIT

# pair N name test cmd-a... -- cmd-b...: one warm-up run of each, then N
# alternating runs; prints the mean wall time of each and the ratio a/b.
pair() {
  perl -MTime::HiRes=time -e '
    my ($n, $name, $test) = splice(@ARGV, 0, 3);
    my $i = 0; $i++ while $ARGV[$i] ne "--";
    my @a = @ARGV[0 .. $i - 1]; my @b = @ARGV[$i + 1 .. $#ARGV];
    open(STDOUT, ">", "/dev/null");
    for my $c (\@a, \@b) { system(@$c) == 0 or die "failed: @$c\n"; }
    my ($ta, $tb) = (0, 0);
    for (1 .. $n) {
      my $t = time; system(@a) == 0 or die "failed: @a\n"; $ta += time - $t;
      $t = time; system(@b) == 0 or die "failed: @b\n"; $tb += time - $t;
    }
    printf STDERR "%-22s %-5s %12.3f %12.3f %6.2fx\n", $name, $test, $ta / $n * 1e3, $tb / $n * 1e3, $ta / $tb;
  ' "$@"
}

printf '%-22s %-5s %12s %12s %7s\n' file test "qpdf ms" "ours ms" ratio
for f in "$DIR"/*.pdf; do
  name=$(basename "$f")
  pair "$N" "$name" load "$QPDF" --show-npages "$f" -- "$OURS" --show-npages "$f" 2>&1
  pair "$N" "$name" copy "$QPDF" "$f" "$OUT/q.pdf" -- "$OURS" "$f" "$OUT/o.pdf" 2>&1
done
