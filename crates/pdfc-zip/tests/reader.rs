//! The reader against hand-built archives (PKWARE APPNOTE.TXT 6.3.10),
//! every reader error, `read_with_limit`, tamper detection, the
//! `is_safe_path` table, and robustness against truncated or mutated input.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use pdfc_flate::InflateError;
use pdfc_zip::{
    Compression, DosDateTime, FileOptions, ZipArchive, ZipError, ZipWriter, is_safe_path,
};

/// Deterministic xorshift64 generator.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

// ---------------------------------------------------------------------------
// A hand-written minimal archive
// ---------------------------------------------------------------------------

/// One stored entry "a.txt" containing "hi" (CRC-32 0xD8932AAC), dated
/// 1980-01-01 00:00:00. Layout per APPNOTE §4.3.7, §4.3.12 and §4.3.16.
const MINIMAL: &[u8] = &[
    // Local file header at offset 0 (30 + 5 + 2 = 37 bytes).
    0x50, 0x4B, 0x03, 0x04, // signature
    0x0A, 0x00, // version needed: 1.0
    0x00, 0x00, // flags
    0x00, 0x00, // method: stored
    0x00, 0x00, // time 00:00:00
    0x21, 0x00, // date 1980-01-01
    0xAC, 0x2A, 0x93, 0xD8, // CRC-32
    0x02, 0x00, 0x00, 0x00, // compressed size
    0x02, 0x00, 0x00, 0x00, // uncompressed size
    0x05, 0x00, // name length
    0x00, 0x00, // extra length
    b'a', b'.', b't', b'x', b't', // name
    b'h', b'i', // data
    // Central directory header at offset 37 (46 + 5 = 51 bytes).
    0x50, 0x4B, 0x01, 0x02, // signature
    0x14, 0x00, // version made by: 2.0, MS-DOS
    0x0A, 0x00, // version needed
    0x00, 0x00, // flags
    0x00, 0x00, // method
    0x00, 0x00, // time
    0x21, 0x00, // date
    0xAC, 0x2A, 0x93, 0xD8, // CRC-32
    0x02, 0x00, 0x00, 0x00, // compressed size
    0x02, 0x00, 0x00, 0x00, // uncompressed size
    0x05, 0x00, // name length
    0x00, 0x00, // extra length
    0x00, 0x00, // comment length
    0x00, 0x00, // disk number start
    0x00, 0x00, // internal attributes
    0x00, 0x00, 0x00, 0x00, // external attributes
    0x00, 0x00, 0x00, 0x00, // local header offset
    b'a', b'.', b't', b'x', b't', // name
    // End of central directory record at offset 88.
    0x50, 0x4B, 0x05, 0x06, // signature
    0x00, 0x00, // this disk
    0x00, 0x00, // disk with the central directory
    0x01, 0x00, // entries on this disk
    0x01, 0x00, // total entries
    0x33, 0x00, 0x00, 0x00, // central directory size: 51
    0x25, 0x00, 0x00, 0x00, // central directory offset: 37
    0x00, 0x00, // comment length
];

/// Byte offsets of fields inside `MINIMAL`.
const CENTRAL: usize = 37;
const EOCD: usize = 88;

#[test]
fn minimal_hand_built_archive() {
    assert_eq!(MINIMAL.len(), 110);
    let archive = ZipArchive::new(MINIMAL).unwrap();
    assert_eq!(archive.len(), 1);
    assert_eq!(archive.comment(), "");
    let entry = archive.by_name("a.txt").unwrap();
    assert_eq!(entry.name, "a.txt");
    assert_eq!(entry.method, 0);
    assert_eq!(entry.compressed_size, 2);
    assert_eq!(entry.uncompressed_size, 2);
    assert_eq!(entry.crc32, 0xD893_2AAC);
    assert_eq!(entry.crc32, pdfc_flate::crc32(b"hi"));
    assert_eq!(entry.modified, DosDateTime::default());
    assert!(!entry.is_directory);
    assert!(!entry.is_encrypted());
    assert_eq!(archive.read(entry).unwrap(), b"hi");
}

