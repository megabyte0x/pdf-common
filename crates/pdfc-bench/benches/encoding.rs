//! pdfc-encoding against `encoding_rs`.
#![allow(missing_docs, clippy::cast_possible_truncation, clippy::expect_used)]

use std::hint::black_box;

use pdfc_bench::harness::{Harness, Throughput};
use pdfc_bench::{Rng, text_bytes};

const INPUT_BYTES: usize = 1 << 20;

/// Word lists of several languages, for generated paragraphs.
const ENGLISH: &[&str] = &[
    "the",
    "invoice",
    "total",
    "page",
    "document",
    "report",
    "and",
    "of",
    "to",
    "with",
    "for",
    "is",
    "this",
    "amount",
    "customer",
    "address",
    "quarter",
    "revenue",
    "2026",
    "signature",
];
const FRENCH: &[&str] = &[
    "le",
    "la",
    "les",
    "facture",
    "montant",
    "été",
    "réglé",
    "à",
    "échéance",
    "société",
    "et",
    "de",
    "pour",
    "total",
    "première",
    "année",
    "reçu",
    "numéro",
    "date",
    "client",
];
const GERMAN: &[&str] = &[
    "die",
    "der",
    "Rechnung",
    "Betrag",
    "für",
    "über",
    "Größe",
    "und",
    "mit",
    "Kunde",
    "Seite",
    "Straße",
    "gemäß",
    "zahlbar",
    "bis",
    "zum",
    "Jahr",
    "2026",
    "Bestätigung",
    "Höhe",
];
const SPANISH: &[&str] = &[
    "el",
    "la",
    "factura",
    "importe",
    "año",
    "pagó",
    "señor",
    "número",
    "de",
    "y",
    "para",
    "página",
    "dirección",
    "cliente",
    "total",
    "más",
    "también",
    "según",
    "fecha",
    "€",
];
const RUSSIAN: &[&str] = &[
    "счёт",
    "сумма",
    "документ",
    "страница",
    "и",
    "в",
    "на",
    "для",
    "клиент",
    "адрес",
    "год",
    "оплата",
    "итого",
    "дата",
    "номер",
    "подпись",
    "отчёт",
    "квартал",
    "2026",
    "с",
];
const GREEK: &[&str] = &[
    "τιμολόγιο",
    "ποσό",
    "σελίδα",
    "και",
    "για",
    "του",
    "της",
    "πελάτης",
    "διεύθυνση",
    "έτος",
];
const JAPANESE: &[&str] = &[
    "請求書",
    "の",
    "合計",
    "金額",
    "は",
    "です",
    "ページ",
    "顧客",
    "住所",
    "年",
    "日付",
    "署名",
    "報告",
    "、",
    "。",
    "を",
    "に",
    "2026",
];
const CHINESE: &[&str] = &[
    "发票", "的", "总额", "金额", "是", "页面", "客户", "地址", "年", "日期", "签名", "报告", "，",
    "。", "和", "在", "2026",
];
const KOREAN: &[&str] = &[
    "청구서",
    "의",
    "합계",
    "금액",
    "은",
    "페이지",
    "고객",
    "주소",
    "년",
    "날짜",
];

/// Paragraphs of 30 to 90 words, each in one language picked from
/// `languages`, as UTF-8: the shape of real multilingual documents.
fn paragraphs(languages: &[&[&str]], seed: u64, len: usize) -> String {
    let mut rng = Rng::new(seed);
    let mut out = String::with_capacity(len + 1024);
    while out.len() < len {
        let words = languages[(rng.next_u64() % languages.len() as u64) as usize];
        let spaced = !std::ptr::eq(words, JAPANESE) && !std::ptr::eq(words, CHINESE);
        for _ in 0..30 + rng.next_u64() % 60 {
            out.push_str(words[(rng.next_u64() % words.len() as u64) as usize]);
            if spaced {
                out.push(' ');
            }
        }
        out.push_str(".\n");
    }
    out
}

