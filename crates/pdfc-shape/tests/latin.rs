//! Synthetic TrueType runs using the local font test generator.
#![allow(clippy::unwrap_used)]

mod common;

use common::{gid, sample_truetype};
use pdfc_font::{Feature, Font, GlyphId, Limits, SubsetOptions};
use pdfc_shape::{Error, Run, shape};

#[test]
fn features_clusters_and_subset() {
    let bytes = sample_truetype();
    let font = Font::parse(&bytes, Limits::DEFAULT).unwrap();
    assert_eq!(shape(&font, "", &[]), Ok(Run::default()));
    let text = "AV fiÅfi";
    let run = shape(&font, text, &[]).unwrap();
    let tuples: Vec<_> = run
        .glyphs
        .iter()
        .map(|g| {
            (
                g.glyph.0,
                g.cluster.clone(),
                g.x,
                g.y,
                g.x_advance,
                g.x_offset,
                g.y_offset,
            )
        })
        .collect();
    assert_eq!(
        tuples,
        [
            (gid::A, 0..1, 0, 0, 520, 0, 0),
            (gid::V, 1..2, 520, 0, 600, 0, 0),
            (gid::SPACE, 2..3, 1120, 0, 250, 0, 0),
            (gid::FI, 3..5, 1370, 0, 560, 0, 0),
            (gid::AO, 5..7, 1930, 0, 1300, 0, 0),
            (gid::FI, 7..9, 3230, 0, 560, 0, 0),
        ]
    );
    assert_eq!(run.advance, 3790);
    let ids: Vec<_> = run.glyphs.iter().map(|g| g.glyph).collect();
    let subset = font.subset(&ids, &SubsetOptions::default()).unwrap();
    let embedded = Font::parse(&subset.data, Limits::DEFAULT).unwrap();
    let fi = subset.new_glyph(GlyphId(gid::FI)).unwrap();
    assert_eq!(embedded.advance_width(fi), Some(560));
    assert_eq!(subset.new_glyph(GlyphId(gid::F)), None);

    let off = [Feature::new(b"kern", 0), Feature::new(b"liga", 0)];
    for (features, width, len) in [
        (&off[..1], 2010, 4),
        (&off[1..], 1950, 5),
        (&off[..], 2030, 5),
    ] {
        let plain = shape(&font, "AV fi", features).unwrap();
        assert_eq!((plain.advance, plain.glyphs.len()), (width, len));
    }
}

#[test]
fn single_positioning_moves_ink_independently_of_pen() {
    let single = common::layout_table(
        *b"kern",
        1,
        &[1, 12, 7, (-30i16) as u16, 14, 8, 1, 1, gid::V],
    );
    let bytes = common::font(vec![(*b"GPOS", single)]);
    let font = Font::parse(&bytes, Limits::DEFAULT).unwrap();
    let run = shape(&font, "AVA", &[]).unwrap();
    let v = &run.glyphs[1];
    assert_eq!((v.x, v.y, v.x_offset, v.y_offset), (570, 14, -30, 14));
    assert_eq!((run.glyphs[2].x, run.advance), (1208, 1808));
}

#[test]
fn legacy_kerning_uses_both_half_adjustments() {
    let kern = common::words(&[0, 1, 0, 20, 1, 1, 6, 0, 0, gid::A, gid::V, (-71i16) as u16]);
    let bytes = common::font(vec![(*b"kern", kern)]);
    let font = Font::parse(&bytes, Limits::DEFAULT).unwrap();
    let run = shape(&font, "AV", &[]).unwrap();
    assert_eq!((run.glyphs[1].x, run.advance), (529, 1129));
    assert_eq!(
        shape(&font, "AV", &[Feature::new(b"kern", 0)])
            .unwrap()
            .advance,
        1200
    );
}

#[test]
fn unsupported_and_ambiguous_text() {
    let bytes = sample_truetype();
    let font = Font::parse(&bytes, Limits::DEFAULT).unwrap();
    assert_eq!(shape(&font, "fiﬁ", &[]), Err(Error::AmbiguousGlyph));
    assert_eq!(shape(&font, "AV?", &[]), Err(Error::MissingGlyph));
    for text in ["A\n", "א", "ا", "A\u{202e}"] {
        assert_eq!(shape(&font, text, &[]), Err(Error::Unsupported));
    }
}