#[test]
fn writer_reproduces_the_minimal_archive() {
    let mut zip = ZipWriter::new();
    let options = FileOptions {
        compression: Compression::Stored,
        ..FileOptions::default()
    };
    zip.add_file("a.txt", b"hi", &options).unwrap();
    assert_eq!(zip.finish().unwrap(), MINIMAL);
}

/// Builds a one-entry archive from raw parts: the local header and central
/// header carry the same fields; `local_extra`/`central_extra` and the
/// end-record comment are appended as given.
struct Raw<'a> {
    name: &'a [u8],
    data: &'a [u8],
    method: u16,
    flags: u16,
    crc: u32,
    compressed: u32,
    uncompressed: u32,
    made_by: u16,
    external: u32,
    central_extra: &'a [u8],
    comment: &'a [u8],
}

impl Raw<'_> {
    fn build(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let put16 = |out: &mut Vec<u8>, v: u16| out.extend_from_slice(&v.to_le_bytes());
        let put32 = |out: &mut Vec<u8>, v: u32| out.extend_from_slice(&v.to_le_bytes());
        put32(&mut out, 0x0403_4B50);
        put16(&mut out, 20);
        put16(&mut out, self.flags);
        put16(&mut out, self.method);
        put16(&mut out, 0);
        put16(&mut out, 0x0021);
        put32(&mut out, self.crc);
        put32(&mut out, self.compressed);
        put32(&mut out, self.uncompressed);
        put16(&mut out, self.name.len() as u16);
        put16(&mut out, 0);
        out.extend_from_slice(self.name);
        out.extend_from_slice(self.data);
        let cd = out.len() as u32;
        put32(&mut out, 0x0201_4B50);
        put16(&mut out, self.made_by);
        put16(&mut out, 20);
        put16(&mut out, self.flags);
        put16(&mut out, self.method);
        put16(&mut out, 0);
        put16(&mut out, 0x0021);
        put32(&mut out, self.crc);
        put32(&mut out, self.compressed);
        put32(&mut out, self.uncompressed);
        put16(&mut out, self.name.len() as u16);
        put16(&mut out, self.central_extra.len() as u16);
        put16(&mut out, 0);
        put16(&mut out, 0);
        put16(&mut out, 0);
        put32(&mut out, self.external);
        put32(&mut out, 0);
        out.extend_from_slice(self.name);
        out.extend_from_slice(self.central_extra);
        let cd_size = out.len() as u32 - cd;
        put32(&mut out, 0x0605_4B50);
        put16(&mut out, 0);
        put16(&mut out, 0);
        put16(&mut out, 1);
        put16(&mut out, 1);
        put32(&mut out, cd_size);
        put32(&mut out, cd);
        put16(&mut out, self.comment.len() as u16);
        out.extend_from_slice(self.comment);
        out
    }
}

/// A stored DEFLATE block holding "hello" (RFC 1951 §3.2.4).
const DEFLATED_HELLO: &[u8] = &[0x01, 0x05, 0x00, 0xFA, 0xFF, b'h', b'e', b'l', b'l', b'o'];
const CRC_HELLO: u32 = 0x3610_A686;

fn hello(name: &[u8]) -> Raw<'_> {
    Raw {
        name,
        data: DEFLATED_HELLO,
        method: 8,
        flags: 0,
        crc: CRC_HELLO,
        compressed: DEFLATED_HELLO.len() as u32,
        uncompressed: 5,
        made_by: 20,
        external: 0,
        central_extra: &[],
        comment: &[],
    }
}

#[test]
fn hand_built_deflate_entry() {
    let bytes = hello(b"hello.txt").build();
    let archive = ZipArchive::new(&bytes).unwrap();
    let entry = archive.by_name("hello.txt").unwrap();
    assert_eq!(entry.method, 8);
    assert_eq!(archive.read(entry).unwrap(), b"hello");
}

#[test]
fn hand_built_archive_comment_and_cp437_name() {
    // 0x80 is not valid UTF-8 on its own; without bit 11 it is CP437 'Ç'
    // (APPNOTE Appendix D). 0xE1 is CP437 'ß'.
    let raw = Raw {
        comment: b"archive \x81ber",
        ..hello(b"\x80a\xE1.txt")
    };
    let bytes = raw.build();
    let archive = ZipArchive::new(&bytes).unwrap();
    let entry = archive.entries().next().unwrap();
    assert_eq!(entry.name, "Çaß.txt");
    assert_eq!(archive.comment(), "archive über");
    assert_eq!(archive.read(entry).unwrap(), b"hello");
}