/// English, French, German, Russian, Greek, Japanese, Chinese and Korean
/// paragraphs.
fn mixed_text(len: usize) -> String {
    paragraphs(
        &[
            ENGLISH, FRENCH, GERMAN, SPANISH, RUSSIAN, GREEK, JAPANESE, CHINESE, KOREAN,
        ],
        7,
        len,
    )
}

/// English, French, German and Spanish paragraphs (all in windows-1252).
fn latin_text(len: usize) -> String {
    paragraphs(&[ENGLISH, FRENCH, GERMAN, SPANISH], 11, len)
}

/// Text made of random characters drawn from valid two-byte sequences of
/// `encoding` (lead and trail ranges given), with ASCII punctuation and
/// digits now and then, encoded back with `encoding`.
fn cjk_bytes(
    encoding: &'static encoding_rs::Encoding,
    leads: (u8, u8),
    trails: &[(u8, u8)],
    len: usize,
) -> Vec<u8> {
    let mut rng = Rng::new(13);
    let mut out = Vec::with_capacity(len + 8);
    while out.len() < len {
        if rng.next_u64().is_multiple_of(10) {
            out.extend_from_slice(b", 2026 ");
            continue;
        }
        let lead = leads.0 + (rng.next_u64() % u64::from(leads.1 - leads.0 + 1)) as u8;
        let range = trails[(rng.next_u64() % trails.len() as u64) as usize];
        let trail = range.0 + (rng.next_u64() % u64::from(range.1 - range.0 + 1)) as u8;
        let pair = [lead, trail];
        let (text, had_errors) = encoding.decode_without_bom_handling(&pair);
        if !had_errors && text.chars().count() == 1 {
            out.extend_from_slice(&pair);
        }
    }
    out
}

fn decode_rows(
    h: &mut Harness,
    case: &str,
    ours: &'static pdfc_encoding::Encoding,
    theirs: &'static encoding_rs::Encoding,
    bytes: &[u8],
) {
    let (ours_text, _) = ours.decode_without_bom_handling(bytes);
    let (theirs_text, _) = theirs.decode_without_bom_handling(bytes);
    assert!(ours_text == theirs_text, "{case}: outputs differ");
    h.group(case)
        .throughput(Throughput::Bytes(bytes.len() as u64))
        .ours("pdfc-encoding", || {
            ours.decode_without_bom_handling(black_box(bytes)).0.len()
        })
        .reference("encoding_rs", || {
            theirs.decode_without_bom_handling(black_box(bytes)).0.len()
        });
}

/// Preparing passwords for AES-256 (`SASLprep`, RFC 4013): plain ASCII
/// ones, which is nearly all of them, and accented ones, which go through
/// the mapping and normalization tables.
fn password_preparation(h: &mut Harness) {
    const PASSWORDS: usize = 4096;
    let cut = |text: &str| -> Vec<String> {
        text.split_whitespace()
            .filter(|word| word.len() >= 4)
            .take(PASSWORDS)
            .map(str::to_owned)
            .collect()
    };
    let ascii: Vec<String> = (0..PASSWORDS)
        .map(|index| format!("correct-horse-{index:05}-Staple!"))
        .collect();
    let latin = cut(&latin_text(PASSWORDS * 64));
    assert!(latin.len() >= PASSWORDS / 2, "latin passwords");
    for (name, passwords) in [("ascii", &ascii), ("latin", &latin)] {
        for password in passwords {
            let ours = pdfc_encoding::saslprep_stored(password).expect("preparable");
            let theirs = stringprep::saslprep(password).expect("preparable");
            assert!(ours == theirs, "password-prepare/{name}: {password:?}");
        }
        let bytes: usize = passwords.iter().map(String::len).sum();
        h.group(format!("password-prepare/{name}"))
            .throughput(Throughput::Bytes(bytes as u64))
            .ours("pdfc-encoding", || {
                passwords
                    .iter()
                    .map(|p| pdfc_encoding::saslprep_stored(black_box(p)).map_or(0, |p| p.len()))
                    .sum::<usize>()
            })
            .reference("stringprep", || {
                passwords
                    .iter()
                    .map(|p| stringprep::saslprep(black_box(p)).map_or(0, |p| p.len()))
                    .sum::<usize>()
            });
    }
}

