//! Serialized shaped text, subset mappings and placement.
#![allow(clippy::unwrap_used)]
#[path = "../../pdfc-font/tests/common/mod.rs"]
mod common;

use pdfc_build::{Builder, Error, TextLayout};
use pdfc_core::{Document, Object, content::parse_content};
use pdfc_font::{Feature, Font as Face, GlyphId, Limits};
use pdfc_ops::doc;
use pdfc_shape::{Direction, Glyph as ShapedGlyph, ParagraphOptions, Run, VisualRun};
use pdfc_text::ExtractOptions;

#[test]
fn positioned_subsets_round_trip() {
    let font = common::sample_truetype().build();
    let mut builder = Builder::new();
    let disabled = [Feature::new(b"kern", 0), Feature::new(b"liga", 0)];
    for features in [&[][..], &disabled[..]] {
        let page = builder.add_page(240., 100.).unwrap();
        builder
            .shaped_text(page, &font, 100., [10., 10.], [0.; 3], "AV fi", features)
            .unwrap();
    }
    let bytes = builder.save().unwrap();
    let doc = Document::load(&bytes).unwrap();
    assert!(doc.xref_recovery.is_none());
    for (page, expected) in [
        (
            1,
            &[
                ("A", 10., 60.),
                ("V", 62., 60.),
                (" ", 122., 25.),
                ("fi", 147., 56.),
            ][..],
        ),
        (
            2,
            &[
                ("A", 10., 60.),
                ("V", 70., 60.),
                (" ", 130., 25.),
                ("f", 155., 30.),
                ("i", 185., 28.),
            ][..],
        ),
    ] {
        assert_eq!(pdfc_text::extract_text(&doc, page).unwrap(), "AV fi");
        let glyphs = pdfc_text::extract_page(&doc, page).unwrap();
        assert_eq!(glyphs.len(), expected.len());
        for (g, &(text, x, width)) in glyphs.iter().zip(expected) {
            assert_eq!(g.text, text);
            assert!((g.matrix.e - x).abs() < 0.001);
            assert!((g.matrix.f - 10.).abs() < 0.001);
            assert!((g.width * 100. - width).abs() < 0.001);
        }
        let image = pdfc_render::render_page(&doc, page, 1.).unwrap();
        let ink = Some([0, 0, 0, 255]);
        let paper = Some([255; 4]);
        assert_eq!(image.pixel(40, 60), ink);
        assert_eq!(image.pixel(67, 25), if page == 1 { ink } else { paper });
        assert_eq!(image.pixel(190, 25), if page == 1 { ink } else { paper });
        assert_eq!(image.pixel(204, 60), if page == 1 { paper } else { ink });
    }
}

#[test]
fn rejected_runs_leave_no_marks() {
    let mut builder = Builder::new();
    let page = builder.add_page(100., 100.).unwrap();
    let font = common::sample_truetype().build();
    let mut draw = |data: &[u8], text: &str, x: f64| {
        builder.shaped_text(page, data, 12., [x, 10.], [0.; 3], text, &[])
    };
    assert!(matches!(draw(&font, "Z", 0.), Err(Error::Unsupported(_))));
    assert!(matches!(draw(&font[..10], "A", 0.), Err(Error::Invalid(_))));
    assert!(matches!(
        draw(&common::sample_cff(), "A", 0.),
        Err(Error::Unsupported(_))
    ));
    assert!(matches!(draw(&font, "AV", 1e6), Err(Error::Invalid(_))));
    assert!(matches!(draw(&font, "A", f64::NAN), Err(Error::Invalid(_))));
    assert!(matches!(
        draw(&font, &"A".repeat(65537), 0.),
        Err(Error::Limit(_))
    ));
    assert!(matches!(
        draw(&vec![0; (16 << 20) + 1], "A", 0.),
        Err(Error::Limit(_))
    ));
    draw(&font, "A", 10.).unwrap();
    let bytes = builder.save().unwrap();
    let doc = Document::load(&bytes).unwrap();
    assert_eq!(pdfc_text::extract_text(&doc, 1).unwrap(), "A");
}

#[test]
fn subset_limit_counts_composite_dependencies_and_notdef() {
    use common::Glyph;
    for count in [8192u16, 8193] {
        let mut font = common::sample_truetype();
        font.common.cmap = vec![('A', 1), ('V', 2), ('H', 3)];
        font.common.extra.clear();
        font.common.advances.resize(usize::from(count), 500);
        font.glyphs = vec![Glyph::Empty; usize::from(count)];
        for (index, parts) in [4..3000, 3000..6000, 6000..count].into_iter().enumerate() {
            font.glyphs[index + 1] = Glyph::Composite(parts.map(|gid| (gid, 0, 0)).collect());
        }
        let mut builder = Builder::new();
        let page = builder.add_page(100., 100.).unwrap();
        let result = builder.shaped_text(page, &font.build(), 12., [10., 10.], [0.; 3], "AVH", &[]);
        if count == 8192 {
            result.unwrap();
        } else {
            assert!(matches!(result, Err(Error::Limit("subset glyphs"))));
        }
    }
}