#[test]
fn utf8_flag_and_unflagged_utf8_names() {
    let flagged = Raw {
        flags: 0x0800,
        ..hello("résumé.txt".as_bytes())
    };
    let archive_bytes = flagged.build();
    let archive = ZipArchive::new(&archive_bytes).unwrap();
    assert_eq!(archive.entries().next().unwrap().name, "résumé.txt");
    // Many tools write UTF-8 without setting the flag; valid UTF-8 is kept.
    let unflagged = hello("résumé.txt".as_bytes()).build();
    let archive = ZipArchive::new(&unflagged).unwrap();
    assert_eq!(archive.entries().next().unwrap().name, "résumé.txt");
}

#[test]
fn info_zip_unicode_path_extra_field() {
    // Extra field 0x7075: version 1, CRC-32 of the header's name, UTF-8 name.
    let raw_name = b"caf\x82.txt"; // CP437 0x82 = 'é'
    let unicode = "café-unicode.txt";
    let mut extra = vec![0x75, 0x70];
    extra.extend_from_slice(&((5 + unicode.len()) as u16).to_le_bytes());
    extra.push(1);
    extra.extend_from_slice(&pdfc_flate::crc32(raw_name).to_le_bytes());
    extra.extend_from_slice(unicode.as_bytes());
    let raw = Raw {
        central_extra: &extra,
        ..hello(raw_name)
    };
    let bytes = raw.build();
    let archive = ZipArchive::new(&bytes).unwrap();
    assert_eq!(archive.entries().next().unwrap().name, unicode);

    // A stale CRC means the field no longer describes this name: ignored.
    let mut stale = extra.clone();
    stale[5] ^= 0xFF;
    let raw = Raw {
        central_extra: &stale,
        ..hello(raw_name)
    };
    let bytes = raw.build();
    let archive = ZipArchive::new(&bytes).unwrap();
    assert_eq!(archive.entries().next().unwrap().name, "café.txt");
}

#[test]
fn unix_directory_attribute_marks_directories() {
    let raw = Raw {
        data: &[],
        method: 0,
        crc: 0,
        compressed: 0,
        uncompressed: 0,
        made_by: (3 << 8) | 0x14,
        external: 0o040_755 << 16,
        ..hello(b"no-trailing-slash")
    };
    let bytes = raw.build();
    let archive = ZipArchive::new(&bytes).unwrap();
    assert!(archive.entries().next().unwrap().is_directory);
}

#[test]
fn duplicate_names_in_archive_lookup_returns_first() {
    // Concatenate two local entries with the same name via raw building.
    let mut zip = ZipWriter::new();
    let stored = FileOptions {
        compression: Compression::Stored,
        ..FileOptions::default()
    };
    zip.add_file("aaaa", b"first", &stored).unwrap();
    zip.add_file("bbbb", b"other", &stored).unwrap();
    let mut bytes = zip.finish().unwrap();
    // Rename the second entry to "aaaa" in both headers.
    for at in find_all(&bytes, b"bbbb") {
        bytes[at..at + 4].copy_from_slice(b"aaaa");
    }
    let archive = ZipArchive::new(&bytes).unwrap();
    assert_eq!(archive.len(), 2);
    let first = archive.by_name("aaaa").unwrap();
    assert_eq!(archive.read(first).unwrap(), b"first");
    let second = archive.entries().nth(1).unwrap();
    assert_eq!(second.name, "aaaa");
    assert_eq!(archive.read(second).unwrap(), b"other");
}

fn find_all(haystack: &[u8], needle: &[u8]) -> Vec<usize> {
    haystack
        .windows(needle.len())
        .enumerate()
        .filter(|(_, w)| *w == needle)
        .map(|(i, _)| i)
        .collect()
}

// ---------------------------------------------------------------------------
// Tolerated quirks
// ---------------------------------------------------------------------------

