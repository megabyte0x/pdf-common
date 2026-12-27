# pdfc-png against the png crate's own decoder benchmark

The `png` crate (image-rs/image-png, the decoder Chromium uses for PNG) ships
a decoder benchmark, `benches/decoder.rs`, with a corpus of 15 real images in
`tests/benches/` (Kodak photos, a digital painting, a scanned newspaper page,
screenshots, palette images, icons) plus generated store-only images. The
pinned version is 0.18.1, which is commit `2a3f980` of the repository (the
crate's `.cargo_vcs_info.json`; the repository has no `v0.18.1` tag).

Upstream's method, per file: create a `Reader` with
`Transformations::EXPAND` (what the `image` crate uses), then `next_frame`
into a buffer allocated once, timed by criterion.

`pdfc-png-upstream` (this directory) runs the same files with the same work
through both decoders, alternating them call by call, and prints the minimum
and median of each and the ratio `png / pdfc-png`.

- EXPAND turns palette images into RGB (RGBA with `tRNS`) and low bit depths
  into 8 bits. pdfc-png is asked for the output with the same bytes: its
  native layout where EXPAND changes nothing (every non-palette file here),
  `OutputFormat::Rgb8` for the three palette files. Every file is checked
  byte for byte before it is timed.
- pdfc-png returns a new pixel buffer per call, so its time includes
  allocating (and, once the allocator reuses memory, zero-filling) the
  output; png writes into the buffer it was given outside the timed loop.
  On the 16 MB store-only images this is a large part of the difference.
- Not replayed: the three 12288 x 12288 (576 MB) generated images, which this
  shared machine cannot hold several copies of, and `row-by-row`, which times
  png's `read_row` API (pdfc-png has no row-at-a-time API).

## Inputs

```sh
mkdir -p /tmp/up-png && cd /tmp/up-png
git clone https://github.com/image-rs/image-png
git -C image-png checkout 2a3f980245e3ae38b82ade96533e7b450e8477bb
diff -r image-png/src ~/.cargo/registry/src/*/png-0.18.1/src   # no output: same source as the crate
```

## Commands

```sh
# Upstream's own benchmark, for the png side. The repository has no
# Cargo.lock at that commit; pin png's dependencies to the versions in
# pdf-common's Cargo.lock so that png is the same build as in pdfc-bench.
cd /tmp/up-png/image-png
cargo generate-lockfile
cargo update -p fdeflate --precise 0.3.7
cargo update -p crc32fast --precise 1.5.6
cargo update -p miniz_oxide --precise 0.8.9
cargo bench --locked --bench decoder

# The replay through both decoders (its own workspace).
cd crates/pdfc-bench/upstream/png
cargo build --release
target/release/pdfc-png-upstream /tmp/up-png/image-png/tests/benches 30
```

Upstream's benchmark builds with Cargo's default bench profile (no LTO);
this harness uses pdf-common's release profile (LTO, one codegen unit) for
both decoders. The png times the two report agree within a few per cent
(results in `docs/benchmarks/UPSTREAM.md`).
