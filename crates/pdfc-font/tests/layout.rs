//! Layout on synthetic fonts: cmap mapping, GSUB ligatures, GPOS pair
//! kerning, feature switches, clusters and limits.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::gid;
use pdfc_font::{Feature, Font, FontError, GlyphId, Limits};

fn glyphs(font: &Font<'_>, text: &str, features: &[Feature]) -> Vec<(u16, u32, i32)> {
    font.layout(text, features)
        .unwrap()
        .glyphs
        .iter()
        .map(|g| (g.glyph.0, g.cluster, g.x_advance))
        .collect()
}

#[test]
fn ligatures_kerning_and_clusters() {
    for data in [common::sample_truetype().build(), common::sample_cff()] {
        let f = Font::parse(&data, Limits::default()).unwrap();
        assert_eq!(
            glyphs(&f, "AVfiA", &[]),
            [
                (gid::A, 0, 600 - 80),
                (gid::V, 1, 600),
                (gid::FI, 2, 560),
                (gid::A, 4, 600)
            ]
        );
        // Features switched off.
        let off = [Feature::new(b"liga", 0), Feature::new(b"kern", 0)];
        assert_eq!(
            glyphs(&f, "AVfi", &off),
            [
                (gid::A, 0, 600),
                (gid::V, 1, 600),
                (gid::F, 2, 300),
                (gid::I, 3, 280)
            ]
        );
        // Clusters are UTF-8 byte offsets; unmapped characters get glyph 0.
        assert_eq!(
            glyphs(&f, "\u{C5}?A", &[]),
            [(gid::AO, 0, 1300), (0, 2, 500), (gid::A, 3, 600)]
        );
        let run = f.layout("A V", &[]).unwrap();
        assert_eq!(run.advance_width(), 600 + 250 + 600);
        assert_eq!(f.layout("", &[]).unwrap().glyphs, []);
    }
}

#[test]
fn layout_without_layout_tables_uses_advances() {
    let mut tt = common::sample_truetype();
    tt.common.extra.clear();
    let data = tt.build();
    let f = Font::parse(&data, Limits::default()).unwrap();
    assert_eq!(
        glyphs(&f, "fiAV", &[]),
        [
            (gid::F, 0, 300),
            (gid::I, 1, 280),
            (gid::A, 2, 600),
            (gid::V, 3, 600)
        ]
    );
}

#[test]
fn layout_respects_the_character_limit() {
    let data = common::sample_truetype().build();
    let limits = Limits {
        max_layout_chars: 4,
        ..Limits::default()
    };
    let f = Font::parse(&data, limits).unwrap();
    assert!(f.layout("AAAA", &[]).is_ok());
    assert!(matches!(
        f.layout("AAAAA", &[]),
        Err(FontError::LimitExceeded(_))
    ));
}

#[test]
fn long_text_lays_out_linearly() {
    let data = common::sample_truetype().build();
    let f = Font::parse(&data, Limits::default()).unwrap();
    let text = "AV fi xA ".repeat(10_000);
    let run = f.layout(&text, &[]).unwrap();
    // "fi" becomes one glyph: 8 glyphs per 9 characters.
    assert_eq!(run.glyphs.len(), 80_000);
    assert!(run.glyphs.windows(2).all(|w| w[0].cluster < w[1].cluster));
    assert_eq!(run.glyphs[0].glyph, GlyphId(gid::A));
}

#[test]
fn ligature_component_anchors_and_mark_advance() {
    let mut face = common::sample_truetype();
    face.common.cmap.push(('\u{301}', gid::X));
    let mut liga = common::gsub_liga(gid::F, gid::I, gid::FI);
    let lookup = usize::from(u16::from_be_bytes([liga[8], liga[9]])) + 4;
    liga[lookup + 3] = 8;
    // Each component has a distinct anchor for the same mark class.
    let body: Vec<u8> = [
        1u16,
        12,
        18,
        1,
        24,
        36,
        1,
        1,
        gid::X,
        1,
        1,
        gid::FI,
        1,
        0,
        6,
        1,
        10,
        20,
        1,
        4,
        2,
        6,
        12,
        1,
        100,
        500,
        1,
        400,
        600,
    ]
    .into_iter()
    .flat_map(u16::to_be_bytes)
    .collect();
    face.common.extra = vec![
        (*b"GSUB", liga),
        (*b"GPOS", common::layout_table(*b"mark", 5, &body)),
    ];
    let data = face.build();
    let font = Font::parse(&data, Limits::DEFAULT).unwrap();
    let run = font
        .layout_complex("f\u{301}i\u{301}", pdfc_font::ComplexScript::Default, &[])
        .unwrap();
    assert_eq!(run.glyphs.len(), 3);
    assert_eq!(run.glyphs[0].glyph, GlyphId(gid::FI));
    for (g, x, y) in [(&run.glyphs[1], 90, 480), (&run.glyphs[2], 390, 580)] {
        assert_eq!(
            (g.cluster, g.x_advance, g.x_offset, g.y_offset),
            (0, 0, x - 560, y)
        );
    }
}

