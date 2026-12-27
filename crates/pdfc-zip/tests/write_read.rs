//! Writer -> reader round trips and the writer's on-disk layout (PKWARE
//! APPNOTE.TXT 6.3.10 §4.3), including EPUB's stored `mimetype` rule,
//! permissions, timestamps, comments, name validation and ZIP64 by count.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use pdfc_zip::{Compression, DosDateTime, FileOptions, ZipArchive, ZipError, ZipWriter};

/// Deterministic xorshift64 generator.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.next() as u8).collect()
    }
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// The fields of one central directory header (APPNOTE §4.3.12) that the
/// public reader API does not expose.
#[derive(Debug)]
struct Central {
    made_by: u16,
    needed: u16,
    flags: u16,
    method: u16,
    external: u32,
    local_offset: u32,
    name: Vec<u8>,
    comment: Vec<u8>,
}

/// Walks the central directory of a classic (non-ZIP64) archive.
fn central_headers(zip: &[u8]) -> Vec<Central> {
    // The end record is the last 22 bytes plus the archive comment.
    let eocd = (0..=zip.len() - 22)
        .rev()
        .find(|&p| u32_at(zip, p) == 0x0605_4B50)
        .unwrap();
    let count = usize::from(u16_at(zip, eocd + 10));
    let mut pos = u32_at(zip, eocd + 16) as usize;
    let mut out = Vec::new();
    for _ in 0..count {
        assert_eq!(u32_at(zip, pos), 0x0201_4B50);
        let name_len = usize::from(u16_at(zip, pos + 28));
        let extra_len = usize::from(u16_at(zip, pos + 30));
        let comment_len = usize::from(u16_at(zip, pos + 32));
        let name_start = pos + 46;
        let comment_start = name_start + name_len + extra_len;
        out.push(Central {
            made_by: u16_at(zip, pos + 4),
            needed: u16_at(zip, pos + 6),
            flags: u16_at(zip, pos + 8),
            method: u16_at(zip, pos + 10),
            external: u32_at(zip, pos + 38),
            local_offset: u32_at(zip, pos + 42),
            name: zip[name_start..name_start + name_len].to_vec(),
            comment: zip[comment_start..comment_start + comment_len].to_vec(),
        });
        pos = comment_start + comment_len;
    }
    out
}

fn stored() -> FileOptions {
    FileOptions {
        compression: Compression::Stored,
        ..FileOptions::default()
    }
}

fn deflate(level: u8) -> FileOptions {
    FileOptions {
        compression: Compression::Deflate { level },
        ..FileOptions::default()
    }
}

fn text(len: usize) -> Vec<u8> {
    b"%PDF-1.7 1 0 obj << /Type /Page >> endobj stream BT ET endstream\n"
        .iter()
        .copied()
        .cycle()
        .take(len)
        .collect()
}

// ---------------------------------------------------------------------------
// Round trips
// ---------------------------------------------------------------------------

#[test]
fn round_trip_stored_and_deflate_at_every_level() {
    let mut rng = Rng(0x21);
    let inputs = [
        Vec::new(),
        vec![b'x'],
        text(10_000),
        rng.bytes(5_000),
        vec![0u8; 70_000],
    ];
    let mut zip = ZipWriter::new();
    let mut expected = Vec::new();
    for (i, data) in inputs.iter().enumerate() {
        let name = format!("stored/{i}.bin");
        zip.add_file(&name, data, &stored()).unwrap();
        expected.push((name, data.clone()));
        for level in 0..=10 {
            let name = format!("deflate-{level}/{i}.bin");
            zip.add_file(&name, data, &deflate(level)).unwrap();
            expected.push((name, data.clone()));
        }
    }
    let bytes = zip.finish().unwrap();
    let archive = ZipArchive::new(&bytes).unwrap();
    assert_eq!(archive.len(), expected.len());
    assert!(!archive.is_empty());
    for ((name, data), entry) in expected.iter().zip(archive.entries()) {
        assert_eq!(&entry.name, name, "entries keep insertion order");
        assert_eq!(&archive.read(entry).unwrap(), data, "{name}");
        assert_eq!(entry.uncompressed_size, data.len() as u64);
        assert_eq!(entry.crc32, pdfc_flate::crc32(data));
        assert!(!entry.is_directory);
        assert!(!entry.is_encrypted());
        assert_eq!(archive.by_name(name), Some(entry));
    }
}

