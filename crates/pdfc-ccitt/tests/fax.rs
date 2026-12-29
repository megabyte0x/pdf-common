//! Independent fax strips and hand-assembled framing vectors.

use pdfc_ccitt::{Error, MmrRows, Params, decode, decode_mmr, decode_mmr_rows};

fn pack(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, b) in s.bytes().filter(|&b| b != b' ').enumerate() {
        if i % 8 == 0 {
            out.push(0);
        }
        out[i / 8] |= (b - b'0') << (7 - i % 8);
    }
    out
}

// The fixtures are single TIFF strips encoded and round-tripped with
// libtiff 4.7.0 via Pillow mode 1, tags 273 and 279. Set samples map
// directly to black fax codes regardless of TIFF photometric convention.
#[test]
fn libtiff() -> Result<(), Error> {
    for (w, h, g3, g4) in [
        (
            17u32,
            9u32,
            &include_bytes!("17.g3")[..],
            &include_bytes!("17.g4")[..],
        ),
        (31, 29, include_bytes!("31.g3"), include_bytes!("31.g4")),
        (
            2701,
            210,
            include_bytes!("2701.g3"),
            include_bytes!("2701.g4"),
        ),
        (
            16384,
            4,
            include_bytes!("16384.g3"),
            include_bytes!("16384.g4"),
        ),
    ] {
        let stride = w.div_ceil(8) as usize;
        let mut expected = vec![0; stride * h as usize];
        for y in 0..h {
            for x in 0..w {
                let bit = if w < 100 {
                    (x * 23 + y * 29) % 256 > 127
                } else if y >= 105 {
                    let n = y - 105;
                    x < if n < 64 { n } else { (n - 63) * 64 }
                } else if y < 64 {
                    x >= y
                } else {
                    x >= (y - 63) * 64
                };
                if bit {
                    expected[y as usize * stride + x as usize / 8] |= 0x80 >> (x % 8);
                }
            }
        }
        let p = Params {
            columns: w,
            rows: h,
            end_of_line: true,
            end_of_block: false,
            black_is_1: true,
            ..Params::default()
        };
        assert_eq!(decode(g3, w, h, p, expected.len())?, expected);
        let p = Params {
            k: -1,
            end_of_line: false,
            end_of_block: true,
            ..p
        };
        assert_eq!(decode(g4, w, h, p, expected.len())?, expected);
        let (actual, used) = decode_mmr(g4, w, h, expected.len())?;
        assert_eq!(actual, expected);
        assert_eq!((used + 24).div_ceil(8), g4.len());
        assert_eq!(
            decode_mmr(&g4[..(used - 1) / 8], w, h, expected.len()),
            Err(Error::Malformed)
        );
    }
    Ok(())
}

#[test]
fn raw_regions() {
    assert_eq!(decode_mmr(&[0x80], 8, 1, 1), Ok((vec![0], 1)));
    assert_eq!(
        decode_mmr(&[0x26, 0xa2, 0x80], 8, 1, 1),
        Ok((vec![255], 17))
    );
    let pass = pack("001 0111 11 1 0001 1");
    assert_eq!(decode_mmr(&pass, 8, 2, 2), Ok((vec![0x30, 0], 15)));
    for (i, code) in ["0000010", "000010", "010", "1", "011", "000011", "0000011"]
        .iter()
        .enumerate()
    {
        let data = pack(&format!("001 1011 011 {code} 1"));
        assert_eq!(
            decode_mmr(&data, 8, 2, 2),
            Ok((vec![15, 127 >> i], 11 + code.len()))
        );
    }
}

