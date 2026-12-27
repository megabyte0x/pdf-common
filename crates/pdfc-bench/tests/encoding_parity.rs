//! Cross-checks pdfc-encoding against `encoding_rs` on every encoding of
//! the WHATWG Encoding Standard: decoding (with BOM sniffing, BOM removal,
//! no BOM handling, fatal mode, and streamed in random chunks) and encoding
//! (with numeric character references), byte for byte, on generated inputs
//! that are mostly malformed, exhaustive two-byte sequences, round-tripped
//! text and every Unicode scalar value.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_possible_truncation,
    missing_docs
)]

use pdfc_bench::Rng;

type Pair = (
    &'static pdfc_encoding::Encoding,
    &'static encoding_rs::Encoding,
);

fn pairs() -> Vec<Pair> {
    pdfc_encoding::Encoding::all()
        .iter()
        .map(|&ours| {
            // Every name is also a label, except the replacement encoding's.
            let theirs = if ours.name() == "replacement" {
                encoding_rs::REPLACEMENT
            } else {
                encoding_rs::Encoding::for_label(ours.name().as_bytes()).unwrap()
            };
            assert_eq!(theirs.name(), ours.name());
            (ours, theirs)
        })
        .collect()
}

fn first_difference(a: &[u8], b: &[u8]) -> usize {
    a.iter()
        .zip(b)
        .position(|(x, y)| x != y)
        .unwrap_or(a.len().min(b.len()))
}

fn assert_same_text(ours: &str, theirs: &str, what: &str, input: &[u8]) {
    if ours != theirs {
        let at = first_difference(ours.as_bytes(), theirs.as_bytes());
        let from = at.saturating_sub(12);
        panic!(
            "{what}: output differs at byte {at}\n ours:   {:x?}\n theirs: {:x?}\n input ({} bytes) starts {:x?}",
            &ours.as_bytes()[from..(at + 12).min(ours.len())],
            &theirs.as_bytes()[from..(at + 12).min(theirs.len())],
            input.len(),
            &input[..input.len().min(48)],
        );
    }
}

/// Splits `len` into random chunk lengths (including empty chunks).
fn chunk_lengths(rng: &mut Rng, len: usize) -> Vec<usize> {
    let mut lengths = Vec::new();
    let mut left = len;
    while left > 0 {
        let take = match rng.next_u64() % 4 {
            0 => 0,
            1 => 1,
            2 => (rng.next_u64() % 4) as usize,
            _ => (rng.next_u64() % 64) as usize,
        }
        .min(left);
        lengths.push(take);
        left -= take;
    }
    lengths
}

fn check_decode(pair: Pair, input: &[u8], rng: &mut Rng) {
    let (ours, theirs) = pair;
    let name = ours.name();
    let (o_text, o_enc, o_err) = ours.decode(input);
    let (t_text, t_enc, t_err) = theirs.decode(input);
    assert_same_text(&o_text, &t_text, &format!("{name} decode"), input);
    assert_eq!(
        (o_enc.name(), o_err),
        (t_enc.name(), t_err),
        "{name} decode flags {input:x?}"
    );

    let (o_text, o_err) = ours.decode_without_bom_handling(input);
    let (t_text, t_err) = theirs.decode_without_bom_handling(input);
    assert_same_text(&o_text, &t_text, &format!("{name} without BOM"), input);
    assert_eq!(o_err, t_err, "{name} without BOM flag");

    let (o_text, o_err) = ours.decode_with_bom_removal(input);
    let (t_text, t_err) = theirs.decode_with_bom_removal(input);
    assert_same_text(&o_text, &t_text, &format!("{name} BOM removal"), input);
    assert_eq!(o_err, t_err, "{name} BOM removal flag");

    let o_fatal = ours.decode_without_bom_handling_and_without_replacement(input);
    let t_fatal = theirs.decode_without_bom_handling_and_without_replacement(input);
    assert_eq!(o_fatal.as_deref(), t_fatal.as_deref(), "{name} fatal");

    // Streaming, BOM sniffing, random chunks, into a String and a Vec.
    let (t_text, t_enc, t_err) = theirs.decode(input);
    let mut decoder = ours.new_decoder();
    let mut text = String::new();
    let mut bytes = Vec::new();
    let mut decoder_bytes = ours.new_decoder();
    let mut errors = false;
    let mut errors_bytes = false;
    let mut pos = 0;
    for len in chunk_lengths(rng, input.len()) {
        let bound = decoder.max_utf8_buffer_length(len).unwrap();
        let before = text.len();
        errors |= decoder.decode_to_string(&input[pos..pos + len], &mut text, false);
        assert!(text.len() - before <= bound, "{name} buffer bound");
        errors_bytes |= decoder_bytes.decode_to_utf8(&input[pos..pos + len], &mut bytes, false);
        pos += len;
    }
    assert_eq!(
        decoder.encoding().name(),
        t_enc.name(),
        "{name} streamed BOM"
    );
    errors |= decoder.decode_to_string(&[], &mut text, true);
    errors_bytes |= decoder_bytes.decode_to_utf8(&[], &mut bytes, true);
    assert_same_text(&text, &t_text, &format!("{name} streamed"), input);
    assert_eq!(errors, t_err, "{name} streamed flag");
    assert_eq!(bytes, t_text.as_bytes(), "{name} streamed bytes");
    assert_eq!(errors_bytes, t_err);
}