#[test]
fn nondefault_language_selection() {
    use pdfc_font::{ComplexScript, RunDirection, Tag};
    let mut table = common::gsub_liga(gid::F, gid::I, gid::FI);
    table[6..10].copy_from_slice(&[0, 36, 0, 50]);
    table.splice(18..22, [0, 0, 0, 1, b'T', b'R', b'K', b' ', 0, 10]);
    let mut face = common::sample_truetype();
    face.common.extra = vec![(*b"GSUB", table)];
    let data = face.build();
    let font = Font::parse(&data, Limits::DEFAULT).unwrap();
    let shape = |lang| {
        font.layout_run_checked("fi", ComplexScript::Default, lang, RunDirection::Ltr, &[])
            .unwrap()
            .glyphs
    };
    assert_eq!(shape(None).len(), 2);
    assert_eq!(shape(Some(Tag::new(b"TRK ")))[0].glyph, GlyphId(gid::FI));
}

#[test]
fn indic_without_substitutions_reorders_one_syllable() {
    let mut face = common::sample_truetype();
    face.common.extra.clear();
    face.common.cmap = vec![('क', 2), ('ि', 3), ('म', 4)];
    let data = face.build();
    let font = Font::parse(&data, Limits::DEFAULT).unwrap();
    let run = font
        .layout_complex("किम", pdfc_font::ComplexScript::Devanagari, &[])
        .unwrap();
    assert_eq!(
        run.glyphs
            .iter()
            .map(|g| (g.glyph.0, g.cluster))
            .collect::<Vec<_>>(),
        [(3, 0), (2, 0), (4, 6)]
    );
}

#[test]
fn mkmk_does_not_stack_marks_across_ligature_components() {
    use common::W;
    // Build a font with `liga` (f + i -> fi), GPOS `mark` (type 5: MarkToLigature)
    // and GPOS `mkmk` (type 6: MarkToMark). The two marks belong to different ligature
    // components (f's mark has component Some(0), i's mark has component None), so
    // `mkmk` must NOT re-attach i's mark onto f's mark.
    let mut face = common::sample_truetype();
    face.common.cmap.push(('\u{301}', gid::X));
    let mut liga = common::gsub_liga(gid::F, gid::I, gid::FI);
    let lookup = usize::from(u16::from_be_bytes([liga[8], liga[9]])) + 4;
    liga[lookup + 3] = 8; // IGNORE_MARKS

    // MarkToLigature subtable (type 5) from the test above:
    // component 0 anchor = (100, 500), component 1 anchor = (400, 600), mark anchor = (10, 20).
    let mark_body: Vec<u8> = [
        1u16,
        12,
        18,
        1,
        24,
        36,
        1,
        1,
        gid::X,
        1,
        1,
        gid::FI,
        1,
        0,
        6,
        1,
        10,
        20,
        1,
        4,
        2,
        6,
        12,
        1,
        100,
        500,
        1,
        400,
        600,
    ]
    .into_iter()
    .flat_map(u16::to_be_bytes)
    .collect();

    // MarkToMark subtable (type 6): attaches gid::X (mark) onto gid::X (mark2)
    // with mark2 anchor (0, 900) and mark1 anchor (0, 0). If mkmk wrongly fired across
    // ligature components, the second mark's y_offset would jump by +900.
    let mkmk_body: Vec<u8> = [
        1u16, // format
        12,   // mark1Coverage
        18,   // mark2Coverage
        1,    // markClassCount
        24,   // mark1Array
        36,   // mark2Array
        // mark1Coverage (offset 12): format 1, count 1, glyph X
        1,
        1,
        gid::X, // mark2Coverage (offset 18): format 1, count 1, glyph X
        1,
        1,
        gid::X, // mark1Array (offset 24): count 1, class 0, anchor off 6
        1,
        0,
        6, // mark1 anchor (offset 30): format 1, (0, 0)
        1,
        0,
        0, // mark2Array (offset 36): count 1, anchor off 4
        1,
        4, // mark2 anchor (offset 40): format 1, (0, 900)
        1,
        0,
        900,
    ]
    .into_iter()
    .flat_map(u16::to_be_bytes)
    .collect();

    // Build a 2-feature GPOS table (`mark` -> lookup 0, `mkmk` -> lookup 1).
    let mut gpos = W::default();
    let script_off = 10u16;
    let feat_off = 32u16;
    let lookup_list_off = 58u16;
    gpos.u16(1)
        .u16(0)
        .u16(script_off)
        .u16(feat_off)
        .u16(lookup_list_off);
    // ScriptList at 10 (26 bytes -> 36): 1 script "DFLT", default LangSys with features 0, 1.
    gpos.u16(1)
        .bytes(b"DFLT")
        .u16(8)
        .u16(4)
        .u16(0)
        .u16(0)
        .u16(0xffff)
        .u16(2)
        .u16(0)
        .u16(1);
    assert_eq!(gpos.0.len(), usize::from(feat_off));
    // FeatureList at 36 (28 bytes -> 64): "mark" -> lookup 0, "mkmk" -> lookup 1.
    gpos.u16(2)
        .bytes(b"mark")
        .u16(14)
        .bytes(b"mkmk")
        .u16(20)
        .u16(0)
        .u16(1)
        .u16(0)
        .u16(0)
        .u16(1)
        .u16(1);
    assert_eq!(gpos.0.len(), usize::from(lookup_list_off));
    // LookupList at 64: 2 lookups.
    let l0_off = 6u16;
    let l1_off = l0_off + 8 + mark_body.len() as u16;
    gpos.u16(2).u16(l0_off).u16(l1_off);
    // Lookup 0: type 5 (MarkToLigature)
    gpos.u16(5).u16(0).u16(1).u16(8).bytes(&mark_body);
    // Lookup 1: type 6 (MarkToMark)
    gpos.u16(6).u16(0).u16(1).u16(8).bytes(&mkmk_body);

    face.common.extra = vec![(*b"GSUB", liga), (*b"GPOS", gpos.0)];
    let data = face.build();
    let font = Font::parse(&data, Limits::DEFAULT).unwrap();
    let run = font
        .layout_complex("f\u{301}i\u{301}", pdfc_font::ComplexScript::Default, &[])
        .unwrap();
    assert_eq!(run.glyphs.len(), 3);
    assert_eq!(run.glyphs[0].glyph, GlyphId(gid::FI));
    // Both marks must stay at their respective ligature component anchors, not stacked via mkmk.
    assert_eq!(run.glyphs[1].y_offset, 480);
    assert_eq!(run.glyphs[2].y_offset, 580);
}

