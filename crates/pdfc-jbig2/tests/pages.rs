//! Original T.88 embedded streams with independent lossless sample checks.

use pdfc_jbig2::{Error, decode};

// libtiff 4.7.0 Group 4 strip of 17×9 bits, bit i set when
// (23*i + 29*floor(i/17)) mod 256 exceeds 127. Includes unaligned EOFB.
const STRIP: &[u8] = &[
    0x3c, 0x52, 0x6a, 0xcf, 0x14, 0x19, 0x3e, 0x60, 0x8a, 0xe2, 0x79, 0x27, 0xc4, 0xc7, 0x36, 0x67,
    0xb2, 0x6b, 0x9e, 0x30, 0xd9, 0x3e, 0x26, 0x6a, 0x70, 0xcf, 0x20, 0x01, 0x00, 0x10,
];

fn segment(stream: &mut Vec<u8>, number: u32, kind: u8, body: &[u8]) {
    stream.extend(number.to_be_bytes());
    stream.extend([kind, 0, 1]);
    stream.extend((body.len() as u32).to_be_bytes());
    stream.extend(body);
}

fn page(w: u32, h: u32, flags: u8) -> Vec<u8> {
    let mut body = Vec::from(w.to_be_bytes());
    body.extend(h.to_be_bytes());
    body.extend([0; 8]);
    body.extend([flags, 0, 0]);
    let mut stream = Vec::new();
    segment(&mut stream, 0, 48, &body);
    stream
}

fn region(rect: [u32; 4], op: u8, mmr: &[u8]) -> Vec<u8> {
    let mut body: Vec<_> = rect.into_iter().flat_map(u32::to_be_bytes).collect();
    body.extend([op, 1]);
    body.extend(mmr);
    body
}

#[test]
fn overlapping_or_and_replace_across_bytes() -> Result<(), Error> {
    let mut data = page(20, 10, 64);
    segment(&mut data, 1, 38, &region([17, 9, 1, 1], 0, STRIP));
    segment(&mut data, 2, 39, &region([5, 2, 7, 2], 4, &[0xc0]));
    segment(&mut data, 3, 49, &[]);
    let image = decode(&data, &[], 20, 10, 59)?;
    // MuPDF 1.26.5 JBIG2Decode stream output with unused low nibbles cleared.
    assert_eq!(
        image.samples,
        [
            0xff, 0xff, 0xf0, 0xfe, 0x07, 0xf0, 0x87, 0xf0, 0x70, 0xf1, 0xfe, 0x30, 0xbf, 0x07,
            0xf0, 0x83, 0xf0, 0x70, 0xf8, 0x3f, 0x30, 0x9f, 0x83, 0xf0, 0xc1, 0xf8, 0x30, 0xfc,
            0x1f, 0xb0,
        ]
    );
    assert_eq!(image.work_bytes, 59);
    assert_eq!(decode(&data, &[], 20, 10, 58), Err(Error::Limit));
    Ok(())
}

#[test]
fn known_length_with_or_without_eofb() -> Result<(), Error> {
    for strip in [STRIP, &STRIP[..27]] {
        let mut data = page(17, 9, 0);
        segment(&mut data, 9, 38, &region([17, 9, 0, 0], 0, strip));
        let image = decode(&data, &[], 17, 9, 54)?;
        for i in 0..153 {
            let sample = (image.samples[i / 17 * 3 + i % 17 / 8] >> (7 - i % 17 % 8)) & 1;
            assert_eq!(sample, u8::from((23 * i + 29 * (i / 17)) % 256 <= 127));
        }
        assert!(
            image
                .samples
                .as_chunks::<3>()
                .0
                .iter()
                .all(|row| matches!(row[2], 0 | 128))
        );
    }
    Ok(())
}

#[test]
fn black_background_and_long_association() -> Result<(), Error> {
    let mut data = page(9, 1, 68);
    segment(&mut data, 1, 38, &region([9, 1, 0, 0], 0, &[0x80]));
    segment(&mut data, 2, 39, &region([3, 1, 6, 0], 4, &[0x80]));
    data[4] |= 64;
    data.splice(6..6, [0, 0, 0]);
    assert_eq!(decode(&data, &[], 9, 1, 5)?.samples, [3, 128]);
    Ok(())
}