#[test]
fn unicode_aliases_are_scoped_to_each_subset() {
    let mut font = common::sample_truetype();
    font.common.cmap.push(('ﬁ', common::gid::FI));
    let data = font.build();
    let mut builder = Builder::new();
    let page = builder.add_page(100., 100.).unwrap();
    for (text, x) in [("fiﬁ", 5.), ("fi", 10.), ("ﬁ", 40.)] {
        let result = builder.shaped_text(page, &data, 12., [x, 10.], [0.; 3], text, &[]);
        if text == "fiﬁ" {
            assert!(matches!(result, Err(Error::Unsupported(_))));
        } else {
            result.unwrap();
        }
    }
    let bytes = builder.save().unwrap();
    let doc = Document::load(&bytes).unwrap();
    let glyphs = pdfc_text::extract_page(&doc, 1).unwrap();
    assert_eq!(
        glyphs.iter().map(|g| g.text.as_str()).collect::<Vec<_>>(),
        ["fi", "ﬁ"]
    );
}

// Two successive ligature substitutions produce a single large cluster.
// The first consumes groups of eight As. The second also takes any remainder.
fn long_ligature(length: usize) -> Vec<u8> {
    use common::{W, gid};
    fn lookup(input: &[u16], output: u16) -> Vec<u8> {
        let mut w = W::default();
        let count = u16::try_from(input.len()).unwrap();
        w.u16(4).u16(0).u16(1).u16(8);
        w.u16(1).u16(14 + 2 * count).u16(1).u16(8);
        w.u16(1).u16(4).u16(output).u16(count);
        for &gid in &input[1..] {
            w.u16(gid);
        }
        w.u16(1).u16(1).u16(input[0]);
        w.0
    }
    let mut font = common::sample_truetype();
    let first = lookup(&[gid::A; 8], gid::O);
    let mut second = vec![gid::O; length / 8];
    second.extend(std::iter::repeat_n(gid::A, length % 8));
    let mut table = W(common::layout_table(*b"liga", 4, &[]));
    table.0.truncate(40);
    table.0[8..10].copy_from_slice(&46u16.to_be_bytes());
    table.u16(2).u16(0).u16(1);
    table
        .u16(2)
        .u16(6)
        .u16(6 + u16::try_from(first.len()).unwrap());
    table.bytes(&first).bytes(&lookup(&second, gid::H));
    font.common.extra = vec![(*b"GSUB", table.0)];
    font.build()
}

#[test]
fn unicode_destination_limit_is_checked_before_embedding() {
    let mut builder = Builder::new();
    let page = builder.add_page(100., 100.).unwrap();
    for n in [65, 72, 64] {
        let font = long_ligature(n);
        let text = "A".repeat(n);
        let face = Face::parse(&font, Limits::default()).unwrap();
        let run = pdfc_shape::shape(&face, &text, &[]).unwrap();
        assert_eq!(run.glyphs.len(), 1);
        assert_eq!(run.glyphs[0].cluster, 0..n);
        let result = builder.shaped_text(page, &font, 12., [10., 10.], [0.; 3], &text, &[]);
        if n == 64 {
            result.unwrap();
        } else {
            assert!(matches!(result, Err(Error::Limit(_))));
        }
    }
    let bytes = builder.save().unwrap();
    let doc = Document::load(&bytes).unwrap();
    assert_eq!(pdfc_text::extract_text(&doc, 1).unwrap(), "A".repeat(64));
}

