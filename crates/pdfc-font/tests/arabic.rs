//! An Arabic default language with format 2 substitutions and range coverage.
#![allow(clippy::unwrap_used)]
mod common;

use common::{Glyph, W};
use pdfc_font::{Font, FontError, Limits};

fn layout(features: &[(&[u8; 4], u16)]) -> Vec<u8> {
    let count = features.len() as u16;
    let feature_start = 28 + 2 * count;
    let mut out = W::default();
    out.u16(1)
        .u16(0)
        .u16(10)
        .u16(feature_start)
        .u16(feature_start + 2 + 12 * count);
    out.u16(1).bytes(b"arab").u16(8).u16(4).u16(0);
    out.u16(0).u16(0xffff).u16(count);
    for i in 0..count {
        out.u16(i);
    }
    out.u16(count);
    for (i, (tag, _)) in features.iter().enumerate() {
        out.bytes(*tag).u16(2 + 6 * count + 6 * i as u16);
    }
    for i in 0..count {
        out.u16(0).u16(1).u16(i);
    }
    out.u16(count);
    for i in 0..count {
        out.u16(2 + 2 * count + 32 * i);
    }
    for &(_, base) in features {
        out.u16(1).u16(0).u16(1).u16(8);
        out.u16(2).u16(14).u16(4);
        for id in base..base + 4 {
            out.u16(id);
        }
        out.u16(2).u16(1).u16(1).u16(4).u16(0);
    }
    out.0
}

fn standard() -> Vec<u8> {
    layout(&[(b"fina", 5), (b"init", 9), (b"medi", 13)])
}

fn face(gsub: Vec<u8>) -> common::TrueType {
    let mut tt = common::sample_truetype();
    tt.common.cmap = vec![('ب', 1), ('ت', 2), ('ا', 3), ('د', 4)];
    tt.common.extra = vec![(*b"GSUB", gsub)];
    tt.common.advances = (500..521).collect();
    tt.glyphs = vec![Glyph::Empty; 21];
    tt
}

fn ids(tt: &common::TrueType, text: &str, limits: Limits) -> Result<Vec<u16>, FontError> {
    let bytes = tt.build();
    let font = Font::parse(&bytes, limits)?;
    let run = font.layout_arabic(text)?;
    let mut ids = Vec::new();
    for (i, g) in run.glyphs.iter().enumerate() {
        assert_eq!(g.cluster, 2 * i as u32);
        assert_eq!(g.x_advance, 500 + i32::from(g.glyph.0));
        assert_eq!((g.x_offset, g.y_offset, g.y_advance), (0, 0, 0));
        ids.push(g.glyph.0);
    }
    Ok(ids)
}

#[test]
fn joining_is_gated_by_source_cluster() {
    let tt = face(standard());
    for (text, expected) in [
        ("ب", vec![1]),
        ("ببب", vec![9, 13, 5]),
        ("بتب", vec![9, 14, 5]),
        ("باب", vec![9, 7, 1]),
        ("بدتب", vec![9, 8, 10, 5]),
        ("اد", vec![3, 4]),
    ] {
        assert_eq!(ids(&tt, text, Limits::DEFAULT), Ok(expected));
    }
    let isolated = face(layout(&[(b"isol", 17)]));
    assert_eq!(ids(&isolated, "ب", Limits::DEFAULT), Ok(vec![17]));
}