/// PDF text strings as they sit in a file: many short strings (titles,
/// bookmark labels, field names), each with its own byte order mark.
fn text_strings(h: &mut Harness) {
    const STRINGS: usize = 4096;
    let mixed = mixed_text(STRINGS * 48);
    let latin = latin_text(STRINGS * 48);
    let cut = |text: &str| -> Vec<String> {
        let mut out = Vec::with_capacity(STRINGS);
        let mut rest = text;
        while out.len() < STRINGS && !rest.is_empty() {
            let mut end = rest.len().min(40);
            while !rest.is_char_boundary(end) {
                end -= 1;
            }
            out.push(rest[..end].replace('\n', " "));
            rest = &rest[end..];
        }
        out
    };
    let (mixed, latin) = (cut(&mixed), cut(&latin));
    let utf16 = |text: &String| {
        let mut bytes = vec![0xFE, 0xFF];
        pdfc_encoding::encode_utf16be(text, &mut bytes);
        bytes
    };
    let utf8 = |text: &String| [&[0xEF, 0xBB, 0xBF], text.as_bytes()].concat();
    let cases: [(&str, Vec<Vec<u8>>); 3] = [
        ("utf16be", mixed.iter().map(utf16).collect()),
        ("utf8", mixed.iter().map(utf8).collect()),
        (
            "pdfdoc",
            latin
                .iter()
                .map(|text| pdfc_encoding::pdf::encode_pdf_doc(text).expect("latin"))
                .collect(),
        ),
    ];
    for (name, strings) in &cases {
        let bytes: usize = strings.iter().map(Vec::len).sum();
        let theirs = |string: &[u8]| -> usize {
            // encoding_rs has no PDFDocEncoding; windows-1252 is the same
            // amount of work for these bytes.
            let (encoding, skip) =
                encoding_rs::Encoding::for_bom(string).unwrap_or((encoding_rs::WINDOWS_1252, 0));
            encoding
                .decode_without_bom_handling(&string[skip..])
                .0
                .len()
        };
        if *name != "pdfdoc" {
            for string in strings {
                let ours = pdfc_encoding::pdf::decode_text_string(string);
                let (encoding, skip) = encoding_rs::Encoding::for_bom(string).expect("mark");
                let expected = encoding.decode_without_bom_handling(&string[skip..]).0;
                assert!(ours.text == expected, "text-string-decode/{name}");
            }
        }
        h.group(format!("text-string-decode/{name}"))
            .throughput(Throughput::Bytes(bytes as u64))
            .ours("pdfc-encoding", || {
                strings
                    .iter()
                    .map(|s| {
                        pdfc_encoding::pdf::decode_text_string(black_box(s))
                            .text
                            .len()
                    })
                    .sum::<usize>()
            })
            .reference("encoding_rs", || {
                strings.iter().map(|s| theirs(black_box(s))).sum::<usize>()
            });
    }
    for (name, texts) in [("latin", &latin), ("mixed", &mixed)] {
        let bytes: usize = texts.iter().map(String::len).sum();
        h.group(format!("text-string-encode/{name}"))
            .throughput(Throughput::Bytes(bytes as u64))
            .ours("pdfc-encoding", || {
                texts
                    .iter()
                    .map(|t| pdfc_encoding::pdf::encode_text_string(black_box(t)).len())
                    .sum::<usize>()
            })
            // encoding_rs cannot encode UTF-16, so the context is the
            // standard library writing UTF-16BE with a byte order mark.
            .context("std-utf16be", || {
                texts
                    .iter()
                    .map(|t| {
                        let mut out = Vec::with_capacity(2 + t.len() * 2);
                        out.extend_from_slice(&[0xFE, 0xFF]);
                        for unit in black_box(t).encode_utf16() {
                            out.extend_from_slice(&unit.to_be_bytes());
                        }
                        out.len()
                    })
                    .sum::<usize>()
            });
    }
}

