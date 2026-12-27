# Upstream benchmark: pdfc-webp against libwebp's own tools

libwebp has no benchmark suite. Its official timing is what its command-line
tools print with `-v`: `dwebp` ("Time to decode picture") and `cwebp` ("Time to
encode picture"), in milliseconds, for one image per process. Its official test
images are the `libwebp-test-data` repository. This directory holds harnesses
that measure pdfc-webp the same way on the same inputs.

| Harness | Mirrors | What it does |
| --- | --- | --- |
| `pdfc_dwebp` | `dwebp in.webp -v [-mt] -ppm` | Loads the file, times one decode to RGB (`-pam`: RGBA), prints the same line. `-mt` lets pdfc-webp use its helper thread, as `-mt` does for libwebp. |
| `pdfc_cwebp` | `cwebp in.ppm -v -q 75` / `-lossless` | Loads a binary PPM, times one encode, prints the same line and the output size. |
| `pdfc_corpus` | (no upstream tool) | Decodes every file of a directory with both libraries in one process, checks the pixels are identical, and times them interleaved. |

## Versions

- Reference: libwebp **1.3.1**, the sources vendored by `libwebp-sys` 0.9.6,
  which the bench rows link through `webp` 0.3.1. The tools are built from that
  same source tree with upstream's `makefile.unix` (gcc, `-O3`, SSE2; no
  SSE4.1 or AVX2, as in the bench build).
- Corpus: `https://github.com/webmproject/libwebp-test-data` (the GitHub
  mirror of `chromium.googlesource.com/webm/libwebp-test-data`) at commit
  `06ddd96`, 131 files.

## Commands

```sh
# 1. libwebp's tools, from the vendored 1.3.1 sources (copied out of the
#    cargo registry; no PNG/JPEG/TIFF support needed for PPM in and out).
cp -r ~/.cargo/registry/src/*/libwebp-sys-0.9.6/vendor /tmp/libwebp-1.3.1
make -C /tmp/libwebp-1.3.1 -f makefile.unix -j2 \
  EXTRA_FLAGS="-DWEBP_USE_THREAD -fvisibility=hidden" DWEBP_LIBS= CWEBP_LIBS= \
  examples/dwebp examples/cwebp

# 2. The harnesses (their own workspace; release profile as the bench).
cargo build --release --manifest-path crates/pdfc-bench/upstream/webp/Cargo.toml

# 3. The corpus.
git clone https://github.com/webmproject/libwebp-test-data /tmp/libwebp-test-data
git -C /tmp/libwebp-test-data checkout 06ddd96

# 4. The bench's own inputs, as files (SHA-256 below).
crates/pdfc-bench/upstream/webp/target/release/pdfc_bench_inputs inputs
cd inputs

# 5. Command-line tools, alternating, 30 runs each: the bench inputs and the
#    corpus files of a megapixel or more.
LIBWEBP_EXAMPLES=/tmp/libwebp-1.3.1/examples \
BIN=../crates/pdfc-bench/upstream/webp/target/release RUNS=30 \
  ../crates/pdfc-bench/upstream/webp/run_cli.sh \
  lossy-photo.webp lossy-screen.webp lossless-photo.webp lossless-screen.webp \
  /tmp/libwebp-test-data/bryce.webp \
  /tmp/libwebp-test-data/lossless_big_random_alpha.webp \
  -- photo.ppm screen.ppm > cli.tsv
python3 ../crates/pdfc-bench/upstream/webp/summarize_cli.py cli.tsv
cd ..

# 6. The whole corpus in one process: one thread, then automatic threads.
crates/pdfc-bench/upstream/webp/target/release/pdfc_corpus /tmp/libwebp-test-data 1 > corpus-1.tsv
crates/pdfc-bench/upstream/webp/target/release/pdfc_corpus /tmp/libwebp-test-data 0 > corpus-0.tsv
python3 crates/pdfc-bench/upstream/webp/summarize_corpus.py corpus-1.tsv
```

`dwebp` and `pdfc_dwebp` time one decode in a fresh process, so the numbers
include cold caches and first-touch page faults on the output; they are larger
than the warm, in-loop numbers of the bench rows. Both tools print whole
milliseconds; the summaries use the median and mean of the runs.

SHA-256 of the files `pdfc_bench_inputs` writes (libwebp 1.3.1, x86-64):

```
601547cb234943a90b89f6bff3a708b201f2e4a2e5903daac0ff18f23a088f18  photo.ppm
4e29d72e0d66d931151760e0b9d8cde9243f8463dad2172a67ff8834af56136e  screen.ppm
3686db9af3d866861af3da3dc0152be521c85b5bf2cacbba0891ba23f408d20b  lossy-photo.webp
88bcbb6e06e4cee0577868e89ba9ab7c09118a3a446339a0d8e56cdcb6e2ebcb  lossy-screen.webp
af7211fcbdff186216eb896ae3a4daa5fa85923cb141fdda9c391d0702be5a1d  lossless-photo.webp
8f995a09ce982ea0a532afe9ba33a4d262d4e5fe5059285526e87319be98f604  lossless-screen.webp
```

Results are in `docs/benchmarks/UPSTREAM.md`.