#[test]
fn truncation_and_invalid_coded_tails() {
    let mut data = page(17, 9, 0);
    let boundary = data.len();
    segment(&mut data, 1, 38, &region([17, 9, 0, 0], 0, STRIP));
    for length in 0..data.len() {
        if length != boundary {
            assert_eq!(
                decode(&data[..length], &[], 17, 9, 54),
                Err(Error::Malformed)
            );
        }
    }
    for length in [0, 1, 25, 26, 28, 29] {
        data.truncate(boundary);
        segment(
            &mut data,
            1,
            38,
            &region([17, 9, 0, 0], 0, &STRIP[..length]),
        );
        assert!(decode(&data, &[], 17, 9, 54).is_err());
    }
    for tail in [
        &[0x81][..],
        &[0x80, 0],
        &[0x80, 0, 0, 0],
        &[0x80, 0, 0, 0, 0],
    ] {
        let mut stream = page(1, 1, 0);
        segment(&mut stream, 1, 38, &region([1, 1, 0, 0], 0, tail));
        assert_eq!(decode(&stream, &[], 1, 1, 2), Err(Error::Malformed));
    }
}

#[test]
fn framing_and_unsupported_features() {
    use Error::{Malformed, Unsupported};
    let mut stream = page(1, 1, 0);
    assert_eq!(decode(&stream, &[1], 1, 1, 2), Err(Unsupported));
    assert_eq!(decode(&stream, &[], 1, 2, 2), Err(Malformed));
    segment(&mut stream, 1, 38, &region([1, 1, 0, 0], 0, &[128]));
    for (offset, value, error) in [
        (5, 2, Malformed),
        (5, 32, Unsupported),
        (5, 160, Malformed),
        (6, 0, Malformed),
        (27, 128, Malformed),
        (27, 8, Unsupported),
        (28, 128, Unsupported),
        (33, 0, Malformed),
        (34, 40, Unsupported),
        (35, 224, Unsupported),
        (36, 2, Malformed),
        (57, 4, Malformed),
        (57, 1, Unsupported),
        (57, 128, Malformed),
        (58, 0, Unsupported),
        (58, 3, Malformed),
    ] {
        let mut data = stream.clone();
        data[offset] = value;
        assert_eq!(decode(&data, &[], 1, 1, 2), Err(error), "offset {offset}");
    }
    for (kind, body) in [
        (48, vec![]),
        (49, vec![1]),
        (38, region([1, 1, u32::MAX, 0], 0, &[128])),
        (39, region([1, 1, 0, 1], 0, &[128])),
    ] {
        let mut data = stream.clone();
        segment(&mut data, 2, kind, &body);
        assert_eq!(decode(&data, &[], 1, 1, 4), Err(Malformed));
    }
    segment(&mut stream, 2, 49, &[]);
    segment(&mut stream, 3, 49, &[]);
    assert_eq!(decode(&stream, &[], 1, 1, 4), Err(Malformed));
    stream[37..41].fill(255);
    assert_eq!(decode(&stream, &[], 1, 1, 4), Err(Unsupported));
}

#[test]
fn exact_dimensions_and_segment_limits() -> Result<(), Error> {
    let budget = 1 << 21;
    assert_eq!(
        decode(&page(16384, 1024, 0), &[], 16384, 1024, budget)?.work_bytes,
        budget
    );
    for (w, h) in [(16385, 1), (1, 16385), (16384, 1025), (u32::MAX, 1)] {
        assert_eq!(decode(&page(w, h, 0), &[], w, h, budget), Err(Error::Limit));
    }
    assert_eq!(decode(&page(0, 1, 0), &[], 0, 1, 1), Err(Error::Malformed));
    let mut data = page(1, 1, 0);
    let white = region([1, 1, 0, 0], 0, &[128]);
    for n in 1..4096 {
        segment(&mut data, n, 38, &white);
    }
    assert_eq!(decode(&data, &[], 1, 1, 4096)?.work_bytes, 4096);
    segment(&mut data, 4096, 49, &[]);
    assert_eq!(decode(&data, &[], 1, 1, 4096), Err(Error::Limit));
    Ok(())
}

#[test]
fn encoded_input_limit_precedes_parsing() {
    let mut data = vec![0; 32 * 1024 * 1024 + 1];
    assert_eq!(decode(&data, &[], 1, 1, 2), Err(Error::Limit));
    data.pop();
    assert_eq!(decode(&data, &[], 1, 1, 2), Err(Error::Malformed));
}