#[test]
fn reuse_survives_full_page_font_budget() {
    let mut builder = Builder::new();
    let page = builder.add_page(500., 100.).unwrap();
    for i in 0..=32u16 {
        let mut font = common::sample_truetype();
        font.common.advances[usize::from(common::gid::A)] += i;
        let result = builder.shaped_text(
            page,
            &font.build(),
            10.,
            [10. + f64::from(i) * 14., 60.],
            [0.; 3],
            "AV",
            &[],
        );
        if i == 32 {
            assert!(matches!(result, Err(Error::Limit("font programs"))));
        } else {
            result.unwrap();
        }
    }
    let legacy = builder
        .embed_font(&common::sample_truetype().build(), "A")
        .unwrap();
    assert!(matches!(
        builder.text(page, &legacy, 10., [458., 60.], [0.; 3], "A"),
        Err(Error::Limit("font programs"))
    ));
    // The V reuses its CID from the first AV subset, even at a different size.
    let font = common::sample_truetype().build();
    for i in 0..65 {
        builder
            .shaped_text(
                page,
                &font,
                8.,
                [10. + 7. * f64::from(i), 20.],
                [0.; 3],
                "V",
                &[],
            )
            .unwrap();
    }
    let bytes = builder.save().unwrap();
    let doc = Document::load(&bytes).unwrap();
    let glyphs = pdfc_text::extract_page(&doc, 1).unwrap();
    assert_eq!(glyphs.len(), 32 * 2 + 65);
    for (i, pair) in (0u16..32).zip(glyphs.as_chunks::<2>().0) {
        assert!((pair[0].width * 1000. - (600. + f32::from(i))).abs() < 0.001);
    }
    assert!(glyphs[64..].iter().all(|g| g.text == "V"));
    let image = pdfc_render::render_page(&doc, 1, 1.).unwrap();
    assert_eq!(image.pixel(461, 38), Some([255; 4]));
    let mut reopened = Builder::load(&bytes).unwrap();
    assert!(matches!(
        reopened.shaped_text(0, &font, 10., [10., 10.], [0.; 3], "A", &[]),
        Err(Error::Limit("font programs"))
    ));
}

#[test]
fn page_operands_accumulate_across_runs_and_rejections() {
    let mut builder = Builder::new();
    let page = builder.add_page(100., 100.).unwrap();
    let data = common::sample_truetype().build();
    let legacy = builder.embed_font(&data, "A").unwrap();
    let mut draw =
        |n| builder.shaped_text(page, &data, 1., [0., 30.], [0.; 3], &"A".repeat(n), &[]);
    draw(36_000).unwrap();
    assert!(matches!(draw(36_000), Err(Error::Limit("operand objects"))));
    draw(35_425).unwrap();
    // Two shaped runs use 499,985 operands. A standalone text run takes
    // eight, leaving exactly seven for the rectangle.
    builder
        .text(page, &legacy, 10., [10., 10.], [0.; 3], "A")
        .unwrap();
    assert!(matches!(
        builder.text(page, &legacy, 11., [10., 10.], [0.; 3], "A"),
        Err(Error::Limit("operand objects"))
    ));
    builder
        .rectangle(page, [50., 50., 10., 10.], [0.; 3], true)
        .unwrap();
    assert!(matches!(
        builder.shaped_text(page, &data, 1., [0., 30.], [0.; 3], "A", &[]),
        Err(Error::Limit("operand objects"))
    ));
    let next = builder.add_page(100., 100.).unwrap();
    builder
        .shaped_text(next, &data, 10., [0., 30.], [0.; 3], "A", &[])
        .unwrap();
    let bytes = builder.save().unwrap();
    let doc = Document::load(&bytes).unwrap();
    assert_eq!(pdfc_text::extract_page(&doc, 1).unwrap().len(), 71_426);
    assert_eq!(pdfc_text::extract_text(&doc, 2).unwrap(), "A");
    let image = pdfc_render::render_page(&doc, 1, 1.).unwrap();
    assert_eq!(image.pixel(55, 45), Some([0, 0, 0, 255]));
}