#[test]
fn compression_method_choice() {
    let mut zip = ZipWriter::new();
    zip.add_file("text", &text(20_000), &FileOptions::default())
        .unwrap();
    zip.add_file("random", &Rng(5).bytes(20_000), &FileOptions::default())
        .unwrap();
    zip.add_file("empty", b"", &FileOptions::default()).unwrap();
    zip.add_file("level0", &text(1_000), &deflate(0)).unwrap();
    zip.add_file("stored", &text(1_000), &stored()).unwrap();
    let bytes = zip.finish().unwrap();
    let archive = ZipArchive::new(&bytes).unwrap();
    let method = |name: &str| archive.by_name(name).unwrap().method;
    // Compressible data is deflated.
    assert_eq!(method("text"), 8);
    let entry = archive.by_name("text").unwrap();
    assert!(entry.compressed_size < entry.uncompressed_size / 4);
    // Data that would not shrink is stored instead.
    assert_eq!(method("random"), 0);
    assert_eq!(method("empty"), 0);
    // Level 0 means stored.
    assert_eq!(method("level0"), 0);
    assert_eq!(method("stored"), 0);
    for name in ["random", "empty", "level0", "stored"] {
        let e = archive.by_name(name).unwrap();
        assert_eq!(e.compressed_size, e.uncompressed_size, "{name}");
    }
}

#[test]
fn empty_archive() {
    let bytes = ZipWriter::new().finish().unwrap();
    // Just the 22-byte end record.
    assert_eq!(bytes.len(), 22);
    assert_eq!(&bytes[..4], b"PK\x05\x06");
    let archive = ZipArchive::new(&bytes).unwrap();
    assert!(archive.is_empty());
    assert_eq!(archive.len(), 0);
    assert_eq!(archive.comment(), "");
    assert_eq!(archive.entries().count(), 0);
    assert!(archive.by_name("x").is_none());
}

#[test]
fn directories() {
    let mut zip = ZipWriter::new();
    zip.add_directory("OEBPS", &FileOptions::default()).unwrap();
    zip.add_directory("META-INF/", &FileOptions::default())
        .unwrap();
    zip.add_file("OEBPS/a.xhtml", b"<html/>", &FileOptions::default())
        .unwrap();
    zip.add_directory("deep/nested/dir", &FileOptions::default())
        .unwrap();
    let bytes = zip.finish().unwrap();
    let archive = ZipArchive::new(&bytes).unwrap();
    let names: Vec<_> = archive.entries().map(|e| e.name.as_str()).collect();
    assert_eq!(
        names,
        ["OEBPS/", "META-INF/", "OEBPS/a.xhtml", "deep/nested/dir/"]
    );
    for entry in archive.entries() {
        let is_dir = entry.name.ends_with('/');
        assert_eq!(entry.is_directory, is_dir, "{}", entry.name);
        if is_dir {
            assert_eq!(entry.uncompressed_size, 0);
            assert_eq!(entry.method, 0);
            assert_eq!(archive.read(entry).unwrap(), [] as [u8; 0]);
        }
    }
    // MS-DOS directory attribute (0x10) is set on directories.
    for c in central_headers(&bytes) {
        let is_dir = c.name.ends_with(b"/");
        assert_eq!(c.external & 0x10 != 0, is_dir);
    }
}

