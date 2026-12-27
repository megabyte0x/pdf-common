//! Truncated, random and hostile inputs for every encoding: nothing may
//! panic, outputs stay within the documented buffer bounds, streaming in
//! any split gives the same result as one call, and round trips hold.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_possible_truncation,
    missing_docs
)]

use pdfc_encoding::Encoding;
use pdfc_encoding::pdf::{
    BuiltinEncoding, GlyphList, TextStringEncoding, decode_text_string, encode_text_string,
    glyph_name_to_unicode,
};

/// A small xorshift generator so the tests need no outside crate.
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

fn decode_whole(encoding: &'static Encoding, bytes: &[u8]) -> (String, bool) {
    let (text, had_errors) = encoding.decode_without_bom_handling(bytes);
    (text.into_owned(), had_errors)
}

fn decode_split(encoding: &'static Encoding, bytes: &[u8], rng: &mut Rng) -> (String, bool) {
    let mut decoder = encoding.new_decoder_without_bom_handling();
    let mut text = String::new();
    let mut had_errors = false;
    let mut pos = 0;
    while pos < bytes.len() {
        let len = ((rng.next() % 5) as usize).min(bytes.len() - pos);
        let bound = decoder.max_utf8_buffer_length(len).unwrap();
        let before = text.len();
        had_errors |= decoder.decode_to_string(&bytes[pos..pos + len], &mut text, false);
        assert!(
            text.len() - before <= bound,
            "{}: bound exceeded",
            encoding.name()
        );
        pos += len;
    }
    had_errors |= decoder.decode_to_string(&[], &mut text, true);
    (text, had_errors)
}

#[test]
fn random_bytes_decode_the_same_in_any_split() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for &encoding in Encoding::all() {
        for round in 0..200 {
            let bytes = rng.bytes(round % 64);
            let whole = decode_whole(encoding, &bytes);
            let split = decode_split(encoding, &bytes, &mut rng);
            assert_eq!(whole, split, "{} on {bytes:x?}", encoding.name());
        }
    }
}

#[test]
fn every_truncation_of_valid_text_decodes() {
    let text = "Aé€日本語한국어中文\u{20000}\u{1F600}~\\¥";
    for &encoding in Encoding::all() {
        let (bytes, _, _) = encoding.encode(text);
        for end in 0..=bytes.len() {
            let (decoded, had_errors) = decode_whole(encoding, &bytes[..end]);
            let bound = encoding.new_decoder().max_utf8_buffer_length(end).unwrap();
            assert!(decoded.len() <= bound);
            if end == bytes.len() && encoding.name() != "replacement" {
                assert!(!had_errors, "{}", encoding.name());
            }
        }
    }
}

#[test]
fn hostile_patterns_do_not_panic() {
    let patterns: [&[u8]; 8] = [
        b"\x1B$B\x1B(J\x1B(I\x1B$@\x1B",
        b"\x8F\x8F\x8F\x8E\x8E",
        b"\x81\x30\x81\x30\x81\x30\x81",
        b"\xFE\xFF\xD8\x00\xD8\x00\xDC",
        b"\xF4\x90\x80\x80\xED\xA0\x80\xC0\xAF",
        b"\x1B(B\x1B(B\x1B$B!",
        b"\x88\x62\x88\x64\x88\xA3\x88\xA5",
        b"\xFF\xFF\xFF\xFF\xFF\xFF",
    ];
    for &encoding in Encoding::all() {
        for pattern in patterns {
            let long: Vec<u8> = pattern.iter().copied().cycle().take(10_000).collect();
            let _ = decode_whole(encoding, &long);
            let _ = encoding.decode(&long);
            let _ = encoding.decode_without_bom_handling_and_without_replacement(&long);
        }
    }
}

#[test]
fn encoding_round_trips_where_mappable() {
    let text = "plain ASCII text, digits 0123456789 and punctuation !?";
    for &encoding in Encoding::all() {
        let output = encoding.output_encoding();
        let (bytes, used, unmappable) = encoding.encode(text);
        assert_eq!(used, output);
        assert!(!unmappable);
        if output.name() == "UTF-8" || output.is_ascii_compatible() {
            let (back, had_errors) = decode_whole(output, &bytes);
            assert_eq!(back, text, "{}", encoding.name());
            assert!(!had_errors);
        }
    }
}