#[test]
fn draw_layout_complex_clusters_repeated_glyphs_and_reuse() {
    let mut ttf = common::sample_truetype();
    ttf.common.cmap.push(('ﬁ', common::gid::FI));
    // Add a combining acute mark glyph (100x100 box) at gid 11 with zero advance.
    let mark_gid = u16::try_from(ttf.glyphs.len()).unwrap();
    ttf.common.advances.push(0);
    ttf.common.cmap.push(('\u{0301}', mark_gid));
    ttf.glyphs.push(common::Glyph::Simple(vec![vec![
        (0, 0, true),
        (0, 100, true),
        (100, 100, true),
        (100, 0, true),
    ]]));
    let data = ttf.build();
    let face = Face::parse(&data, Limits::DEFAULT).unwrap();

    let mut builder = Builder::new();

    // Page 1: Simple ASCII ("AV") uses ToUnicode only (no BDC).
    let p_simple = builder.add_page(240., 100.).unwrap();
    let simple_runs = pdfc_shape::shape_bidi(&face, "AV", Direction::Ltr, &[]).unwrap();
    builder
        .draw_layout(
            p_simple,
            &face,
            TextLayout::from_runs("AV", &simple_runs),
            [10., 20.],
            100.,
            [0.; 3],
        )
        .unwrap();

    // Page 2: Same glyph ID (gid::FI) mapped to "fi" and "ﬁ" in ONE call.
    let p_same_call = builder.add_page(240., 100.).unwrap();
    let repeated_text = "fi ﬁ";
    let repeated_runs = pdfc_shape::shape_bidi(&face, repeated_text, Direction::Ltr, &[]).unwrap();
    builder
        .draw_layout(
            p_same_call,
            &face,
            TextLayout::from_runs(repeated_text, &repeated_runs),
            [10., 20.],
            100.,
            [0.; 3],
        )
        .unwrap();

    // Page 3: Subset reuse across two calls with the same glyph ID mapping to different text.
    let p_reuse = builder.add_page(240., 160.).unwrap();
    let runs_fi = pdfc_shape::shape_bidi(&face, "fi", Direction::Ltr, &[]).unwrap();
    let runs_precomp = pdfc_shape::shape_bidi(&face, "ﬁ", Direction::Ltr, &[]).unwrap();
    builder
        .draw_layout(
            p_reuse,
            &face,
            TextLayout::from_runs("fi", &runs_fi),
            [10., 100.],
            50.,
            [0.; 3],
        )
        .unwrap();
    builder
        .draw_layout(
            p_reuse,
            &face,
            TextLayout::from_runs("ﬁ", &runs_precomp),
            [10., 30.],
            50.,
            [0.; 3],
        )
        .unwrap();

    // Page 4: Multi-glyph base + raised mark cluster ("A\u{0301}V") with explicit GPOS offset.
    let p_mark = builder.add_page(240., 160.).unwrap();
    let mark_text = "A\u{0301}V";
    let mark_run = VisualRun {
        range: 0..mark_text.len(),
        level: 0,
        origin: 0,
        run: Run {
            glyphs: vec![
                ShapedGlyph {
                    glyph: GlyphId(common::gid::A),
                    cluster: 0..3,
                    x: 0,
                    y: 0,
                    x_advance: 600,
                    x_offset: 0,
                    y_offset: 0,
                },
                ShapedGlyph {
                    glyph: GlyphId(mark_gid),
                    cluster: 0..3,
                    x: 250,
                    y: 800,
                    x_advance: 0,
                    x_offset: 250,
                    y_offset: 800,
                },
                ShapedGlyph {
                    glyph: GlyphId(common::gid::V),
                    cluster: 3..4,
                    x: 600,
                    y: 0,
                    x_advance: 600,
                    x_offset: 0,
                    y_offset: 0,
                },
            ],
            advance: 1200,
        },
    };
    builder
        .draw_layout(
            p_mark,
            &face,
            TextLayout::from_runs(mark_text, &[mark_run]),
            [10., 20.],
            100.,
            [0.; 3],
        )
        .unwrap();

    // Page 5: Multi-line paragraph layout with empty line shares one subset font.
    let p_para = builder.add_page(240., 200.).unwrap();
    let para_text = "AV\n\nfi";
    let para = pdfc_shape::shape_paragraph(&face, para_text, ParagraphOptions::default()).unwrap();
    assert_eq!(para.lines.len(), 3);
    builder
        .draw_layout(
            p_para,
            &face,
            TextLayout::from_layout(para_text, &para, 40.),
            [10., 150.],
            24.,
            [0.; 3],
        )
        .unwrap();

    let bytes = builder.save().unwrap();
    let pdf = Document::load(&bytes).unwrap();
    assert!(pdf.xref_recovery.is_none());
    let actual_opts = ExtractOptions { actual_text: true };

    // Page 1: Simple ASCII has no BDC and works with both strict and ActualText extraction.
    let simple_id = doc::content_ids(&pdf, pdf.page_ids()[p_simple])[0];
    let simple_ops = parse_content(
        &doc::decode_strict(
            pdf.get_object(simple_id).unwrap().as_stream().unwrap(),
            8192,
        )
        .unwrap(),
    )
    .unwrap();
    assert!(!simple_ops.iter().any(|op| op.operator == b"BDC"));
    assert_eq!(pdfc_text::extract_text(&pdf, 1).unwrap(), "AV");
    assert_eq!(
        pdfc_text::extract_text_with(&pdf, 1, actual_opts).unwrap(),
        "AV"
    );

    // Page 2: Repeated glyph with distinct text requires ActualText and recovers exact source.
    assert!(pdfc_text::extract_text(&pdf, 2).is_err());
    assert_eq!(
        pdfc_text::extract_text_with(&pdf, 2, actual_opts).unwrap(),
        "fi ﬁ"
    );

    // Page 3: Reused a single subset font across "fi" and "ﬁ" calls!
    let reuse_res = pdf
        .get_dictionary(pdf.page_ids()[p_reuse])
        .unwrap()
        .get_deref(b"Resources", &pdf)
        .unwrap()
        .as_dict()
        .unwrap();
    assert_eq!(
        reuse_res
            .get_deref(b"Font", &pdf)
            .unwrap()
            .as_dict()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        pdfc_text::extract_text_with(&pdf, 3, actual_opts).unwrap(),
        "fi\nﬁ"
    );

    // Page 4: Base + raised mark recovers exact source text and renders mark ink at (x=40, y=55).
    // PDF mark box is x in [35..45], y in [100..110] -> pixel y = 160 - y in [50..60].
    assert_eq!(
        pdfc_text::extract_text_with(&pdf, 4, actual_opts).unwrap(),
        mark_text
    );
    let mark_img = pdfc_render::render_page(&pdf, 4, 1.).unwrap();
    assert_eq!(mark_img.pixel(40, 55), Some([0, 0, 0, 255]));
    assert_eq!(mark_img.pixel(40, 65), Some([255, 255, 255, 255]));

    // Page 5: Multi-line paragraph shares one subset font and recovers lines.
    let para_res = pdf
        .get_dictionary(pdf.page_ids()[p_para])
        .unwrap()
        .get_deref(b"Resources", &pdf)
        .unwrap()
        .as_dict()
        .unwrap();
    assert_eq!(
        para_res
            .get_deref(b"Font", &pdf)
            .unwrap()
            .as_dict()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        pdfc_text::extract_text_with(&pdf, 5, actual_opts).unwrap(),
        "AV\nfi"
    );
}