#[test]
fn arithmetic_templates() -> Result<(), Error> {
    // PyMuPDF JBIG2Decode output for all four templates with prediction off and on.
    for (i, coded) in [
        &[
            172, 115, 131, 231, 93, 164, 228, 169, 155, 101, 142, 106, 203, 160, 37, 159, 98, 255,
            172,
        ][..],
        &[
            173, 2, 232, 40, 142, 210, 114, 84, 205, 178, 199, 53, 101, 208, 18, 207, 176, 255, 172,
        ][..],
        &[
            173, 63, 184, 141, 29, 164, 228, 169, 69, 100, 142, 106, 144, 246, 18, 207, 176, 255,
            172,
        ][..],
        &[
            172, 115, 131, 231, 93, 164, 228, 168, 158, 62, 105, 201, 234, 30, 135, 214, 203, 255,
            172,
        ][..],
        &[
            43, 114, 10, 103, 116, 137, 92, 155, 214, 173, 237, 253, 255, 172,
        ][..],
        &[
            44, 1, 114, 32, 174, 68, 174, 77, 235, 86, 246, 224, 255, 172,
        ][..],
        &[
            44, 62, 63, 13, 52, 137, 92, 155, 211, 253, 229, 102, 255, 172,
        ][..],
        &[
            43, 114, 10, 103, 116, 137, 92, 155, 206, 240, 202, 118, 255, 172,
        ][..],
    ]
    .into_iter()
    .enumerate()
    {
        let f = i as u8 * 2;
        let mut p = page(16, 8, 0);
        let mut b = region([16, 8, 0, 0], 0, &[]);
        b[17] = f;
        b.extend(match f & 6 {
            0 => &[3, 255, 253, 255, 2, 254, 254, 254][..],
            2 => &[3, 255],
            _ => &[2, 255],
        });
        b.extend(coded);
        let expected = if f < 8 {
            0x40b9_331e_8d44_8717_8473_7935_74f7_75a6_u128
        } else {
            0x40b9_331e_331e_331e_8d44_8717_8717_8473
        };
        segment(&mut p, 1, 38, &b);
        assert_eq!(
            decode(&p, &[], 16, 8, 65568)?.samples,
            expected.to_be_bytes()
        );
    }
    Ok(())
}

// A direct template 3 dictionary containing two 3x3 glyphs. The first
// export run skips zero entries and the second exports both.
const GLOBAL: &[u8] = &[
    0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 20, 12, 0, 2, 255, 0, 0, 0, 2, 0, 0, 0, 2, 0x66, 0xe8, 0x3e,
    0xd1, 0x3b, 0x1b, 255, 172,
];

fn text_page(flags: u16, coded: &[u8]) -> Vec<u8> {
    let mut p = page(16, 8, 0);
    p[3] = 1;
    let mut body = region([16, 8, 0, 0], 0, &[]);
    body.pop();
    body.extend(flags.to_be_bytes());
    body.extend(3u32.to_be_bytes());
    body.extend(coded);
    p.extend([0, 0, 0, 2, 6, 34, 0, 1]);
    p.extend((body.len() as u32).to_be_bytes());
    p.extend(body);
    p
}

#[test]
fn shared_and_local_symbols() -> Result<(), Error> {
    // MuPDF stream samples for glyphs 0, 1, 0 at successive offsets.
    for (flags, expected) in [
        (16, 0xd8df_abaf_888f_ffff_ffff_ffff_ffff_ffff_u128),
        (0, 0x888f_ffff_ffff_ffff_ffff_ffff_ffff_ffff),
        (32, 0x888f_ffff_ffff_ffff_ffff_ffff_ffff_ffff),
        (64, 0xffff_bfff_5fff_1fff_ffff_1fff_7fff_1fff),
    ] {
        let p = text_page(flags, &[0x93, 0x94, 0x7c, 255, 172]);
        let image = decode(&p, GLOBAL, 16, 8, 8192)?;
        assert_eq!(image.samples, expected.to_be_bytes(), "{flags}");
        let mut local = GLOBAL.to_vec();
        local[6] = 1;
        local.extend(&p);
        assert_eq!(decode(&local, &[], 16, 8, image.work_bytes)?, image);
        assert_eq!(
            decode(&p, GLOBAL, 16, 8, image.work_bytes - 1),
            Err(Error::Limit)
        );
    }
    Ok(())
}