fn check_encode(pair: Pair, text: &str, rng: &mut Rng) {
    let (ours, theirs) = pair;
    let name = ours.name();
    let (o_bytes, o_enc, o_unmappable) = ours.encode(text);
    let (t_bytes, t_enc, t_unmappable) = theirs.encode(text);
    if o_bytes != t_bytes {
        let at = first_difference(&o_bytes, &t_bytes);
        let from = at.saturating_sub(16);
        panic!(
            "{name} encode differs at byte {at}\n ours:   {:x?}\n theirs: {:x?}",
            &o_bytes[from..(at + 16).min(o_bytes.len())],
            &t_bytes[from..(at + 16).min(t_bytes.len())]
        );
    }
    assert_eq!(
        (o_enc.name(), o_unmappable),
        (t_enc.name(), t_unmappable),
        "{name} encode flags"
    );

    // Streaming in random chunks at character boundaries.
    let mut encoder = ours.new_encoder();
    let mut bytes = Vec::new();
    let mut unmappable = false;
    let mut pos = 0;
    for len in chunk_lengths(rng, text.len()) {
        // Earlier chunks may have been widened to a character boundary.
        let mut end = (pos + len).min(text.len());
        while !text.is_char_boundary(end) {
            end += 1;
        }
        unmappable |= encoder.encode_from_str(&text[pos..end], &mut bytes, false);
        pos = end;
    }
    unmappable |= encoder.encode_from_str(&text[pos..], &mut bytes, true);
    assert_eq!(bytes, t_bytes.as_ref(), "{name} streamed encode");
    assert_eq!(unmappable, t_unmappable);
}

/// Bytes that matter to some decoder: controls, escapes, ASCII bytes that
/// follow leads, lead and trail boundaries, BOM bytes, UTF-8 leads.
const INTERESTING_BYTES: &[u8] = &[
    0x00, 0x0E, 0x0F, 0x1B, 0x24, 0x28, 0x30, 0x35, 0x39, 0x40, 0x41, 0x42, 0x49, 0x4A, 0x5C, 0x5F,
    0x61, 0x7E, 0x7F, 0x80, 0x81, 0x84, 0x87, 0x8E, 0x8F, 0x90, 0x9F, 0xA0, 0xA1, 0xA4, 0xA6, 0xB0,
    0xBB, 0xBF, 0xC2, 0xC8, 0xD8, 0xDC, 0xDF, 0xE0, 0xE3, 0xED, 0xEF, 0xF0, 0xF4, 0xF8, 0xFC, 0xFD,
    0xFE, 0xFF,
];