#[test]
fn unicode_names_set_the_utf8_flag() {
    let names = [
        "café/naïve.txt",
        "日本語/ファイル.pdf",
        "emoji-🎉.txt",
        "ascii.txt",
    ];
    let mut zip = ZipWriter::new();
    for name in names {
        zip.add_file(name, name.as_bytes(), &FileOptions::default())
            .unwrap();
    }
    let bytes = zip.finish().unwrap();
    let archive = ZipArchive::new(&bytes).unwrap();
    for (name, entry) in names.iter().zip(archive.entries()) {
        assert_eq!(&entry.name, name);
        assert_eq!(archive.read(entry).unwrap(), name.as_bytes());
    }
    for (c, name) in central_headers(&bytes).iter().zip(names) {
        assert_eq!(c.name, name.as_bytes());
        // General-purpose bit 11: language encoding (UTF-8), APPNOTE 4.4.4.
        assert_eq!(c.flags & 0x0800 != 0, !name.is_ascii(), "{name}");
        let local = c.local_offset as usize;
        assert_eq!(u16_at(&bytes, local + 6), c.flags, "local flags agree");
    }
}

#[test]
fn comments() {
    let mut zip = ZipWriter::new();
    let with_comment = FileOptions {
        comment: Some("entry comment ✓".into()),
        ..FileOptions::default()
    };
    zip.add_file("a.txt", b"a", &with_comment).unwrap();
    zip.add_file("b.txt", b"b", &FileOptions::default())
        .unwrap();
    zip.set_comment("first");
    zip.set_comment("archive comment: Ünïcödé");
    let bytes = zip.finish().unwrap();
    let archive = ZipArchive::new(&bytes).unwrap();
    assert_eq!(archive.comment(), "archive comment: Ünïcödé");
    assert!(bytes.ends_with("archive comment: Ünïcödé".as_bytes()));
    assert_eq!(
        archive.read(archive.by_name("a.txt").unwrap()).unwrap(),
        b"a"
    );

    let central = central_headers(&bytes);
    assert_eq!(central[0].comment, "entry comment ✓".as_bytes());
    // A non-ASCII comment also sets the UTF-8 flag.
    assert_ne!(central[0].flags & 0x0800, 0);
    assert_eq!(central[1].comment, [] as [u8; 0]);
}

#[test]
fn maximum_length_comments_and_names() {
    let mut zip = ZipWriter::new();
    let long_name = "n".repeat(65_535);
    let options = FileOptions {
        comment: Some("c".repeat(65_535)),
        ..FileOptions::default()
    };
    zip.add_file(&long_name, b"data", &options).unwrap();
    zip.set_comment(&"z".repeat(65_535));
    let bytes = zip.finish().unwrap();
    let archive = ZipArchive::new(&bytes).unwrap();
    assert_eq!(archive.comment().len(), 65_535);
    let entry = archive.by_name(&long_name).unwrap();
    assert_eq!(archive.read(entry).unwrap(), b"data");
}

#[test]
fn unix_permissions() {
    let mut zip = ZipWriter::new();
    let mode = |m: u32| FileOptions {
        unix_permissions: Some(m),
        ..FileOptions::default()
    };
    zip.add_file("script.sh", b"#!/bin/sh\n", &mode(0o755))
        .unwrap();
    zip.add_file("readonly.txt", b"r", &mode(0o444)).unwrap();
    zip.add_file("typed.txt", b"t", &mode(0o100_600)).unwrap();
    zip.add_file("plain.txt", b"p", &FileOptions::default())
        .unwrap();
    zip.add_directory("bin", &mode(0o750)).unwrap();
    let bytes = zip.finish().unwrap();

    let central = central_headers(&bytes);
    let host = |c: &Central| c.made_by >> 8;
    let unix_mode = |c: &Central| c.external >> 16;
    // Host system 3 (Unix) when permissions are given (APPNOTE 4.4.2).
    assert_eq!(host(&central[0]), 3);
    assert_eq!(unix_mode(&central[0]), 0o100_755);
    assert_eq!(unix_mode(&central[1]), 0o100_444);
    assert_eq!(unix_mode(&central[2]), 0o100_600);
    assert_eq!(host(&central[3]), 0);
    assert_eq!(central[3].external, 0);
    assert_eq!(host(&central[4]), 3);
    assert_eq!(unix_mode(&central[4]), 0o040_750);
    assert_ne!(central[4].external & 0x10, 0);

    let archive = ZipArchive::new(&bytes).unwrap();
    assert!(archive.by_name("bin/").unwrap().is_directory);
    assert!(!archive.by_name("script.sh").unwrap().is_directory);
}