#[test]
fn limits_apply_before_layout() {
    let mut bytes = sample_truetype();
    let tight = Limits {
        max_layout_chars: 1,
        ..Limits::DEFAULT
    };
    let font = Font::parse(&bytes, tight).unwrap();
    assert_eq!(shape(&font, "AV", &[]), Err(Error::Limit));
    bytes.resize(16 << 20, 0);
    let font = Font::parse(&bytes, Limits::DEFAULT).unwrap();
    let features = [Feature::new(b"liga", 0); 65];
    assert!(shape(&font, "A", &features[..64]).is_ok());
    assert_eq!(shape(&font, "A", &features), Err(Error::Limit));
    let mut text = "Å".repeat(32_768);
    assert_eq!(shape(&font, &text, &[]).unwrap().advance, 32_768 * 1300);
    text.push('A');
    assert_eq!(shape(&font, &text, &[]), Err(Error::Limit));
    bytes.push(0);
    let font = Font::parse(&bytes, Limits::DEFAULT).unwrap();
    assert_eq!(shape(&font, "A", &[]), Err(Error::Limit));
}

fn repeated_candidates(count: u16) -> Vec<u8> {
    // All offsets alias one unsuccessful AV candidate, so the font is
    // small even when a naive traversal would do substantial work.
    let mut body = vec![1, 8, 1, 14, 1, 1, gid::A, count];
    body.extend(std::iter::repeat_n(2 + 2 * count, usize::from(count)));
    body.extend([gid::FI, 2, gid::V]);
    common::font(vec![(*b"GSUB", common::layout_table(*b"liga", 4, &body))])
}

#[test]
fn ligature_visits_and_comparisons_share_the_operation_budget() {
    let limits = Limits {
        max_layout_ops_per_char: 64,
        ..Limits::DEFAULT
    };
    // Planning costs 4 script probes, 22 tag checks and one lookup.
    // At end of input only the position, subtable and candidate visits remain.
    for (n, accepted) in [(16_355, true), (16_356, false)] {
        let bytes = repeated_candidates(n);
        let font = Font::parse(&bytes, limits).unwrap();
        let result = shape(&font, "A", &[]);
        if accepted {
            assert_eq!(result.unwrap().advance, 600);
        } else {
            assert_eq!(result, Err(Error::Limit));
        }
    }
    // 256 positions and subtables, plus 256 visits and 255 comparisons
    // per candidate. The 16,384 ticks cover 31 candidates but not 32.
    let text = "A".repeat(256);
    let bytes = repeated_candidates(31);
    let font = Font::parse(&bytes, limits).unwrap();
    assert_eq!(shape(&font, &text, &[]).unwrap().glyphs.len(), 256);
    let bytes = repeated_candidates(32);
    let font = Font::parse(&bytes, limits).unwrap();
    assert_eq!(shape(&font, &text, &[]), Err(Error::Limit));
    assert!(matches!(
        font.layout(&text, &[]),
        Err(pdfc_font::FontError::LimitExceeded(_))
    ));
    assert_eq!(
        shape(&font, &text, &[Feature::new(b"liga", 0)])
            .unwrap()
            .glyphs
            .len(),
        256
    );
}

#[test]
fn checked_layout_retains_errors_after_tolerant_cache_access() {
    let bytes = sample_truetype();
    let limits = Limits {
        max_layout_table_work: 0,
        ..Limits::DEFAULT
    };
    let font = Font::parse(&bytes, limits).unwrap();
    let legacy = font.layout("AV fi", &[]).unwrap();
    assert_eq!((legacy.glyphs.len(), legacy.advance_width()), (5, 2030));
    assert_eq!(shape(&font, "AV fi", &[]), Err(Error::Limit));
    assert_eq!(font.layout("AV fi", &[]).unwrap(), legacy);

    let normal = Font::parse(&bytes, Limits::DEFAULT).unwrap();
    let planned = shape(&normal, "AV fi", &[]).unwrap();
    assert_eq!((planned.glyphs.len(), planned.advance), (4, 1930));

    for tag in [*b"GSUB", *b"GPOS"] {
        let bytes = common::font(vec![(tag, vec![0, 1])]);
        let font = Font::parse(&bytes, Limits::DEFAULT).unwrap();
        assert_eq!(
            shape(&font, "A", &[]),
            Err(Error::Font(pdfc_font::FontError::Truncated))
        );
        assert_eq!(font.layout("A", &[]).unwrap().advance_width(), 600);
    }
}

