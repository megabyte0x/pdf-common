//! Synthetic Devanagari clustering and reordering tests.
#![allow(clippy::unwrap_used)]

mod common;

use pdfc_font::{Font, GlyphId, Limits};
use pdfc_shape::{ComplexScript, Direction, shape_bidi, shape_complex};

const KA: u16 = 1;
const MATRA_I: u16 = 2;
const HALANT: u16 = 3;
const SA: u16 = 4;
const THA: u16 = 5;
const RA: u16 = 6;
const DOTTED_CIRCLE: u16 = 7;
const SPACE: u16 = 8;
const A: u16 = 9;
const B: u16 = 10;
const C: u16 = 11;
const ANUSVARA: u16 = 12;

fn deva_font(with_dotted_circle: bool) -> Vec<u8> {
    let mut chars = vec![
        ('क', KA),
        ('ि', MATRA_I),
        ('्', HALANT),
        ('स', SA),
        ('थ', THA),
        ('र', RA),
        (' ', SPACE),
        ('a', A),
        ('b', B),
        ('c', C),
        ('ं', ANUSVARA),
    ];
    if with_dotted_circle {
        chars.push(('◌', DOTTED_CIRCLE));
    }
    common::font_with(&chars, 13, vec![])
}

#[test]
fn pre_base_matra_and_clusters() {
    let bytes = deva_font(true);
    let font = Font::parse(&bytes, Limits::DEFAULT).unwrap();

    let run = shape_complex(&font, "कि", ComplexScript::Devanagari, &[]).unwrap();
    let got: Vec<_> = run
        .glyphs
        .iter()
        .map(|g| (g.glyph, g.cluster.clone()))
        .collect();
    assert_eq!(got, vec![(GlyphId(MATRA_I), 0..6), (GlyphId(KA), 0..6)]);

    let run = shape_complex(&font, "स्थि", ComplexScript::Devanagari, &[]).unwrap();
    let got: Vec<_> = run
        .glyphs
        .iter()
        .map(|g| (g.glyph, g.cluster.clone()))
        .collect();
    assert_eq!(
        got,
        vec![
            (GlyphId(MATRA_I), 0..12),
            (GlyphId(SA), 0..12),
            (GlyphId(HALANT), 0..12),
            (GlyphId(THA), 0..12),
        ]
    );
}

#[test]
fn broken_syllable_dotted_circle() {
    let with_dc = deva_font(true);
    let font = Font::parse(&with_dc, Limits::DEFAULT).unwrap();
    let run = shape_complex(&font, "ि", ComplexScript::Devanagari, &[]).unwrap();
    let got: Vec<_> = run
        .glyphs
        .iter()
        .map(|g| (g.glyph, g.cluster.clone()))
        .collect();
    assert_eq!(
        got,
        vec![(GlyphId(MATRA_I), 0..3), (GlyphId(DOTTED_CIRCLE), 0..3)]
    );

    let without_dc = deva_font(false);
    let font = Font::parse(&without_dc, Limits::DEFAULT).unwrap();
    let run = shape_complex(&font, "ि", ComplexScript::Devanagari, &[]).unwrap();
    let got: Vec<_> = run
        .glyphs
        .iter()
        .map(|g| (g.glyph, g.cluster.clone()))
        .collect();
    assert_eq!(got, vec![(GlyphId(MATRA_I), 0..3)]);
}

#[test]
fn syllable_length_limit() {
    let bytes = deva_font(true);
    let font = Font::parse(&bytes, Limits::DEFAULT).unwrap();

    let mut s64 = "क्".repeat(31);
    s64.push('क');
    s64.push('ि');
    assert_eq!(s64.chars().count(), 64);
    let run64 = shape_complex(&font, &s64, ComplexScript::Devanagari, &[]).unwrap();
    assert!(run64.glyphs.iter().all(|g| g.cluster == (0..s64.len())));

    let mut s65 = s64.clone();
    s65.push('ं');
    assert_eq!(s65.chars().count(), 65);
    let run65 = shape_complex(&font, &s65, ComplexScript::Devanagari, &[]).unwrap();
    let mut clusters: Vec<_> = run65.glyphs.iter().map(|g| g.cluster.clone()).collect();
    clusters.dedup();
    assert_eq!(clusters, vec![0..s64.len(), s64.len()..s65.len()]);
}

#[test]
fn bidi_classifies_and_reorders_devanagari() {
    let bytes = deva_font(true);
    let font = Font::parse(&bytes, Limits::DEFAULT).unwrap();
    let text = "abc कि";
    let runs = shape_bidi(&font, text, Direction::Ltr, &[]).unwrap();
    assert_eq!(runs.len(), 2);
    assert_eq!(&text[runs[0].range.clone()], "abc ");
    assert_eq!(&text[runs[1].range.clone()], "कि");
    let got: Vec<_> = runs[1]
        .run
        .glyphs
        .iter()
        .map(|g| (g.glyph, g.cluster.clone()))
        .collect();
    assert_eq!(got, vec![(GlyphId(MATRA_I), 4..10), (GlyphId(KA), 4..10)]);
}
