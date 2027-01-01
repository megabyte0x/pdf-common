# The fastest library for a job, where the usual target is the most used one

`benches/` races each crate against the library most software uses (zlib, OpenSSL 3, encoding_rs,
libwebp as the `webp` crate bundles it). For a few jobs another library is known to be faster.
This program runs the same inputs and the same harness against those:

| Job | Rival | Version |
| --- | --- | --- |
| zlib compress, decompress, CRC-32, Adler-32 | zlib-ng, libdeflate | 2.3.3, 1.27 |
| UTF-8 check, UTF-16 to UTF-8 | simdutf | 9.6.0 |
| MD5, SHA-256, SHA-512, AES-256-CBC | OpenSSL 4, AWS-LC | 4.1.1, aws-lc-rs 1.20.0 |
| WebP | libwebp | 1.6.0, with its SSE4.1 and AVX2 code |

The first name in each pair is the *reference* in the output, the second a *context* row.
Every pair is checked to give the same answer before it is timed. Sizes of compressed output are
printed too.

```sh
# zlib-ng, libdeflate, simdutf and libwebp installed under /opt/refs, OpenSSL 4 under /opt/ossl41
cargo build --release
target/release/fast-rivals            # or --quick, or a part of a row's name
```