#[test]
fn no_fallback_or_best_effort_joining() {
    let tt = face(standard());
    for text in [
        "",
        "ب ب",
        "ب1",
        "بA",
        "ب\u{200d}",
        "ب\u{200c}",
        "بَ",
        "لا",
        "ﺑ",
        "ب\u{202e}",
    ] {
        assert!(ids(&tt, text, Limits::DEFAULT).is_err());
    }
    let mut bad = standard();
    bad[12..16].copy_from_slice(b"DFLT");
    assert!(ids(&face(bad), "ب", Limits::DEFAULT).is_err());
    for offset in [18, 24, 36 + 4, 74] {
        let mut bad = standard();
        bad[offset..offset + 2].copy_from_slice(&0u16.to_be_bytes());
        assert!(ids(&face(bad), "ببب", Limits::DEFAULT).is_err());
    }
    let missing = face(layout(&[(b"fina", 5), (b"init", 9)]));
    assert!(ids(&missing, "ببب", Limits::DEFAULT).is_err());
    assert_eq!(ids(&missing, "بب", Limits::DEFAULT), Ok(vec![9, 5]));
    for base in [0, 1, 21] {
        let bad = face(layout(&[(b"fina", 5), (b"init", 9), (b"medi", base)]));
        assert!(ids(&bad, "ببب", Limits::DEFAULT).is_err());
    }
    let mut missing = tt;
    missing.common.cmap.remove(0);
    assert!(ids(&missing, "ب", Limits::DEFAULT).is_err());
}

#[test]
fn malformed_coverage_and_truncation() {
    let good = standard();
    for len in 0..good.len() {
        assert!(
            ids(&face(good[..len].to_vec()), "بتب", Limits::DEFAULT).is_err(),
            "{len}"
        );
    }
    for (offset, value) in [
        (2, 1u16),
        (6, 0),
        (8, 0),
        (28, 99),
        (82, 2),
        (86, 0),
        (90, 0),
        (92, 3),
        (100, 21),
        (104, 2),
        (106, 5),
        (110, 1),
    ] {
        let mut bad = good.clone();
        bad[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
        assert!(ids(&face(bad), "بتب", Limits::DEFAULT).is_err(), "{offset}");
    }
}

#[test]
fn relevant_extra_lookups_fail_closed() {
    let rlig = face(layout(&[(b"rlig", 5)]));
    assert!(ids(&rlig, "ب", Limits::DEFAULT).is_err());
    let mut tt = face(standard());
    let mut pos = common::layout_table(*b"kern", 1, &[0, 1, 0, 8, 0, 4, 0, 10, 0, 1, 0, 1, 0, 9]);
    pos[12..16].copy_from_slice(b"arab");
    tt.common.extra.push((*b"GPOS", pos));
    assert!(ids(&tt, "بب", Limits::DEFAULT).is_err());
    assert_eq!(ids(&tt, "ب", Limits::DEFAULT), Ok(vec![1]));
}

#[test]
fn cumulative_work_limits() {
    let tt = face(standard());
    let exact = Limits {
        max_layout_chars: 6,
        max_layout_ops_per_char: 6,
        max_layout_table_work: 29,
        ..Limits::DEFAULT
    };
    assert_eq!(ids(&tt, "ببب", exact), Ok(vec![9, 13, 5]));
    for limits in [
        Limits {
            max_layout_chars: 5,
            ..exact
        },
        Limits {
            max_layout_table_work: 28,
            ..exact
        },
        Limits {
            max_layout_ops_per_char: 5,
            ..exact
        },
    ] {
        assert!(matches!(
            ids(&tt, "ببب", limits),
            Err(FontError::LimitExceeded(_))
        ));
    }
}

#[test]
fn transparent_mark_and_join_controls() {
    let mut tt = face(standard());
    tt.common.cmap.extend([(' ', 17), ('\u{64e}', 18)]);
    let data = tt.build();
    let font = Font::parse(&data, Limits::DEFAULT).unwrap();
    let shape = |s| {
        font.layout_complex(s, pdfc_font::ComplexScript::Arabic, &[])
            .unwrap()
            .glyphs
            .into_iter()
            .map(|g| g.glyph.0)
            .collect::<Vec<_>>()
    };
    assert_eq!(shape("بَب"), [9, 18, 5]);
    assert_eq!(shape("ب\u{200c}ب"), [1, 17, 1]);
    assert_eq!(shape("ب\u{200d}ب"), [9, 17, 5]);
}
