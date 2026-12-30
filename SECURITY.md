# Security

pdf-common parses untrusted files on users' devices, so every parser treats its input as hostile.

- `unsafe` is forbidden by default. The exceptions are the C interfaces in `pdfc-wasm` and `pdfc-http` and the CPU-specific code in the crates that the README lists, each with a safety comment.
- Limits on nesting depth, object counts, decompressed bytes per stream and per document, ZIP entry sizes and compression ratios, image dimensions, and xref `/Prev` chains.
- No panics on malformed input. Each parser was fuzzed with mutated inputs during development; there is no permanent fuzz harness yet.
- `pdfc-crypto` exists to read and write PDF security handlers and to fingerprint files. MD5 and RC4 are broken and present only because the PDF format requires them. AES uses CPU instructions where available and a bit-sliced fallback, with no secret-indexed table lookups.

Report issues privately to the repository owner.

## Advisories

- **0.1.0, fixed in 0.1.1.** A PDF saved with AES-256, a user password and an empty owner password could be opened with no password. Update to 0.1.1 and encrypt such files again. Details are in [CHANGELOG.md](CHANGELOG.md#security).
