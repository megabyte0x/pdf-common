//! Parsing, metrics, outlines, containers and PDF descriptor values on
//! synthetic TrueType and CFF fonts built in `common`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::float_cmp,
    missing_docs
)]

mod common;

use Segment::{Close, CurveTo, LineTo, MoveTo, QuadTo};
use common::gid;
use pdfc_font::{
    Container, Font, FontError, GlyphId, Limits, OutlineBuilder, OutlineFormat, Rect, Segment, Tag,
    name_id, pdf_flags,
};

fn parse(data: &[u8]) -> Font<'_> {
    Font::parse(data, Limits::default()).unwrap()
}

fn outline(font: &Font<'_>, g: u16) -> Vec<Segment> {
    let mut b = OutlineBuilder::default();
    font.outline(GlyphId(g), &mut b).unwrap();
    b.segments
}

fn rect(x_min: i16, y_min: i16, x_max: i16, y_max: i16) -> Rect {
    Rect {
        x_min,
        y_min,
        x_max,
        y_max,
    }
}

#[test]
fn truetype_basics() {
    let data = common::sample_truetype().build();
    let f = parse(&data);
    assert_eq!(f.container(), Container::Sfnt);
    assert_eq!(f.outline_format(), OutlineFormat::TrueType);
    assert_eq!(f.num_glyphs(), 11);
    assert_eq!(f.units_per_em(), 1000);
    assert_eq!(f.glyph_for_char('A'), Some(GlyphId(gid::A)));
    assert_eq!(f.glyph_for_char('\u{C5}'), Some(GlyphId(gid::AO)));
    assert_eq!(f.glyph_for_char('Z'), None);
    assert_eq!(f.advance_width(GlyphId(gid::O)), Some(700));
    assert_eq!(f.left_side_bearing(GlyphId(gid::O)), Some(50));
    assert_eq!(f.advance_width(GlyphId(99)), None);
    assert_eq!(f.family_name().as_deref(), Some("Synthetic Sans"));
    assert_eq!(
        f.postscript_name().as_deref(),
        Some("SyntheticSans-Regular")
    );
    assert_eq!(f.name(name_id::SUBFAMILY).as_deref(), Some("Regular"));
    assert!(f.table(Tag::new(b"glyf")).is_some());
    let mut chars = Vec::new();
    f.for_each_char(|c, g| chars.push((c, g.0)));
    chars.sort_unstable();
    assert_eq!(chars.len(), 9);
    assert_eq!(chars[0], (' ', gid::SPACE));
}

#[test]
fn truetype_outlines() {
    let data = common::sample_truetype().build();
    let f = parse(&data);
    assert_eq!(
        outline(&f, gid::A),
        [
            MoveTo(0.0, 0.0),
            LineTo(300.0, 700.0),
            LineTo(600.0, 0.0),
            LineTo(0.0, 0.0),
            Close
        ]
    );
    // All off-curve: the contour starts at an implied midpoint.
    assert_eq!(
        outline(&f, gid::O),
        [
            MoveTo(200.0, 525.0),
            QuadTo(350.0, 700.0, 500.0, 525.0),
            QuadTo(650.0, 350.0, 500.0, 175.0),
            QuadTo(350.0, 0.0, 200.0, 175.0),
            QuadTo(50.0, 350.0, 200.0, 525.0),
            Close
        ]
    );
    // Two consecutive off-curve points imply an on-curve one between.
    assert_eq!(
        outline(&f, gid::H),
        [
            MoveTo(0.0, 0.0),
            QuadTo(0.0, 700.0, 350.0, 700.0),
            QuadTo(700.0, 700.0, 700.0, 0.0),
            LineTo(0.0, 0.0),
            Close
        ]
    );
    // The composite is A followed by O moved by (600, 10).
    let composite = outline(&f, gid::AO);
    let a = outline(&f, gid::A);
    assert_eq!(composite[..a.len()], a[..]);
    let moved: Vec<Segment> = outline(&f, gid::O)
        .into_iter()
        .map(|s| match s {
            MoveTo(x, y) => MoveTo(x + 600.0, y + 10.0),
            QuadTo(a, b, x, y) => QuadTo(a + 600.0, b + 10.0, x + 600.0, y + 10.0),
            other => other,
        })
        .collect();
    assert_eq!(composite[a.len()..], moved[..]);
    assert_eq!(
        f.glyph_bbox(GlyphId(gid::AO)).unwrap(),
        Some(rect(0, 0, 1250, 710))
    );
    assert_eq!(f.glyph_bbox(GlyphId(gid::SPACE)).unwrap(), None);
    assert_eq!(outline(&f, gid::SPACE), Vec::<Segment>::new());
    assert_eq!(
        f.outline(GlyphId(11), &mut OutlineBuilder::default()),
        Err(FontError::GlyphOutOfRange(11))
    );
}

