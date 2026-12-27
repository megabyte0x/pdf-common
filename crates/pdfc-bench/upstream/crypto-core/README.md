# Upstream benchmarks for `pdfc-crypto` and `pdfc-core`

Four small programs, each its own Cargo package (not workspace members), plus
two scripts. Results and what they mean are in
[`docs/benchmarks/UPSTREAM.md`](../../../../docs/benchmarks/UPSTREAM.md).

| Directory / script | What it measures |
| --- | --- |
| `speed/` + `run-openssl-speed.sh` | `pdfc-crypto` timed the way OpenSSL's own `openssl speed -evp` times OpenSSL, side by side |
| `qpdf-cli/` + `run-qpdf-perf.sh` | `pdfc-core` and qpdf timed the way qpdf's own `performance_check` script times qpdf (whole process, mean of N runs) |
| `floors/` | In-process, interleaved timing of the `crypto` bench rows against OpenSSL, plus inline-assembly floors (the fastest the instructions can go) |
| `loadfloor/` | The heap allocations of one `pdfc-core` load replayed on their own, next to the real load and qpdf's load |

All commands assume the pinned reference libraries in `/opt/refs` (OpenSSL
3.5.10, qpdf 12.4.3) and an x86-64 Linux machine. Paths are relative to this
directory.

## 1. OpenSSL's benchmark: `openssl speed`

`openssl speed -evp <alg> -bytes N -seconds S` repeats one operation on one
N-byte buffer for S seconds and reports bytes per second of **CPU time**
(apps/speed.c). `speed/` does the same with `pdfc-crypto`: a digest per call
for MD5/SHA-256/SHA-512, and for AES-256-CBC decryption one expanded key and
one output buffer reused across calls, as `EVP_DecryptUpdate` does on a context
that was set up once. It prints the same `+F:` line as `openssl speed -mr`.

```sh
(cd speed && cargo build --release)
./run-openssl-speed.sh 2 3     # 2 s per run, best of 3 interleaved runs per size
```

The script runs, for each algorithm and each size (16, 64, 256, 1024, 8192,
16384 bytes, which are `openssl speed`'s defaults, plus 1 MiB and 4 MiB, the
sizes of the `crypto` bench rows):

```sh
/opt/refs/bin/openssl speed -mr -evp md5|sha256|sha512 -bytes N -seconds 2
/opt/refs/bin/openssl speed -mr -evp aes-256-cbc -decrypt -bytes N -seconds 2
speed/target/release/pdfc-crypto-speed md5|sha256|sha512|aes-256-cbc-decrypt N 2
```

## 2. qpdf's benchmark: `performance_check`

qpdf 12.4.3 ships `performance_check`, a Perl script that runs the `qpdf`
executable on every PDF in a directory and reports the mean wall time of 20
runs after one warm-up run. Its default corpus (the
`qpdf/performance-test-files` repository) is not one of the fixtures this
repository's docs name, so it was not downloaded; the inputs here are the four
files of the `pdf` bench's `load/*` rows:

```sh
cargo run --release -p pdfc-bench --example pdf_fixtures -- /tmp/pdf-fixtures
```

`qpdf-cli/` is a `qpdf`-shaped command line over `pdfc-core` (`--show-npages
in.pdf`, and `in.pdf out.pdf`), so the same method applies to both programs.
`run-qpdf-perf.sh` reproduces `performance_check`'s timing (one warm-up, then
the mean of N runs of the whole process) but alternates the two programs run by
run, and times two commands:

* **load**: `qpdf --show-npages in.pdf` vs `pdfc-core-qpdf-cli --show-npages in.pdf`;
* **copy**: `qpdf in.pdf out.pdf` vs `pdfc-core-qpdf-cli in.pdf out.pdf`, which is
  `performance_check`'s "no arguments" test.

```sh
(cd qpdf-cli && cargo build --release)
./run-qpdf-perf.sh /tmp/pdf-fixtures 30
```

`qpdf-cli` also answers `--help=all` and `--empty <out>`, so qpdf's own script
accepts it too:

```sh
perl /path/to/qpdf-12.4.3/performance_check --executable qpdf-cli/target/release/pdfc-core-qpdf-cli \
  --dir /tmp/pdf-fixtures --test 'no arguments'
perl /path/to/qpdf-12.4.3/performance_check --executable /opt/refs/bin/qpdf \
  --dir /tmp/pdf-fixtures --test 'no arguments'
```

Two cautions when reading these numbers. Whole-process times are mostly
process start-up (qpdf loads `libqpdf.so` and the C++ runtime) and file
reading, not the load itself. And "copy" is not the same work on both sides:
by default qpdf compresses streams that were stored uncompressed (the 6 MiB
image), which `pdfc-core`'s `save` does not.

## 3. Floors and interleaved rows (research tools)

```sh
(cd floors && cargo build --release)
LD_LIBRARY_PATH=/opt/refs/lib floors/target/release/pdfc-crypto-floors 60 md5,sha256,sha512,s512,aes

(cd loadfloor && PKG_CONFIG_PATH=/opt/refs/lib/pkgconfig cargo build --release)
for f in text-40p text-40p-objstm text-400p; do
  LD_LIBRARY_PATH=/opt/refs/lib loadfloor/target/release/pdfc-core-loadfloor /tmp/pdf-fixtures $f 60
done
```

`floors` alternates every row call by call (ours, OpenSSL, floor, ...) and
prints the minimum and median microseconds per call. The floors are
inline-assembly loops that keep only the instructions a row cannot avoid:

* `md5/floor-avx512`: 64 steps per block of `VPTERNLOGD`, `VPADDD`, `VPROLD`,
  `VPADDD` (four one-cycle operations on the chain); `md5/floor-gpr`: the same
  chain with general-purpose instructions as OpenSSL's `md5-x86_64` uses them
  (five operations in rounds 1 and 4, four in rounds 2 and 3).
* `sha256/floor-rnds2`: the 32 dependent `SHA256RNDS2` of each block and
  nothing else; `sha256/floor-full`: plus loads, byte swaps, message schedule
  and constant adds.
* `s512/floor-rounds`: SHA-512's 80 rounds per block with `RORX`, arranged as
  in OpenSSL's AVX2/BMI2 code, with the message schedule left out;
  `s512/floor-rounds-fast`: the same rounds rearranged for the shortest
  dependency chains.
* `aes/floor-zmm`, `aes/floor-ymm`: AES-256 decryption of 1 MiB with `VAESDEC`
  on 512-bit and 256-bit registers, loads and stores included, CBC XOR left out.

`loadfloor` records every `malloc`/`realloc`/`free` of one load and drop of the
document, replays exactly those calls (same sizes, same order), and times the
replay interleaved with the real load and with qpdf's load.
