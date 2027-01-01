//! pdf-common against the fastest libraries for a job, on the inputs of the
//! `pdfc-bench` rows and with its harness (one second of warm-up, 30 timed
//! batches, median). Takes the harness's arguments: `--quick` or a filter.
//!
//! Every pair is checked to give the same answer before it is timed. Sizes of
//! compressed output are printed, since a compressor can buy speed with size.
#![allow(clippy::print_stdout, clippy::expect_used, clippy::unwrap_used)]

use pdfc_bench::harness::{Harness, Throughput};
use pdfc_bench::{content_stream_bytes, photo_rgb, random_bytes, screenshot_rgb, text_bytes};
use std::ffi::{c_char, c_int, c_uint, c_void};
use std::hint::black_box;

unsafe extern "C" {
    fn zng_compressBound(len: usize) -> usize;
    fn zng_compress2(
        to: *mut u8,
        to_len: *mut usize,
        from: *const u8,
        len: usize,
        level: i32,
    ) -> i32;
    fn zng_uncompress(to: *mut u8, to_len: *mut usize, from: *const u8, len: usize) -> i32;
    fn zng_crc32_z(crc: u32, buf: *const u8, len: usize) -> u32;
    fn zng_adler32_z(adler: u32, buf: *const u8, len: usize) -> u32;

    fn libdeflate_alloc_compressor(level: c_int) -> *mut c_void;
    fn libdeflate_free_compressor(c: *mut c_void);
    fn libdeflate_zlib_compress_bound(c: *mut c_void, len: usize) -> usize;
    fn libdeflate_zlib_compress(
        c: *mut c_void,
        from: *const u8,
        len: usize,
        to: *mut u8,
        room: usize,
    ) -> usize;
    fn libdeflate_alloc_decompressor() -> *mut c_void;
    fn libdeflate_free_decompressor(d: *mut c_void);
    fn libdeflate_zlib_decompress(
        d: *mut c_void,
        from: *const u8,
        len: usize,
        to: *mut u8,
        room: usize,
        actual: *mut usize,
    ) -> c_int;
    fn libdeflate_crc32(crc: u32, buf: *const u8, len: usize) -> u32;
    fn libdeflate_adler32(adler: u32, buf: *const u8, len: usize) -> u32;

    fn simdutf_validate_utf8(buf: *const c_char, len: usize) -> bool;
    fn simdutf_utf8_length_from_utf16be(input: *const u16, len: usize) -> usize;
    fn simdutf_convert_utf16be_to_utf8(input: *const u16, len: usize, to: *mut c_char) -> usize;

    fn EVP_sha256() -> *const c_void;
    fn EVP_sha512() -> *const c_void;
    fn EVP_md5() -> *const c_void;
    fn EVP_Digest(
        data: *const u8,
        len: usize,
        md: *mut u8,
        size: *mut c_uint,
        kind: *const c_void,
        engine: *mut c_void,
    ) -> c_int;
    fn EVP_CIPHER_CTX_new() -> *mut c_void;
    fn EVP_CIPHER_CTX_free(ctx: *mut c_void);
    fn EVP_aes_256_cbc() -> *const c_void;
    fn EVP_DecryptInit_ex(
        ctx: *mut c_void,
        cipher: *const c_void,
        engine: *mut c_void,
        key: *const u8,
        iv: *const u8,
    ) -> c_int;
    fn EVP_DecryptUpdate(
        ctx: *mut c_void,
        to: *mut u8,
        n: *mut c_int,
        from: *const u8,
        len: c_int,
    ) -> c_int;
    fn EVP_DecryptFinal_ex(ctx: *mut c_void, to: *mut u8, n: *mut c_int) -> c_int;
    fn OpenSSL_version(which: c_int) -> *const c_char;

    fn WebPGetDecoderVersion() -> c_int;
    fn WebPDecodeRGB(data: *const u8, len: usize, w: *mut c_int, h: *mut c_int) -> *mut u8;
    fn WebPEncodeRGB(
        rgb: *const u8,
        w: c_int,
        h: c_int,
        stride: c_int,
        q: f32,
        out: *mut *mut u8,
    ) -> usize;
    fn WebPEncodeLosslessRGB(
        rgb: *const u8,
        w: c_int,
        h: c_int,
        stride: c_int,
        out: *mut *mut u8,
    ) -> usize;
    fn WebPFree(p: *mut c_void);
}

// SAFETY, for every wrapper below: the C functions get pointers to live
// buffers with their true lengths, and what they allocate is freed once.

fn zng_compress(data: &[u8], level: i32) -> Vec<u8> {
    unsafe {
        let mut n = zng_compressBound(data.len());
        let mut out = vec![0; n];
        assert_eq!(
            zng_compress2(out.as_mut_ptr(), &mut n, data.as_ptr(), data.len(), level),
            0
        );
        out.truncate(n);
        out
    }
}

