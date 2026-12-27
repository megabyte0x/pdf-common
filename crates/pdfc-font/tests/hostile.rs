//! Truncated, mutated, random and deliberately hostile input: nothing may
//! panic, loop without bound or allocate without bound; errors are fine.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::{Cs, Glyph, Rng, cs, gid};
use pdfc_font::{Feature, Font, FontError, GlyphId, Limits, OutlineBuilder, SubsetOptions, brotli};

/// Exercises every public entry point; returns whether parsing worked.
fn exercise(data: &[u8]) -> bool {
    let Ok(font) = Font::parse(data, Limits::default()) else {
        let _ = Font::font_count(data);
        return false;
    };
    let n = font.num_glyphs().min(64);
    for g in 0..n {
        let mut b = OutlineBuilder::default();
        let _ = font.outline(GlyphId(g), &mut b);
        let _ = font.glyph_bbox(GlyphId(g));
        let _ = font.glyph_name(GlyphId(g));
        let _ = font.advance_width(GlyphId(g));
        let _ = font.advance_height(GlyphId(g));
    }
    for c in ['A', 'V', 'f', 'i', '\u{C5}', '\u{1F600}'] {
        let _ = font.glyph_for_char(c);
        let _ = font.glyph_variant(c, '\u{FE0F}');
    }
    let _ = font.layout("AVfi A\u{C5}x", &[Feature::new(b"smcp", 1)]);
    let _ = font.pdf_metrics();
    let _ = font.family_name();
    let _ = font.variation_axes();
    let mut count = 0;
    font.for_each_char(|_, _| count += 1);
    let glyphs: Vec<GlyphId> = (0..n).map(GlyphId).collect();
    for options in [
        SubsetOptions::default(),
        SubsetOptions {
            keep_glyph_ids: true,
            cff_to_cid: true,
            cff_in_opentype: true,
        },
    ] {
        if let Ok(s) = font.subset(&glyphs, &options) {
            // Subset output must itself be safe to read.
            if let Ok(f) = Font::parse(&s.data, Limits::default()) {
                for g in 0..f.num_glyphs().min(64) {
                    let _ = f.outline(GlyphId(g), &mut OutlineBuilder::default());
                }
            }
        }
    }
    true
}

fn samples() -> Vec<Vec<u8>> {
    let tt = common::sample_truetype().build();
    let cff = common::sample_cff();
    vec![
        common::woff(&tt),
        common::woff2(&cff),
        common::ttc(&[tt.clone(), cff.clone()]),
        common::sample_cff_seac(),
        tt,
        cff,
    ]
}

#[test]
fn samples_are_valid() {
    for s in samples() {
        assert!(exercise(&s));
    }
}

#[test]
fn every_truncation_is_safe() {
    for s in samples() {
        let step = (s.len() / 400).max(1);
        for len in (0..s.len()).step_by(step) {
            exercise(&s[..len]);
        }
    }
}

#[test]
fn random_mutations_are_safe() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for s in samples() {
        for _ in 0..300 {
            let mut m = s.clone();
            for _ in 0..=rng.below(8) {
                let at = rng.below(m.len());
                m[at] = match rng.below(4) {
                    0 => 0,
                    1 => 0xFF,
                    2 => m[at] ^ (1 << rng.below(8)),
                    _ => rng.next() as u8,
                };
            }
            exercise(&m);
        }
    }
}

#[test]
fn random_bytes_are_rejected_or_safe() {
    let mut rng = Rng(42);
    for magic in [&b"\0\x01\0\0"[..], b"OTTO", b"ttcf", b"wOFF", b"wOF2", b""] {
        for _ in 0..200 {
            let len = rng.below(600);
            let mut data: Vec<u8> = magic.to_vec();
            data.extend((0..len).map(|_| rng.next() as u8));
            exercise(&data);
        }
    }
}