#[test]
fn prepended_data_is_tolerated() {
    let archive = sample_archive();
    for junk_len in [1usize, 100, 4_096] {
        let mut bytes = vec![0xEE; junk_len];
        bytes.extend_from_slice(&archive);
        let parsed = ZipArchive::new(&bytes).unwrap();
        check_sample(&parsed);
    }
}

#[test]
fn trailing_data_after_end_record_is_tolerated() {
    let mut bytes = sample_archive();
    bytes.extend_from_slice(b"trailing junk");
    let parsed = ZipArchive::new(&bytes).unwrap();
    check_sample(&parsed);
}

#[test]
fn end_record_search_skips_a_signature_inside_the_comment() {
    let mut zip = ZipWriter::new();
    zip.add_file("f", b"data", &FileOptions::default()).unwrap();
    // A fake end-record signature inside the archive comment.
    zip.set_comment("PK\u{5}\u{6} looks like an end record");
    let bytes = zip.finish().unwrap();
    let archive = ZipArchive::new(&bytes).unwrap();
    assert_eq!(archive.comment(), "PK\u{5}\u{6} looks like an end record");
    assert_eq!(
        archive.read(archive.by_name("f").unwrap()).unwrap(),
        b"data"
    );
}

// ---------------------------------------------------------------------------
// Reader errors
// ---------------------------------------------------------------------------

fn sample_archive() -> Vec<u8> {
    let mut zip = ZipWriter::new();
    let stored = FileOptions {
        compression: Compression::Stored,
        ..FileOptions::default()
    };
    zip.add_file("stored.txt", b"plain stored data", &stored)
        .unwrap();
    zip.add_file(
        "deflated.txt",
        &b"deflated data deflated data deflated data ".repeat(20),
        &FileOptions::default(),
    )
    .unwrap();
    zip.add_directory("dir", &FileOptions::default()).unwrap();
    zip.set_comment("sample");
    zip.finish().unwrap()
}

fn check_sample(archive: &ZipArchive<'_>) {
    assert_eq!(archive.len(), 3);
    assert_eq!(archive.comment(), "sample");
    let stored = archive.by_name("stored.txt").unwrap();
    assert_eq!(archive.read(stored).unwrap(), b"plain stored data");
    let deflated = archive.by_name("deflated.txt").unwrap();
    assert_eq!(deflated.method, 8);
    assert_eq!(
        archive.read(deflated).unwrap(),
        b"deflated data deflated data deflated data ".repeat(20)
    );
    assert!(archive.by_name("dir/").unwrap().is_directory);
}

#[test]
fn not_zip() {
    assert_eq!(ZipArchive::new(&[]).err(), Some(ZipError::NotZip));
    assert_eq!(ZipArchive::new(&[0u8; 21]).err(), Some(ZipError::NotZip));
    assert_eq!(ZipArchive::new(&[0u8; 1_000]).err(), Some(ZipError::NotZip));
    assert_eq!(
        ZipArchive::new(b"%PDF-1.7\n%%EOF\n this is not a zip archive at all").err(),
        Some(ZipError::NotZip)
    );
    // A bare signature without room for the rest of the record.
    assert_eq!(
        ZipArchive::new(b"PK\x05\x06\0\0\0\0").err(),
        Some(ZipError::NotZip)
    );
}

#[test]
fn multi_disk() {
    let mut bytes = MINIMAL.to_vec();
    bytes[EOCD + 4] = 1; // this disk = 1
    assert_eq!(ZipArchive::new(&bytes).err(), Some(ZipError::MultiDisk));
    let mut bytes = MINIMAL.to_vec();
    bytes[EOCD + 8] = 0; // entries on this disk != total
    assert_eq!(ZipArchive::new(&bytes).err(), Some(ZipError::MultiDisk));
    let mut bytes = MINIMAL.to_vec();
    bytes[CENTRAL + 34] = 2; // disk number start
    assert_eq!(ZipArchive::new(&bytes).err(), Some(ZipError::MultiDisk));
}