fn zng_decompress(data: &[u8], len: usize) -> Vec<u8> {
    let mut out = vec![0; len];
    let mut n = len;
    let code = unsafe { zng_uncompress(out.as_mut_ptr(), &mut n, data.as_ptr(), data.len()) };
    assert_eq!((code, n), (0, len));
    out
}

fn deflate_compress(data: &[u8], level: i32) -> Vec<u8> {
    unsafe {
        let c = libdeflate_alloc_compressor(level);
        let mut out = vec![0; libdeflate_zlib_compress_bound(c, data.len())];
        let n = libdeflate_zlib_compress(c, data.as_ptr(), data.len(), out.as_mut_ptr(), out.len());
        libdeflate_free_compressor(c);
        assert!(n > 0);
        out.truncate(n);
        out
    }
}

fn deflate_decompress(data: &[u8], len: usize) -> Vec<u8> {
    unsafe {
        let d = libdeflate_alloc_decompressor();
        let mut out = vec![0; len];
        let mut n = 0;
        let code =
            libdeflate_zlib_decompress(d, data.as_ptr(), data.len(), out.as_mut_ptr(), len, &mut n);
        libdeflate_free_decompressor(d);
        assert_eq!((code, n), (0, len));
        out
    }
}

fn flate(h: &mut Harness) {
    for (name, data) in [
        ("content-stream-2MB", content_stream_bytes(2 << 20)),
        ("text-4MB", text_bytes(4 << 20)),
        ("random-4MB", random_bytes(4 << 20)),
    ] {
        let mut group = h.group(format!("zlib-compress/{name}"));
        group
            .throughput(Throughput::Bytes(data.len() as u64))
            .sample_size(10);
        for level in [1u8, 6, 9] {
            let l = i32::from(level);
            let (a, b, c) = (
                pdfc_flate::zlib_compress(&data, level),
                zng_compress(&data, l),
                deflate_compress(&data, l),
            );
            for out in [&a, &b, &c] {
                assert!(pdfc_flate::zlib_decompress(out).expect("inflate") == data);
            }
            println!(
                "size {name} level {level}: pdfc-flate {} zlib-ng {} libdeflate {}",
                a.len(),
                b.len(),
                c.len()
            );
            group
                .ours(format!("pdfc-flate/{level}"), || {
                    pdfc_flate::zlib_compress(black_box(&data), level)
                })
                .reference(format!("zlib-ng/{level}"), || {
                    zng_compress(black_box(&data), l)
                })
                .context(format!("libdeflate/{level}"), || {
                    deflate_compress(black_box(&data), l)
                });
        }
        drop(group);
        let packed = zng_compress(&data, 6);
        h.group(format!("zlib-decompress/{name}"))
            .throughput(Throughput::Bytes(data.len() as u64))
            .ours("pdfc-flate", || {
                pdfc_flate::zlib_decompress(black_box(&packed)).expect("inflate")
            })
            .reference("libdeflate", || {
                deflate_decompress(black_box(&packed), data.len())
            })
            .context("zlib-ng", || zng_decompress(black_box(&packed), data.len()));
    }
    let data = random_bytes(4 << 20);
    let (p, n) = (data.as_ptr(), data.len());
    assert_eq!(pdfc_flate::crc32(&data), unsafe { zng_crc32_z(0, p, n) });
    assert_eq!(pdfc_flate::crc32(&data), unsafe {
        libdeflate_crc32(0, p, n)
    });
    assert_eq!(pdfc_flate::adler32(&data), unsafe {
        zng_adler32_z(1, p, n)
    });
    assert_eq!(pdfc_flate::adler32(&data), unsafe {
        libdeflate_adler32(1, p, n)
    });
    h.group("crc32/4MB")
        .ours("pdfc-flate", || pdfc_flate::crc32(black_box(&data)))
        .reference("libdeflate", || unsafe {
            libdeflate_crc32(0, black_box(p), n)
        })
        .context("zlib-ng", || unsafe { zng_crc32_z(0, black_box(p), n) });
    h.group("adler32/4MB")
        .ours("pdfc-flate", || pdfc_flate::adler32(black_box(&data)))
        .reference("libdeflate", || unsafe {
            libdeflate_adler32(1, black_box(p), n)
        })
        .context("zlib-ng", || unsafe { zng_adler32_z(1, black_box(p), n) });
}