#[test]
fn gurmukhi_does_not_form_reph() {
    let mut face = common::sample_truetype();
    face.common.extra.clear();
    // Gurmukhi: Ra (0xA30) + Virama (0xA4D) + Ka (0xA15) + Sihari (0xA3F)
    face.common.cmap = vec![
        ('\u{a30}', 2),
        ('\u{a4d}', 3),
        ('\u{a15}', 4),
        ('\u{a3f}', 5),
    ];
    let data = face.build();
    let font = Font::parse(&data, Limits::DEFAULT).unwrap();
    let run = font
        .layout_complex(
            "\u{a30}\u{a4d}\u{a15}\u{a3f}",
            pdfc_font::ComplexScript::Gurmukhi,
            &[],
        )
        .unwrap();
    // Without Reph, Sihari reorders to the start of the syllable: [Sihari, Ra, Virama, Ka].
    assert_eq!(
        run.glyphs.iter().map(|g| g.glyph.0).collect::<Vec<_>>(),
        [5, 2, 3, 4]
    );
}

#[test]
fn null_langsys_offset_falls_back_to_default() {
    use pdfc_font::{ComplexScript, RunDirection, Tag};
    let mut table = common::gsub_liga(gid::F, gid::I, gid::FI);
    // Keep defaultLangSys (offset 10 -> points to LangSys) and add a "TRK " LangSysRecord
    // with langSysOffset == 0 (NULL). Selecting "TRK " must ignore the NULL offset and fall
    // back to defaultLangSys rather than reading the Script header as a LangSys table.
    table[6..10].copy_from_slice(&[0, 36, 0, 50]);
    table.splice(18..22, [0, 10, 0, 1, b'T', b'R', b'K', b' ', 0, 0]);
    let mut face = common::sample_truetype();
    face.common.extra = vec![(*b"GSUB", table)];
    let data = face.build();
    let font = Font::parse(&data, Limits::DEFAULT).unwrap();
    let glyphs = font
        .layout_run_checked(
            "fi",
            ComplexScript::Default,
            Some(Tag::new(b"TRK ")),
            RunDirection::Ltr,
            &[],
        )
        .unwrap()
        .glyphs;
    assert_eq!(glyphs.len(), 1);
    assert_eq!(glyphs[0].glyph, GlyphId(gid::FI));
}