#[test]
fn symbol_failures() {
    let mut p = text_page(16, &[0x93, 0x94, 0x7c, 255, 172]);
    for n in 0..GLOBAL.len() {
        assert!(decode(&p, &GLOBAL[..n], 16, 8, 8192).is_err());
    }
    for id in [1, 2, 3] {
        p[36] = id;
        assert_eq!(decode(&p, GLOBAL, 16, 8, 8192), Err(Error::Malformed));
    }
    let bad = text_page(16, &[0x93, 0x94, 0x7c, 255]);
    assert_eq!(decode(&bad, GLOBAL, 16, 8, 8192), Err(Error::Malformed));
}

fn referred(p: &mut Vec<u8>, number: u8, kind: u8, id: u8, body: &[u8]) {
    p.extend([0, 0, 0, number, kind, 35, id, 1]);
    p.extend((body.len() as u32).to_be_bytes());
    p.extend(body);
}

fn refined_page(flags: u16, dict: &[u8], coded: &[u8]) -> Vec<u8> {
    let mut p = page(8, 8, 0);
    p[3] = 1;
    if !dict.is_empty() {
        let mut b = vec![28, 2, 2, 255, 0, 0, 0, 1, 0, 0, 0, 1];
        b.extend(dict);
        referred(&mut p, 2, 0, 0, &b);
    }
    let mut b = region([8, 8, 0, 0], 0, &[]);
    b.pop();
    b.extend(flags.to_be_bytes());
    if flags == 18 {
        b.extend([255; 4]);
    }
    b.extend(1u32.to_be_bytes());
    b.extend(coded);
    referred(&mut p, 3, 7, if dict.is_empty() { 0 } else { 2 }, &b);
    p
}

#[test]
fn refinement_and_aggregation() -> Result<(), Error> {
    // PyMuPDF goldens for an 8x8 refinement of a 3x3 symbol and a two-glyph aggregate.
    let refined = 0x5be5_ac7e_4be8_3617_u64;
    for (flags, dict, coded, expected) in [
        (
            18,
            &[][..],
            &[
                0x93, 0xee, 0x75, 0x33, 0x25, 0x27, 0x31, 0x2b, 0x1a, 0x73, 0xd4, 0x0a, 0x45, 0xb2,
                255, 172,
            ][..],
            refined,
        ),
        (
            32786,
            &[],
            &[
                0x93, 0xee, 0x75, 0x33, 0x25, 0x27, 0x31, 0x1a, 0x1a, 0x5e, 0x2d, 0xc1, 0x80, 0x0e,
                0xe9, 255, 172,
            ],
            refined,
        ),
        (
            16,
            &[
                0x4a, 0x7f, 4, 0xd6, 0x85, 0xe2, 0x34, 0x34, 0xbc, 0x5b, 0x83, 0, 0x1b, 0x16, 0xa8,
                255, 172,
            ],
            &[0x93, 0xc5, 255, 172],
            refined,
        ),
        (
            16,
            &[0x4a, 0x7e, 0xa9, 0xc3, 0xe9, 0x89, 0x24, 0x1a, 255, 172],
            &[0x93, 0xc5, 255, 172],
            0xffff_b157_11ff_ffff,
        ),
    ] {
        let p = refined_page(flags, dict, coded);
        assert_eq!(
            decode(&p, GLOBAL, 8, 8, 32768)?.samples,
            expected.to_be_bytes()
        );
    }
    Ok(())
}

#[test]
fn huffman_collective_and_text() -> Result<(), Error> {
    // Same symbols and placement as the arithmetic stream, checked in MuPDF.
    let g = [
        0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 18, 0, 1, 0, 0, 0, 2, 0, 0, 0, 2, 0xdc, 0x1f, 0x80, 0x5c,
        0xb0, 0xfc, 0, 0x80,
    ];
    let mut p = page(16, 8, 0);
    p[3] = 1;
    let mut body = region([16, 8, 0, 0], 0, &[]);
    body.pop();
    body.extend([0, 17, 0, 0, 0, 0, 0, 3, 1]);
    body.extend([0; 18]);
    body.extend([0x2d, 0x74, 0x40]);
    referred(&mut p, 2, 6, 0, &body);
    let mut signed = g;
    signed[12] = 21;
    signed[23] = 0;
    // Pillow Group 4 collective bitmap for the same two symbols.
    let mut mmr = g[..23].to_vec();
    mmr[10] = 24;
    mmr.extend([0xa4, 0x23, 0xa0, 0x54, 0x90, 0x58, 0x86, 0, 0x20, 2, 0, 128]);
    for globals in [GLOBAL, &g, &signed, &mmr] {
        assert_eq!(
            decode(&p, globals, 16, 8, 8192)?.samples,
            0xd8df_abaf_888f_ffff_ffff_ffff_ffff_ffff_u128.to_be_bytes()
        );
    }
    Ok(())
}