#[test]
fn truncated_and_invalid_directories() {
    // Central directory size larger than the archive.
    let mut bytes = MINIMAL.to_vec();
    bytes[EOCD + 12] = 0xFF;
    bytes[EOCD + 13] = 0xFF;
    assert!(matches!(
        ZipArchive::new(&bytes).err(),
        Some(ZipError::InvalidArchive(_) | ZipError::Truncated)
    ));
    // Directory offset pointing at garbage.
    let mut bytes = MINIMAL.to_vec();
    bytes[EOCD + 16] = 3;
    let shifted = ZipArchive::new(&bytes);
    // The reader treats the gap as prepended data and re-bases offsets,
    // which here points at the wrong place: either way it must report an
    // error rather than return wrong data.
    if let Ok(archive) = shifted {
        let entry = archive.by_name("a.txt").unwrap();
        if let Ok(out) = archive.read(entry) {
            assert_eq!(out, b"hi");
        }
    }
    // Bad central header signature.
    let mut bytes = MINIMAL.to_vec();
    bytes[CENTRAL] = b'X';
    assert!(matches!(
        ZipArchive::new(&bytes).err(),
        Some(ZipError::InvalidArchive(_))
    ));
    // More entries declared than present.
    let mut bytes = MINIMAL.to_vec();
    bytes[EOCD + 8] = 2;
    bytes[EOCD + 10] = 2;
    assert!(matches!(
        ZipArchive::new(&bytes).err(),
        Some(ZipError::Truncated | ZipError::InvalidArchive(_))
    ));
    // A huge declared count never drives an allocation.
    let mut bytes = MINIMAL.to_vec();
    bytes[EOCD + 8] = 0xFF;
    bytes[EOCD + 9] = 0xFF;
    bytes[EOCD + 10] = 0xFF;
    bytes[EOCD + 11] = 0xFE;
    assert!(ZipArchive::new(&bytes).is_err());
}

#[test]
fn entry_data_errors() {
    // Bad local header signature.
    let mut bytes = MINIMAL.to_vec();
    bytes[0] = b'X';
    let archive = ZipArchive::new(&bytes).unwrap();
    let entry = archive.entries().next().unwrap();
    assert_eq!(
        archive.read(entry),
        Err(ZipError::InvalidArchive("bad local file header signature"))
    );

    // Data running past the end of the archive.
    let mut bytes = MINIMAL.to_vec();
    bytes[CENTRAL + 20] = 0xFF; // compressed size
    bytes[CENTRAL + 24] = 0xFF; // uncompressed size
    let archive = ZipArchive::new(&bytes).unwrap();
    let entry = archive.entries().next().unwrap();
    assert_eq!(archive.read(entry), Err(ZipError::Truncated));

    // Local header offset beyond the archive.
    let mut bytes = MINIMAL.to_vec();
    bytes[CENTRAL + 44] = 0x01;
    let archive = ZipArchive::new(&bytes).unwrap();
    let entry = archive.entries().next().unwrap();
    assert_eq!(archive.read(entry), Err(ZipError::Truncated));

    // Local name length pushing the data out of range.
    let mut bytes = MINIMAL.to_vec();
    bytes[26] = 0xFF;
    let archive = ZipArchive::new(&bytes).unwrap();
    let entry = archive.entries().next().unwrap();
    assert_eq!(archive.read(entry), Err(ZipError::Truncated));
}

#[test]
fn unsupported_method() {
    for method in [1u16, 9, 12, 14, 93, 95] {
        let raw = Raw {
            method,
            ..hello(b"x")
        };
        let bytes = raw.build();
        let archive = ZipArchive::new(&bytes).unwrap();
        let entry = archive.entries().next().unwrap();
        assert_eq!(entry.method, method);
        assert_eq!(
            archive.read(entry),
            Err(ZipError::UnsupportedMethod(method))
        );
    }
}

#[test]
fn encrypted_entries() {
    // Traditional encryption (bit 0), strong encryption (bit 6), and the
    // WinZip AES method 99.
    for (flags, method) in [(0x0001u16, 8u16), (0x0041, 8), (0x0000, 99), (0x0001, 0)] {
        let raw = Raw {
            method,
            flags,
            ..hello(b"secret.txt")
        };
        let bytes = raw.build();
        let archive = ZipArchive::new(&bytes).unwrap();
        let entry = archive.entries().next().unwrap();
        assert!(entry.is_encrypted(), "flags {flags:#x} method {method}");
        assert_eq!(archive.read(entry), Err(ZipError::Encrypted));
    }
}