#[test]
fn dates_round_trip() {
    let times = [
        DosDateTime::default(),
        DosDateTime {
            year: 2026,
            month: 12,
            day: 10,
            hour: 23,
            minute: 59,
            second: 58,
        },
        DosDateTime {
            year: 2107,
            month: 12,
            day: 31,
            hour: 23,
            minute: 59,
            second: 58,
        },
        DosDateTime {
            year: 2000,
            month: 2,
            day: 29,
            hour: 12,
            minute: 30,
            second: 0,
        },
    ];
    let mut zip = ZipWriter::new();
    for (i, &modified) in times.iter().enumerate() {
        let options = FileOptions {
            modified,
            ..FileOptions::default()
        };
        zip.add_file(&format!("{i}"), b"x", &options).unwrap();
    }
    // Odd seconds are rounded down (two-second resolution).
    let odd = DosDateTime {
        year: 1999,
        month: 7,
        day: 4,
        hour: 9,
        minute: 8,
        second: 59,
    };
    zip.add_file(
        "odd",
        b"x",
        &FileOptions {
            modified: odd,
            ..FileOptions::default()
        },
    )
    .unwrap();
    let bytes = zip.finish().unwrap();
    let archive = ZipArchive::new(&bytes).unwrap();
    for (i, &t) in times.iter().enumerate() {
        assert_eq!(archive.by_name(&format!("{i}")).unwrap().modified, t);
    }
    assert_eq!(
        archive.by_name("odd").unwrap().modified,
        DosDateTime { second: 58, ..odd }
    );
    // Packed fields for the default (1980-01-01 00:00:00), APPNOTE 4.4.6:
    // time 0, date (0 << 9) | (1 << 5) | 1 = 0x0021.
    let local = &bytes[..30];
    assert_eq!(u16_at(local, 10), 0);
    assert_eq!(u16_at(local, 12), 0x0021);
}

#[test]
fn dos_date_time_ordering_and_default() {
    let a = DosDateTime::default();
    let b = DosDateTime { year: 1981, ..a };
    assert!(a < b);
    assert_eq!(a.year, 1980);
    assert_eq!(
        (a.month, a.day, a.hour, a.minute, a.second),
        (1, 1, 0, 0, 0)
    );
}

#[test]
fn invalid_dates_are_rejected() {
    let base = DosDateTime::default();
    let bad = [
        DosDateTime { year: 1979, ..base },
        DosDateTime { year: 2108, ..base },
        DosDateTime { month: 0, ..base },
        DosDateTime { month: 13, ..base },
        DosDateTime { day: 0, ..base },
        DosDateTime { day: 32, ..base },
        DosDateTime { hour: 24, ..base },
        DosDateTime { minute: 60, ..base },
        DosDateTime { second: 60, ..base },
    ];
    for modified in bad {
        let options = FileOptions {
            modified,
            ..FileOptions::default()
        };
        let mut zip = ZipWriter::new();
        assert_eq!(
            zip.add_file("f", b"x", &options),
            Err(ZipError::InvalidDateTime),
            "{modified:?}"
        );
        assert_eq!(
            zip.add_directory("d", &options),
            Err(ZipError::InvalidDateTime)
        );
    }
}

// ---------------------------------------------------------------------------
// EPUB layout (EPUB OCF 3.x §4.3: `mimetype` first, stored, no extra field)
// ---------------------------------------------------------------------------