#[test]
fn framing() {
    let eol = "000000000001";
    let p = Params {
        columns: 5,
        end_of_line: true,
        ..Params::default()
    };
    let stream = pack(&format!("{eol}1100{}", eol.repeat(6)));
    assert_eq!(decode(&stream, 5, 1, p, 1), Ok(vec![0xf8]));
    assert_eq!(decode(&stream[..9], 5, 1, p, 1), Err(Error::Malformed));
    let p = Params {
        end_of_block: false,
        ..p
    };
    assert_eq!(decode(&[0xc0], 5, 1, p, 1), Err(Error::Malformed));
    let aligned = Params {
        encoded_byte_align: true,
        end_of_line: false,
        ..p
    };
    assert_eq!(decode(&[0xc0, 0xc0], 5, 2, aligned, 2), Ok(vec![0xf8; 2]));
    assert_eq!(
        decode(&[0xc1, 0xc0], 5, 2, aligned, 2),
        Err(Error::Malformed)
    );
    let mixed = Params {
        k: 2,
        end_of_block: true,
        ..p
    };
    let stream = pack(&format!(
        "{eol}1 00110101 0011 {eol}0 11 {}",
        format!("{eol}1").repeat(6)
    ));
    assert_eq!(decode(&stream, 5, 2, mixed, 2), Ok(vec![0, 0]));
    assert_eq!(
        decode(&pack(&format!("{eol}0 1")), 5, 1, Params { k: 1, ..p }, 1),
        Err(Error::Malformed)
    );
}

#[test]
fn limits_and_invalid_codes() {
    assert_eq!(
        decode_mmr(&[255; 128], 16384, 1024, 2_097_152).map(|r| r.1),
        Ok(1024)
    );
    for (w, h) in [(16384, 1025), (16385, 1), (1, 16385), (u32::MAX, u32::MAX)] {
        assert_eq!(decode_mmr(&[], w, h, usize::MAX), Err(Error::Limit));
    }
    assert_eq!(decode_mmr(&[255], 9, 1, 1), Err(Error::Limit));
    assert_eq!(decode_mmr(&[2], 8, 1, 1), Err(Error::Unsupported));
    for s in [
        "",
        "0000000",
        "011",
        "001 00110101 0000110111",
        "001 10100 11",
        "001 11011",
    ] {
        assert_eq!(decode_mmr(&pack(s), 8, 1, 1), Err(Error::Malformed));
    }
    assert_eq!(decode_mmr(&[], 0, 1, 0), Err(Error::Malformed));
    assert_eq!(
        decode(&[255], 8, 1, Params::default(), 1),
        Err(Error::Malformed)
    );
    assert_eq!(
        decode(
            &[255],
            1728,
            1,
            Params {
                rows: 2,
                ..Params::default()
            },
            216
        ),
        Err(Error::Malformed)
    );
}

#[test]
fn aligned_markers_and_input_cap() {
    let p = Params {
        columns: 8,
        encoded_byte_align: true,
        end_of_line: true,
        end_of_block: false,
        ..Params::default()
    };
    let data = pack("0000 000000000001 10011 0000000 000000000001 10011");
    assert_eq!(decode(&data, 8, 2, p, 2), Ok(vec![255; 2]));
    let limit = 32 * 1024 * 1024;
    let mut data = vec![0; limit + 1];
    data[0] = 128;
    assert_eq!(decode_mmr(&data[..limit], 1, 1, 1), Ok((vec![0], 1)));
    assert_eq!(decode_mmr(&data, 1, 1, 1), Err(Error::Limit));
}

#[test]
fn alignment_padding_does_not_extend_makeup_into_eol() {
    let p = Params {
        columns: 1792,
        rows: 2,
        encoded_byte_align: true,
        end_of_block: false,
        ..Params::default()
    };
    let data = [0x01, 0x06, 0xa0, 0x01, 0x06, 0xa0];
    assert_eq!(decode(&data, 1792, 2, p, 448), Ok(vec![0xff; 448]));
}