fn random_inputs(seed: u64) -> Vec<Vec<u8>> {
    let mut rng = Rng::new(seed);
    let mut inputs = vec![Vec::new()];
    for round in 0..400 {
        let len = (rng.next_u64() % 48) as usize;
        let mut bytes = vec![0u8; len];
        if round % 2 == 0 {
            rng.fill(&mut bytes);
        } else {
            for byte in &mut bytes {
                *byte =
                    INTERESTING_BYTES[(rng.next_u64() % INTERESTING_BYTES.len() as u64) as usize];
            }
        }
        inputs.push(bytes);
    }
    // BOMs and their prefixes, alone and followed by text.
    for bom in [
        &b"\xEF\xBB\xBF"[..],
        b"\xEF\xBB",
        b"\xEF",
        b"\xFE\xFF",
        b"\xFF\xFE",
        b"\xFE",
        b"\xFF",
    ] {
        inputs.push(bom.to_vec());
        let mut followed = bom.to_vec();
        followed.extend_from_slice(b"a\x00b\x00\xC3\xA9");
        inputs.push(followed);
    }
    inputs
}

/// Every two-byte sequence with a non-ASCII first byte, each followed by
/// an ASCII byte, as one input.
fn all_byte_pairs() -> Vec<u8> {
    let mut bytes = Vec::with_capacity(128 * 256 * 3);
    for lead in 0x80..=0xFFu8 {
        for trail in 0..=0xFFu8 {
            bytes.extend_from_slice(&[lead, trail, b'a']);
        }
    }
    bytes
}

/// gb18030 four-byte sequences around the range limits, plus EUC-JP JIS
/// X 0212 three-byte sequences, with and without damage.
fn multi_byte_samples(rng: &mut Rng) -> Vec<u8> {
    let mut bytes = Vec::new();
    for _ in 0..20_000 {
        match rng.next_u64() % 3 {
            0 => bytes.extend_from_slice(&[
                0x81 + (rng.next_u64() % 0x7E) as u8,
                0x30 + (rng.next_u64() % 10) as u8,
                0x81 + (rng.next_u64() % 0x7E) as u8,
                0x30 + (rng.next_u64() % 10) as u8,
            ]),
            1 => bytes.extend_from_slice(&[
                0x8F,
                0xA1 + (rng.next_u64() % 94) as u8,
                0xA1 + (rng.next_u64() % 94) as u8,
            ]),
            _ => bytes.push(
                INTERESTING_BYTES[(rng.next_u64() % INTERESTING_BYTES.len() as u64) as usize],
            ),
        }
    }
    bytes
}

/// Random text from an alphabet of characters every encoder treats
/// specially, plus random scalar values.
fn random_text(rng: &mut Rng, chars: usize) -> String {
    const SPECIAL: &[char] = &[
        'a',
        '\\',
        '~',
        '\u{0E}',
        '\u{0F}',
        '\u{1B}',
        '\u{80}',
        '\u{A5}',
        '\u{E9}',
        '\u{203E}',
        '\u{2212}',
        '\u{20AC}',
        '\u{2550}',
        '\u{5341}',
        '\u{5345}',
        '\u{E5E5}',
        '\u{E78D}',
        '\u{E7C7}',
        '\u{E864}',
        '\u{F780}',
        '\u{F7FF}',
        '\u{FE10}',
        '\u{FF0D}',
        '\u{FF61}',
        '\u{FF9F}',
        '\u{3000}',
        '日',
        '本',
        '語',
        '中',
        '文',
        '한',
        '국',
        '\u{1F600}',
        '\u{20000}',
        '\u{2A6D6}',
        '\u{10FFFF}',
    ];
    let mut text = String::new();
    for _ in 0..chars {
        let pick = rng.next_u64();
        if pick.is_multiple_of(3) {
            let value = (rng.next_u64() % 0x11_0000) as u32;
            text.push(char::from_u32(value).unwrap_or('?'));
        } else {
            text.push(SPECIAL[(pick % SPECIAL.len() as u64) as usize]);
        }
    }
    text
}