#[test]
fn epub_mimetype_layout() {
    let mut zip = ZipWriter::new();
    zip.add_file("mimetype", b"application/epub+zip", &stored())
        .unwrap();
    zip.add_directory("META-INF", &FileOptions::default())
        .unwrap();
    zip.add_file(
        "META-INF/container.xml",
        &text(2_000),
        &FileOptions::default(),
    )
    .unwrap();
    zip.add_file("OEBPS/content.opf", &text(3_000), &FileOptions::default())
        .unwrap();
    let bytes = zip.finish().unwrap();

    assert_eq!(&bytes[0..4], b"PK\x03\x04");
    assert_eq!(u16_at(&bytes, 6) & 0x0001, 0, "not encrypted");
    assert_eq!(u16_at(&bytes, 6) & 0x0008, 0, "no data descriptor");
    assert_eq!(u16_at(&bytes, 8), 0, "method 0 (stored)");
    assert_eq!(u32_at(&bytes, 18), 20, "compressed size");
    assert_eq!(u32_at(&bytes, 22), 20, "uncompressed size");
    assert_eq!(u16_at(&bytes, 26), 8, "name length");
    assert_eq!(u16_at(&bytes, 28), 0, "extra field length");
    assert_eq!(&bytes[30..38], b"mimetype");
    assert_eq!(&bytes[38..58], b"application/epub+zip");

    let archive = ZipArchive::new(&bytes).unwrap();
    let first = archive.entries().next().unwrap();
    assert_eq!(first.name, "mimetype");
    assert_eq!(first.method, 0);
    assert_eq!(archive.read(first).unwrap(), b"application/epub+zip");
}

// ---------------------------------------------------------------------------
// Writer validation
// ---------------------------------------------------------------------------

#[test]
fn duplicate_names_are_rejected() {
    let mut zip = ZipWriter::new();
    zip.add_file("a.txt", b"1", &FileOptions::default())
        .unwrap();
    assert_eq!(
        zip.add_file("a.txt", b"2", &FileOptions::default()),
        Err(ZipError::DuplicateName("a.txt".into()))
    );
    zip.add_directory("dir", &FileOptions::default()).unwrap();
    assert_eq!(
        zip.add_directory("dir/", &FileOptions::default()),
        Err(ZipError::DuplicateName("dir/".into()))
    );
    assert_eq!(
        zip.add_directory("dir", &FileOptions::default()),
        Err(ZipError::DuplicateName("dir/".into()))
    );
    // Names differing only in case are distinct.
    zip.add_file("A.txt", b"3", &FileOptions::default())
        .unwrap();
    // A file "dir" and the directory "dir/" are distinct names.
    zip.add_file("dir", b"4", &FileOptions::default()).unwrap();
    // A failed add leaves the archive intact.
    let bytes = zip.finish().unwrap();
    let archive = ZipArchive::new(&bytes).unwrap();
    assert_eq!(archive.len(), 4);
    assert_eq!(
        archive.read(archive.by_name("a.txt").unwrap()).unwrap(),
        b"1"
    );
}

#[test]
fn unsafe_names_are_rejected() {
    let unsafe_names = [
        "",
        "/etc/passwd",
        "../evil",
        "a/../../evil",
        "a/..",
        "..",
        "C:evil",
        "c:/windows/evil",
        "a\\b",
        "..\\evil",
        "nul\0byte",
    ];
    for name in unsafe_names {
        let mut zip = ZipWriter::new();
        assert_eq!(
            zip.add_file(name, b"x", &FileOptions::default()),
            Err(ZipError::UnsafePath(name.into())),
            "{name:?}"
        );
        assert!(
            matches!(
                zip.add_directory(name, &FileOptions::default()),
                Err(ZipError::UnsafePath(_))
            ),
            "{name:?}"
        );
    }
    // A file name may not end in '/' (that is a directory).
    let mut zip = ZipWriter::new();
    assert_eq!(
        zip.add_file("dir/", b"x", &FileOptions::default()),
        Err(ZipError::UnsafePath("dir/".into()))
    );
}