#[test]
fn end_of_block_overrides_declared_rows_only() {
    let p = Params {
        k: -1,
        columns: 8,
        rows: 2,
        ..Params::default()
    };
    let data = [0x80, 0x08, 0x00, 0x80];
    assert_eq!(decode(&data, 8, 1, p, 1), Ok(vec![0xff]));
    assert_eq!(decode(&data[..3], 8, 1, p, 1), Err(Error::Malformed));
    assert_eq!(decode(&data, 8, 2, p, 2), Err(Error::Malformed));
    assert_eq!(
        decode(
            &data,
            8,
            1,
            Params {
                end_of_block: false,
                ..p
            },
            1
        ),
        Err(Error::Malformed)
    );
}

#[test]
fn touching_black_runs_have_no_internal_transition() {
    // Two horizontal pairs each encode white zero, black four. The second
    // row copies the resulting solid span with two vertical decisions.
    let bits = pack("001 00110101 011 001 00110101 011 11");
    assert_eq!(decode_mmr(&bits, 8, 2, 2), Ok((vec![255; 2], 30)));
}

#[test]
fn tagged_rows_with_fill_and_return_to_control() {
    let params = Params {
        k: 2,
        columns: 8,
        end_of_line: true,
        black_is_1: true,
        ..Params::default()
    };
    let eol = "000000000001";
    let rtc = format!("{eol}1").repeat(6);
    for fill in [0, 1, 4, 5, 6, 12, 8193] {
        let marker = format!("{}{eol}", "0".repeat(fill));
        let rows = format!("{marker}1 00110101 000101 {marker}0 11 {marker}1 10011 {marker}0 1");
        let data = pack(&format!("{rows}{rtc}"));
        assert_eq!(decode(&data, 8, 4, params, 4), Ok(vec![255, 255, 0, 0]));
        let bad = pack(&format!("{rows}{}{eol}0", format!("{eol}1").repeat(5)));
        assert_eq!(decode(&bad, 8, 4, params, 4), Err(Error::Malformed));
    }
    assert_eq!(decode(&[0; 1024], 8, 1, params, 1), Err(Error::Malformed));
}

#[test]
fn alternating_reference_at_width_limit() {
    for width in [1_u32, 7, 8, 9, 16383, 16384] {
        let mut first = String::from("00110101");
        for x in 0..width {
            first.push_str(if x % 2 == 0 { "010" } else { "000111" });
        }
        let copy = "1".repeat(width as usize + 1);
        let data = pack(&format!("1{first}0{copy}0{copy}"));
        let params = Params {
            k: 3,
            columns: width,
            end_of_block: false,
            black_is_1: true,
            ..Params::default()
        };
        let mut row = vec![0xaa; width.div_ceil(8) as usize];
        row[(width as usize - 1) / 8] &= 0xff << ((8 - width % 8) % 8);
        assert_eq!(
            decode(&data, width, 3, params, row.len() * 3),
            Ok(row.repeat(3))
        );
    }
}

#[test]
fn left_offset_keeps_earlier_opposite_transition() {
    // Reference spans [2,4) and [5,7). After horizontal to 2, VL2
    // selects 5 and lands at 3. The next black run must end at 4.
    let first = concat!("001", "0111", "11", "001", "000111", "11", "1");
    let second = concat!("001", "00110101", "11", "000010", "1111");
    let data = pack(&format!("{first}{second}1111111"));
    assert_eq!(
        decode_mmr(&data, 8, 3, 3),
        Ok((vec![0x36, 0xd6, 0xd6], first.len() + second.len() + 7))
    );
}

#[test]
fn black_pass_merges_spans_for_next_row() {
    let data = pack("001 0111 11 001 000111 11 1   1 0001 1 1   111");
    assert_eq!(decode_mmr(&data, 8, 3, 3), Ok((vec![0x36, 0x3e, 0x3e], 31)));
}