#[test]
fn crc_tamper_detection() {
    // Flip a stored data byte.
    let mut bytes = MINIMAL.to_vec();
    bytes[35] ^= 0x20; // "hi" -> "Hi"
    let archive = ZipArchive::new(&bytes).unwrap();
    let entry = archive.entries().next().unwrap();
    assert_eq!(
        archive.read(entry),
        Err(ZipError::ChecksumMismatch {
            expected: 0xD893_2AAC,
            actual: pdfc_flate::crc32(b"Hi"),
        })
    );
    // Change the recorded CRC instead.
    let mut bytes = MINIMAL.to_vec();
    bytes[CENTRAL + 16] ^= 1;
    let archive = ZipArchive::new(&bytes).unwrap();
    let entry = archive.entries().next().unwrap();
    assert!(matches!(
        archive.read(entry),
        Err(ZipError::ChecksumMismatch { .. })
    ));
    // Every single-byte change in a deflated payload is caught (as a CRC,
    // size or inflate error), never silently accepted.
    let data = b"0123456789 the quick brown fox ".repeat(30);
    let mut zip = ZipWriter::new();
    zip.add_file("d", &data, &FileOptions::default()).unwrap();
    let bytes = zip.finish().unwrap();
    let entry_len = {
        let archive = ZipArchive::new(&bytes).unwrap();
        archive.entries().next().unwrap().compressed_size as usize
    };
    let start = 30 + 1;
    for at in start..start + entry_len {
        for bit in [0, 3, 7] {
            let mut t = bytes.clone();
            t[at] ^= 1 << bit;
            let archive = ZipArchive::new(&t).unwrap();
            let entry = archive.entries().next().unwrap();
            match archive.read(entry) {
                // Padding bits after the final DEFLATE block are unused, so
                // flipping one legitimately changes nothing.
                Ok(out) if out == data => assert_eq!(at, start + entry_len - 1),
                Ok(out) => panic!(
                    "tampered byte {at} bit {bit} accepted ({} bytes)",
                    out.len()
                ),
                Err(
                    ZipError::ChecksumMismatch { .. }
                    | ZipError::SizeMismatch { .. }
                    | ZipError::Inflate(_)
                    | ZipError::InvalidArchive(_),
                ) => {}
                Err(e) => panic!("unexpected error {e:?}"),
            }
        }
    }
}

#[test]
fn inflate_error_is_wrapped() {
    let mut data = DEFLATED_HELLO.to_vec();
    data[0] = 0x07; // reserved block type 3
    let raw = Raw {
        data: &data,
        ..hello(b"x")
    };
    let bytes = raw.build();
    let archive = ZipArchive::new(&bytes).unwrap();
    let entry = archive.entries().next().unwrap();
    let error = archive.read(entry).unwrap_err();
    assert_eq!(error, ZipError::Inflate(InflateError::InvalidBlockType));
    let source = std::error::Error::source(&error).unwrap();
    assert_eq!(
        source.to_string(),
        InflateError::InvalidBlockType.to_string()
    );
    assert_eq!(
        ZipError::from(InflateError::DistanceTooFar),
        ZipError::Inflate(InflateError::DistanceTooFar)
    );
}

#[test]
fn size_mismatches() {
    // Stored entry whose two sizes disagree.
    let mut bytes = MINIMAL.to_vec();
    bytes[CENTRAL + 24] = 1; // uncompressed size 1
    let archive = ZipArchive::new(&bytes).unwrap();
    let entry = archive.entries().next().unwrap();
    assert_eq!(
        archive.read(entry),
        Err(ZipError::SizeMismatch {
            expected: 1,
            actual: 2
        })
    );

    // Deflate entry recording more bytes than the stream produces.
    let raw = Raw {
        uncompressed: 9,
        ..hello(b"x")
    };
    let bytes = raw.build();
    let archive = ZipArchive::new(&bytes).unwrap();
    let entry = archive.entries().next().unwrap();
    assert_eq!(
        archive.read(entry),
        Err(ZipError::SizeMismatch {
            expected: 9,
            actual: 5
        })
    );

    // Deflate entry recording fewer bytes than the stream produces: the
    // decoder stops at the recorded size.
    let raw = Raw {
        uncompressed: 4,
        ..hello(b"x")
    };
    let bytes = raw.build();
    let archive = ZipArchive::new(&bytes).unwrap();
    let entry = archive.entries().next().unwrap();
    assert_eq!(
        archive.read(entry),
        Err(ZipError::InvalidArchive(
            "entry data is larger than its recorded size"
        ))
    );

    // An implausible compression ratio is refused before decoding.
    let raw = Raw {
        uncompressed: 0x7FFF_FFFF,
        ..hello(b"x")
    };
    let bytes = raw.build();
    let archive = ZipArchive::new(&bytes).unwrap();
    let entry = archive.entries().next().unwrap();
    assert_eq!(
        archive.read(entry),
        Err(ZipError::InvalidArchive("implausible compression ratio"))
    );
}