fn contextual_table(kind: u16, count: u16, rule: &[u16]) -> Vec<u8> {
    let mut body = vec![1, 8, 1, 14, 1, 1, gid::A, count];
    body.extend(std::iter::repeat_n(2 + 2 * count, usize::from(count)));
    body.extend(rule);
    common::layout_table(*b"calt", kind, &body)
}

#[test]
fn contextual_work_is_bounded_for_both_engines() {
    let text = "A".repeat(256);
    let limits = Limits {
        max_layout_ops_per_char: 64,
        ..Limits::DEFAULT
    };
    for (tag, kind) in [(*b"GSUB", 5), (*b"GPOS", 7)] {
        for (kind, rule) in [
            (kind, &[2, 0, gid::V][..]),
            (kind + 1, &[0, 2, gid::V, 0, 0]),
            (kind + 1, &[1, gid::V, 1, 0, 0]),
            (kind + 1, &[0, 1, 1, gid::V, 0]),
        ] {
            // 32 candidate visits alone fit. One glyph comparison per
            // candidate exhausts the shared budget on the last positions.
            let bytes = common::font(vec![(tag, contextual_table(kind, 32, rule))]);
            let font = Font::parse(&bytes, limits).unwrap();
            assert_eq!(shape(&font, &text, &[]), Err(Error::Limit));
            let normal = Font::parse(&bytes, Limits::DEFAULT).unwrap();
            assert_eq!(shape(&normal, &text, &[]).unwrap().advance, 256 * 600);
        }
        // Zero-length candidates are discarded without comparing glyphs.
        let bytes = common::font(vec![(tag, contextual_table(kind, 64, &[0, 0]))]);
        let font = Font::parse(&bytes, limits).unwrap();
        assert_eq!(shape(&font, &text, &[]), Err(Error::Limit));
        // Out-of-range sequence indices must still cost work.
        let mut rule = vec![1, 64];
        rule.extend(std::iter::repeat_n([1, 0], 64).flatten());
        let bytes = common::font(vec![(tag, contextual_table(kind, 1, &rule))]);
        let font = Font::parse(&bytes, limits).unwrap();
        assert_eq!(shape(&font, &text, &[]), Err(Error::Limit));
    }
}

fn shared_feature(tag: [u8; 4], references: u16, count: u16) -> Vec<u8> {
    // Place the empty LookupList before the feature so that even a
    // 32,768-entry lookup array has representable 16-bit offsets.
    let mut table = common::words(&[1, 0, 10, 30 + 2 * references, 28 + 2 * references, 1]);
    table.extend(b"DFLT");
    table.extend(common::words(&[8, 4, 0, 0, 0xffff, references]));
    table.resize(table.len() + 2 * usize::from(references), 0);
    table.extend(common::words(&[0, 1]));
    table.extend(tag);
    table.extend(common::words(&[8, 0, count]));
    table.resize(table.len() + 2 * usize::from(count), 0);
    table
}

#[test]
fn planning_skips_unselected_lookup_lists_and_shares_one_budget() {
    let table = shared_feature(*b"test", 1, 32_768);
    let bytes = common::font(vec![(*b"GSUB", table)]);
    let font = Font::parse(&bytes, Limits::DEFAULT).unwrap();
    assert_eq!(shape(&font, "A", &[]).unwrap().advance, 600);
    assert_eq!(
        shape(&font, "A", &[Feature::new(b"test", 1)]),
        Err(Error::Limit)
    );

    let table = shared_feature(*b"test", 8192, 32_768);
    let bytes = common::font(vec![(*b"GSUB", table)]);
    let font = Font::parse(&bytes, Limits::DEFAULT).unwrap();
    assert_eq!(shape(&font, "A", &[]), Err(Error::Limit));

    let table = shared_feature(*b"test", 400, 0);
    let bytes = common::font(vec![(*b"GSUB", table.clone()), (*b"GPOS", table)]);
    let font = Font::parse(&bytes, Limits::DEFAULT).unwrap();
    assert_eq!(shape(&font, "A", &[]), Err(Error::Limit));
}