#[test]
fn streaming_encoder_matches_whole() {
    let mut rng = Rng(77);
    let alphabet = [
        'a',
        '~',
        '\\',
        '¥',
        '‾',
        'ｱ',
        '日',
        '€',
        '\u{1F600}',
        '\u{E5E5}',
        'é',
    ];
    for &encoding in Encoding::all() {
        for _ in 0..50 {
            let text: String = (0..(rng.next() % 30))
                .map(|_| alphabet[(rng.next() % alphabet.len() as u64) as usize])
                .collect();
            let (whole, _, unmappable) = encoding.encode(&text);
            let mut encoder = encoding.new_encoder();
            let mut bytes = Vec::new();
            let mut any = false;
            for c in text.chars() {
                let mut buffer = [0u8; 4];
                any |= encoder.encode_from_str(c.encode_utf8(&mut buffer), &mut bytes, false);
            }
            any |= encoder.encode_from_str("", &mut bytes, true);
            assert_eq!(bytes, whole.as_ref(), "{} on {text:?}", encoding.name());
            assert_eq!(any, unmappable);
        }
    }
}

#[test]
fn labels_are_bounded_and_case_insensitive() {
    assert_eq!(
        Encoding::for_label(b"  ShIfT_jIs \x0C").unwrap().name(),
        "Shift_JIS"
    );
    assert!(Encoding::for_label(&[b'a'; 10_000]).is_none());
    assert!(Encoding::for_label(b"utf-8\x00").is_none());
    assert!(Encoding::for_label("ｕｔｆ-8".as_bytes()).is_none());
    assert!(pdfc_encoding::decode(b"x", "no-such-label").is_err());
    assert_eq!(
        pdfc_encoding::decode(b"\xE9", "latin1").unwrap(),
        ("é".to_owned(), false)
    );
}

#[test]
fn pdf_text_strings_round_trip() {
    let mut rng = Rng(5);
    for _ in 0..500 {
        let len = (rng.next() % 40) as usize;
        let bytes = rng.bytes(len);
        let decoded = decode_text_string(&bytes);
        let again = decode_text_string(&encode_text_string(&decoded.text));
        if !decoded.had_errors {
            assert_eq!(again.text, decoded.text);
        }
    }
    for text in ["Title", "Résumé – “draft”", "日本語", "\u{1F600}", ""] {
        let encoded = encode_text_string(text);
        let decoded = decode_text_string(&encoded);
        assert_eq!(decoded.text, text);
        assert!(!decoded.had_errors);
        let expected = if encoded.starts_with(&[0xFE, 0xFF]) {
            TextStringEncoding::Utf16Be
        } else {
            TextStringEncoding::PdfDoc
        };
        assert_eq!(decoded.encoding, expected);
    }
    // Truncated UTF-16 with a language marker.
    let decoded = decode_text_string(b"\xFE\xFF\x00\x1B\x00e\x00n\x00\x1B\x00A\x00");
    assert_eq!(decoded.text, "A\u{FFFD}");
}

#[test]
fn builtin_encodings_are_consistent() {
    let all = [
        BuiltinEncoding::Standard,
        BuiltinEncoding::WinAnsi,
        BuiltinEncoding::MacRoman,
        BuiltinEncoding::MacOsRoman,
        BuiltinEncoding::MacExpert,
        BuiltinEncoding::PdfDoc,
        BuiltinEncoding::Symbol,
        BuiltinEncoding::ZapfDingbats,
    ];
    for encoding in all {
        let list = if encoding == BuiltinEncoding::ZapfDingbats {
            GlyphList::ZapfDingbats
        } else {
            GlyphList::Agl
        };
        for code in 0..=255u8 {
            let Some(name) = encoding.glyph_name(code) else {
                continue;
            };
            let mut text = String::new();
            assert!(
                glyph_name_to_unicode(name, list, &mut text),
                "{encoding:?} {name}"
            );
            assert_eq!(
                encoding
                    .code_for_glyph(name)
                    .map(|c| encoding.glyph_name(c)),
                Some(Some(name))
            );
        }
    }
    assert_eq!(BuiltinEncoding::WinAnsi.to_char(0x80), Some('€'));
    assert_eq!(BuiltinEncoding::Standard.to_char(0x27), Some('’'));
    assert_eq!(BuiltinEncoding::Symbol.to_char(0x61), Some('α'));
}

