# Upstream benchmarks for the decoder crates

Each harness is its own small Cargo project (outside the workspace, with its
own `[workspace]` table) so that the reference crates stay out of the
workspace's dependency graph. Build them with any target directory.

| Harness | Reference | What it runs |
| --- | --- | --- |
| `ccitt-corpus` | fax 0.3.0 (+ hayro-ccitt 0.6.0) | Port of fax's own corpus benchmark (`benches/unified_corpus.rs`, branch `bench/unified-corpus`, commit `a3afbbc`) to the released API |
| `jpx-streams` | hayro-jpeg2000 0.6.0 | hayro's own JPX benchmark rule (`benches/src/jpx_decode_bench.rs` at `3edadef`) on hayro-jpeg2000's conformance streams |
| `jbig2-streams` | hayro-jbig2 0.5.0 | Substitute for hayro-jbig2's removed benchmark: the test streams shipped with 0.5.0, one decode per file |
| `viewer-streams` | hayro-jpeg2000 0.6.0, OpenJPEG 2.5.4, hayro-jbig2 0.5.0, jbig2dec 0.20 | `decode_image`, the lenient decoders that pdfc-view draws with, on the same streams |
| `difffuzz` | the crates themselves at `6e70725` | Differential fuzzer, current crates against main before PRs #31 to #33 |

## Inputs

```sh
mkdir -p /tmp/up-fax && cd /tmp/up-fax
git clone https://github.com/pdf-rs/fax && git -C fax checkout a3afbbc
mkdir -p /tmp/up-hayro && cd /tmp/up-hayro
git clone https://github.com/LaurenzV/hayro && git -C hayro checkout 3edadef18b22fa36c9e836306beac99282fa1ff7
```

`fax` 0.3.0 itself ships no benchmark; the corpus benchmark lives only on the
unmerged `bench/unified-corpus` branch and times fax's unreleased `unified`
API. hayro-jbig2 removed its benchmark in `24f49f5` (before 0.5.0); its inputs
(the Power JBIG-2 suite) came from a host that refuses plain clients.

## Commands

```sh
cd crates/pdfc-bench/upstream/decoders

# CCITT: 42 real Group 4 strips. Default mode alternates the decoders;
# "upstream" uses fax's rule (best of 5 samples of at least 5 ms, one
# decoder at a time).
(cd ccitt-corpus && cargo run --release -- /tmp/up-fax/fax/test-files interleaved 20)
(cd ccitt-corpus && cargo run --release -- /tmp/up-fax/fax/test-files upstream)

# JPEG 2000: upstream's rule is 10 iterations over all images, average per
# decode, hayro parsing once outside the loop and reusing its context.
(cd jpx-streams && cargo run --release -- /tmp/up-hayro/hayro/hayro-jpeg2000/tests/streams upstream 10)
(cd jpx-streams && cargo run --release -- /tmp/up-hayro/hayro/hayro-jpeg2000/tests/streams interleaved 10)

# JBIG2: every test stream that converts to one embedded page.
(cd jbig2-streams && cargo run --release -- /tmp/up-hayro/hayro/hayro-jbig2/tests/streams 10)

# The lenient decoders. OpenJPEG and jbig2dec come from REFS_DIR (default /opt/refs).
(cd viewer-streams && cargo run --release -- jpx /tmp/up-hayro/hayro/hayro-jpeg2000/tests/streams 10)
(cd viewer-streams && cargo run --release -- jbig2 /tmp/up-hayro/hayro/hayro-jbig2/tests/streams 10)

# Differential fuzzing (debug assertions and overflow checks on).
(cd difffuzz && ./make-base.sh && cargo run --release -- ccitt 300000 11 /tmp/up-fax/fax/test-files)
(cd difffuzz && cargo run --release -- jbig2 300000 12)
(cd difffuzz && cargo run --release -- jpx 100000 13)
```

Each harness checks that the decoders agree before timing anything: CCITT
rows must be identical to fax's, JBIG2 pixels identical to hayro-jbig2's,
JPEG 2000 samples identical (reversible) or within one level (irreversible)
of hayro-jpeg2000's. Streams that one side rejects are counted and skipped.

Results and their caveats are in `docs/benchmarks/UPSTREAM.md`.