#[test]
fn draw_layout_cff_and_ttc_separation() {
    // 1. CFF1 outline font through draw_layout -> CIDFontType0 + FontFile3 /CIDFontType0C.
    let cff_data = common::sample_cff();
    let cff_face = Face::parse(&cff_data, Limits::DEFAULT).unwrap();
    let cff_runs = pdfc_shape::shape_bidi(&cff_face, "AV fi", Direction::Ltr, &[]).unwrap();

    // 2. Two distinct faces in one TTC collection with different widths for 'A'.
    let mut f0 = common::sample_truetype();
    f0.common.advances[usize::from(common::gid::A)] = 600;
    let mut f1 = common::sample_truetype();
    f1.common.advances[usize::from(common::gid::A)] = 900;
    let ttc_data = common::ttc(&[f0.build(), f1.build()]);
    let face0 = Face::parse_index(&ttc_data, 0, Limits::DEFAULT).unwrap();
    let face1 = Face::parse_index(&ttc_data, 1, Limits::DEFAULT).unwrap();
    let r0 = pdfc_shape::shape_bidi(&face0, "A", Direction::Ltr, &[]).unwrap();
    let r1 = pdfc_shape::shape_bidi(&face1, "A", Direction::Ltr, &[]).unwrap();

    let mut builder = Builder::new();
    let p_cff = builder.add_page(240., 100.).unwrap();
    builder
        .draw_layout(
            p_cff,
            &cff_face,
            TextLayout::from_runs("AV fi", &cff_runs),
            [10., 20.],
            40.,
            [0.; 3],
        )
        .unwrap();

    let p_ttc = builder.add_page(240., 100.).unwrap();
    builder
        .draw_layout(
            p_ttc,
            &face0,
            TextLayout::from_runs("A", &r0),
            [10., 20.],
            20.,
            [0.; 3],
        )
        .unwrap();
    builder
        .draw_layout(
            p_ttc,
            &face1,
            TextLayout::from_runs("A", &r1),
            [80., 20.],
            20.,
            [0.; 3],
        )
        .unwrap();

    let bytes = builder.save().unwrap();
    let pdf = Document::load(&bytes).unwrap();
    let opts = ExtractOptions { actual_text: true };
    assert_eq!(
        pdfc_text::extract_text_with(&pdf, 1, opts).unwrap(),
        "AV fi"
    );

    // Verify CFF descendant uses CIDFontType0 and FontFile3.
    let cff_fonts = pdf
        .get_dictionary(pdf.page_ids()[p_cff])
        .unwrap()
        .get_deref(b"Resources", &pdf)
        .unwrap()
        .as_dict()
        .unwrap()
        .get_deref(b"Font", &pdf)
        .unwrap()
        .as_dict()
        .unwrap();
    let (_, type0_obj) = cff_fonts.iter().next().unwrap();
    let type0 = pdf.dereference(type0_obj).as_dict().unwrap();
    let desc = pdf
        .dereference(&type0.get(b"DescendantFonts").unwrap().as_array().unwrap()[0])
        .as_dict()
        .unwrap();
    assert_eq!(
        desc.get(b"Subtype").unwrap().as_name().unwrap(),
        b"CIDFontType0"
    );
    let fd = desc
        .get_deref(b"FontDescriptor", &pdf)
        .unwrap()
        .as_dict()
        .unwrap();
    assert!(fd.has(b"FontFile3"));
    let cff_img = pdfc_render::render_page(&pdf, 1, 1.).unwrap();
    assert!((0..100).any(|y| (0..240).any(|x| cff_img.pixel(x, y) == Some([0, 0, 0, 255]))));

    // Verify TTC faces did not collide in subset cache and kept distinct widths (600 vs 900).
    let ttc_fonts = pdf
        .get_dictionary(pdf.page_ids()[p_ttc])
        .unwrap()
        .get_deref(b"Resources", &pdf)
        .unwrap()
        .as_dict()
        .unwrap()
        .get_deref(b"Font", &pdf)
        .unwrap()
        .as_dict()
        .unwrap();
    assert_eq!(ttc_fonts.len(), 2);
    let ttc_glyphs = pdfc_text::extract_page(&pdf, 2).unwrap();
    assert_eq!(ttc_glyphs.len(), 2);
    assert!((ttc_glyphs[0].width * 1000. - 600.).abs() < 0.01);
    assert!((ttc_glyphs[1].width * 1000. - 900.).abs() < 0.01);
}