#[test]
fn glyph_names_resist_hostile_input() {
    let mut out = String::new();
    let long = "a_".repeat(100_000);
    let _ = glyph_name_to_unicode(&long, GlyphList::Agl, &mut out);
    assert!(out.chars().count() <= 64);
    out.clear();
    assert!(glyph_name_to_unicode(
        "uni004100420043.sc",
        GlyphList::Agl,
        &mut out
    ));
    assert_eq!(out, "ABC");
    out.clear();
    assert!(!glyph_name_to_unicode("uniD800", GlyphList::Agl, &mut out));
    assert!(!glyph_name_to_unicode("u110000", GlyphList::Agl, &mut out));
    assert!(!glyph_name_to_unicode("uni00e9", GlyphList::Agl, &mut out));
    assert!(glyph_name_to_unicode("u1F600", GlyphList::Agl, &mut out));
    assert_eq!(out, "\u{1F600}");
}

fn check_whole(encoding: &'static Encoding, bytes: &[u8]) {
    let mut decoder = encoding.new_decoder_without_bom_handling();
    let mut expected = String::new();
    let errors = decoder.decode_to_string(bytes, &mut expected, true);
    assert_eq!(decode_whole(encoding, bytes), (expected, errors));
}

#[test]
fn packed_pairs_match_streaming_with_every_lead_and_trail() {
    let mut input = *b"abcdefgh12345678";
    for encoding in [pdfc_encoding::GBK, pdfc_encoding::SHIFT_JIS] {
        for pair in 0x8000..=u16::MAX {
            input[3..5].copy_from_slice(&pair.to_be_bytes());
            check_whole(encoding, &input);
        }
    }
}

#[test]
fn packed_utf16_masks_and_surrogate_boundaries() {
    for mask in 0..256 {
        let mut units = [0x7f_u16; 8];
        for (i, unit) in units.iter_mut().enumerate() {
            if mask & (1 << i) != 0 {
                *unit = if i % 2 == 0 { 0x80 } else { 0x7ff };
            }
        }
        let long = units.map(|unit| if unit == 0x7f { unit } else { 0x800 + unit });
        check_whole(
            pdfc_encoding::UTF_16BE,
            &long
                .into_iter()
                .flat_map(u16::to_be_bytes)
                .collect::<Vec<_>>(),
        );
        let mut input = units.to_vec();
        input.extend([0x800, 0xd7ff, 0xe000, 0xffff].repeat(2));
        input.extend([0xd800, 0xdc00, 0xdfff, 0xd800, 0x61, 0x62, 0x63, 0x64]);
        let be: Vec<_> = input.iter().flat_map(|u| u.to_be_bytes()).collect();
        let le: Vec<_> = input.iter().flat_map(|u| u.to_le_bytes()).collect();
        for n in [15, 16, 17, 31, 32, 33, 47, 48] {
            check_whole(pdfc_encoding::UTF_16BE, &be[..n]);
            check_whole(pdfc_encoding::UTF_16LE, &le[..n]);
        }
    }
}

#[test]
fn windows_blocks_preserve_split_characters_and_unmappable_input() {
    let encoding = pdfc_encoding::WINDOWS_1252;
    for offset in 0..16 {
        let mut bytes = vec![b'a'; offset];
        bytes.extend(0..=u8::MAX);
        check_whole(encoding, &bytes);
        let (all, _) = decode_whole(encoding, &bytes);
        for sample in ["Àÿ", "€", "¡", "\u{80}", "😀"] {
            let text = format!("{}{sample}éàßéàßéàßéàß{all}", "a".repeat(offset));
            let mut expected = Vec::new();
            let errors = encoding
                .new_encoder()
                .encode_from_str(&text, &mut expected, true);
            let (got, _, actual) = encoding.encode(&text);
            assert_eq!(actual, errors);
            assert_eq!(got, expected);
        }
    }
}

#[test]
fn utf8_repair_after_ascii_groups_matches_lossy() {
    for offset in 0..=320 {
        let mut input = vec![b'x'; offset];
        input.extend_from_slice("€😀".as_bytes());
        input.extend_from_slice(&[0xf0, 0x90, 0x80, 0x41, 0xed, 0xa0, 0x80, 0xc0, 0xaf]);
        input.extend([b'a'; 512]);
        input.extend_from_slice(&[0xf4, 0x8f, 0xbf]);
        let (text, errors) = pdfc_encoding::UTF_8.decode_without_bom_handling(&input);
        assert!(errors);
        assert_eq!(text, String::from_utf8_lossy(&input));
    }
}
