//! Cross-checks pdf-common's codecs against the crates they replace, on
//! seeded random and structured inputs: pdfc-flate vs `flate2`,
//! pdfc-crypto vs `md-5` / `sha2` / `aes` + `cbc`, and pdfc-zip vs `zip`,
//! each in both directions where that makes sense.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_possible_truncation,
    missing_docs
)]

use std::io::{Cursor, Read, Write};

use pdfc_bench::{Rng, content_stream_bytes, random_bytes, text_bytes};

/// A corpus of inputs with very different statistics.
fn corpus() -> Vec<(String, Vec<u8>)> {
    let mut rng = Rng::new(0xC0DEC);
    let mut sized = |len: usize| {
        let mut v = vec![0u8; len];
        rng.fill(&mut v);
        v
    };
    vec![
        ("empty".into(), Vec::new()),
        ("one byte".into(), vec![42]),
        ("random 17".into(), sized(17)),
        ("random 4k".into(), sized(4_096)),
        ("random 100k".into(), random_bytes(100_000)),
        ("text 200k".into(), text_bytes(200_000)),
        ("content stream 150k".into(), content_stream_bytes(150_000)),
        ("zeros 300k".into(), vec![0; 300_000]),
        (
            "period 7".into(),
            b"abcdefg".iter().copied().cycle().take(50_000).collect(),
        ),
    ]
}

/// Random lengths and contents from a seeded generator.
fn random_inputs(seed: u64, count: usize, max_len: usize) -> Vec<Vec<u8>> {
    let mut rng = Rng::new(seed);
    (0..count)
        .map(|_| {
            let len = (rng.next_u64() % (max_len as u64 + 1)) as usize;
            let mut v = vec![0u8; len];
            rng.fill(&mut v);
            // Make half of them compressible.
            if rng.next_u64().is_multiple_of(2) {
                for (i, b) in v.iter_mut().enumerate() {
                    if i % 4 != 0 {
                        *b = b'a' + (*b % 4);
                    }
                }
            }
            v
        })
        .collect()
}

// ---------------------------------------------------------------------------
// pdfc-flate vs flate2
// ---------------------------------------------------------------------------

fn flate2_inflate(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    flate2::read::DeflateDecoder::new(data)
        .read_to_end(&mut out)
        .expect("flate2 raw inflate");
    out
}

fn flate2_zlib_decompress(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(data)
        .read_to_end(&mut out)
        .expect("flate2 zlib decompress");
    out
}

fn flate2_deflate(data: &[u8], level: u32) -> Vec<u8> {
    let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::new(level));
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}

fn flate2_zlib_compress(data: &[u8], level: u32) -> Vec<u8> {
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(level));
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}

#[test]
fn pdfc_flate_output_decodes_with_flate2() {
    for (name, data) in corpus() {
        for level in 0..=9u8 {
            let raw = pdfc_flate::deflate(&data, level);
            assert_eq!(flate2_inflate(&raw), data, "raw: {name}, level {level}");
            let zlib = pdfc_flate::zlib_compress(&data, level);
            assert_eq!(
                flate2_zlib_decompress(&zlib),
                data,
                "zlib: {name}, level {level}"
            );
        }
    }
    for (i, data) in random_inputs(1, 200, 3_000).into_iter().enumerate() {
        let level = (i % 10) as u8;
        assert_eq!(
            flate2_zlib_decompress(&pdfc_flate::zlib_compress(&data, level)),
            data,
            "random case {i}"
        );
    }
}

#[test]
fn flate2_output_decodes_with_pdfc_flate() {
    for (name, data) in corpus() {
        for level in 0..=9u32 {
            let raw = flate2_deflate(&data, level);
            assert_eq!(
                pdfc_flate::inflate(&raw).unwrap(),
                data,
                "raw: {name}, level {level}"
            );
            let zlib = flate2_zlib_compress(&data, level);
            assert_eq!(
                pdfc_flate::zlib_decompress(&zlib).unwrap(),
                data,
                "zlib: {name}, level {level}"
            );
        }
    }
    for (i, data) in random_inputs(2, 200, 3_000).into_iter().enumerate() {
        let level = (i % 10) as u32;
        assert_eq!(
            pdfc_flate::zlib_decompress(&flate2_zlib_compress(&data, level)).unwrap(),
            data,
            "random case {i}"
        );
    }
}

