# pdfc-jpeg against libjpeg-turbo's own benchmark (`tjbench` 3.2.2)

`tjbench` is the benchmark that ships with libjpeg-turbo (`src/tjbench.c`).
For each test it runs the operation back to back for a warm-up period, then
for at least a set time, and reports megapixels of the full-size image per
second. It uses one thread.

`pdfc-tjbench` (this directory) does the same with pdfc-jpeg: same warm-up and
timing loop, same megapixels formula (also for scaled decodes), one thread
unless `-threads` says otherwise. `run.sh` runs the two tools one after the
other, several rounds, on the same inputs; `summarize.py` keeps the best
round of each side and prints the speedup.

Differences that remain, by design of the two libraries:

- pdfc-jpeg returns a new pixel buffer or JPEG per call; `tjbench` writes into
  buffers it allocated once.
- For a colour input, `tjbench` also tests a greyscale JPEG made from it
  (libjpeg-turbo converts inside the codec). pdfc-jpeg's encoder takes pixels
  as given, so that test is skipped.
- Without `-optimize`, both use the standard Huffman tables of T.81 Annex K.

## Inputs

- libjpeg-turbo's test images, from its source tree (`testimages/`):
  `vgl_5674_0098.png`, `vgl_6434_0018a.bmp`, `vgl_6548_0026a.bmp` (about
  120 x 96) and `testorig.ppm` (227 x 149). The tests are `tjbench`'s default:
  quality 95, 4:2:0, 4:2:2 and 4:4:4, compress then decompress.
- The pdfc-bench JPEG rows' own inputs, written by `make-inputs` (a copy of
  the generators in `crates/pdfc-bench/src/lib.rs`):

  | File | SHA-256 |
  | --- | --- |
  | `letter.ppm` (1700 x 2200, the encode rows) | `9934c0e8327947d74642ff3d336a2e9876b438f7f70b95f64abc6d110b1ce99c` |
  | `gray.jpg` (2500 x 3300) | `0d859fa0c98013d527911ad7498c8da76497bef12cbb764132850f7c3861288a` |
  | `baseline-420.jpg` (2500 x 3300) | `4669968ae785c2ec555b89462ee07a843ada03bfbd594470430f6703d7bdadc7` |
  | `progressive-420.jpg` (2500 x 3300, by jpeg-encoder 0.7.1) | `4b255f73162802f24f5a851b329c9875358f2f4cc943a70e8afa09981728db6b` |

## Commands

```sh
# libjpeg-turbo 3.2.2, built from its release tarball (tjbench is built with it)
export PATH=/opt/refs/bin:$PATH LD_LIBRARY_PATH=/opt/refs/lib
tjbench 2>&1 | head -3        # usage text of 3.2.2

cd crates/pdfc-bench/upstream/jpeg
cargo build --release          # its own workspace; std-only except jpeg-encoder for make-inputs
mkdir -p /tmp/jpeg-inputs && target/release/make-inputs /tmp/jpeg-inputs
sha256sum /tmp/jpeg-inputs/*  # compare with the table above
./run.sh /path/to/libjpeg-turbo-3.2.2 /tmp/jpeg-inputs 3 > run.txt
python3 summarize.py run.txt
```

`run.sh` uses `-warmup 1 -benchtime 3` on both sides (tjbench's defaults are
1 and 5 seconds) and three rounds, alternating the tools. Single tests:

```sh
tjbench letter.ppm 65 -pixelformat rgb -subsamp 444 -optimize -componly -quiet -nowrite
target/release/pdfc-tjbench letter.ppm 65 -subsamp 444 -optimize -componly
tjbench baseline-420.jpg -pixelformat rgb -scale 1/8 -quiet -nowrite
target/release/pdfc-tjbench baseline-420.jpg -scale 1/8
```

Results and the conditions they were taken under are in
`docs/benchmarks/UPSTREAM.md`.