#[test]
fn cff_outlines_and_names() {
    let data = common::sample_cff();
    let f = parse(&data);
    assert_eq!(f.outline_format(), OutlineFormat::Cff);
    assert_eq!(f.num_glyphs(), 11);
    assert_eq!(f.glyph_name(GlyphId(0)).as_deref(), Some(".notdef"));
    assert_eq!(f.glyph_name(GlyphId(gid::FI)).as_deref(), Some("fi"));
    assert_eq!(f.glyph_name(GlyphId(gid::AO)).as_deref(), Some("Aring"));
    assert_eq!(
        outline(&f, gid::A),
        [
            MoveTo(0.0, 0.0),
            LineTo(300.0, 700.0),
            LineTo(600.0, 0.0),
            Close
        ]
    );
    // V draws through a local and a global subroutine.
    assert_eq!(
        outline(&f, gid::V),
        [
            MoveTo(0.0, 700.0),
            LineTo(600.0, 700.0),
            LineTo(300.0, 0.0),
            Close
        ]
    );
    assert_eq!(
        outline(&f, gid::O),
        [
            MoveTo(50.0, 350.0),
            CurveTo(50.0, 550.0, 150.0, 700.0, 350.0, 700.0),
            CurveTo(550.0, 700.0, 650.0, 550.0, 650.0, 350.0),
            Close
        ]
    );
    assert_eq!(
        f.glyph_bbox(GlyphId(gid::O)).unwrap(),
        Some(rect(50, 350, 650, 700))
    );
    assert_eq!(outline(&f, gid::SPACE), Vec::<Segment>::new());
}

#[test]
fn containers_decode_to_the_same_font() {
    for sfnt in [common::sample_truetype().build(), common::sample_cff()] {
        let woff = common::woff(&sfnt);
        let woff2 = common::woff2(&sfnt);
        let reference = parse(&sfnt);
        for (data, kind) in [(&woff, Container::Woff), (&woff2, Container::Woff2)] {
            let f = parse(data);
            assert_eq!(f.container(), kind);
            assert_eq!(f.num_glyphs(), reference.num_glyphs());
            for g in 0..f.num_glyphs() {
                assert_eq!(outline(&f, g), outline(&reference, g), "{kind:?} glyph {g}");
                assert_eq!(
                    f.advance_width(GlyphId(g)),
                    reference.advance_width(GlyphId(g))
                );
            }
            assert_eq!(f.glyph_for_char('V'), Some(GlyphId(gid::V)));
        }
    }
}

#[test]
fn collections_pick_each_font() {
    let tt = common::sample_truetype().build();
    let cff = common::sample_cff();
    let ttc = common::ttc(&[tt, cff]);
    assert_eq!(Font::font_count(&ttc).unwrap(), 2);
    let first = Font::parse_index(&ttc, 0, Limits::default()).unwrap();
    let second = Font::parse_index(&ttc, 1, Limits::default()).unwrap();
    assert_eq!(first.container(), Container::Collection);
    assert_eq!(first.outline_format(), OutlineFormat::TrueType);
    assert_eq!(second.outline_format(), OutlineFormat::Cff);
    assert_eq!(outline(&second, gid::V).len(), 4);
    assert!(Font::parse_index(&ttc, 2, Limits::default()).is_err());
}

#[test]
fn format_12_cmap_maps_astral_characters() {
    let mut tt = common::sample_truetype();
    let map = vec![('A', gid::A), ('\u{1F600}', gid::O), ('\u{10FFFD}', gid::X)];
    tt.common.extra.push((*b"cmap", common::cmap12(&map)));
    let mut tables = tt.tables();
    // Replace the format 4 cmap with the format 12 one.
    let first = tables.iter().position(|t| &t.0 == b"cmap").unwrap();
    tables.remove(first);
    let data = common::sfnt(0x0001_0000, &tables);
    let f = parse(&data);
    assert_eq!(f.glyph_for_char('\u{1F600}'), Some(GlyphId(gid::O)));
    assert_eq!(f.glyph_for_char('\u{10FFFD}'), Some(GlyphId(gid::X)));
    assert_eq!(f.glyph_for_char('B'), None);
}