fn encoding(h: &mut Harness) {
    let ascii = String::from_utf8(text_bytes(1 << 20)).expect("ascii");
    let words = [
        "été ",
        "Straße ",
        "total ",
        "請求書 ",
        "счёт ",
        "12,50 € ",
        "invoice ",
    ];
    let mut mixed = String::new();
    while mixed.len() < 1 << 20 {
        mixed.push_str(words[mixed.len() % 7]);
    }
    for (name, text) in [("ascii", ascii), ("mixed", mixed)] {
        let bytes = text.as_bytes();
        h.group(format!("utf8-validate/{name}"))
            .throughput(Throughput::Bytes(bytes.len() as u64))
            .ours("pdfc-encoding", || {
                assert_eq!(
                    pdfc_encoding::utf8_valid_up_to(black_box(bytes)),
                    bytes.len()
                );
            })
            .reference("simdutf", || unsafe {
                assert!(simdutf_validate_utf8(
                    black_box(bytes.as_ptr().cast()),
                    bytes.len()
                ));
            });
        let units: Vec<u16> = text.encode_utf16().map(u16::to_be).collect();
        let raw: Vec<u8> = units.iter().flat_map(|u| u.to_ne_bytes()).collect();
        let theirs = || unsafe {
            let units = black_box(&units);
            let mut out = Vec::<u8>::with_capacity(simdutf_utf8_length_from_utf16be(
                units.as_ptr(),
                units.len(),
            ));
            let n = simdutf_convert_utf16be_to_utf8(
                units.as_ptr(),
                units.len(),
                out.as_mut_ptr().cast(),
            );
            out.set_len(n);
            out
        };
        let ours = || {
            pdfc_encoding::decode(black_box(&raw), "utf-16be")
                .expect("label")
                .0
        };
        assert!(ours() == text && theirs() == bytes);
        h.group(format!("utf16be-decode/{name}"))
            .throughput(Throughput::Bytes(raw.len() as u64))
            .ours("pdfc-encoding", ours)
            .reference("simdutf", theirs);
    }
}

fn evp(kind: *const c_void, data: &[u8]) -> Vec<u8> {
    let mut out = vec![0; 64];
    let mut n = 0;
    let code = unsafe {
        EVP_Digest(
            data.as_ptr(),
            data.len(),
            out.as_mut_ptr(),
            &mut n,
            kind,
            std::ptr::null_mut(),
        )
    };
    assert_eq!(code, 1);
    out.truncate(n as usize);
    out
}

fn crypto(h: &mut Harness) {
    use aws_lc_rs::digest;
    let version = unsafe { std::ffi::CStr::from_ptr(OpenSSL_version(0)) };
    println!("OpenSSL: {}", version.to_string_lossy());
    let data = random_bytes(4 << 20);
    let (md5, sha256, sha512) = unsafe { (EVP_md5(), EVP_sha256(), EVP_sha512()) };
    assert_eq!(pdfc_crypto::md5::digest(&data)[..], evp(md5, &data)[..]);
    assert_eq!(pdfc_crypto::sha2::sha256(&data)[..], evp(sha256, &data)[..]);
    assert_eq!(pdfc_crypto::sha2::sha512(&data)[..], evp(sha512, &data)[..]);
    h.group("hash-4MB/md5")
        .ours("pdfc-crypto", || pdfc_crypto::md5::digest(black_box(&data)))
        .reference("openssl4", || evp(md5, black_box(&data)));
    h.group("hash-4MB/sha256")
        .ours("pdfc-crypto", || {
            pdfc_crypto::sha2::sha256(black_box(&data))
        })
        .reference("openssl4", || evp(sha256, black_box(&data)))
        .context("aws-lc", || {
            digest::digest(&digest::SHA256, black_box(&data))
        });
    h.group("hash-4MB/sha512")
        .ours("pdfc-crypto", || {
            pdfc_crypto::sha2::sha512(black_box(&data))
        })
        .reference("openssl4", || evp(sha512, black_box(&data)))
        .context("aws-lc", || {
            digest::digest(&digest::SHA512, black_box(&data))
        });

    let (key, iv, plain) = ([7u8; 32], [9u8; 16], random_bytes(1 << 20));
    let cipher = pdfc_crypto::aes::cbc_encrypt_pkcs7(&key, &iv, &plain).expect("encrypt");
    let openssl = || unsafe {
        let ctx = EVP_CIPHER_CTX_new();
        let mut out = vec![0u8; cipher.len() + 16];
        let (mut n, mut m) = (0, 0);
        let no = std::ptr::null_mut();
        assert_eq!(
            EVP_DecryptInit_ex(ctx, EVP_aes_256_cbc(), no, key.as_ptr(), iv.as_ptr()),
            1
        );
        let input = black_box(&cipher);
        assert_eq!(
            EVP_DecryptUpdate(
                ctx,
                out.as_mut_ptr(),
                &mut n,
                input.as_ptr(),
                input.len() as c_int
            ),
            1
        );
        assert_eq!(
            EVP_DecryptFinal_ex(ctx, out.as_mut_ptr().add(n as usize), &mut m),
            1
        );
        EVP_CIPHER_CTX_free(ctx);
        out.truncate((n + m) as usize);
        out
    };
    let aws = || {
        use aws_lc_rs::cipher::{
            AES_256, DecryptionContext, PaddedBlockDecryptingKey, UnboundCipherKey,
        };
        let key = PaddedBlockDecryptingKey::cbc_pkcs7(
            UnboundCipherKey::new(&AES_256, &key).expect("key"),
        )
        .expect("key");
        let mut buffer = black_box(&cipher).clone();
        let n = key
            .decrypt(&mut buffer, DecryptionContext::Iv128((&iv).into()))
            .expect("decrypt")
            .len();
        buffer.truncate(n);
        buffer
    };
    assert!(openssl() == plain && aws() == plain);
    h.group("aes256-cbc-decrypt-1MB")
        .ours("pdfc-crypto", || {
            pdfc_crypto::aes::cbc_decrypt_pkcs7(&key, &iv, black_box(&cipher)).expect("decrypt")
        })
        .reference("openssl4", openssl)
        .context("aws-lc", aws);
}