#[test]
fn coverage_cannot_extend_past_declared_table() {
    for (tag, feature, body) in [
        (*b"GSUB", *b"liga", &[1, 6, 1, 1, 1, gid::A][..]),
        (*b"GPOS", *b"kern", &[1, 8, 4, 50, 1, 1, gid::A]),
    ] {
        let table = common::layout_table(feature, 1, body);
        let mut bytes = common::font(vec![(tag, table)]);
        let record = bytes[12..]
            .as_chunks_mut::<16>()
            .0
            .iter_mut()
            .find(|r| r[..4] == tag)
            .unwrap();
        record[12..16].copy_from_slice(&62u32.to_be_bytes());
        let font = Font::parse(&bytes, Limits::DEFAULT).unwrap();
        let tolerant = font.layout("A", &[]).unwrap();
        assert_eq!(tolerant.glyphs[0].glyph, GlyphId(gid::A));
        assert_eq!(tolerant.advance_width(), 600);
        assert_eq!(
            shape(&font, "A", &[]),
            Err(Error::Font(pdfc_font::FontError::Truncated))
        );
    }
}

fn nested_positioning(outer: u16, extra: u16, kind: u16, body: &[u16]) -> Vec<u8> {
    fn context(count: u16, target: u16, extra: u16) -> Vec<u8> {
        let mut lookup = vec![7, 0, 1, 8, 3, 1, count + extra, 8 + 4 * (count + extra)];
        lookup.extend(std::iter::repeat_n([0, target], usize::from(count)).flatten());
        lookup.extend(std::iter::repeat_n([0, 2], usize::from(extra)).flatten());
        lookup.extend([1, 1, gid::A]);
        common::words(&lookup)
    }
    // A single top-level kern feature invokes the outer context. Its
    // records all target A, including any extra direct adjustments.
    let mut table = common::layout_table(*b"kern", 7, &[]);
    table.truncate(44);
    let first = context(outer, 1, extra);
    let second = context(256, 2, 0);
    let inner_at = 8 + first.len() as u16;
    table.extend(common::words(&[
        3,
        8,
        inner_at,
        inner_at + second.len() as u16,
    ]));
    table.extend(first);
    table.extend(second);
    table.extend(common::words(&[kind, 0, 1, 8]));
    table.extend(common::words(body));
    common::font(vec![(*b"GPOS", table)])
}

#[test]
fn nested_position_overflow_is_a_layout_error() {
    let text = format!("A{}", "V".repeat(255));
    // Pair matching also spends a tick finding the next glyph.
    let pair_text = format!("{text}VV");
    for bit in [1, 2, 4] {
        for value in [i16::MAX, i16::MIN] {
            let body = [1, 8, bit, value as u16, 1, 1, gid::A];
            let bytes = nested_positioning(257, 0, 1, &body);
            let font = Font::parse(&bytes, Limits::DEFAULT).unwrap();
            assert_eq!(
                font.layout(&text, &[]),
                Err(pdfc_font::FontError::LimitExceeded("glyph position"))
            );
            assert_eq!(shape(&font, &text, &[]), Err(Error::Limit));
            // PairPos can overflow the second glyph even though the
            // contextual records always address the first glyph.
            let pair = [1, 12, 0, bit, 1, 18, 1, 1, gid::A, 1, gid::V, value as u16];
            let bytes = nested_positioning(257, 0, 2, &pair);
            let font = Font::parse(&bytes, Limits::DEFAULT).unwrap();
            assert_eq!(
                font.layout_checked(&pair_text, &[]),
                Err(pdfc_font::FontError::LimitExceeded("glyph position"))
            );
        }
    }
}

#[test]
fn last_representable_position_then_one_more_adjustment() {
    let text = format!("A{}", "V".repeat(255));
    for (value, extra, expected) in [(i16::MAX, 2, i32::MAX - 1), (i16::MIN, 0, i32::MIN)] {
        let body = [1, 8, 1, value as u16, 1, 1, gid::A];
        let bytes = nested_positioning(256, extra, 1, &body);
        let font = Font::parse(&bytes, Limits::DEFAULT).unwrap();
        assert_eq!(
            shape(&font, &text, &[]).unwrap().glyphs[0].x_offset,
            expected
        );
        let bytes = nested_positioning(256, extra + 1, 1, &body);
        let font = Font::parse(&bytes, Limits::DEFAULT).unwrap();
        assert_eq!(shape(&font, &text, &[]), Err(Error::Limit));
    }
}

