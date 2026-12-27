//! `HarfBuzz` 15.2.0, hb-shape --direction=rtl --script=arab --no-glyph-names
//! --utf8-clusters. Tuples are reversed into logical order. The font is
//! `DejaVu Sans` (SHA-256 abdc775b21b1bc470d50c97e790d276f2054b7504e56e5bd3e64f48d68582322).
#![allow(clippy::unwrap_used)]

use pdfc_font::{Font, Limits};
use pdfc_shape::shape_arabic;

#[test]
#[ignore = "set PDFC_DEJAVU_SANS to the licensed DejaVuSans.ttf fixture"]
fn harfbuzz_arabic() {
    let bytes = std::fs::read(std::env::var_os("PDFC_DEJAVU_SANS").unwrap()).unwrap();
    let font = Font::parse(&bytes, Limits::DEFAULT).unwrap();
    let cases: &[(&str, &[(u16, i32)])] = &[
        ("ب", &[(1366, 1928)]),
        ("ببب", &[(5259, 570), (5260, 618), (5258, 2011)]),
        ("بتب", &[(5259, 570), (5266, 618), (5258, 2011)]),
        ("باب", &[(5259, 570), (5256, 624), (1366, 1928)]),
        ("بدب", &[(5259, 570), (5284, 1075), (1366, 1928)]),
        ("تبت", &[(5265, 570), (5260, 618), (5264, 2011)]),
    ];
    for &(word, expected) in cases {
        let run = shape_arabic(&font, word).unwrap();
        assert_eq!(run.glyphs.len(), expected.len());
        let mut pen = 0;
        for (index, (glyph, &(id, width))) in run.glyphs.iter().zip(expected).enumerate() {
            pen -= i64::from(width);
            assert_eq!((glyph.glyph.0, glyph.x_advance), (id, width));
            assert_eq!(glyph.cluster, 2 * index..2 * index + 2);
            assert_eq!(
                (glyph.x, glyph.y, glyph.x_offset, glyph.y_offset),
                (pen, 0, 0, 0)
            );
        }
        assert_eq!(run.advance, -pen);
    }
}