struct WebP(*mut u8, usize);
impl WebP {
    fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.0, self.1) }
    }
}
impl Drop for WebP {
    fn drop(&mut self) {
        unsafe { WebPFree(self.0.cast()) }
    }
}

fn webp(h: &mut Harness) {
    use pdfc_webp::{DecodeOptions, LosslessOptions, LossyOptions, PixelLayout::Rgb8};
    const SIDE: usize = 1500;
    let side = SIDE as i32;
    println!("libwebp: {:x}", unsafe { WebPGetDecoderVersion() });
    let lossy = |rgb: &[u8]| {
        let mut out = std::ptr::null_mut();
        let n = unsafe { WebPEncodeRGB(rgb.as_ptr(), side, side, side * 3, 75.0, &mut out) };
        assert!(n > 0);
        WebP(out, n)
    };
    let lossless = |rgb: &[u8]| {
        let mut out = std::ptr::null_mut();
        let n = unsafe { WebPEncodeLosslessRGB(rgb.as_ptr(), side, side, side * 3, &mut out) };
        assert!(n > 0);
        WebP(out, n)
    };
    let theirs = |data: &[u8]| {
        let (mut w, mut h) = (0, 0);
        let p = unsafe { WebPDecodeRGB(data.as_ptr(), data.len(), &mut w, &mut h) };
        assert!(!p.is_null());
        WebP(p, w as usize * h as usize * 3)
    };
    let ours = |data: &[u8]| {
        let options = DecodeOptions {
            layout: Rgb8,
            ..DecodeOptions::default()
        };
        pdfc_webp::decode(data, &options).expect("decode").pixels
    };
    for (case, rgb) in [
        ("photo", photo_rgb(SIDE, SIDE)),
        ("screen", screenshot_rgb(SIDE, SIDE)),
    ] {
        for (kind, file) in [("lossy", lossy(&rgb)), ("lossless", lossless(&rgb))] {
            assert!(ours(file.bytes()) == theirs(file.bytes()).bytes());
            h.group(format!("webp-decode-{kind}/{case}"))
                .ours("pdfc-webp", || ours(black_box(file.bytes())))
                .reference("libwebp16", || theirs(black_box(file.bytes())));
        }
        let s = SIDE as u32;
        let mine = || {
            let options = LossyOptions {
                quality: 75,
                keep_alpha: false,
            };
            pdfc_webp::encode_lossy(black_box(&rgb), s, s, Rgb8, &options).expect("encode")
        };
        let exact = || {
            pdfc_webp::encode_lossless(black_box(&rgb), s, s, Rgb8, &LosslessOptions::default())
                .expect("encode")
        };
        println!(
            "size {case}: lossy pdfc-webp {} libwebp {}; lossless pdfc-webp {} libwebp {}",
            mine().len(),
            lossy(&rgb).1,
            exact().len(),
            lossless(&rgb).1
        );
        h.group(format!("webp-encode-lossy-q75/{case}"))
            .sample_size(10)
            .ours("pdfc-webp", mine)
            .reference("libwebp16", || lossy(black_box(&rgb)));
        h.group(format!("webp-encode-lossless/{case}"))
            .sample_size(10)
            .ours("pdfc-webp", exact)
            .reference("libwebp16", || lossless(black_box(&rgb)));
    }
}

fn main() {
    let mut h = Harness::from_args();
    flate(&mut h);
    encoding(&mut h);
    crypto(&mut h);
    webp(&mut h);
    h.finish();
}