#[test]
fn paragraph_boundaries_and_limits() {
    use pdfc_shape::{ParagraphOptions, shape_paragraph};
    let data = sample_truetype();
    let font = Font::parse(&data, Limits::DEFAULT).unwrap();
    let layout = shape_paragraph(&font, "AV\r\nfi\u{2028}", ParagraphOptions::default()).unwrap();
    assert_eq!(layout.lines.len(), 3);
    assert_eq!(layout.lines[0].advance, 1120);
    assert_eq!(layout.lines[1].runs[0].run.glyphs[0].cluster, 4..6);
    assert_eq!(layout.lines[2].range, 9..9);
    assert!(shape_paragraph(&font, &"\n".repeat(255), ParagraphOptions::default()).is_ok());
    assert_eq!(
        shape_paragraph(&font, &"\n".repeat(256), ParagraphOptions::default()),
        Err(Error::Limit)
    );
    assert_eq!(
        shape_paragraph(&font, "A\u{202e}V", ParagraphOptions::default()),
        Err(Error::Unsupported)
    );
}

#[test]
fn nested_isolates_and_depth_limits() {
    use pdfc_shape::{Direction, shape_bidi};
    let data = sample_truetype();
    let font = Font::parse(&data, Limits::DEFAULT).unwrap();
    let shape = |s: &str| shape_bidi(&font, s, Direction::Ltr, &[]);
    let s = "A\u{2067}V\u{2066}fi\u{2069}\u{2069}A";
    let runs = shape(s).unwrap();
    let parts: Vec<_> = runs
        .iter()
        .map(|r| (&s[r.range.clone()], r.level))
        .collect();
    assert_eq!(parts, [("A", 0), ("fi", 2), ("V", 2), ("A", 0)]);
    for count in [8, 9] {
        let s = format!("{}A{}", "\u{2068}".repeat(count), "\u{2069}".repeat(count));
        assert_eq!(shape(&s).is_ok(), count == 8);
    }
    assert_eq!(shape("A\u{2069}"), Err(Error::Unsupported));
    assert_eq!(shape("\u{2067}V"), Err(Error::Unsupported));
}

fn minimal_font_with_cmap(num_glyphs: u16, cmap_groups: &[(u32, u32, u32)]) -> Vec<u8> {
    let mut head = common::words(&[1, 0, 1, 0, 0, 0, 0x5f0f, 0x3cf5, 0, 1000]);
    head.resize(54, 0);
    let mut hhea = common::words(&[1, 0, 800, (-200i16) as u16, 0, 1300]);
    hhea.resize(34, 0);
    hhea.extend(num_glyphs.to_be_bytes());
    let mut maxp = common::words(&[1, 0, num_glyphs]);
    maxp.resize(32, 0);

    let subtable_len = (16 + 12 * cmap_groups.len()) as u32;
    let mut cmap = common::words(&[0, 1, 3, 10, 0, 12, 12, 0]);
    cmap.extend(subtable_len.to_be_bytes());
    cmap.extend(0u32.to_be_bytes());
    cmap.extend((cmap_groups.len() as u32).to_be_bytes());
    for &(start, end, start_gid) in cmap_groups {
        cmap.extend(start.to_be_bytes());
        cmap.extend(end.to_be_bytes());
        cmap.extend(start_gid.to_be_bytes());
    }
    let mut hmtx = Vec::with_capacity(usize::from(num_glyphs) * 4);
    for _ in 0..num_glyphs {
        hmtx.extend(common::words(&[500, 0]));
    }
    let mut tables = vec![
        (*b"head", head),
        (*b"hhea", hhea),
        (*b"maxp", maxp),
        (*b"cmap", cmap),
        (*b"glyf", vec![0; 4]),
        (*b"loca", vec![0; (usize::from(num_glyphs) + 1) * 2]),
        (*b"hmtx", hmtx),
    ];
    tables.sort_by_key(|t| t.0);
    let mut buf = common::words(&[1, 0, tables.len() as u16, 0, 0, 0]);
    buf.resize(12 + 16 * tables.len(), 0);
    for (index, (tag, data)) in tables.into_iter().enumerate() {
        let offset = buf.len() as u32;
        let start = 12 + 16 * index;
        buf[start..start + 4].copy_from_slice(&tag);
        buf[start + 8..start + 12].copy_from_slice(&offset.to_be_bytes());
        buf[start + 12..start + 16].copy_from_slice(&(data.len() as u32).to_be_bytes());
        buf.extend(data);
        buf.resize(buf.len().next_multiple_of(4), 0);
    }
    buf
}