#[test]
fn self_referencing_composites_stop() {
    let mut tt = common::sample_truetype();
    // AO contains itself; O contains AO (a cycle of two).
    tt.glyphs[usize::from(gid::AO)] = Glyph::Composite(vec![(gid::A, 0, 0), (gid::AO, 10, 0)]);
    tt.glyphs[usize::from(gid::H)] = Glyph::Composite(vec![(gid::X, 0, 0), (gid::H, 0, 0)]);
    let data = tt.build();
    let f = Font::parse(&data, Limits::default()).unwrap();
    for g in [gid::AO, gid::H] {
        let r = f.outline(GlyphId(g), &mut OutlineBuilder::default());
        assert!(
            matches!(r, Err(FontError::LimitExceeded(_) | FontError::Invalid(_))),
            "{r:?}"
        );
    }
    // Subsetting still terminates.
    let _ = f.subset(&[GlyphId(gid::AO)], &SubsetOptions::default());
    exercise(&data);
}

#[test]
fn wide_composite_fan_out_is_bounded() {
    // Every glyph references the previous one twice: 2^n components.
    let mut tt = common::sample_truetype();
    for g in 1..tt.glyphs.len() as u16 {
        tt.glyphs.push(Glyph::Composite(vec![(g, 0, 0), (g, 1, 1)]));
    }
    let mut glyphs = vec![common::sample_truetype().glyphs[usize::from(gid::A)].clone()];
    for g in 0..40u16 {
        glyphs.push(Glyph::Composite(vec![(g, 0, 0), (g, 1, 0)]));
    }
    tt.glyphs = glyphs;
    tt.common.advances = vec![500; tt.glyphs.len()];
    tt.common.cmap = vec![('A', 40)];
    let data = tt.build();
    let f = Font::parse(&data, Limits::default()).unwrap();
    let r = f.outline(GlyphId(40), &mut OutlineBuilder::default());
    assert!(matches!(r, Err(FontError::LimitExceeded(_))), "{r:?}");
    exercise(&data);
}

#[test]
fn recursive_subroutines_stop() {
    let mut charstrings = common::sample_charstrings();
    // Glyph O calls local subr 0, which calls itself.
    let mut call = Cs::default();
    call.args(&[0, 0], cs::RMOVETO)
        .args(&[-107], cs::CALLSUBR)
        .op(cs::ENDCHAR);
    charstrings[usize::from(gid::O)] = call.0;
    let mut recurse = Cs::default();
    recurse
        .args(&[1, 1], cs::RLINETO)
        .args(&[-107], cs::CALLSUBR)
        .op(cs::RETURN);
    let data = common::sample_cff_with(&charstrings, &common::SAMPLE_SIDS, &[recurse.0]);
    let f = Font::parse(&data, Limits::default()).unwrap();
    let r = f.outline(GlyphId(gid::O), &mut OutlineBuilder::default());
    assert!(matches!(r, Err(FontError::LimitExceeded(_))), "{r:?}");
    exercise(&data);
}

#[test]
fn endless_charstring_loops_are_bounded() {
    // A subroutine that calls itself twice per level, deep stack pushes,
    // and out-of-range subroutine numbers.
    let mut charstrings = common::sample_charstrings();
    let mut c = Cs::default();
    for _ in 0..60 {
        c.n(1);
    }
    c.args(&[0, 0], cs::RMOVETO)
        .args(&[5000], cs::CALLSUBR)
        .op(cs::ENDCHAR);
    charstrings[usize::from(gid::A)] = c.0;
    let mut doubling = Cs::default();
    doubling
        .args(&[-107], cs::CALLSUBR)
        .args(&[-107], cs::CALLSUBR)
        .op(cs::RETURN);
    let data = common::sample_cff_with(&charstrings, &common::SAMPLE_SIDS, &[doubling.0]);
    let f = Font::parse(&data, Limits::default()).unwrap();
    assert!(
        f.outline(GlyphId(gid::A), &mut OutlineBuilder::default())
            .is_err()
    );
    exercise(&data);
}