#[test]
fn field_length_limits() {
    let mut zip = ZipWriter::new();
    let long = "n".repeat(65_536);
    assert_eq!(
        zip.add_file(&long, b"x", &FileOptions::default()),
        Err(ZipError::FieldTooLong("entry name"))
    );
    let options = FileOptions {
        comment: Some("c".repeat(65_536)),
        ..FileOptions::default()
    };
    assert_eq!(
        zip.add_file("f", b"x", &options),
        Err(ZipError::FieldTooLong("entry comment"))
    );
    assert_eq!(
        zip.add_directory("d", &options),
        Err(ZipError::FieldTooLong("entry comment"))
    );
    zip.set_comment(&"z".repeat(65_536));
    assert_eq!(zip.finish(), Err(ZipError::FieldTooLong("archive comment")));
}

#[test]
fn file_options_default() {
    let options = FileOptions::default();
    assert_eq!(options.compression, Compression::Deflate { level: 6 });
    assert_eq!(options.modified, DosDateTime::default());
    assert_eq!(options.unix_permissions, None);
    assert_eq!(options.comment, None);
    let debug = format!("{:?}", ZipWriter::new());
    assert!(debug.contains("ZipWriter"));
}

#[test]
fn version_needed_fields() {
    let mut zip = ZipWriter::new();
    zip.add_file("s", b"stored", &stored()).unwrap();
    zip.add_file("d", &text(5_000), &FileOptions::default())
        .unwrap();
    let bytes = zip.finish().unwrap();
    let central = central_headers(&bytes);
    // APPNOTE 4.4.3.2: 1.0 for stored, 2.0 for deflate.
    assert_eq!((central[0].method, central[0].needed), (0, 10));
    assert_eq!((central[1].method, central[1].needed), (8, 20));
    for c in &central {
        assert_eq!(u16_at(&bytes, c.local_offset as usize + 4), c.needed);
    }
}

// ---------------------------------------------------------------------------
// ZIP64 by entry count (APPNOTE 4.4.21, 4.3.14, 4.3.15)
// ---------------------------------------------------------------------------

fn many_entries(count: usize) -> Vec<u8> {
    let mut zip = ZipWriter::new();
    for i in 0..count {
        zip.add_file(&format!("{i:x}"), &[i as u8], &stored())
            .unwrap();
    }
    zip.finish().unwrap()
}

#[test]
fn just_below_zip64_count() {
    let bytes = many_entries(65_534);
    let eocd = bytes.len() - 22;
    assert_eq!(u16_at(&bytes, eocd + 10), 65_534);
    // No ZIP64 locator before the end record.
    assert_ne!(u32_at(&bytes, eocd - 20), 0x0706_4B50);
    let archive = ZipArchive::new(&bytes).unwrap();
    assert_eq!(archive.len(), 65_534);
}

#[test]
fn zip64_by_entry_count() {
    for count in [65_535usize, 65_537] {
        let bytes = many_entries(count);
        let eocd = bytes.len() - 22;
        assert_eq!(u32_at(&bytes, eocd), 0x0605_4B50);
        assert_eq!(u16_at(&bytes, eocd + 8), 0xFFFF, "count {count}");
        assert_eq!(u16_at(&bytes, eocd + 10), 0xFFFF);
        // Locator, then the ZIP64 end record it points to.
        let locator = eocd - 20;
        assert_eq!(u32_at(&bytes, locator), 0x0706_4B50);
        let record = u64::from_le_bytes(bytes[locator + 8..locator + 16].try_into().unwrap());
        let record = usize::try_from(record).unwrap();
        assert_eq!(record, locator - 56);
        assert_eq!(u32_at(&bytes, record), 0x0606_4B50);
        let total = u64::from_le_bytes(bytes[record + 32..record + 40].try_into().unwrap());
        assert_eq!(total, count as u64);

        let archive = ZipArchive::new(&bytes).unwrap();
        assert_eq!(archive.len(), count);
        for i in [0usize, 1, 65_534, count - 1] {
            let entry = archive.by_name(&format!("{i:x}")).unwrap();
            assert_eq!(archive.read(entry).unwrap(), [i as u8]);
        }
    }
}