#[test]
fn arabic_trailing_and_number_adjacent_neutrals_stay_in_arabic_run() {
    use pdfc_shape::{Direction, shape_bidi};
    let bytes = minimal_font_with_cmap(
        8,
        &[
            (' ' as u32, ' ' as u32, 1),
            ('.' as u32, '.' as u32, 2),
            ('1' as u32, '3' as u32, 3),
            ('ب' as u32, 'ب' as u32, 6),
        ],
    );
    let font = Font::parse(&bytes, Limits::DEFAULT).unwrap();

    // "ب." must stay a single Arabic run (not split into Arabic + Hebrew).
    let runs_dot = shape_bidi(&font, "ب.", Direction::Auto, &[]).unwrap();
    assert_eq!(runs_dot.len(), 1);
    assert_eq!(runs_dot[0].range, 0.."ب.".len());

    // "ب 123" must stay 2 runs ("123" and "ب "), not split the space into a 3rd Hebrew run.
    let runs_num = shape_bidi(&font, "ب 123", Direction::Auto, &[]).unwrap();
    assert_eq!(runs_num.len(), 2);
    let slices: Vec<&str> = runs_num.iter().map(|r| &"ب 123"[r.range.clone()]).collect();
    assert_eq!(slices, ["123", "ب "]);
}

#[test]
fn run_cap_and_paragraph_shared_budget_boundaries() {
    use pdfc_shape::{Direction, ParagraphOptions, shape_bidi, shape_paragraph};
    let bytes = minimal_font_with_cmap(
        4,
        &[('A' as u32, 'A' as u32, 1), ('ب' as u32, 'ب' as u32, 2)],
    );
    let font = Font::parse(&bytes, Limits::DEFAULT).unwrap();

    // Exact 256 runs in shape_bidi passes; 257 runs fails with Limit.
    let ok_256 = "Aب".repeat(128);
    assert_eq!(
        shape_bidi(&font, &ok_256, Direction::Ltr, &[])
            .unwrap()
            .len(),
        256
    );
    let over_257 = format!("{ok_256}A");
    assert_eq!(
        shape_bidi(&font, &over_257, Direction::Ltr, &[]),
        Err(Error::Limit)
    );

    // shape_paragraph shares the 256-run budget across lines.
    let two_lines_ok = format!("{}\n{}", "Aب".repeat(64), "Aب".repeat(64));
    let layout = shape_paragraph(&font, &two_lines_ok, ParagraphOptions::default()).unwrap();
    assert_eq!(layout.lines[0].runs.len() + layout.lines[1].runs.len(), 256);

    let two_lines_over = format!("{}\n{}A", "Aب".repeat(64), "Aب".repeat(64));
    assert_eq!(
        shape_paragraph(&font, &two_lines_over, ParagraphOptions::default()),
        Err(Error::Limit)
    );

    // Empty isolates across multiple lines also share the 256 budget.
    let empty_iso_ok = format!(
        "{}\n{}",
        "\u{2066}\u{2069}".repeat(128),
        "\u{2066}\u{2069}".repeat(128)
    );
    assert!(shape_paragraph(&font, &empty_iso_ok, ParagraphOptions::default()).is_ok());
    let empty_iso_over = format!(
        "{}\n{}\u{2066}\u{2069}",
        "\u{2066}\u{2069}".repeat(128),
        "\u{2066}\u{2069}".repeat(128)
    );
    assert_eq!(
        shape_paragraph(&font, &empty_iso_over, ParagraphOptions::default()),
        Err(Error::Limit)
    );
}

#[test]
fn distinct_glyph_cap_exact_boundaries() {
    use pdfc_shape::{Direction, ParagraphOptions, shape_bidi, shape_paragraph};
    // Map 8,193 distinct CJK codepoints U+4E00..=U+6E00 to gids 1..=8193.
    let start_cp = 0x4E00u32;
    let bytes = minimal_font_with_cmap(8194, &[(start_cp, start_cp + 8192, 1)]);
    let font = Font::parse(&bytes, Limits::DEFAULT).unwrap();

    let text_8192: String = (0..8192)
        .map(|i| char::from_u32(start_cp + i).unwrap())
        .collect();
    let text_8193: String = (0..8193)
        .map(|i| char::from_u32(start_cp + i).unwrap())
        .collect();

    assert!(shape_bidi(&font, &text_8192, Direction::Ltr, &[]).is_ok());
    assert_eq!(
        shape_bidi(&font, &text_8193, Direction::Ltr, &[]),
        Err(Error::Limit)
    );
    assert!(shape_paragraph(&font, &text_8192, ParagraphOptions::default()).is_ok());
    assert_eq!(
        shape_paragraph(&font, &text_8193, ParagraphOptions::default()),
        Err(Error::Limit)
    );
}
