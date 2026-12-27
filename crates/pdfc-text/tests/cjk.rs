//! Predefined CJK `CMap` encoding and CID-to-Unicode tests.
#![allow(clippy::unwrap_used)]
#[path = "../../pdfc-content/tests/common/mod.rs"]
mod common;

use common::fixture;
use pdfc_core::{Dictionary, Document, Object, Stream};
use pdfc_text::{TextOptions, Unmapped, extract_page, extract_text, text_content};
use std::fmt::Write as _;

struct CjkCase {
    encoding: &'static str,
    ordering: &'static str,
    bytes: &'static [u8],
    expected: &'static str,
    oracle: Option<&'static str>,
}

struct CaptureGid<'a>(&'a mut Option<u16>);

impl pdfc_text::Sink for CaptureGid<'_> {
    fn glyph(
        &mut self,
        _glyph: pdfc_text::Glyph,
        source: pdfc_text::Source<'_>,
    ) -> pdfc_core::Result<()> {
        *self.0 = source.gid;
        Ok(())
    }
}

fn cjk_doc(
    encoding: &str,
    ordering: &str,
    to_unicode: Option<&[u8]>,
    hex_bytes: &str,
) -> Document<'static> {
    let program = format!("BT /F 10 Tf <{hex_bytes}> Tj ET");
    let (mut doc, _, res) = fixture(program.as_bytes());
    let csi = Dictionary::from_iter([
        ("Registry", Object::string_literal("Adobe")),
        ("Ordering", Object::string_literal(ordering)),
        ("Supplement", Object::from(0)),
    ]);
    let desc = Dictionary::from_iter([
        ("CIDSystemInfo", csi.into()),
        ("DW", Object::from(1000)),
        (
            "W",
            Object::Array(vec![1.into(), 65535.into(), 1000.into()]),
        ),
    ]);
    let mut font = Dictionary::from_iter([
        ("Subtype", Object::name("Type0")),
        ("Encoding", Object::name(encoding)),
        ("DescendantFonts", Object::Array(vec![desc.into()])),
    ]);
    if let Some(cmap) = to_unicode {
        let map = doc.add_object(Stream::new(Dictionary::new(), cmap.to_vec()));
        font.set("ToUnicode", map);
    }
    doc.get_dictionary_mut(res)
        .unwrap()
        .set("Font", Dictionary::from_iter([("F", Object::from(font))]));
    doc
}

#[test]
fn predefined_cjk_encodings_match_oracle() {
    let cases = [
        CjkCase {
            encoding: "90ms-RKSJ-H",
            ordering: "Japan1",
            bytes: &[0x93, 0xFA, 0x96, 0x7B, 0x8C, 0xEA],
            expected: "日本語",
            oracle: Some("shift_jis"),
        },
        CjkCase {
            encoding: "GBK-EUC-H",
            ordering: "GB1",
            bytes: &[0xD6, 0xD0, 0xCE, 0xC4],
            expected: "中文",
            oracle: Some("gbk"),
        },
        CjkCase {
            encoding: "ETen-B5-H",
            ordering: "CNS1",
            bytes: &[0xA4, 0xA4, 0xA4, 0xE5],
            expected: "中文",
            oracle: Some("big5"),
        },
        CjkCase {
            encoding: "KSCms-UHC-H",
            ordering: "Korea1",
            bytes: &[0xC7, 0xD1, 0xB1, 0xB9, 0xBE, 0xEE],
            expected: "한국어",
            oracle: Some("euc-kr"),
        },
        CjkCase {
            encoding: "UniJIS-UCS2-H",
            ordering: "Japan1",
            bytes: &[0x65, 0xE5, 0x67, 0x2C],
            expected: "日本",
            oracle: None,
        },
    ];

    for case in &cases {
        if let Some(label) = case.oracle {
            let (oracle, had_errors) = pdfc_encoding::decode(case.bytes, label).unwrap();
            assert!(!had_errors);
            assert_eq!(oracle, case.expected);
        }
        let mut hex = String::with_capacity(case.bytes.len() * 2);
        for b in case.bytes {
            let _ = write!(hex, "{b:02X}");
        }
        let doc = cjk_doc(case.encoding, case.ordering, None, &hex);
        assert_eq!(
            extract_text(&doc, 1).unwrap(),
            case.expected,
            "{}",
            case.encoding
        );
    }
}

#[test]
fn mixed_one_byte_and_two_byte_code_spaces() {
    let doc = cjk_doc("90ms-RKSJ-H", "Japan1", None, "4193FA");
    let glyphs = extract_page(&doc, 1).unwrap();
    assert_eq!(glyphs.len(), 2);
    assert_eq!(glyphs[0].text, "A");
    assert_eq!(glyphs[1].text, "日");
    assert_eq!(extract_text(&doc, 1).unwrap(), "A日");
}

#[test]
fn identity_h_with_adobe_ordering_and_tounicode_precedence() {
    // Find the CID that UniJIS-UCS2-H assigns to U+65E5 ('日').
    let uni_doc = cjk_doc("UniJIS-UCS2-H", "Japan1", None, "65E5");
    let mut cid = None;
    pdfc_text::interpret(
        &pdfc_content::Page::new(&uni_doc, 1).unwrap(),
        &mut CaptureGid(&mut cid),
    )
    .unwrap();
    let cid = cid.unwrap();
    let cid_hex = format!("{cid:04X}");

    // Identity-H with Ordering Japan1 and no ToUnicode decodes that CID to "日".
    let id_doc = cjk_doc("Identity-H", "Japan1", None, &cid_hex);
    assert_eq!(extract_text(&id_doc, 1).unwrap(), "日");

    // ToUnicode takes precedence over the predefined CID-to-Unicode table.
    let tounicode = format!(
        "1 begincodespacerange <0000> <FFFF> endcodespacerange 1 beginbfchar <{cid_hex}> <0058> endbfchar"
    );
    let override_doc = cjk_doc("Identity-H", "Japan1", Some(tounicode.as_bytes()), &cid_hex);
    assert_eq!(extract_text(&override_doc, 1).unwrap(), "X");
}

#[test]
fn vertical_cmap_rejected_strict_and_fallback_lossy() {
    let doc = cjk_doc("90ms-RKSJ-V", "Japan1", None, "93FA");

    let strict = extract_text(&doc, 1);
    assert!(strict.is_err());
    assert!(
        strict.unwrap_err().to_string().contains("vertical CMap"),
        "expected vertical CMap error"
    );

    let strict_tc = text_content(&doc, 1, &TextOptions::new().unmapped(Unmapped::Error));
    assert!(strict_tc.is_err());

    let lossy = text_content(&doc, 1, &TextOptions::new()).unwrap();
    assert_eq!(lossy.text(), "\u{FFFD}");
    assert_eq!(lossy.report.unmapped_glyphs, 1);
}