#[test]
fn retained_dictionary_context() -> Result<(), Error> {
    let mut globals = GLOBAL.to_vec();
    globals[11] = 14;
    let mut p = refined_page(16, &[0x67, 2, 8, 0x56, 255, 172], &[0x93, 0xc5, 255, 172]);
    p[42] = 13;
    p[43] = 0;
    assert_eq!(
        decode(&p, &globals, 8, 8, 16384)?.samples,
        [31, 95, 191, 255, 255, 255, 255, 255]
    );
    assert_eq!(decode(&p, GLOBAL, 8, 8, 16384), Err(Error::Malformed));
    Ok(())
}

#[test]
fn reference_widths_and_long_count() -> Result<(), Error> {
    let original = text_page(16, &[0x93, 0x94, 0x7c, 255, 172]);
    let expected = decode(&original, GLOBAL, 16, 8, 8192)?;
    for (number, width) in [(256u32, 1), (257, 2), (65536, 2), (65537, 4)] {
        let mut p = original.clone();
        p[30..34].copy_from_slice(&number.to_be_bytes());
        p.splice(36..37, vec![0; width]);
        assert_eq!(decode(&p, GLOBAL, 16, 8, 8192)?, expected);
        p.splice(35..36, [224, 0, 0, 1, 2]);
        assert_eq!(decode(&p, GLOBAL, 16, 8, 8192)?, expected);
        p[35..39].copy_from_slice(&[224, 0, 16, 1]);
        assert_eq!(decode(&p, GLOBAL, 16, 8, 8192), Err(Error::Limit));
    }
    Ok(())
}

#[test]
fn arithmetic_rejects_invalid_context_and_termination() {
    for payload in [
        &[0, 0, 255, 172][..],
        &[2, 255, 0, 255, 172],
        &[2, 255, 255, 172, 255, 172],
        &[2, 255, 0, 0, 255],
    ] {
        let mut p = page(32, 32, 0);
        let mut b = region([32, 32, 0, 0], 0, &[]);
        b[17] = 6;
        b.extend(payload);
        segment(&mut p, 1, 38, &b);
        assert_eq!(decode(&p, &[], 32, 32, 1280), Err(Error::Malformed));
    }
}

#[test]
fn clipped_overlaps_match_mupdf() -> Result<(), Error> {
    for (flags, expected) in [
        (16, 0x1fff_2fff_0fff_ffff_ffff_ffff_ffff_ffff_u128),
        (144, u128::MAX),
        (272, 0xbfff_6fff_afff_ffff_ffff_ffff_ffff_ffff),
        (400, 0xefff_3fff_ffff_ffff_ffff_ffff_ffff_ffff),
        (656, 0x5000_e000_0000_0000_0000_0000_0000_0000),
    ] {
        let p = text_page(flags, &[0x94, 0xd9, 0xbc, 255, 172]);
        assert_eq!(
            decode(&p, GLOBAL, 16, 8, 8192)?.samples,
            expected.to_be_bytes(),
            "{flags}"
        );
    }
    Ok(())
}

#[test]
fn truncated_counts_rejected_without_preallocation() {
    // 21-byte symbol dictionary claiming 65,536 exported and 65,536 new symbols
    // with zero coded payload bytes.
    let mut dict = Vec::new();
    dict.extend(0u32.to_be_bytes());
    dict.extend([0, 0, 1]);
    let mut body = vec![0x0c, 0x00, 2, 255]; // arithmetic template 3, SDAT (2, -1)
    body.extend(65_536u32.to_be_bytes());
    body.extend(65_536u32.to_be_bytes());
    dict.extend((body.len() as u32).to_be_bytes());
    dict.extend(body);
    let mut stream = page(8, 8, 0);
    stream[3] = 1;
    stream.extend(dict);
    assert_eq!(
        decode(&stream, &[], 8, 8, 128 * 1024 * 1024),
        Err(Error::Malformed)
    );

    // Truncated long-reference header: number = 65537 (4-byte refs), count = 4096,
    // retention bytes present but no ref bytes.
    let mut trunc = page(8, 8, 0);
    trunc.extend(65_537u32.to_be_bytes());
    trunc.push(0); // symbol dictionary
    trunc.extend([0xe0, 0x00, 0x10, 0x00]); // long count = 4096
    trunc.extend(vec![0u8; 4097usize.div_ceil(8)]);
    assert_eq!(decode(&trunc, &[], 8, 8, 65536), Err(Error::Malformed));
}

