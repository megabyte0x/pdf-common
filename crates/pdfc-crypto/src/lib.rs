//! Hash functions and ciphers for PDF security handlers and file
//! fingerprints, written from the public specifications with no
//! dependencies beyond `std`.
//!
//! # Scope
//!
//! This crate provides what `pdfc-core` needs to read and write documents
//! protected by the PDF standard security handler, what the application
//! needs to fingerprint files, and what checking a PDF signature needs:
//!
//! | Module   | Algorithms                | Specification        | Used for                                   |
//! |----------|---------------------------|----------------------|--------------------------------------------|
//! | [`md5`]  | MD5                       | RFC 1321             | Security handler revisions 2–4, fingerprints |
//! | [`sha2`] | SHA-256, SHA-384, SHA-512 | FIPS 180-4           | Security handler revision 6 (PDF 2.0)      |
//! | [`rc4`]  | RC4                       | de facto standard    | Security handler revisions 2–4             |
//! | [`aes`]  | AES-128/192/256, CBC, ECB | FIPS 197, SP 800-38A | `/AESV2`, `/AESV3`, revision 6 key checks  |
//! | [`random`] | SHA-256 hash DRBG       | after SP 800-90A     | Salts, IVs and file keys when encrypting   |
//! | [`sha1`] | SHA-1                     | FIPS 180-4           | Checking old signatures and certificates   |
//! | [`sha3`] | SHA3-256/384/512, SHAKE128/256 | FIPS 202        | Signatures (ISO/TS 32001), Ed448           |
//! | [`hash`] | One type for every hash, HMAC, HKDF | RFC 2104, RFC 5869 | Signature checking, integrity checks (ISO/TS 32004) |
//! | [`rsa`]  | RSA signature **verification**: PKCS #1 v1.5 and PSS | RFC 8017 | Signatures and certificates |
//! | [`ec`]   | ECDSA **verification** on P-256, P-384, P-521 and the Brainpool r1 curves | FIPS 186-5, RFC 5639 | Signatures (ISO/TS 32002) and certificates |
//! | [`eddsa`] | Ed25519 and Ed448 **verification** | RFC 8032    | Signatures (ISO/TS 32002)                  |
//!
//! It replaces the `md-5`, `sha2`, `aes`, `cbc` and `ecb` crates (pulled in
//! by `lopdf` for encryption) and the JavaScript `spark-md5` package used
//! by the "fingerprint PDF" tool.
//!
//! It is **not** a general-purpose cryptography library. MD5, RC4 and
//! SHA-1 are broken and exist only because PDF requires them; there is no
//! authenticated encryption. The public-key modules **check** signatures
//! and never make one: there is no private-key code, so a signature is
//! made by a signer the caller supplies. The [`random`] generator is only
//! as good as its seed (see its documentation).
//!
//! # Security notes
//!
//! * **AES is constant time.** On x86-64 with AES-NI and ARM with AES it uses the
//!   AES instructions, which are constant time by design. Elsewhere it is
//!   bit-sliced: the S-box is computed as a Boolean circuit and the other
//!   layers are shifts, rotations and XORs, so nothing is looked up in a
//!   table by secret index and no branch depends on secret data. Neither
//!   leaks keys through cache timing the way table-based ("T-table") AES
//!   does.
//! * **RC4 is not constant time.** Its state table is indexed by secret
//!   values by design. Use it only to read and write legacy documents.
//! * **MD5, SHA-1, SHA-2 and SHA-3** have no secret-dependent branches or
//!   lookups.
//! * **Signature checking is not constant time, on purpose.** It works on
//!   public keys, public signatures and public digests only, so its
//!   big-number arithmetic takes shortcuts that depend on the values. Do
//!   not build private-key operations on the internals.
//! * **Signature checking is strict.** Encodings that are not canonical
//!   (a DER signature with padding, an Ed25519 `S` at or above the group
//!   order, a point off the curve, an RSA signature of the wrong length)
//!   are rejected. The checks run against the Wycheproof test vectors.
//!   RSA keys must have 1024 to 8192 bits; whether a 1024-bit key or a
//!   SHA-1 digest is still *acceptable* is the caller's policy
//!   ([`hash::HashAlgorithm::is_broken`]).
//! * **Comparisons**: use [`constant_time_eq`] to compare a computed
//!   password hash with the value stored in the document.
//! * **PKCS#7 padding** is validated without data-dependent branches, so
//!   [`aes::cbc_decrypt_pkcs7`] does not act as a timing padding oracle.
//! * **Zeroization is best effort.** AES and RC4 key state and the hashers'
//!   chaining state are overwritten with zeros on drop, and the cleared
//!   memory is passed through [`std::hint::black_box`] so the optimiser
//!   cannot discard the writes. Without volatile writes, copies
//!   that the compiler placed in registers or on the stack, intermediate
//!   values, and moved-from memory cannot be cleared.
//!
//! # Performance
//!
//! A portable safe-Rust implementation of every algorithm is always
//! compiled. It runs on `wasm32` and CPUs without matching instructions.
//! On little-endian `AArch64`, runtime detection selects AES, SHA-256 and
//! SHA-512 instructions independently; the SHA-256 block loop is
//! hand-scheduled assembly, because the compiler's choice of which state
//! register to copy each round costs a tenth of the throughput. The
//! portable MD5 code pins the order of its additions with an empty
//! assembly statement so the terms that do not depend on the newest word
//! stay off the serial chain.
//! On x86-64 the crate checks the CPU at run time and uses, when present:
//!
//! * AES-NI for AES, and VAES with AVX-512 for CBC and ECB decryption,
//!   which handle 32 blocks per pass in 512-bit registers;
//! * the SHA extensions for SHA-1 and SHA-256;
//! * AVX-512 for MD5 (three-input logic in one `VPTERNLOGD` and rotations
//!   in one `VPROLD`), for SHA-3 and SHAKE (five registers hold the state),
//!   and for the SHA-1 and SHA-512 message schedules, with BMI2 rotations
//!   for the SHA-512 rounds;
//! * AVX-512 IFMA (products of 52-bit integers) for checking RSA, P-256 and
//!   Ed448 signatures.
//!
//! The AVX-512 and VAES paths need Rust 1.89 or later, where those
//! intrinsics are stable; a build with an older compiler uses the AES-NI
//! and portable paths. CBC encryption is sequential by nature and runs one
//! block at a time.
//!
//! Only accelerated paths use `unsafe`. Feature detection guards calls to
//! `#[target_feature]` functions. Vector conversions use fixed-size arrays
//! with matching layouts. Each unsafe operation has a `SAFETY` comment.
//!
//! # Examples
//!
//! ```
//! use pdfc_crypto::{aes, md5, sha2, to_hex};
//!
//! assert_eq!(to_hex(&md5::digest(b"")), "d41d8cd98f00b204e9800998ecf8427e");
//! assert_eq!(sha2::sha256(b"").len(), 32);
//!
//! let key = [0x2b_u8; 16];
//! let iv = [0u8; 16];
//! let sealed = aes::cbc_encrypt_pkcs7(&key, &iv, b"stream data")?;
//! assert_eq!(aes::cbc_decrypt_pkcs7(&key, &iv, &sealed)?, b"stream data");
//! # Ok::<(), pdfc_crypto::CryptoError>(())
//! ```

pub mod aes;
mod bigint;
pub mod ec;
pub mod eddsa;
mod field;
pub mod hash;
pub mod legacy;
pub mod md5;
pub mod random;
pub mod rc4;
pub mod rsa;
pub mod sha1;
pub mod sha2;
pub mod sha3;

mod buffer;
mod error;
#[cfg(test)]
mod test_util;
mod util;
#[cfg(target_arch = "x86_64")]
mod x86;

pub use error::CryptoError;
pub use util::{constant_time_eq, to_hex};