#[test]
fn read_with_limit_boundaries() {
    let data = vec![b'q'; 10_000];
    let mut zip = ZipWriter::new();
    zip.add_file("d", &data, &FileOptions::default()).unwrap();
    zip.add_file(
        "s",
        &data,
        &FileOptions {
            compression: Compression::Stored,
            ..FileOptions::default()
        },
    )
    .unwrap();
    let bytes = zip.finish().unwrap();
    let archive = ZipArchive::new(&bytes).unwrap();
    for entry in archive.entries() {
        assert_eq!(archive.read_with_limit(entry, 10_000).unwrap(), data);
        assert_eq!(archive.read_with_limit(entry, 10_001).unwrap(), data);
        assert_eq!(
            archive.read_with_limit(entry, 9_999),
            Err(ZipError::SizeLimitExceeded {
                size: 10_000,
                limit: 9_999
            })
        );
        assert_eq!(
            archive.read_with_limit(entry, 0),
            Err(ZipError::SizeLimitExceeded {
                size: 10_000,
                limit: 0
            })
        );
    }
    // Empty entries fit a zero limit.
    let mut zip = ZipWriter::new();
    zip.add_file("e", b"", &FileOptions::default()).unwrap();
    let bytes = zip.finish().unwrap();
    let archive = ZipArchive::new(&bytes).unwrap();
    let entry = archive.entries().next().unwrap();
    assert_eq!(archive.read_with_limit(entry, 0).unwrap(), [] as [u8; 0]);
}

#[test]
fn errors_display_and_source() {
    let all = [
        ZipError::NotZip,
        ZipError::Truncated,
        ZipError::InvalidArchive("x"),
        ZipError::MultiDisk,
        ZipError::UnsupportedMethod(12),
        ZipError::Encrypted,
        ZipError::ChecksumMismatch {
            expected: 1,
            actual: 2,
        },
        ZipError::SizeMismatch {
            expected: 1,
            actual: 2,
        },
        ZipError::SizeLimitExceeded { size: 3, limit: 2 },
        ZipError::Inflate(InflateError::UnexpectedEof),
        ZipError::UnsafePath("../x".into()),
        ZipError::DuplicateName("x".into()),
        ZipError::FieldTooLong("entry name"),
        ZipError::InvalidDateTime,
    ];
    let mut seen = std::collections::HashSet::new();
    for e in &all {
        let text = e.to_string();
        assert_ne!(text, "");
        assert!(seen.insert(text), "duplicate message for {e:?}");
        let has_source = std::error::Error::source(e).is_some();
        assert_eq!(has_source, matches!(e, ZipError::Inflate(_)));
    }
    assert!(ZipError::UnsupportedMethod(12).to_string().contains("12"));
    assert!(
        ZipError::UnsafePath("../x".into())
            .to_string()
            .contains("../x")
    );
}

// ---------------------------------------------------------------------------
// is_safe_path
// ---------------------------------------------------------------------------