#[test]
fn tagged_fill_ends_on_byte_boundary() {
    let params = Params {
        k: 2,
        columns: 8,
        end_of_line: true,
        encoded_byte_align: true,
        end_of_block: false,
        black_is_1: true,
        ..Params::default()
    };
    let first = "0000000000000001 1 10011";
    let data = pack(&format!("{first} {}1 0 1", "0".repeat(25)));
    assert_eq!(decode(&data, 8, 2, params, 2), Ok(vec![0, 0]));
    let truncated = pack(&format!("{first} {}1", "0".repeat(25)));
    assert_eq!(decode(&truncated, 8, 2, params, 2), Err(Error::Malformed));
}

#[test]
fn uncompressed_literals_exit_and_reference() -> Result<(), Error> {
    let literal = "1 01 000001 0000001 0";
    let g4 = pack(&format!("0000001111 {literal} 11111"));
    assert_eq!(decode_mmr(&g4, 8, 2, 2)?, (vec![0xa0, 0xa0], 32));
    let p = Params {
        columns: 8,
        black_is_1: true,
        end_of_block: false,
        ..Params::default()
    };
    assert_eq!(
        decode(&pack(&format!("000000001111 {literal}")), 8, 1, p, 1)?,
        [0xa0]
    );
    assert_eq!(
        decode_mmr(&pack("0000001111 01 00000001 1 001 0011 00110101"), 8, 1, 1)?.0,
        [0x5f]
    );
    assert_eq!(decode_mmr(&g4, 7, 1, 1), Err(Error::Malformed));
    assert_eq!(decode_mmr(&g4[..2], 8, 1, 1), Err(Error::Malformed));
    Ok(())
}

#[test]
fn recovery_uses_last_good_line_once() -> Result<(), Error> {
    use pdfc_ccitt::decode_with_recovery;
    let e = "000000000001";
    let p = Params {
        columns: 8,
        black_is_1: true,
        end_of_block: false,
        end_of_line: true,
        ..Params::default()
    };
    let data = pack(&format!("{e}00110101 000101 {e}10100 {e}10100 {e}10011"));
    assert_eq!(
        decode_with_recovery(&data, 8, 4, p, 4, 2)?,
        (vec![255, 255, 0, 0], 2)
    );
    assert_eq!(
        decode_with_recovery(&data, 8, 4, p, 4, 1),
        Err(Error::Malformed)
    );
    assert_eq!(decode(&data, 8, 4, p, 4), Err(Error::Malformed));
    let mixed = pack(&format!("{e}1 00110101 000101 {e}1 10100 {e}0 11"));
    assert_eq!(
        decode_with_recovery(&mixed, 8, 3, Params { k: 2, ..p }, 3, 1)?,
        (vec![255; 3], 1)
    );
    Ok(())
}

#[test]
fn libtiff_damaged_scanline_and_raw_replacement() -> Result<(), Error> {
    use pdfc_ccitt::decode_with_recovery;
    let p = Params {
        columns: 17,
        rows: 9,
        end_of_line: true,
        end_of_block: false,
        ..Params::default()
    };
    let eol = "000000000001";
    let mut lines = vec![
        "111000101100",
        "110000111110010",
        "10110011111011",
        "011100101100011",
        "000111001011000011",
        "00110101001111100011000111",
        "00110101011111000110111",
        "0011010110110000101000",
        "001101011111000010101100000",
    ];
    let stream = |lines: &[&str]| pack(&format!("{eol}{}", lines.join(eol)));
    assert_eq!(stream(&lines), include_bytes!("17.g3"));
    let mut expected = decode(
        include_bytes!("17.g4"),
        17,
        9,
        Params {
            k: -1,
            columns: 17,
            ..Params::default()
        },
        27,
    )?;
    // Five white, five black, six white, one black.
    lines[1] = "000000001111 000001 11111 000001 01 00000010";
    assert_eq!(decode(&stream(&lines), 17, 9, p, 27)?, expected);
    lines[1] = "00110101000000110111";
    expected.copy_within(..3, 3);
    assert_eq!(
        decode_with_recovery(&stream(&lines), 17, 9, p, 27, 1)?,
        (expected, 1)
    );
    Ok(())
}