fn main() {
    let mut h = Harness::from_args();
    text_strings(&mut h);
    let ascii = text_bytes(INPUT_BYTES);
    let mixed = mixed_text(INPUT_BYTES).into_bytes();

    for (case, bytes) in [
        ("utf8-validate/ascii", &ascii),
        ("utf8-validate/mixed", &mixed),
    ] {
        h.group(case)
            .throughput(Throughput::Bytes(bytes.len() as u64))
            .ours("pdfc-encoding", || {
                pdfc_encoding::utf8_valid_up_to(black_box(bytes))
            })
            .reference("encoding_rs", || {
                encoding_rs::Encoding::utf8_valid_up_to(black_box(bytes))
            });
    }
    decode_rows(
        &mut h,
        "utf8-decode/ascii",
        pdfc_encoding::UTF_8,
        encoding_rs::UTF_8,
        &ascii,
    );
    decode_rows(
        &mut h,
        "utf8-decode/mixed",
        pdfc_encoding::UTF_8,
        encoding_rs::UTF_8,
        &mixed,
    );

    // Malformed UTF-8: one stray continuation byte every 64 bytes.
    let mut damaged = mixed.clone();
    for byte in damaged.iter_mut().step_by(64) {
        *byte = 0x80;
    }
    decode_rows(
        &mut h,
        "utf8-decode/mixed-malformed",
        pdfc_encoding::UTF_8,
        encoding_rs::UTF_8,
        &damaged,
    );

    for (case, text) in [
        (
            "utf16be-decode/ascii",
            String::from_utf8(ascii.clone()).expect("ascii"),
        ),
        ("utf16be-decode/mixed", mixed_text(INPUT_BYTES / 2)),
    ] {
        let mut utf16 = Vec::with_capacity(text.len() * 2);
        pdfc_encoding::encode_utf16be(&text, &mut utf16);
        let expected: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        assert_eq!(utf16, expected);
        decode_rows(
            &mut h,
            case,
            pdfc_encoding::UTF_16BE,
            encoding_rs::UTF_16BE,
            &utf16,
        );
    }

    let latin = latin_text(INPUT_BYTES);
    let (cp1252, _, _) = encoding_rs::WINDOWS_1252.encode(&latin);
    let cp1252 = cp1252.into_owned();
    decode_rows(
        &mut h,
        "windows-1252-decode/latin",
        pdfc_encoding::WINDOWS_1252,
        encoding_rs::WINDOWS_1252,
        &cp1252,
    );
    assert_eq!(pdfc_encoding::WINDOWS_1252.encode(&latin).0, cp1252);
    h.group("windows-1252-encode/latin")
        .throughput(Throughput::Bytes(latin.len() as u64))
        .ours("pdfc-encoding", || {
            pdfc_encoding::WINDOWS_1252
                .encode(black_box(&latin))
                .0
                .len()
        })
        .reference("encoding_rs", || {
            encoding_rs::WINDOWS_1252.encode(black_box(&latin)).0.len()
        });

    let shift_jis = cjk_bytes(
        encoding_rs::SHIFT_JIS,
        (0x82, 0x9F),
        &[(0x40, 0x7E), (0x80, 0xFC)],
        INPUT_BYTES,
    );
    decode_rows(
        &mut h,
        "shift_jis-decode/japanese",
        pdfc_encoding::SHIFT_JIS,
        encoding_rs::SHIFT_JIS,
        &shift_jis,
    );
    let gbk = cjk_bytes(encoding_rs::GBK, (0xB0, 0xF7), &[(0xA1, 0xFE)], INPUT_BYTES);
    decode_rows(
        &mut h,
        "gbk-decode/chinese",
        pdfc_encoding::GBK,
        encoding_rs::GBK,
        &gbk,
    );
    // Last, so that the races above run in the same state as before it
    // was added.
    password_preparation(&mut h);
    h.finish();
}