#[test]
fn pdf_metrics_from_os2_and_post() {
    let data = common::sample_truetype().build();
    let f = parse(&data);
    let m = f.pdf_metrics();
    assert_eq!(m.bbox, [0.0, 0.0, 1250.0, 720.0]);
    assert_eq!((m.ascent, m.descent), (800.0, -200.0));
    assert_eq!((m.cap_height, m.x_height), (700.0, 500.0));
    assert_eq!(m.italic_angle, 0.0);
    assert_eq!(m.flags, pdf_flags::NONSYMBOLIC);
    // 50 + (400 / 65)^2
    assert!((m.stem_v - 87.87).abs() < 0.01, "{}", m.stem_v);
    assert_eq!(f.pdf_width(GlyphId(gid::A)), 600.0);

    // USE_TYPO_METRICS, italic, serif family class, fixed pitch, 2048 upem.
    let mut tt = common::sample_truetype();
    tt.common.units_per_em = 2000;
    tt.common.post_italic_angle = -12 << 16;
    tt.common.post_fixed_pitch = true;
    let os2 = tt.common.os2.as_mut().unwrap();
    os2.fs_selection = 0x80 | 0x01;
    os2.family_class = 0x0105;
    os2.weight = 700;
    let data = tt.build();
    let f = parse(&data);
    let m = f.pdf_metrics();
    assert_eq!((m.ascent, m.descent), (375.0, -125.0));
    assert_eq!(m.cap_height, 350.0);
    assert_eq!(m.italic_angle, -12.0);
    assert_eq!(
        m.flags,
        pdf_flags::FIXED_PITCH | pdf_flags::SERIF | pdf_flags::NONSYMBOLIC | pdf_flags::ITALIC
    );
    assert!(m.stem_v > 150.0);
    assert_eq!(f.pdf_width(GlyphId(gid::A)), 300.0);
}

#[test]
fn pdf_metrics_fallbacks() {
    // No OS/2: cap height and x-height come from H and x; a (3, 0) cmap.
    let mut tt = common::sample_truetype();
    tt.common.os2 = None;
    tt.cmap_symbol = true;
    tt.mac_style = 2;
    let data = tt.build();
    let f = parse(&data);
    let m = f.pdf_metrics();
    assert_eq!(m.flags, pdf_flags::SYMBOLIC | pdf_flags::ITALIC);
    assert_eq!(m.ascent, 800.0);
    assert_eq!(m.cap_height, 700.0);
    assert_eq!(m.x_height, 480.0);

    // No OS/2 and no H or x: the ascent and 0; hhea zeroes fall back to
    // the font box.
    let mut tt = common::sample_truetype();
    tt.common.os2 = None;
    tt.common.cmap.retain(|&(c, _)| c != 'H' && c != 'x');
    tt.common.ascender = 0;
    tt.common.descender = 0;
    let data = tt.build();
    let m = parse(&data).pdf_metrics();
    assert_eq!((m.ascent, m.descent), (720.0, 0.0));
    assert_eq!(m.cap_height, 720.0);
    assert_eq!(m.x_height, 0.0);
    assert_eq!(m.flags, pdf_flags::NONSYMBOLIC);
}

#[test]
fn limits_are_enforced() {
    let data = common::sample_truetype().build();
    let tight = Limits {
        max_input_bytes: 100,
        ..Limits::default()
    };
    assert!(Font::parse(&data, tight).is_err());
    let few_tables = Limits {
        max_tables: 3,
        ..Limits::default()
    };
    assert!(matches!(
        Font::parse(&data, few_tables),
        Err(FontError::LimitExceeded(_))
    ));
    let shallow = Limits {
        max_composite_depth: 0,
        ..Limits::default()
    };
    let f = Font::parse(&data, shallow).unwrap();
    assert!(
        f.outline(GlyphId(gid::AO), &mut OutlineBuilder::default())
            .is_err()
    );
    let few_ops = Limits {
        max_charstring_ops: 3,
        ..Limits::default()
    };
    let cff = common::sample_cff();
    let f = Font::parse(&cff, few_ops).unwrap();
    assert!(matches!(
        f.outline(GlyphId(gid::O), &mut OutlineBuilder::default()),
        Err(FontError::LimitExceeded(_))
    ));
}

#[test]
fn error_display_names_the_problem() {
    assert_eq!(
        Font::parse(b"nope", Limits::default()).unwrap_err(),
        FontError::UnknownFormat
    );
    let text = FontError::MissingTable(*b"head").to_string();
    assert!(text.contains("head"), "{text}");
}