#[test]
fn draw_layout_bounds_and_rejections_leave_no_marks() {
    let data = common::sample_truetype().build();
    let face = Face::parse(&data, Limits::DEFAULT).unwrap();
    let good_runs = pdfc_shape::shape_bidi(&face, "AV", Direction::Ltr, &[]).unwrap();

    let mut builder = Builder::new();
    let page = builder.add_page(100., 100.).unwrap();

    // Invalid page, size, coordinates, colour.
    assert!(
        builder
            .draw_layout(
                9,
                &face,
                TextLayout::from_runs("AV", &good_runs),
                [0., 0.],
                12.,
                [0.; 3]
            )
            .is_err()
    );
    assert!(
        builder
            .draw_layout(
                page,
                &face,
                TextLayout::from_runs("AV", &good_runs),
                [0., 0.],
                0.,
                [0.; 3]
            )
            .is_err()
    );
    assert!(
        builder
            .draw_layout(
                page,
                &face,
                TextLayout::from_runs("AV", &good_runs),
                [f64::NAN, 0.],
                12.,
                [0.; 3]
            )
            .is_err()
    );
    assert!(
        builder
            .draw_layout(
                page,
                &face,
                TextLayout::from_runs("AV", &good_runs),
                [0., 0.],
                12.,
                [2., 0., 0.]
            )
            .is_err()
    );

    // .notdef glyph (0) and out-of-range glyph.
    for bad_gid in [0u16, face.num_glyphs()] {
        let bad = VisualRun {
            range: 0..1,
            level: 0,
            origin: 0,
            run: Run {
                glyphs: vec![ShapedGlyph {
                    glyph: GlyphId(bad_gid),
                    cluster: 0..1,
                    x: 0,
                    y: 0,
                    x_advance: 500,
                    x_offset: 0,
                    y_offset: 0,
                }],
                advance: 500,
            },
        };
        assert!(
            builder
                .draw_layout(
                    page,
                    &face,
                    TextLayout::from_runs("A", &[bad]),
                    [10., 10.],
                    12.,
                    [0.; 3]
                )
                .is_err()
        );
    }

    // Overlapping VisualRuns and invalid UTF-8 cluster boundary.
    let overlap = [
        VisualRun {
            range: 0..2,
            level: 0,
            origin: 0,
            run: good_runs[0].run.clone(),
        },
        VisualRun {
            range: 1..2,
            level: 0,
            origin: 600,
            run: Run {
                glyphs: vec![good_runs[0].run.glyphs[1].clone()],
                advance: 600,
            },
        },
    ];
    assert!(
        builder
            .draw_layout(
                page,
                &face,
                TextLayout::from_runs("AV", &overlap),
                [10., 10.],
                12.,
                [0.; 3]
            )
            .is_err()
    );

    // Multi-line layout rejects non-positive line_height and > 256 lines.
    let para = pdfc_shape::shape_paragraph(&face, "A\nV", ParagraphOptions::default()).unwrap();
    assert!(
        builder
            .draw_layout(
                page,
                &face,
                TextLayout::from_layout("A\nV", &para, 0.),
                [10., 80.],
                12.,
                [0.; 3],
            )
            .is_err()
    );
    let too_many_lines = pdfc_shape::Layout {
        lines: (0..257)
            .map(|_| pdfc_shape::Line {
                range: 0..0,
                runs: Vec::new(),
                advance: 0,
            })
            .collect(),
    };
    assert!(matches!(
        builder.draw_layout(
            page,
            &face,
            TextLayout::from_layout("", &too_many_lines, 12.),
            [10., 80.],
            12.,
            [0.; 3],
        ),
        Err(Error::Limit("layout lines"))
    ));

    // Verify rejected calls wrote nothing at all.
    let bytes = builder.save().unwrap();
    let pdf = Document::load(&bytes).unwrap();
    assert_eq!(
        doc::content_ids(&pdf, pdf.page_ids()[page]),
        [] as [(u32, u16); 0]
    );
    let _ = Object::Null;
}