#[test]
fn huge_declared_counts_do_not_allocate() {
    // maxp claims 65535 glyphs; loca and hmtx are tiny.
    let mut tables = common::sample_truetype().tables();
    for t in &mut tables {
        if &t.0 == b"maxp" {
            t.1[4..6].copy_from_slice(&u16::MAX.to_be_bytes());
        }
        if &t.0 == b"hhea" {
            t.1[34..36].copy_from_slice(&u16::MAX.to_be_bytes());
        }
    }
    let data = common::sfnt(0x0001_0000, &tables);
    exercise(&data);

    // A WOFF2 header that claims a huge decompressed size.
    let mut woff2 = common::woff2(&common::sample_truetype().build());
    woff2[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(Font::parse(&woff2, Limits::default()).is_err());

    // A WOFF table that claims a huge original length.
    let mut woff = common::woff(&common::sample_truetype().build());
    let entry = 44;
    woff[entry + 12..entry + 16].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(Font::parse(&woff, Limits::default()).is_err());

    // A collection that claims four billion fonts.
    let mut ttc = common::ttc(&[common::sample_truetype().build()]);
    ttc[8..12].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(Font::font_count(&ttc).is_err());
    assert!(Font::parse(&ttc, Limits::default()).is_err());
}

#[test]
fn brotli_rejects_or_survives_garbage() {
    let text: Vec<u8> = (0..5000u32).map(|i| (i * 7 % 251) as u8).collect();
    let stored = common::brotli_stored(&text);
    assert_eq!(brotli::decompress(&stored, text.len()).unwrap(), text);
    assert!(brotli::decompress(&stored, text.len() - 1).is_err());
    for len in 0..stored.len().min(64) {
        assert!(brotli::decompress(&stored[..len], text.len()).is_err());
    }
    let mut rng = Rng(7);
    for _ in 0..3000 {
        let len = rng.below(200);
        let data: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        if let Ok(out) = brotli::decompress(&data, 1 << 16) {
            assert!(out.len() <= 1 << 16);
        }
    }
    for _ in 0..500 {
        let mut m = stored.clone();
        let at = rng.below(m.len());
        m[at] ^= 1 << rng.below(8);
        if let Ok(out) = brotli::decompress(&m, 1 << 16) {
            assert!(out.len() <= 1 << 16);
        }
    }
    // Empty input and a lone empty last meta-block.
    assert!(brotli::decompress(&[], 10).is_err());
    assert_eq!(brotli::decompress(&[0x06], 10).unwrap(), b"");
}

#[test]
fn huge_lookup_lists_are_bounded() {
    // 16 000 lookups, all the same lookup of 16 000 subtables, all the same
    // subtable whose coverage has 5 000 ranges over every glyph id: about
    // 10^12 steps if decoded naively.
    const LOOKUPS: u16 = 16_000;
    let mut w = common::W::default();
    w.u16(1).u16(0).u16(10).u16(30).u16(44);
    w.u16(1).bytes(b"DFLT").u16(8).u16(4).u16(0);
    w.u16(0).u16(0xFFFF).u16(1).u16(0);
    w.u16(1).bytes(b"liga").u16(8).u16(0).u16(1).u16(0);
    assert_eq!(w.len(), 44);
    let lookup_at = 2 + 2 * LOOKUPS;
    w.u16(LOOKUPS);
    for _ in 0..LOOKUPS {
        w.u16(lookup_at);
    }
    let sub_at = 6 + 2 * LOOKUPS;
    w.u16(1).u16(0).u16(LOOKUPS);
    for _ in 0..LOOKUPS {
        w.u16(sub_at);
    }
    w.u16(1).u16(6).i16(1);
    w.u16(2).u16(5000);
    for _ in 0..5000 {
        w.u16(0).u16(0xFFFF).u16(0);
    }
    let mut tt = common::sample_truetype();
    tt.common.extra.retain(|t| &t.0 != b"GSUB");
    tt.common.extra.push((*b"GSUB", w.0));
    let data = tt.build();
    let f = Font::parse(&data, Limits::default()).unwrap();
    // The over-budget GSUB is ignored; GPOS still applies.
    let run = f.layout("AVfi", &[]).unwrap();
    let ids: Vec<u16> = run.glyphs.iter().map(|g| g.glyph.0).collect();
    assert_eq!(ids, [gid::A, gid::V, gid::F, gid::I]);
    assert_eq!(run.glyphs[0].x_advance, 520);
    exercise(&data);
}