#[test]
fn is_safe_path_table() {
    let table: &[(&str, bool)] = &[
        ("a", true),
        ("a.txt", true),
        ("dir/", true),
        ("dir/file", true),
        ("OEBPS/content.opf", true),
        ("a/./b", true),
        ("./a", true),
        ("..a", true),
        ("a..", true),
        ("a/..b/c", true),
        ("...", true),
        ("日本語/ファイル", true),
        ("ab:c", true),
        ("1:x", true),
        ("a:b", false),
        ("", false),
        ("/", false),
        ("/etc/passwd", false),
        ("..", false),
        ("../a", false),
        ("a/..", false),
        ("a/../b", false),
        ("a/b/../../..", false),
        ("C:", false),
        ("C:evil.txt", false),
        ("c:/windows", false),
        ("z:\\x", false),
        ("a\\b", false),
        ("\\server\\share", false),
        ("a\0b", false),
        ("\0", false),
    ];
    for &(name, safe) in table {
        assert_eq!(is_safe_path(name), safe, "{name:?}");
    }
}

// ---------------------------------------------------------------------------
// Robustness
// ---------------------------------------------------------------------------

/// Opens `bytes` and tries to read every entry with a small limit; only
/// checks that nothing panics and that successful reads respect the limit.
fn exercise(bytes: &[u8]) {
    if let Ok(archive) = ZipArchive::new(bytes) {
        let _ = archive.comment();
        for entry in archive.entries() {
            let _ = archive.by_name(&entry.name);
            if let Ok(out) = archive.read_with_limit(entry, 1 << 20) {
                assert!(out.len() <= 1 << 20);
                assert_eq!(out.len() as u64, entry.uncompressed_size);
            }
        }
    }
}

#[test]
fn every_truncation_never_panics() {
    let bytes = sample_archive();
    for cut in 0..bytes.len() {
        exercise(&bytes[..cut]);
        exercise(&bytes[cut..]);
    }
    // Cutting the end record off leaves no archive.
    assert_eq!(
        ZipArchive::new(&bytes[..bytes.len() - 30]).err(),
        Some(ZipError::NotZip)
    );
}

#[test]
fn mutations_never_panic() {
    let mut rng = Rng(0x2112_5EED);
    let sources = [sample_archive(), MINIMAL.to_vec(), hello(b"h").build()];
    for source in &sources {
        for _ in 0..1_500 {
            let mut t = source.clone();
            for _ in 0..=rng.below(4) {
                let at = rng.below(t.len());
                match rng.below(3) {
                    0 => t[at] ^= 1 << rng.below(8),
                    1 => t[at] = rng.next() as u8,
                    _ => t[at] = [0x00, 0xFF, 0x7F, 0x80][rng.below(4)],
                }
            }
            exercise(&t);
        }
    }
}

#[test]
fn mutated_size_fields_never_panic() {
    // Target the size, offset and length fields specifically.
    let base = sample_archive();
    let mut rng = Rng(77);
    let fields: Vec<usize> = {
        let mut f = Vec::new();
        for start in find_all(&base, b"PK\x01\x02") {
            f.extend([20, 24, 28, 30, 32, 34, 42].map(|o| start + o));
        }
        let eocd = find_all(&base, b"PK\x05\x06")[0];
        f.extend([8, 10, 12, 16, 20].map(|o| eocd + o));
        for start in find_all(&base, b"PK\x03\x04") {
            f.extend([18, 22, 26, 28].map(|o| start + o));
        }
        f
    };
    for &field in &fields {
        for value in [0u8, 1, 0x7F, 0x80, 0xFE, 0xFF] {
            for width in [1usize, 2] {
                let mut t = base.clone();
                for k in 0..width {
                    if let Some(b) = t.get_mut(field + k) {
                        *b = value;
                    }
                }
                exercise(&t);
            }
        }
        let mut t = base.clone();
        t[field] = rng.next() as u8;
        exercise(&t);
    }
}

#[test]
fn random_bytes_with_end_record_never_panic() {
    let mut rng = Rng(31337);
    for _ in 0..2_000 {
        let len = rng.below(200);
        let mut t: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        // Append a random end record so parsing gets past the search.
        t.extend_from_slice(b"PK\x05\x06");
        for _ in 0..18 {
            t.push(if rng.below(2) == 0 {
                0
            } else {
                rng.next() as u8
            });
        }
        // Keep the comment length consistent half of the time.
        if rng.below(2) == 0 {
            let n = t.len();
            t[n - 2] = 0;
            t[n - 1] = 0;
        }
        exercise(&t);
    }
}