#[test]
fn draw_layout_and_embed_font_freeze_cff2_default_instance() {
    let mut tables = common::tables_of(&common::sample_cff());
    tables.retain(|(tag, _)| tag != b"CFF ");
    // Minimal CFF2 table: Top DICT -> FDArray, ItemVariationStore, CharStrings with a blend box on gid 2 ('A').
    let mut cff2 = vec![2, 0, 5, 0, 7, 155, 12, 36, 162, 24, 194, 17, 0, 0, 0, 0];
    cff2.extend([0, 0, 0, 1, 1, 1, 1]);
    cff2.extend([
        0, 30, 0, 1, 0, 0, 0, 20, 0, 1, 0, 0, 0, 12, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 1, 0, 0,
        0x40, 0, 0x40, 0,
    ]);
    let mut codes = vec![vec![]; 11];
    codes[2] = vec![
        139, 15, 149, 144, 140, 16, 139, 21, 189, 239, 5, 139, 149, 149, 139, 149, 129, 8,
    ];
    cff2.extend([0, 0]);
    cff2.extend(common::index(&codes));
    tables.push((*b"CFF2", cff2));
    let cff2_bytes = common::sfnt(u32::from_be_bytes(*b"OTTO"), &tables);
    let face = Face::parse(&cff2_bytes, Limits::DEFAULT).unwrap();
    assert_eq!(face.outline_format(), pdfc_font::OutlineFormat::Cff2);

    let runs = pdfc_shape::shape_bidi(&face, "A", Direction::Ltr, &[]).unwrap();
    let mut builder = Builder::new();
    let p_layout = builder.add_page(120., 120.).unwrap();
    builder
        .draw_layout(
            p_layout,
            &face,
            TextLayout::from_runs("A", &runs),
            [10., 20.],
            100.,
            [0.; 3],
        )
        .unwrap();

    let p_embed = builder.add_page(120., 120.).unwrap();
    let embedded = builder.embed_font(&cff2_bytes, "A").unwrap();
    builder
        .text(p_embed, &embedded, 100., [10., 20.], [0.; 3], "A")
        .unwrap();

    let bytes = builder.save().unwrap();
    let pdf = Document::load(&bytes).unwrap();
    for page in [1u32, 2] {
        assert_eq!(pdfc_text::extract_text(&pdf, page).unwrap(), "A");
        assert_eq!(
            pdfc_text::extract_text_with(&pdf, page, ExtractOptions { actual_text: true }).unwrap(),
            "A"
        );
        let img = pdfc_render::render_page(&pdf, page, 1.).unwrap();
        assert!((0..120).any(|y| (0..120).any(|x| img.pixel(x, y) == Some([0, 0, 0, 255]))));
    }
}