#[test]
fn labels_and_properties_match() {
    for (ours, theirs) in pairs() {
        assert_eq!(
            ours.output_encoding().name(),
            theirs.output_encoding().name()
        );
        assert_eq!(
            ours.is_ascii_compatible(),
            theirs.is_ascii_compatible(),
            "{}",
            ours.name()
        );
        assert_eq!(
            ours.is_single_byte(),
            theirs.is_single_byte(),
            "{}",
            ours.name()
        );
        for label in [
            ours.name().to_owned(),
            ours.name().to_uppercase(),
            format!(" \t{}\n", ours.name()),
        ] {
            let o = pdfc_encoding::Encoding::for_label(label.as_bytes())
                .map(pdfc_encoding::Encoding::name);
            let t =
                encoding_rs::Encoding::for_label(label.as_bytes()).map(encoding_rs::Encoding::name);
            assert_eq!(o, t, "{label:?}");
        }
    }
    let labels = [
        "unicode-1-1-utf-8",
        "utf8",
        "unicode11utf8",
        "x-unicode20utf8",
        "866",
        "csisolatin2",
        "l2",
        "iso_8859-3:1988",
        "arabic",
        "ecma-114",
        "greek8",
        "sun_eucgr",
        "visual",
        "logical",
        "csisolatin6",
        "l9",
        "koi",
        "koi8_r",
        "koi8-ru",
        "csmacintosh",
        "x-mac-roman",
        "dos-874",
        "tis-620",
        "x-cp1250",
        "ascii",
        "us-ascii",
        "iso-8859-1",
        "latin1",
        "l1",
        "cp819",
        "ibm819",
        "iso-ir-100",
        "windows-1252",
        "x-cp1252",
        "l5",
        "iso-8859-9",
        "cp1255",
        "x-mac-ukrainian",
        "chinese",
        "csgb2312",
        "gb2312",
        "gb_2312-80",
        "iso-ir-58",
        "x-gbk",
        "big5-hkscs",
        "cn-big5",
        "x-x-big5",
        "cseucpkdfmtjapanese",
        "x-euc-jp",
        "csiso2022jp",
        "ms932",
        "ms_kanji",
        "windows-31j",
        "x-sjis",
        "csksc56011987",
        "iso-ir-149",
        "korean",
        "ks_c_5601-1989",
        "windows-949",
        "csiso2022kr",
        "hz-gb-2312",
        "iso-2022-cn",
        "iso-2022-cn-ext",
        "iso-2022-kr",
        "replacement",
        "unicodefffe",
        "utf-16be",
        "csunicode",
        "iso-10646-ucs-2",
        "ucs-2",
        "unicode",
        "unicodefeff",
        "utf-16",
        "utf-16le",
        "x-user-defined",
        "utf-7",
        "",
        " ",
        "utf-8\u{0}",
        "iso-8859-11",
        "\u{0C}utf-8\r",
        "UTF8 ",
        "x-mac-cyrillic",
        "csshiftjis",
        "sjis",
    ];
    for label in labels {
        let o =
            pdfc_encoding::Encoding::for_label(label.as_bytes()).map(pdfc_encoding::Encoding::name);
        let t = encoding_rs::Encoding::for_label(label.as_bytes()).map(encoding_rs::Encoding::name);
        assert_eq!(o, t, "{label:?}");
        let o = pdfc_encoding::Encoding::for_label_no_replacement(label.as_bytes())
            .map(pdfc_encoding::Encoding::name);
        let t = encoding_rs::Encoding::for_label_no_replacement(label.as_bytes())
            .map(encoding_rs::Encoding::name);
        assert_eq!(o, t, "{label:?}");
    }
}

#[test]
fn decoding_random_and_hostile_bytes_matches() {
    let inputs = random_inputs(0x00DE_C0DE);
    let mut rng = Rng::new(17);
    for pair in pairs() {
        for input in &inputs {
            check_decode(pair, input, &mut rng);
        }
    }
}

#[test]
fn decoding_every_byte_pair_matches() {
    let input = all_byte_pairs();
    let mut rng = Rng::new(23);
    let samples = multi_byte_samples(&mut rng);
    for pair in pairs() {
        check_decode(pair, &input, &mut rng);
        check_decode(pair, &samples, &mut rng);
    }
}

#[test]
fn decoding_encoded_text_matches() {
    let mut rng = Rng::new(31);
    for pair in pairs() {
        for round in 0..30 {
            let text = random_text(&mut rng, 200);
            let (bytes, _, _) = pair.1.encode(&text);
            let mut bytes = bytes.into_owned();
            check_decode(pair, &bytes, &mut rng);
            if round % 2 == 1 && !bytes.is_empty() {
                // Damage a few bytes.
                for _ in 0..4 {
                    let at = (rng.next_u64() % bytes.len() as u64) as usize;
                    bytes[at] = INTERESTING_BYTES
                        [(rng.next_u64() % INTERESTING_BYTES.len() as u64) as usize];
                }
                check_decode(pair, &bytes, &mut rng);
            }
        }
    }
}