/// The sample TrueType font with glyph `g`'s `hmtx` left side bearing set to
/// `lsb` (every glyph has a long metric, so it sits at `4 * g + 2`).
fn with_lsb(g: u16, lsb: i16) -> Vec<u8> {
    let mut tables = common::tables_of(&common::sample_truetype().build());
    let hmtx = &mut tables.iter_mut().find(|(t, _)| t == b"hmtx").unwrap().1;
    let at = 4 * usize::from(g) + 2;
    hmtx[at..at + 2].copy_from_slice(&lsb.to_be_bytes());
    common::sfnt(0x0001_0000, &tables)
}

fn shifted(segments: Vec<Segment>, dx: f32) -> Vec<Segment> {
    segments
        .into_iter()
        .map(|s| match s {
            MoveTo(x, y) => MoveTo(x + dx, y),
            LineTo(x, y) => LineTo(x + dx, y),
            QuadTo(a, b, x, y) => QuadTo(a + dx, b, x + dx, y),
            CurveTo(a, b, c, d, x, y) => CurveTo(a + dx, b, c + dx, d, x + dx, y),
            Close => Close,
        })
        .collect()
}

#[test]
fn truetype_glyphs_sit_at_their_hmtx_left_side_bearing() {
    let base_data = common::sample_truetype().build();
    let base = parse(&base_data);
    // Matching bearing (the usual case): nothing moves.
    let lsb = base.left_side_bearing(GlyphId(gid::O)).unwrap();
    assert_eq!(
        Some(lsb),
        base.glyph_bbox(GlyphId(gid::O)).unwrap().map(|b| b.x_min)
    );
    // A bearing 7 units past xMin moves the outline and the box 7 units right,
    // as FreeType and skrifa place it.
    let data = with_lsb(gid::O, lsb + 7);
    let f = parse(&data);
    assert_eq!(outline(&f, gid::O), shifted(outline(&base, gid::O), 7.0));
    let b = base.glyph_bbox(GlyphId(gid::O)).unwrap().unwrap();
    let mut sink = OutlineBuilder::default();
    let drawn = f.outline(GlyphId(gid::O), &mut sink).unwrap().unwrap();
    assert_eq!((drawn.x_min, drawn.x_max), (b.x_min + 7, b.x_max + 7));
    assert_eq!(
        f.glyph_bbox(GlyphId(gid::O)).unwrap(),
        Some(Rect {
            x_min: b.x_min + 7,
            x_max: b.x_max + 7,
            ..b
        })
    );
    // A bearing below xMin moves it left.
    let data = with_lsb(gid::O, lsb - 3);
    assert_eq!(
        outline(&parse(&data), gid::O),
        shifted(outline(&base, gid::O), -3.0)
    );
    // Other glyphs are unaffected.
    assert_eq!(outline(&f, gid::A), outline(&base, gid::A));
}

#[test]
fn composite_glyphs_shift_as_a_whole_by_their_own_bearing() {
    let base_data = common::sample_truetype().build();
    let base = parse(&base_data);
    let lsb = base.left_side_bearing(GlyphId(gid::AO)).unwrap();
    let data = with_lsb(gid::AO, lsb + 5);
    let f = parse(&data);
    assert_eq!(outline(&f, gid::AO), shifted(outline(&base, gid::AO), 5.0));
    // The components drawn alone use their own bearings.
    assert_eq!(outline(&f, gid::A), outline(&base, gid::A));
    assert_eq!(outline(&f, gid::O), outline(&base, gid::O));
}

#[test]
fn extreme_bearings_saturate_instead_of_overflowing() {
    let base_data = common::sample_truetype().build();
    let b = parse(&base_data)
        .glyph_bbox(GlyphId(gid::O))
        .unwrap()
        .unwrap();
    for lsb in [i16::MAX, i16::MIN] {
        let data = with_lsb(gid::O, lsb);
        let f = parse(&data);
        let shift = lsb.saturating_sub(b.x_min);
        let bbox = f.glyph_bbox(GlyphId(gid::O)).unwrap().unwrap();
        assert_eq!(bbox.x_min, b.x_min.saturating_add(shift), "lsb {lsb}");
        assert_eq!(bbox.x_max, b.x_max.saturating_add(shift), "lsb {lsb}");
        assert!(
            f.outline(GlyphId(gid::O), &mut OutlineBuilder::default())
                .is_ok()
        );
    }
}