#[test]
fn retained_dictionary_context_checks_at_and_ignores_sdrtemplate_without_refagg()
-> Result<(), Error> {
    // GLOBAL has flags = 0x0c00 (SDTEMPLATE=3, SDREFAGG=0, SDRTEMPLATE=0), SDAT=(2, -1).
    // Set SDRETAINCONTEXTS (bit 9 -> 0x0e00) on globals.
    let mut globals = GLOBAL.to_vec();
    globals[11] = 0x0e;
    let mut p = refined_page(16, &[0x67, 2, 8, 0x56, 255, 172], &[0x93, 0xc5, 255, 172]);
    // Second dictionary: SDTEMPLATE=3, SDRETAIN=0, SDUSED=1, SDREFAGG=0, SDRTEMPLATE=1 (0x1d00).
    // Because SDREFAGG == 0, SDRTEMPLATE must be ignored when matching retained contexts.
    p[42] = 0x1d;
    p[43] = 0x00;
    assert_eq!(
        decode(&p, &globals, 8, 8, 16384)?.samples,
        [31, 95, 191, 255, 255, 255, 255, 255]
    );

    // Differing SDAT coordinate (3, -1) instead of (2, -1) must be rejected.
    let mut bad_sdat = p.clone();
    bad_sdat[42] = 0x0d;
    bad_sdat[44] = 3;
    assert_eq!(
        decode(&bad_sdat, &globals, 8, 8, 16384),
        Err(Error::Malformed)
    );

    // With SDREFAGG=1 and SDRTEMPLATE=0, differing SDRAT coordinates must be rejected.
    let mut ref_globals = vec![
        0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 24, // seg 0, dict, global, len 24
        0x0e, 0x02, // SDTEMPLATE=3, SDRETAIN=1, SDREFAGG=1, SDRTEMPLATE=0
        2, 255, // SDAT=(2, -1)
        255, 255, 255, 255, // SDRAT=(-1,-1), (-1,-1)
        0, 0, 0, 0, // exported = 0
        0, 0, 0, 0, // new = 0
        0xff, 0xac, // empty arithmetic payload (valid for 0 new, 0 exported)
    ];
    ref_globals[10] = (ref_globals.len() - 11) as u8;
    let mut ref_page = page(8, 8, 0);
    ref_page[3] = 1;
    let mut dict2 = vec![
        0x0d, 0x02, // SDTEMPLATE=3, SDUSED=1, SDREFAGG=1, SDRTEMPLATE=0
        2, 255, // matching SDAT=(2, -1)
        255, 255, 255, 255, // matching SDRAT
        0, 0, 0, 0, // exported = 0
        0, 0, 0, 0, // new = 0
        0xff, 0xac,
    ];
    referred(&mut ref_page, 2, 0, 0, &dict2);
    assert!(decode(&ref_page, &ref_globals, 8, 8, 32768).is_ok());

    // Change one SDRAT byte to (-2, -1): must be rejected.
    dict2[4] = 254;
    let mut bad_sdrat = page(8, 8, 0);
    bad_sdrat[3] = 1;
    referred(&mut bad_sdrat, 2, 0, 0, &dict2);
    assert_eq!(
        decode(&bad_sdrat, &ref_globals, 8, 8, 32768),
        Err(Error::Malformed)
    );
    Ok(())
}

fn long_ref_segment(stream: &mut Vec<u8>, number: u32, kind: u8, refs: &[u32], body: &[u8]) {
    stream.extend(number.to_be_bytes());
    stream.push(kind);
    let count = refs.len() as u32;
    let header = (7u32 << 29) | count;
    stream.extend(header.to_be_bytes());
    stream.extend(vec![0u8; (refs.len() + 1).div_ceil(8)]);
    for &id in refs {
        match number {
            0..=256 => stream.push(id as u8),
            257..=65536 => stream.extend((id as u16).to_be_bytes()),
            _ => stream.extend(id.to_be_bytes()),
        }
    }
    stream.push(1); // page 1
    stream.extend((body.len() as u32).to_be_bytes());
    stream.extend(body);
}