#[test]
fn utf16_code_units_match() {
    let mut rng = Rng::new(41);
    let units = [
        0x0041u16, 0x00E9, 0xD800, 0xDBFF, 0xDC00, 0xDFFF, 0xD83D, 0xDE00, 0xFFFE, 0xFEFF, 0x3042,
    ];
    for pair in pairs()
        .into_iter()
        .filter(|(o, _)| o.name().starts_with("UTF-16"))
    {
        for _ in 0..500 {
            let mut bytes = Vec::new();
            for _ in 0..rng.next_u64() % 24 {
                let unit = units[(rng.next_u64() % units.len() as u64) as usize];
                bytes.extend_from_slice(&unit.to_be_bytes());
            }
            if rng.next_u64().is_multiple_of(3) {
                bytes.push(0xD8);
            }
            check_decode(pair, &bytes, &mut rng);
        }
    }
}

#[test]
fn encoding_every_scalar_value_matches() {
    let mut rng = Rng::new(53);
    let scalars: Vec<char> = (0..=0x10_FFFFu32)
        .filter(|&v| v < 0x3_0000 || v % 97 == 0)
        .filter_map(char::from_u32)
        .collect();
    for pair in pairs() {
        for chunk in scalars.chunks(4096) {
            let text: String = chunk.iter().collect();
            check_encode(pair, &text, &mut rng);
        }
    }
}

#[test]
fn encoding_random_text_matches() {
    let mut rng = Rng::new(59);
    for pair in pairs() {
        for _ in 0..200 {
            let len = (rng.next_u64() % 40) as usize;
            let text = random_text(&mut rng, len);
            check_encode(pair, &text, &mut rng);
        }
    }
}

#[test]
fn encoding_without_replacement_matches() {
    let mut rng = Rng::new(61);
    for (ours, theirs) in pairs() {
        for _ in 0..100 {
            let len = (rng.next_u64() % 20) as usize;
            let text = random_text(&mut rng, len);
            let mut o_encoder = ours.new_encoder();
            let mut o_bytes = Vec::new();
            let o_result = o_encoder.encode_from_str_without_replacement(&text, &mut o_bytes, true);
            let mut t_encoder = theirs.new_encoder();
            let mut t_bytes = vec![0u8; text.len() * 8 + 16];
            let (t_result, t_read, t_written) =
                t_encoder.encode_from_utf8_without_replacement(&text, &mut t_bytes, true);
            t_bytes.truncate(t_written);
            match (o_result, t_result) {
                (Ok(()), encoding_rs::EncoderResult::InputEmpty) => {
                    assert_eq!(o_bytes, t_bytes, "{}", ours.name());
                }
                (Err(error), encoding_rs::EncoderResult::Unmappable(c)) => {
                    assert_eq!(
                        (error.unmappable, error.consumed_bytes),
                        (c, t_read),
                        "{}",
                        ours.name()
                    );
                    assert_eq!(o_bytes, t_bytes, "{}", ours.name());
                }
                (o, t) => panic!("{}: {o:?} vs {t:?} on {text:?}", ours.name()),
            }
        }
    }
}

#[test]
fn utf8_validation_matches() {
    let mut rng = Rng::new(67);
    let text = random_text(&mut rng, 3000);
    let valid = text.as_bytes();
    assert_eq!(pdfc_encoding::utf8_valid_up_to(valid), valid.len());
    for round in 0..3000 {
        let start = (rng.next_u64() % 1000) as usize;
        let end = start + (rng.next_u64() % 2000) as usize;
        let mut bytes = valid[start..end.min(valid.len())].to_vec();
        if round % 4 != 0 && !bytes.is_empty() {
            let at = (rng.next_u64() % bytes.len() as u64) as usize;
            bytes[at] =
                INTERESTING_BYTES[(rng.next_u64() % INTERESTING_BYTES.len() as u64) as usize];
        }
        assert_eq!(
            pdfc_encoding::utf8_valid_up_to(&bytes),
            encoding_rs::Encoding::utf8_valid_up_to(&bytes),
            "{bytes:x?}"
        );
    }
}