#[test]
fn draw_layout_exact_cap_boundaries() {
    use pdfc_font::GlyphId;
    use pdfc_shape::{Glyph as ShapedGlyph, Layout as ShapedLayout, Line, Run, VisualRun};

    let data = common::sample_truetype().build();
    let face = Face::parse(&data, Limits::DEFAULT).unwrap();

    // 1. LAYOUT_LINES_MAX: exact 256 passes, 257 fails.
    {
        let mut builder = Builder::new();
        let page = builder.add_page(100., 100.).unwrap();
        let lines_256 = ShapedLayout {
            lines: (0..256)
                .map(|_| Line {
                    range: 0..0,
                    runs: Vec::new(),
                    advance: 0,
                })
                .collect(),
        };
        builder
            .draw_layout(
                page,
                &face,
                TextLayout::from_layout("", &lines_256, 12.),
                [10., 80.],
                12.,
                [0.; 3],
            )
            .unwrap();
        let lines_257 = ShapedLayout {
            lines: (0..257)
                .map(|_| Line {
                    range: 0..0,
                    runs: Vec::new(),
                    advance: 0,
                })
                .collect(),
        };
        assert!(matches!(
            builder.draw_layout(
                page,
                &face,
                TextLayout::from_layout("", &lines_257, 12.),
                [10., 80.],
                12.,
                [0.; 3],
            ),
            Err(Error::Limit("layout lines"))
        ));
    }

    // 2. LAYOUT_RUNS_MAX: exact 256 runs passes, 257 runs fails (both Runs and Lines).
    {
        let mut builder = Builder::new();
        let page = builder.add_page(100., 100.).unwrap();
        let empty_run = VisualRun {
            range: 0..0,
            level: 0,
            origin: 0,
            run: Run {
                glyphs: Vec::new(),
                advance: 0,
            },
        };
        let runs_256 = vec![empty_run.clone(); 256];
        builder
            .draw_layout(
                page,
                &face,
                TextLayout::from_runs("", &runs_256),
                [10., 80.],
                12.,
                [0.; 3],
            )
            .unwrap();
        let runs_257 = vec![empty_run.clone(); 257];
        assert!(matches!(
            builder.draw_layout(
                page,
                &face,
                TextLayout::from_runs("", &runs_257),
                [10., 80.],
                12.,
                [0.; 3],
            ),
            Err(Error::Limit("layout runs"))
        ));

        let lines_256_runs = ShapedLayout {
            lines: vec![
                Line {
                    range: 0..0,
                    runs: vec![empty_run.clone(); 128],
                    advance: 0,
                },
                Line {
                    range: 0..0,
                    runs: vec![empty_run.clone(); 128],
                    advance: 0,
                },
            ],
        };
        builder
            .draw_layout(
                page,
                &face,
                TextLayout::from_layout("", &lines_256_runs, 12.),
                [10., 80.],
                12.,
                [0.; 3],
            )
            .unwrap();
        let lines_257_runs = ShapedLayout {
            lines: vec![
                Line {
                    range: 0..0,
                    runs: vec![empty_run.clone(); 128],
                    advance: 0,
                },
                Line {
                    range: 0..0,
                    runs: vec![empty_run; 129],
                    advance: 0,
                },
            ],
        };
        assert!(matches!(
            builder.draw_layout(
                page,
                &face,
                TextLayout::from_layout("", &lines_257_runs, 12.),
                [10., 80.],
                12.,
                [0.; 3],
            ),
            Err(Error::Limit("layout runs"))
        ));
    }

    // 3. LAYOUT_GLYPHS_MAX: exact 65,536 glyphs passes, 65,537 fails.
    {
        let mut builder = Builder::new();
        let p_ok = builder.add_page(100., 100.).unwrap();
        let text_65536 = "A".repeat(65_536);
        let glyphs_65536: Vec<ShapedGlyph> = (0..65_536)
            .map(|i| ShapedGlyph {
                glyph: GlyphId(common::gid::A),
                cluster: i..i + 1,
                x: 0,
                y: 0,
                x_advance: 600,
                x_offset: 0,
                y_offset: 0,
            })
            .collect();
        let run_65536 = Run {
            glyphs: glyphs_65536,
            advance: 65_536 * 600,
        };
        builder
            .draw_layout(
                p_ok,
                &face,
                TextLayout::from_run(&text_65536, &run_65536, false),
                [10., 10.],
                1.,
                [0.; 3],
            )
            .unwrap();

        let p_over = builder.add_page(100., 100.).unwrap();
        let glyphs_65537 = vec![
            ShapedGlyph {
                glyph: GlyphId(common::gid::A),
                cluster: 0..1,
                x: 0,
                y: 0,
                x_advance: 600,
                x_offset: 0,
                y_offset: 0,
            };
            65_537
        ];
        let run_65537 = Run {
            glyphs: glyphs_65537,
            advance: 65_537 * 600,
        };
        assert!(matches!(
            builder.draw_layout(
                p_over,
                &face,
                TextLayout::from_run("A", &run_65537, false),
                [10., 10.],
                1.,
                [0.; 3],
            ),
            Err(Error::Limit("layout glyphs"))
        ));
    }

    // 4. MAX_ACTUAL_TEXT_UNITS: exact 65,535 UTF-16 code units passes, 65,536 fails.
    {
        let mut builder = Builder::new();
        let page = builder.add_page(100., 100.).unwrap();
        let text_ok = "A".repeat(65_535);
        let run_ok = Run {
            glyphs: vec![ShapedGlyph {
                glyph: GlyphId(common::gid::A),
                cluster: 0..65_535,
                x: 0,
                y: 0,
                x_advance: 600,
                x_offset: 0,
                y_offset: 0,
            }],
            advance: 600,
        };
        builder
            .draw_layout(
                page,
                &face,
                TextLayout::from_run(&text_ok, &run_ok, false),
                [10., 10.],
                12.,
                [0.; 3],
            )
            .unwrap();

        let text_over = "A".repeat(65_536);
        let run_over = Run {
            glyphs: vec![ShapedGlyph {
                glyph: GlyphId(common::gid::A),
                cluster: 0..65_536,
                x: 0,
                y: 0,
                x_advance: 600,
                x_offset: 0,
                y_offset: 0,
            }],
            advance: 600,
        };
        assert!(matches!(
            builder.draw_layout(
                page,
                &face,
                TextLayout::from_run(&text_over, &run_over, false),
                [10., 10.],
                12.,
                [0.; 3],
            ),
            Err(Error::Limit("ActualText"))
        ));
    }
}