#[test]
fn exact_refs_symbols_region_pixels_and_instances_boundaries() {
    // 1. Exact 4096 segment refs (pass) vs 4097 (Limit).
    let mut p = page(8, 8, 0);
    p[3] = 1;
    // Build dict 0 exporting 0 symbols so 4096 refs have 0 input symbols.
    let mut zero_dict = Vec::new();
    zero_dict.extend(0u32.to_be_bytes());
    zero_dict.extend([0, 0, 0]); // global dict
    let zero_body = [0x00, 0x01, 0, 0, 0, 0, 0, 0, 0, 0];
    zero_dict.extend((zero_body.len() as u32).to_be_bytes());
    zero_dict.extend(zero_body);
    let mut p4096 = p.clone();
    long_ref_segment(&mut p4096, 2, 0, &vec![0u32; 4096], &zero_body);
    assert!(decode(&p4096, &zero_dict, 8, 8, 1 << 20).is_ok());
    let mut p4097 = p.clone();
    long_ref_segment(&mut p4097, 2, 0, &vec![0u32; 4097], &zero_body);
    assert_eq!(decode(&p4097, &zero_dict, 8, 8, 1 << 20), Err(Error::Limit));

    // 2. Exact MAX_SYMBOLS (65,536 pass vs 65,537 Limit).
    // GLOBAL (seg 0) exports 2 symbols.
    // Seg 2 refs seg 0 x 8 -> 16 symbols, exported=16 (skip 0: 00000, inc 16: 10 + 00000000 = 15 bits -> 2 bytes: 0x04, 0x00).
    let mut sym_page = p.clone();
    let mut d16 = vec![0x00, 0x01];
    d16.extend(16u32.to_be_bytes());
    d16.extend(0u32.to_be_bytes());
    d16.extend([0x04, 0x00]); // 00000 10 00000000 0
    long_ref_segment(&mut sym_page, 2, 0, &[0u32; 8], &d16);
    // Seg 3 refs seg 2 x 256 -> 4096 symbols, exported=4096 (skip 0: 00000, inc 4096: 110 + (4096-272=3824=0x0ef0) = 24 bits -> 0x06, 0x0e, 0xf0).
    let mut d4096 = vec![0x00, 0x01];
    d4096.extend(4096u32.to_be_bytes());
    d4096.extend(0u32.to_be_bytes());
    d4096.extend([0x06, 0x0e, 0xf0]); // 00000 110 00001110 11110000
    long_ref_segment(&mut sym_page, 3, 0, &vec![2u32; 256], &d4096);
    // Seg 4 refs seg 3 x 16 -> 65,536 symbols, exported=65,536 (skip 0: 00000, inc 65536: 110 + (65536-272=65264=0xfef0) -> 0x06, 0xfe, 0xf0).
    let mut d65536 = vec![0x00, 0x01];
    d65536.extend(65_536u32.to_be_bytes());
    d65536.extend(0u32.to_be_bytes());
    d65536.extend([0x06, 0xfe, 0xf0]);
    let mut sym_exact = sym_page.clone();
    long_ref_segment(&mut sym_exact, 4, 0, &[3u32; 16], &d65536);
    assert!(decode(&sym_exact, GLOBAL, 8, 8, 64 * 1024 * 1024).is_ok());

    // 65,536 input symbols + 1 new symbol = 65,537 -> Limit.
    let mut d65537 = vec![0x00, 0x01];
    d65537.extend(65_536u32.to_be_bytes());
    d65537.extend(1u32.to_be_bytes());
    d65537.push(0);
    let mut sym_over = sym_page;
    long_ref_segment(&mut sym_over, 4, 0, &[3u32; 16], &d65537);
    assert_eq!(
        decode(&sym_over, GLOBAL, 8, 8, 64 * 1024 * 1024),
        Err(Error::Limit)
    );

    // 3. Exact MAX_REGION_PIXELS (128 Mi = 8 * 16384 * 1024 pass vs +1 Limit).
    let mut pix_page = page(16384, 1024, 0);
    let big_mmr = region([16384, 1024, 0, 0], 0, &[255; 128]);
    for n in 1..=8 {
        segment(&mut pix_page, n, 38, &big_mmr);
    }
    assert!(decode(&pix_page, &[], 16384, 1024, 64 * 1024 * 1024).is_ok());
    segment(&mut pix_page, 9, 38, &region([1, 1, 0, 0], 0, &[128]));
    assert_eq!(
        decode(&pix_page, &[], 16384, 1024, 64 * 1024 * 1024),
        Err(Error::Limit)
    );

    // 4. Exact MAX_INSTANCES (1 << 20 pass vs (1 << 20) + 1 Limit).
    // Build a 1-symbol 1x1 Huffman dictionary (seg 0, global).
    // Height=1 (delta=1 -> "0"), Width=1 (delta=1 -> "10"), OOB ("111110"),
    // length=0 ("00000"), align -> 1 byte raw bitmap (0x80),
    // export runs: skip 0 ("00000"), include 1 ("00001") -> 10 bits -> 2 bytes.
    // Let's pack: 0 10 111110 00000 -> 14 bits -> 0x5f, 0x80; then 0x80 (1x1 bitmap); then 00000 00001 -> 0x00, 0x40.
    let mut one_sym = Vec::new();
    one_sym.extend(0u32.to_be_bytes());
    one_sym.extend([0, 0, 0]);
    let one_body = [
        0x00, 0x01, // Huffman dict
        0, 0, 0, 1, // exported = 1
        0, 0, 0, 1, // new = 1
        0x5f, 0x80, // h=1, w=1, oob, len=0 (aligned)
        0x80, // 1x1 black pixel
        0x00, 0x40, // export skip 0, include 1
    ];
    one_sym.extend((one_body.len() as u32).to_be_bytes());
    one_sym.extend(one_body);

    let max_instances: u32 = 1 << 20;
    // Huffman text region with 1 symbol:
    // Run-length table: 35 * 4 bits = 140 bits. Entry 1 has len 1 (0001), all others 0.
    // Symbol 0 gets code length 1 (code "0", 1 bit).
    // Initial DT = 1 ("0"), strip DT = 1 ("0"), FS = 0 ("00" + 7 zero bits = 9 bits).
    // Then each of max_instances instances:
    //   symbol 0 = "0" (1 bit)
    //   if not last: DS = 0 ("00" + "0" = 3 bits) -> 4 bits per instance ("0000")!
    //   last instance: symbol 0 = "0", then DS = OOB ("01") -> 3 bits ("001").
    // Total bits after run-length table:
    // 140 (table) + 1 (sym0 len=1) = 141 -> align to 144 bits (18 bytes).
    // Then 1 (init DT) + 1 (DT) + 9 (FS) = 11 bits of 0,
    // then (max_instances - 1) * 4 bits of 0,
    // then "001" (3 bits).
    let mut text_body = region([1, 1, 0, 0], 0, &[]);
    text_body.pop();
    text_body.extend([0x00, 0x11]); // Huffman text, SBDEFPIXEL=0, SBCOMBOP=OR, bottom-left
    text_body.extend([0x00, 0x00]); // default Huffman tables (B.6, B.8, B.11)
    text_body.extend(max_instances.to_be_bytes());
    // 18 bytes for symbol code table: entry 1 = 1 (bits 4..8 = 0001 -> byte 0 = 0x01),
    // after 140 bits (byte 17 high nibble = 0), bit 140 = 0 (symbol 0 len = 1), padded to byte 18.
    let mut table = [0u8; 18];
    table[0] = 0x01;
    text_body.extend(table);
    let zero_bits = 11 + (max_instances as usize - 1) * 4 + 2; // +2 for last symbol "0" and first bit of OOB "0"
    let total_bits = zero_bits + 1; // final '1' bit of OOB "01"
    let mut coded = vec![0u8; total_bits.div_ceil(8)];
    coded[zero_bits / 8] |= 0x80 >> (zero_bits % 8);
    text_body.extend(coded);

    let mut inst_exact = page(1, 1, 0);
    inst_exact[3] = 1;
    referred(&mut inst_exact, 2, 6, 0, &text_body);
    assert!(decode(&inst_exact, &one_sym, 1, 1, 64 * 1024 * 1024).is_ok());

    // MAX_INSTANCES + 1 -> Limit.
    let mut over_body = text_body[..25].to_vec();
    over_body[21..25].copy_from_slice(&(max_instances + 1).to_be_bytes());
    over_body.extend(table);
    let mut inst_over = page(1, 1, 0);
    inst_over[3] = 1;
    referred(&mut inst_over, 2, 6, 0, &over_body);
    assert_eq!(
        decode(&inst_over, &one_sym, 1, 1, 64 * 1024 * 1024),
        Err(Error::Limit)
    );
}