#[test]
fn recovery_requires_a_real_marker() -> Result<(), Error> {
    use pdfc_ccitt::decode_with_recovery;
    let p = Params {
        columns: 5,
        rows: 2,
        end_of_line: true,
        encoded_byte_align: true,
        end_of_block: false,
        ..Params::default()
    };
    let bad = pack("0000000000000001 10100 00000000001 00110101 0011");
    assert_eq!(
        decode_with_recovery(&bad, 5, 2, p, 2, 1)?,
        (vec![248, 0], 1)
    );
    assert_eq!(
        decode_with_recovery(&bad[..3], 5, 2, p, 2, 1),
        Err(Error::Malformed)
    );
    assert_eq!(
        decode_with_recovery(
            &bad,
            5,
            2,
            Params {
                end_of_block: true,
                ..p
            },
            2,
            1
        ),
        Err(Error::Malformed)
    );
    Ok(())
}

#[test]
fn recovery_skips_unaligned_false_eol_when_byte_aligned() -> Result<(), Error> {
    use pdfc_ccitt::decode_with_recovery;
    let p = Params {
        k: 0,
        columns: 8,
        rows: 100,
        end_of_line: true,
        encoded_byte_align: true,
        end_of_block: false,
        black_is_1: true,
    };
    // Bits 1..13 form an unaligned 000000000001 with no real byte-aligned EOL.
    assert_eq!(
        decode_with_recovery(&[0x80, 0x08, 0x00], 8, 100, p, 100, 100),
        Err(Error::Malformed)
    );

    // A damaged row containing an unaligned false EOL must skip past it to the
    // real byte-aligned EOL of the following row.
    let p2 = Params { rows: 2, ..p };
    // Row 0: byte-aligned EOL, then damaged bits containing unaligned 000000000001
    // (0x80 0x08), followed by a real byte-aligned EOL (0x00 0x01) and black-8 row.
    let stream = pack("0000000000000001 10000000 00001000 0000000000000001 00110101 000101");
    assert_eq!(
        decode_with_recovery(&stream, 8, 2, p2, 2, 1)?,
        (vec![0x00, 0xff], 1)
    );
    Ok(())
}

#[test]
fn tolerant_rows_end_at_the_first_error() {
    // Two white rows, then an invalid code.
    let two = MmrRows {
        samples: vec![0; 2],
        rows: 2,
        bits: 2,
    };
    assert_eq!(decode_mmr_rows(&[0xc0, 0, 0], 8, 9, 9), Ok(two));
    // Zeros hold no code at all, however many rows are asked for.
    let none = MmrRows {
        samples: Vec::new(),
        rows: 0,
        bits: 0,
    };
    assert_eq!(decode_mmr_rows(&[0; 64], 4096, 4096, 1 << 21), Ok(none));
}

#[test]
fn tolerant_rows_beyond_the_strict_limits() {
    for (width, height) in [(65_535, 24), (65_536, 24), (1, 40_000)] {
        let rows = decode_mmr_rows(&[0xff; 5000], width, height, 24 * 8192);
        assert!(rows.is_ok_and(|r| r.rows == height && r.bits == height as usize));
    }
    let width = 1 << 22;
    let long = decode_mmr_rows(&[0xff; 1], width, 1, 1 << 19);
    assert!(long.is_ok_and(|r| r.rows == 1 && r.samples == vec![0; 1 << 19]));
    assert_eq!(
        decode_mmr_rows(&[0xff], width + 1, 1, 1 << 20),
        Err(Error::Limit)
    );
    assert_eq!(decode_mmr_rows(&[], 8, 3, 2), Err(Error::Limit));
    assert_eq!(decode_mmr_rows(&[], 0, 3, 2), Err(Error::Malformed));
    let input = vec![0; 32 * 1024 * 1024 + 1];
    assert_eq!(decode_mmr_rows(&input, 1, 1, 1), Err(Error::Limit));
}