#[test]
fn flate2_streaming_flushes_decode_with_pdfc_flate() {
    // Sync and full flushes insert empty stored blocks and byte alignment
    // in the middle of the stream.
    let data = text_bytes(60_000);
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    for chunk in data.chunks(7_000) {
        enc.write_all(chunk).unwrap();
        enc.flush().unwrap();
    }
    let packed = enc.finish().unwrap();
    assert_eq!(pdfc_flate::zlib_decompress(&packed).unwrap(), data);
}

#[test]
fn checksums_match_flate2_and_zlib_trailer() {
    for (name, data) in corpus() {
        let mut crc = flate2::Crc::new();
        crc.update(&data);
        assert_eq!(pdfc_flate::crc32(&data), crc.sum(), "{name}");
        // flate2's zlib trailer carries the Adler-32.
        let zlib = flate2_zlib_compress(&data, 6);
        let trailer: [u8; 4] = zlib[zlib.len() - 4..].try_into().unwrap();
        assert_eq!(
            pdfc_flate::adler32(&data),
            u32::from_be_bytes(trailer),
            "{name}"
        );
    }
}

#[test]
fn compression_ratio_is_in_flate2_range() {
    // Not a benchmark: guards against a regression that would make the
    // output dramatically larger than zlib's at the same level.
    for (name, data) in corpus() {
        if data.len() < 1_000 {
            continue;
        }
        for level in [1u8, 6, 9] {
            let ours = pdfc_flate::deflate(&data, level).len();
            let theirs = flate2_deflate(&data, u32::from(level)).len();
            assert!(
                ours <= theirs + theirs / 10 + 64,
                "{name} level {level}: pdfc {ours} vs flate2 {theirs}"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// pdfc-crypto vs md-5 / sha2 / aes + cbc
// ---------------------------------------------------------------------------

#[test]
fn hashes_match_rustcrypto() {
    use md5::Digest as _;
    let mut inputs = random_inputs(3, 300, 600);
    inputs.extend(corpus().into_iter().map(|(_, d)| d));
    for data in &inputs {
        assert_eq!(
            pdfc_crypto::md5::digest(data)[..],
            md5::Md5::digest(data)[..],
            "md5 len {}",
            data.len()
        );
        assert_eq!(
            pdfc_crypto::sha2::sha256(data)[..],
            sha2::Sha256::digest(data)[..],
            "sha256 len {}",
            data.len()
        );
        assert_eq!(
            pdfc_crypto::sha2::sha384(data)[..],
            sha2::Sha384::digest(data)[..],
            "sha384 len {}",
            data.len()
        );
        assert_eq!(
            pdfc_crypto::sha2::sha512(data)[..],
            sha2::Sha512::digest(data)[..],
            "sha512 len {}",
            data.len()
        );
    }
}

#[test]
fn streaming_hashes_match_rustcrypto() {
    use md5::Digest as _;
    let mut rng = Rng::new(4);
    let data = text_bytes(50_000);
    let mut ours_md5 = pdfc_crypto::md5::Md5::new();
    let mut ours_256 = pdfc_crypto::sha2::Sha256::new();
    let mut ours_512 = pdfc_crypto::sha2::Sha512::new();
    let mut theirs_md5 = md5::Md5::new();
    let mut theirs_256 = sha2::Sha256::new();
    let mut theirs_512 = sha2::Sha512::new();
    let mut rest = &data[..];
    while !rest.is_empty() {
        let take = ((rng.next_u64() % 500) as usize).min(rest.len());
        let (chunk, tail) = rest.split_at(take);
        ours_md5.update(chunk);
        ours_256.update(chunk);
        ours_512.update(chunk);
        theirs_md5.update(chunk);
        theirs_256.update(chunk);
        theirs_512.update(chunk);
        rest = tail;
    }
    assert_eq!(ours_md5.finalize()[..], theirs_md5.finalize()[..]);
    assert_eq!(ours_256.finalize()[..], theirs_256.finalize()[..]);
    assert_eq!(ours_512.finalize()[..], theirs_512.finalize()[..]);
}

mod rustcrypto_aes {
    use aes::cipher::array::Array;
    use aes::cipher::block_padding::{NoPadding, Pkcs7};
    use aes::cipher::{BlockCipherDecrypt, BlockModeDecrypt, BlockModeEncrypt, KeyInit, KeyIvInit};

    macro_rules! by_key_len {
        ($key:expr, $alias:ident => $body:expr) => {
            match $key.len() {
                16 => {
                    type $alias = aes::Aes128;
                    $body
                }
                24 => {
                    type $alias = aes::Aes192;
                    $body
                }
                32 => {
                    type $alias = aes::Aes256;
                    $body
                }
                n => panic!("bad key length {n}"),
            }
        };
    }

    pub(super) fn cbc_encrypt_pkcs7(key: &[u8], iv: &[u8; 16], data: &[u8]) -> Vec<u8> {
        by_key_len!(key, C => cbc::Encryptor::<C>::new_from_slices(key, iv)
            .unwrap()
            .encrypt_padded_vec::<Pkcs7>(data))
    }

    pub(super) fn cbc_decrypt_pkcs7(key: &[u8], iv: &[u8; 16], data: &[u8]) -> Option<Vec<u8>> {
        by_key_len!(key, C => cbc::Decryptor::<C>::new_from_slices(key, iv)
            .unwrap()
            .decrypt_padded_vec::<Pkcs7>(data)
            .ok())
    }

    pub(super) fn cbc_encrypt_raw(key: &[u8], iv: &[u8; 16], data: &[u8]) -> Vec<u8> {
        by_key_len!(key, C => cbc::Encryptor::<C>::new_from_slices(key, iv)
            .unwrap()
            .encrypt_padded_vec::<NoPadding>(data))
    }

    pub(super) fn cbc_decrypt_raw(key: &[u8], iv: &[u8; 16], data: &[u8]) -> Vec<u8> {
        by_key_len!(key, C => cbc::Decryptor::<C>::new_from_slices(key, iv)
            .unwrap()
            .decrypt_padded_vec::<NoPadding>(data)
            .unwrap())
    }

    pub(super) fn ecb_decrypt(key: &[u8], data: &[u8]) -> Vec<u8> {
        by_key_len!(key, C => {
            let cipher = C::new_from_slice(key).unwrap();
            let mut out = data.to_vec();
            for chunk in out.as_chunks_mut::<16>().0 {
                let block: &mut Array<u8, _> = chunk.into();
                cipher.decrypt_block(block);
            }
            out
        })
    }
}

#[test]
fn aes_cbc_matches_rustcrypto() {
    let mut rng = Rng::new(5);
    let mut bytes = |n: usize| {
        let mut v = vec![0u8; n];
        rng.fill(&mut v);
        v
    };
    for key_len in [16, 24, 32] {
        for round in 0..60 {
            let key = bytes(key_len);
            let iv: [u8; 16] = bytes(16).try_into().unwrap();
            let len = (round * 37) % 700;
            let data = bytes(len);

            let ours = pdfc_crypto::aes::cbc_encrypt_pkcs7(&key, &iv, &data).unwrap();
            let theirs = rustcrypto_aes::cbc_encrypt_pkcs7(&key, &iv, &data);
            assert_eq!(ours, theirs, "encrypt key {key_len} len {len}");
            assert_eq!(
                pdfc_crypto::aes::cbc_decrypt_pkcs7(&key, &iv, &theirs).unwrap(),
                data
            );
            assert_eq!(
                rustcrypto_aes::cbc_decrypt_pkcs7(&key, &iv, &ours).unwrap(),
                data
            );

            let aligned = &data[..len / 16 * 16];
            let ours = pdfc_crypto::aes::cbc_encrypt_no_padding(&key, &iv, aligned).unwrap();
            assert_eq!(ours, rustcrypto_aes::cbc_encrypt_raw(&key, &iv, aligned));
            assert_eq!(
                pdfc_crypto::aes::cbc_decrypt_no_padding(&key, &iv, &ours).unwrap(),
                rustcrypto_aes::cbc_decrypt_raw(&key, &iv, &ours)
            );
            assert_eq!(
                pdfc_crypto::aes::ecb_decrypt_no_padding(&key, &ours).unwrap(),
                rustcrypto_aes::ecb_decrypt(&key, &ours)
            );
        }
    }
}

#[test]
fn aes_padding_verdicts_match_rustcrypto() {
    // Random ciphertexts under random keys: both implementations must agree
    // on whether the PKCS#7 padding is valid and on the plaintext.
    let mut rng = Rng::new(6);
    let mut agreed_valid = 0;
    for i in 0..3_000 {
        let key_len = [16, 24, 32][i % 3];
        let mut key = vec![0u8; key_len];
        rng.fill(&mut key);
        let mut iv = [0u8; 16];
        rng.fill(&mut iv);
        let mut data = vec![0u8; 16 * (1 + i % 3)];
        rng.fill(&mut data);
        let ours = pdfc_crypto::aes::cbc_decrypt_pkcs7(&key, &iv, &data).ok();
        let theirs = rustcrypto_aes::cbc_decrypt_pkcs7(&key, &iv, &data);
        assert_eq!(ours, theirs, "case {i}");
        agreed_valid += usize::from(ours.is_some());
    }
    // About 1 in 256 random blocks end in a valid 0x01 padding.
    assert!(agreed_valid > 0);
}

// ---------------------------------------------------------------------------
// pdfc-zip vs zip
// ---------------------------------------------------------------------------

#[test]
fn pdfc_zip_archives_read_with_zip_crate() {
    let files = corpus();
    let mut writer = pdfc_zip::ZipWriter::new();
    let modified = pdfc_zip::DosDateTime {
        year: 2024,
        month: 2,
        day: 29,
        hour: 13,
        minute: 37,
        second: 42,
    };
    for (i, (name, data)) in files.iter().enumerate() {
        let options = pdfc_zip::FileOptions {
            compression: if i % 2 == 0 {
                pdfc_zip::Compression::Deflate { level: 6 }
            } else {
                pdfc_zip::Compression::Stored
            },
            modified,
            unix_permissions: Some(0o640),
            comment: Some(format!("comment for {name}")),
        };
        writer
            .add_file(&format!("files/{name}.bin"), data, &options)
            .unwrap();
    }
    writer
        .add_directory("empty-dir", &pdfc_zip::FileOptions::default())
        .unwrap();
    writer
        .add_file(
            "ünïcode/名前.txt",
            "unicode".as_bytes(),
            &pdfc_zip::FileOptions::default(),
        )
        .unwrap();
    writer.set_comment("archive comment");
    let bytes = writer.finish().unwrap();

    let mut archive = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
    assert_eq!(archive.len(), files.len() + 2);
    assert_eq!(archive.comment(), b"archive comment");
    for (i, (name, data)) in files.iter().enumerate() {
        let mut file = archive.by_index(i).unwrap();
        assert_eq!(file.name().unwrap(), format!("files/{name}.bin"));
        assert_eq!(file.comment(), format!("comment for {name}"));
        assert_eq!(file.unix_mode(), Some(0o100_640));
        assert!(!file.is_dir());
        let t = file.last_modified().unwrap();
        assert_eq!(
            (
                t.year(),
                t.month(),
                t.day(),
                t.hour(),
                t.minute(),
                t.second()
            ),
            (2024, 2, 29, 13, 37, 42)
        );
        let mut out = Vec::new();
        file.read_to_end(&mut out).unwrap();
        assert_eq!(&out, data, "{name}");
    }
    let dir = archive.by_name("empty-dir/").unwrap();
    assert!(dir.is_dir());
    drop(dir);
    let mut unicode = archive.by_name("ünïcode/名前.txt").unwrap();
    let mut out = String::new();
    unicode.read_to_string(&mut out).unwrap();
    assert_eq!(out, "unicode");
}

#[test]
fn zip_crate_archives_read_with_pdfc_zip() {
    let files = corpus();
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let modified = zip::DateTime::from_date_and_time(2019, 11, 5, 8, 9, 10).unwrap();
    for (i, (name, data)) in files.iter().enumerate() {
        let method = if i % 2 == 0 {
            zip::CompressionMethod::Deflated
        } else {
            zip::CompressionMethod::Stored
        };
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(method)
            .last_modified_time(modified)
            .unix_permissions(0o600);
        writer
            .start_file(format!("files/{name}.bin"), options)
            .unwrap();
        writer.write_all(data).unwrap();
    }
    writer
        .add_directory("dir/", zip::write::SimpleFileOptions::default())
        .unwrap();
    writer
        .start_file("ünïcode.txt", zip::write::SimpleFileOptions::default())
        .unwrap();
    writer.write_all("ü".as_bytes()).unwrap();
    writer.set_comment("written by the zip crate").unwrap();
    let bytes = writer.finish().unwrap().into_inner();

    let archive = pdfc_zip::ZipArchive::new(&bytes).unwrap();
    assert_eq!(archive.len(), files.len() + 2);
    assert_eq!(archive.comment(), "written by the zip crate");
    for (i, (name, data)) in files.iter().enumerate() {
        let entry = archive.by_name(&format!("files/{name}.bin")).unwrap();
        let expected_method = if i % 2 == 0 && !data.is_empty() { 8 } else { 0 };
        if !data.is_empty() {
            assert_eq!(entry.method, expected_method, "{name}");
        }
        assert_eq!(
            entry.modified,
            pdfc_zip::DosDateTime {
                year: 2019,
                month: 11,
                day: 5,
                hour: 8,
                minute: 9,
                second: 10,
            }
        );
        assert!(!entry.is_directory);
        assert_eq!(&archive.read(entry).unwrap(), data, "{name}");
    }
    let dir = archive.by_name("dir/").unwrap();
    assert!(dir.is_directory);
    assert_eq!(archive.read(dir).unwrap(), [] as [u8; 0]);
    let unicode = archive.by_name("ünïcode.txt").unwrap();
    assert_eq!(archive.read(unicode).unwrap(), "ü".as_bytes());
}

#[test]
fn zip_crate_zip64_archive_reads_with_pdfc_zip() {
    // `large_file(true)` forces ZIP64 extra fields on a small entry.
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .large_file(true);
    let data = text_bytes(30_000);
    writer.start_file("big.txt", options).unwrap();
    writer.write_all(&data).unwrap();
    writer
        .start_file("small.txt", zip::write::SimpleFileOptions::default())
        .unwrap();
    writer.write_all(b"small").unwrap();
    let bytes = writer.finish().unwrap().into_inner();
    let archive = pdfc_zip::ZipArchive::new(&bytes).unwrap();
    assert_eq!(
        archive.read(archive.by_name("big.txt").unwrap()).unwrap(),
        data
    );
    assert_eq!(
        archive.read(archive.by_name("small.txt").unwrap()).unwrap(),
        b"small"
    );
}

#[test]
fn pdfc_zip64_by_count_reads_with_zip_crate() {
    let mut writer = pdfc_zip::ZipWriter::new();
    let stored = pdfc_zip::FileOptions {
        compression: pdfc_zip::Compression::Stored,
        ..pdfc_zip::FileOptions::default()
    };
    let count = 65_540usize;
    for i in 0..count {
        writer
            .add_file(&format!("{i}"), &[(i % 251) as u8], &stored)
            .unwrap();
    }
    let bytes = writer.finish().unwrap();
    let mut archive = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
    assert_eq!(archive.len(), count);
    for i in [0usize, 65_534, 65_535, count - 1] {
        let mut file = archive.by_index(i).unwrap();
        assert_eq!(file.name().unwrap(), format!("{i}"));
        let mut out = Vec::new();
        file.read_to_end(&mut out).unwrap();
        assert_eq!(out, [(i % 251) as u8]);
    }
}

#[test]
fn random_archives_round_trip_both_ways() {
    let mut rng = Rng::new(7);
    for round in 0..20 {
        let count = 1 + (rng.next_u64() % 12) as usize;
        let inputs = random_inputs(100 + round, count, 20_000);
        // pdfc writes, zip reads.
        let mut ours = pdfc_zip::ZipWriter::new();
        for (i, data) in inputs.iter().enumerate() {
            let level = (rng.next_u64() % 10) as u8;
            let options = pdfc_zip::FileOptions {
                compression: pdfc_zip::Compression::Deflate { level },
                ..pdfc_zip::FileOptions::default()
            };
            ours.add_file(&format!("e{i}"), data, &options).unwrap();
        }
        let bytes = ours.finish().unwrap();
        let mut archive = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
        for (i, data) in inputs.iter().enumerate() {
            let mut out = Vec::new();
            archive.by_index(i).unwrap().read_to_end(&mut out).unwrap();
            assert_eq!(&out, data, "round {round} entry {i}");
        }
        // zip writes, pdfc reads.
        let mut theirs = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (i, data) in inputs.iter().enumerate() {
            let level = 1 + (rng.next_u64() % 9) as i64;
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated)
                .compression_level(Some(level));
            theirs.start_file(format!("e{i}"), options).unwrap();
            theirs.write_all(data).unwrap();
        }
        let bytes = theirs.finish().unwrap().into_inner();
        let archive = pdfc_zip::ZipArchive::new(&bytes).unwrap();
        for (i, data) in inputs.iter().enumerate() {
            let entry = archive.by_name(&format!("e{i}")).unwrap();
            assert_eq!(
                &archive.read(entry).unwrap(),
                data,
                "round {round} entry {i}"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// pdfc-crypto vs OpenSSL 3
// ---------------------------------------------------------------------------

#[cfg(feature = "industry-refs")]
#[test]
fn hashes_and_aes_cbc_match_openssl() {
    use openssl::hash::{MessageDigest, hash};
    use openssl::symm::{Cipher, decrypt, encrypt};

    for (name, data) in corpus() {
        assert_eq!(
            pdfc_crypto::md5::digest(&data)[..],
            hash(MessageDigest::md5(), &data).unwrap()[..],
            "openssl md5: {name}"
        );
        assert_eq!(
            pdfc_crypto::sha2::sha256(&data)[..],
            hash(MessageDigest::sha256(), &data).unwrap()[..],
            "openssl sha256: {name}"
        );
        assert_eq!(
            pdfc_crypto::sha2::sha512(&data)[..],
            hash(MessageDigest::sha512(), &data).unwrap()[..],
            "openssl sha512: {name}"
        );
    }

    let key = [0x42u8; 32];
    let iv = [0x24u8; 16];
    for (name, data) in corpus() {
        let ours_ct = pdfc_crypto::aes::cbc_encrypt_pkcs7(&key, &iv, &data).unwrap();
        let ossl_ct = encrypt(Cipher::aes_256_cbc(), &key, Some(&iv), &data).unwrap();
        assert_eq!(ours_ct, ossl_ct, "openssl aes256-cbc encrypt: {name}");
        let ours_pt = pdfc_crypto::aes::cbc_decrypt_pkcs7(&key, &iv, &ossl_ct).unwrap();
        let ossl_pt = decrypt(Cipher::aes_256_cbc(), &key, Some(&iv), &ours_ct).unwrap();
        assert_eq!(ours_pt, data, "ours decrypt of openssl: {name}");
        assert_eq!(ossl_pt, data, "openssl decrypt of ours: {name}");
    }
}

// ---------------------------------------------------------------------------
// pdfc-flate vs system zlib 1.4
// ---------------------------------------------------------------------------

#[cfg(feature = "industry-refs")]
#[test]
fn zlib_and_checksums_match_system_zlib() {
    for (name, data) in corpus() {
        assert_eq!(
            pdfc_flate::crc32(&data),
            pdfc_bench::zlib::crc32(&data),
            "zlib crc32: {name}"
        );
        assert_eq!(
            pdfc_flate::adler32(&data),
            pdfc_bench::zlib::adler32(&data),
            "zlib adler32: {name}"
        );

        for level in [1u8, 6, 9] {
            let sys_compressed = pdfc_bench::zlib::compress(&data, i32::from(level));
            assert_eq!(
                pdfc_flate::zlib_decompress(&sys_compressed).unwrap(),
                data,
                "pdfc decompress of system zlib: {name} l{level}"
            );

            let ours_compressed = pdfc_flate::zlib_compress(&data, level);
            let sys_decompressed = pdfc_bench::zlib::decompress(&ours_compressed, data.len());
            assert_eq!(
                sys_decompressed, data,
                "system zlib decompress of pdfc: {name} l{level}"
            );
        }
    }
}
