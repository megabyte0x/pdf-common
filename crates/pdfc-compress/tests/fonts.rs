//! Tests for font program deduplication and subsetting.
#![allow(clippy::unwrap_used)]

#[path = "../../pdfc-font/tests/common/mod.rs"]
mod common;

use pdfc_compress::{
    CompressOptions, FONT_PROGRAM_BYTES_MAX, FONT_PROGRAMS_MAX, FONT_TOTAL_BYTES_MAX, FontPolicy,
    ImagePolicy, Policy, compress, compress_with,
};
use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream};
use pdfc_font::{Font, GlyphId, Limits, OutlineBuilder};
use pdfc_ops::{OpsError, doc};
use std::fmt::Write as _;

fn square_glyph(i: u16) -> common::Glyph {
    let pad = 20 + (i % 10) as i16 * 5;
    common::Glyph::Simple(vec![vec![
        (pad, 0, true),
        (pad, 600, true),
        (480 - pad, 600, true),
        (480 - pad, 0, true),
    ]])
}

/// 60-glyph TrueType font (GID 0 = .notdef, GIDs 1..=60 = `'A'..`).
fn sixty_glyph_ttf() -> Vec<u8> {
    let mut glyphs = Vec::with_capacity(61);
    glyphs.push(square_glyph(0));
    let mut advances = vec![500u16; 61];
    let mut cmap = Vec::with_capacity(60);
    for g in 1..=60u16 {
        glyphs.push(square_glyph(g));
        advances[g as usize] = 500;
        let ch = char::from_u32(u32::from(b'A') + u32::from(g - 1)).unwrap();
        cmap.push((ch, g));
    }
    let tt = common::TrueType {
        glyphs,
        common: common::Common {
            units_per_em: 1000,
            advances,
            cmap,
            names: vec![
                (1, "Sixty Sans".into()),
                (2, "Regular".into()),
                (4, "Sixty Sans Regular".into()),
                (6, "SixtySans-Regular".into()),
            ],
            os2: Some(common::Os2::default()),
            post_italic_angle: 0,
            post_fixed_pitch: false,
            ascender: 800,
            descender: -200,
            extra: Vec::new(),
        },
        cmap_symbol: false,
        mac_style: 0,
    };
    tt.build()
}

fn to_unicode_cmap(count: u16) -> Vec<u8> {
    let mut s = String::from(
        "/CIDInit /ProcSet findresource begin\n\
         12 dict begin\n\
         begincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n\
         /CMapType 2 def\n\
         1 begincodespacerange\n\
         <0000> <FFFF>\n\
         endcodespacerange\n",
    );
    let _ = writeln!(s, "{count} beginbfchar");
    for g in 1..=count {
        let cp = u32::from(b'A') + u32::from(g - 1);
        let _ = writeln!(s, "<{g:04X}> <{cp:04X}>");
    }
    s.push_str("endbfchar\nendcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    s.into_bytes()
}

fn add_type0_font(
    pdf: &mut Document<'static>,
    ttf: &[u8],
    base_name: &str,
    with_cidset: bool,
) -> (ObjectId, ObjectId, ObjectId) {
    let mut ff_dict = Dictionary::new();
    ff_dict.set("Length1", ttf.len() as i64);
    let ff_id = pdf.add_object(Stream::new(ff_dict, ttf.to_vec()));

    let mut desc = Dictionary::new();
    desc.set("Type", Object::name("FontDescriptor"));
    desc.set("FontName", Object::name(base_name));
    desc.set("Flags", 32i64);
    desc.set(
        "FontBBox",
        Object::Array(vec![0.into(), (-200).into(), 600.into(), 800.into()]),
    );
    desc.set("ItalicAngle", 0i64);
    desc.set("Ascent", 800i64);
    desc.set("Descent", -200i64);
    desc.set("CapHeight", 700i64);
    desc.set("StemV", 80i64);
    desc.set("FontFile2", Object::Reference(ff_id));
    if with_cidset {
        let cidset_id = pdf.add_object(Stream::new(Dictionary::new(), vec![0xFF; 8]));
        desc.set("CIDSet", Object::Reference(cidset_id));
    }
    let desc_id = pdf.add_object(desc);

    let mut sys = Dictionary::new();
    sys.set("Registry", Object::string_literal("Adobe"));
    sys.set("Ordering", Object::string_literal("Identity"));
    sys.set("Supplement", 0i64);

    let widths: Vec<Object<'static>> = (1..=60).map(|_| Object::Integer(500)).collect();
    let mut cid_font = Dictionary::new();
    cid_font.set("Type", Object::name("Font"));
    cid_font.set("Subtype", Object::name("CIDFontType2"));
    cid_font.set("BaseFont", Object::name(base_name));
    cid_font.set("CIDSystemInfo", sys);
    cid_font.set("FontDescriptor", Object::Reference(desc_id));
    cid_font.set("DW", 500i64);
    cid_font.set("W", Object::Array(vec![1.into(), Object::Array(widths)]));
    cid_font.set("CIDToGIDMap", Object::name("Identity"));
    let cid_id = pdf.add_object(cid_font);

    let tu_id = pdf.add_object(Stream::new(Dictionary::new(), to_unicode_cmap(60)));

    let mut type0 = Dictionary::new();
    type0.set("Type", Object::name("Font"));
    type0.set("Subtype", Object::name("Type0"));
    type0.set("BaseFont", Object::name(base_name));
    type0.set("Encoding", Object::name("Identity-H"));
    type0.set("DescendantFonts", Object::Array(vec![cid_id.into()]));
    type0.set("ToUnicode", Object::Reference(tu_id));
    let type0_id = pdf.add_object(type0);

    (type0_id, desc_id, ff_id)
}

type PageSpec<'a> = (Vec<(&'a str, ObjectId)>, Vec<u8>);

fn build_pdf_with_pages(
    pages: Vec<PageSpec<'_>>,
    mut pdf: Document<'static>,
    extra_catalog: Option<(&str, Object<'static>)>,
) -> Vec<u8> {
    let pages_id = pdf.new_object_id();
    let mut kid_refs = Vec::with_capacity(pages.len());

    let page_count = pages.len() as i64;
    for (fonts, content) in pages {
        let content_id = pdf.add_object(Stream::new(Dictionary::new(), content));
        let mut font_res = Dictionary::new();
        for (name, id) in fonts {
            font_res.set(name, Object::Reference(id));
        }
        let mut resources = Dictionary::new();
        resources.set("Font", font_res);

        let mut page = Dictionary::new();
        page.set("Type", Object::name("Page"));
        page.set("Parent", Object::Reference(pages_id));
        page.set(
            "MediaBox",
            Object::Array(vec![0.into(), 0.into(), 612.into(), 792.into()]),
        );
        page.set("Resources", resources);
        page.set("Contents", Object::Reference(content_id));
        let page_id = pdf.add_object(page);
        kid_refs.push(Object::Reference(page_id));
    }

    let mut pages_dict = Dictionary::new();
    pages_dict.set("Type", Object::name("Pages"));
    pages_dict.set("Kids", Object::Array(kid_refs));
    pages_dict.set("Count", page_count);
    pdf.objects.insert(pages_id, Object::Dictionary(pages_dict));

    let mut catalog = Dictionary::new();
    catalog.set("Type", Object::name("Catalog"));
    catalog.set("Pages", Object::Reference(pages_id));
    if let Some((k, v)) = extra_catalog {
        catalog.set(k, v);
    }
    let catalog_id = pdf.add_object(catalog);
    pdf.trailer.set("Root", Object::Reference(catalog_id));
    pdf.save()
}

fn render_pixels(pdf: &Document<'_>, page: u32) -> Vec<[u8; 4]> {
    let pixmap = pdfc_render::render_page(pdf, page, 1.0).unwrap();
    pixmap.pixels().to_vec()
}

#[test]
fn subset_shrinks_and_preserves_text() {
    let ttf = sixty_glyph_ttf();
    let mut pdf = Document::new();
    let (font_id, _, _) = add_type0_font(&mut pdf, &ttf, "SixtySans-Regular", true);
    let content = b"BT /F1 12 Tf 72 700 Td <00010002> Tj ET".to_vec();
    let input = build_pdf_with_pages(vec![(vec![("F1", font_id)], content)], pdf, None);

    let out = compress_with(
        &input,
        &CompressOptions {
            images: ImagePolicy::Lossless,
            fonts: FontPolicy {
                dedupe: false,
                subset: true,
            },
        },
    )
    .unwrap();

    assert_eq!(out.fonts.subset, 1);
    assert_eq!(out.fonts.kept, 0);
    assert!(out.fonts.skipped.is_none());
    assert!(
        out.bytes.len() < input.len(),
        "expected smaller output: {} vs {}",
        out.bytes.len(),
        input.len()
    );

    let before_doc = Document::load(&input).unwrap();
    let after_doc = Document::load(&out.bytes).unwrap();

    // Find the FontFile2 stream and verify it parses with 3 glyphs (0, 1, 2).
    let ff2_stream = after_doc
        .objects
        .values()
        .find_map(|o| {
            let d = o.as_dict().ok()?;
            if !d.has_type(b"FontDescriptor") {
                return None;
            }
            let id = d.get(b"FontFile2").ok()?.as_reference().ok()?;
            after_doc.objects.get(&id)?.as_stream().ok()
        })
        .unwrap();
    let decoded = doc::decode_strict(ff2_stream, FONT_PROGRAM_BYTES_MAX).unwrap();
    let src_font = Font::parse(&ttf, Limits::DEFAULT).unwrap();
    let sub_font = Font::parse(&decoded, Limits::DEFAULT).unwrap();
    assert_eq!(sub_font.num_glyphs(), 3);

    for gid in [1u16, 2u16] {
        let mut a = OutlineBuilder::default();
        let mut b = OutlineBuilder::default();
        src_font.outline(GlyphId(gid), &mut a).unwrap();
        sub_font.outline(GlyphId(gid), &mut b).unwrap();
        assert_eq!(a.segments, b.segments, "outline mismatch for gid {gid}");
    }

    // Text extraction unchanged.
    assert_eq!(
        pdfc_text::extract_text(&before_doc, 1).unwrap(),
        pdfc_text::extract_text(&after_doc, 1).unwrap()
    );

    // Pixels equal before and after.
    assert_eq!(render_pixels(&before_doc, 1), render_pixels(&after_doc, 1));

    // BaseFont starts with 6 uppercase letters and '+'.
    let base_font = after_doc
        .objects
        .values()
        .find_map(|o| {
            let d = o.as_dict().ok()?;
            if d.has_type(b"Font") && d.get(b"Subtype").ok()?.as_name().ok()? == b"Type0" {
                Some(d.get(b"BaseFont").ok()?.as_name().ok()?.to_vec())
            } else {
                None
            }
        })
        .unwrap();
    assert!(base_font.len() > 7);
    assert!(base_font[..6].iter().all(u8::is_ascii_uppercase));
    assert_eq!(base_font[6], b'+');
    assert_eq!(&base_font[7..], b"SixtySans-Regular");
}

#[test]
fn dedupe_two_identical_programs() {
    let ttf = sixty_glyph_ttf();
    let mut pdf = Document::new();
    let (f1, _, _) = add_type0_font(&mut pdf, &ttf, "SixtySans-A", false);
    let (f2, _, _) = add_type0_font(&mut pdf, &ttf, "SixtySans-B", false);
    let content = b"BT /F1 12 Tf 72 700 Td <0001> Tj /F2 12 Tf 72 680 Td <0002> Tj ET".to_vec();
    let input = build_pdf_with_pages(vec![(vec![("F1", f1), ("F2", f2)], content)], pdf, None);

    let deduped = compress_with(
        &input,
        &CompressOptions {
            images: ImagePolicy::Lossless,
            fonts: FontPolicy {
                dedupe: true,
                subset: false,
            },
        },
    )
    .unwrap();
    assert_eq!(deduped.fonts.deduplicated, 1);

    let after = Document::load(&deduped.bytes).unwrap();
    let ff2_refs: Vec<ObjectId> = after
        .objects
        .values()
        .filter_map(|o| {
            let d = o.as_dict().ok()?;
            if !d.has_type(b"FontDescriptor") {
                return None;
            }
            d.get(b"FontFile2").ok()?.as_reference().ok()
        })
        .collect();
    assert_eq!(ff2_refs.len(), 2);
    assert_eq!(ff2_refs[0], ff2_refs[1]);

    // With dedupe: false, both remain distinct.
    let no_dedupe = compress_with(
        &input,
        &CompressOptions {
            images: ImagePolicy::Lossless,
            fonts: FontPolicy {
                dedupe: false,
                subset: false,
            },
        },
    )
    .unwrap();
    assert_eq!(no_dedupe.fonts.deduplicated, 0);
    let after_no = Document::load(&no_dedupe.bytes).unwrap();
    let ff2_refs_no: Vec<ObjectId> = after_no
        .objects
        .values()
        .filter_map(|o| {
            let d = o.as_dict().ok()?;
            if !d.has_type(b"FontDescriptor") {
                return None;
            }
            d.get(b"FontFile2").ok()?.as_reference().ok()
        })
        .collect();
    assert_eq!(ff2_refs_no.len(), 2);
    assert_ne!(ff2_refs_no[0], ff2_refs_no[1]);
}

#[test]
fn shared_program_unions_glyphs() {
    let ttf = sixty_glyph_ttf();
    let mut pdf = Document::new();
    let (f1, _, _) = add_type0_font(&mut pdf, &ttf, "SixtySans-A", false);
    let (f2, _, _) = add_type0_font(&mut pdf, &ttf, "SixtySans-B", false);
    let c1 = b"BT /F1 12 Tf 72 700 Td <0001> Tj ET".to_vec();
    let c2 = b"BT /F2 12 Tf 72 700 Td <0002> Tj ET".to_vec();
    let input = build_pdf_with_pages(
        vec![(vec![("F1", f1)], c1), (vec![("F2", f2)], c2)],
        pdf,
        None,
    );

    let out = compress_with(
        &input,
        &CompressOptions {
            images: ImagePolicy::Lossless,
            fonts: FontPolicy {
                dedupe: true,
                subset: true,
            },
        },
    )
    .unwrap();
    assert_eq!(out.fonts.deduplicated, 1);
    assert_eq!(out.fonts.subset, 1);

    let before_doc = Document::load(&input).unwrap();
    let after_doc = Document::load(&out.bytes).unwrap();
    assert_eq!(render_pixels(&before_doc, 1), render_pixels(&after_doc, 1));
    assert_eq!(render_pixels(&before_doc, 2), render_pixels(&after_doc, 2));
}

#[test]
fn unknown_use_keeps_font() {
    let ttf = sixty_glyph_ttf();
    let mut pdf = Document::new();
    let (font_id, _, _) = add_type0_font(&mut pdf, &ttf, "SixtySans-Regular", false);

    // Reference the same font from /AcroForm /DR /Font.
    let mut dr_font = Dictionary::new();
    dr_font.set("F1", Object::Reference(font_id));
    let mut dr = Dictionary::new();
    dr.set("Font", dr_font);
    let mut acro = Dictionary::new();
    acro.set("Fields", Object::Array(Vec::new()));
    acro.set("DR", dr);

    let content = b"BT /F1 12 Tf 72 700 Td <0001> Tj ET".to_vec();
    let input = build_pdf_with_pages(
        vec![(vec![("F1", font_id)], content)],
        pdf,
        Some(("AcroForm", Object::Dictionary(acro))),
    );

    let out = compress_with(
        &input,
        &CompressOptions {
            images: ImagePolicy::Lossless,
            fonts: FontPolicy {
                dedupe: false,
                subset: true,
            },
        },
    )
    .unwrap();
    assert_eq!(out.fonts.subset, 0);
    assert!(out.fonts.kept >= 1);

    // Font program unchanged (still has 61 glyphs).
    let after_doc = Document::load(&out.bytes).unwrap();
    let ff2_stream = after_doc
        .objects
        .values()
        .find_map(|o| {
            let d = o.as_dict().ok()?;
            if !d.has_type(b"FontDescriptor") {
                return None;
            }
            let id = d.get(b"FontFile2").ok()?.as_reference().ok()?;
            after_doc.objects.get(&id)?.as_stream().ok()
        })
        .unwrap();
    let decoded = doc::decode_strict(ff2_stream, FONT_PROGRAM_BYTES_MAX).unwrap();
    assert_eq!(decoded, ttf);
}

#[test]
fn interpret_failure_skips() {
    let ttf = sixty_glyph_ttf();
    let mut pdf = Document::new();
    let (f1, _, _) = add_type0_font(&mut pdf, &ttf, "SixtySans-A", false);
    let (f2, _, _) = add_type0_font(&mut pdf, &ttf, "SixtySans-B", false);

    // Add a Type3 font that pdfc-text cannot interpret.
    let charproc_id = pdf.add_object(Stream::new(Dictionary::new(), b"500 0 d0".to_vec()));
    let mut charprocs = Dictionary::new();
    charprocs.set("a", Object::Reference(charproc_id));
    let mut enc = Dictionary::new();
    enc.set("Type", Object::name("Encoding"));
    enc.set(
        "Differences",
        Object::Array(vec![97.into(), Object::name("a")]),
    );
    let mut type3 = Dictionary::new();
    type3.set("Type", Object::name("Font"));
    type3.set("Subtype", Object::name("Type3"));
    type3.set(
        "FontBBox",
        Object::Array(vec![0.into(), 0.into(), 500.into(), 500.into()]),
    );
    type3.set(
        "FontMatrix",
        Object::Array(vec![
            0.001.into(),
            0.into(),
            0.into(),
            0.001.into(),
            0.into(),
            0.into(),
        ]),
    );
    type3.set("CharProcs", charprocs);
    type3.set("Encoding", enc);
    type3.set("FirstChar", 97i64);
    type3.set("LastChar", 97i64);
    type3.set("Widths", Object::Array(vec![500.into()]));
    let f3 = pdf.add_object(type3);

    let content =
        b"BT /F1 12 Tf 72 700 Td <0001> Tj /F2 12 Tf 72 680 Td <0002> Tj /F3 12 Tf (a) Tj ET"
            .to_vec();
    let input = build_pdf_with_pages(
        vec![(vec![("F1", f1), ("F2", f2), ("F3", f3)], content)],
        pdf,
        None,
    );

    let out = compress_with(
        &input,
        &CompressOptions {
            images: ImagePolicy::Lossless,
            fonts: FontPolicy {
                dedupe: true,
                subset: true,
            },
        },
    )
    .unwrap();
    assert!(out.fonts.skipped.is_some());
    assert_eq!(out.fonts.subset, 0);
    assert_eq!(out.fonts.deduplicated, 1);
}

#[test]
fn defaults_unchanged() {
    let mut b = pdfc_build::Builder::new();
    let page = b.add_page(300., 300.).unwrap();
    let mut rgb = Vec::with_capacity(128 * 64 * 3);
    for y in 0..64u8 {
        for x in 0..128u8 {
            let color = if x < 64 { [240, y, 10] } else { [10, y, 240] };
            rgb.extend_from_slice(&color);
        }
    }
    let png = pdfc_png::encode(
        &rgb,
        128,
        64,
        &pdfc_png::EncodeOptions::new(pdfc_png::ColorType::Rgb),
    )
    .unwrap();
    let graphic = b.embed_png(&png).unwrap();
    b.graphic(page, &graphic, [0., 0., 300., 150.]).unwrap();
    let input = b.save().unwrap();

    let legacy = compress(&input, Policy::Lossless).unwrap();
    let modern = compress_with(&input, &CompressOptions::default()).unwrap();
    assert_eq!(legacy, modern.bytes);
}

#[test]
fn limits_program_count() {
    let make_doc = |n: usize| -> Vec<u8> {
        let mut pdf = Document::new();
        let mut fonts = Vec::with_capacity(n);
        for i in 0..n {
            let ff_id = pdf.add_object(Stream::new(Dictionary::new(), b"not-a-font".to_vec()));
            let mut desc = Dictionary::new();
            desc.set("Type", Object::name("FontDescriptor"));
            desc.set("FontName", Object::name(format!("Tiny{i}")));
            desc.set("FontFile2", Object::Reference(ff_id));
            let desc_id = pdf.add_object(desc);

            let mut font = Dictionary::new();
            font.set("Type", Object::name("Font"));
            font.set("Subtype", Object::name("TrueType"));
            font.set("BaseFont", Object::name(format!("Tiny{i}")));
            font.set("FontDescriptor", Object::Reference(desc_id));
            let font_id = pdf.add_object(font);
            fonts.push((format!("F{i}"), font_id));
        }
        let pages_id = pdf.new_object_id();
        let content_id = pdf.add_object(Stream::new(Dictionary::new(), Vec::new()));
        let mut font_res = Dictionary::new();
        for (name, id) in fonts {
            font_res.set(name, Object::Reference(id));
        }
        let mut resources = Dictionary::new();
        resources.set("Font", font_res);
        let mut page = Dictionary::new();
        page.set("Type", Object::name("Page"));
        page.set("Parent", Object::Reference(pages_id));
        page.set(
            "MediaBox",
            Object::Array(vec![0.into(), 0.into(), 612.into(), 792.into()]),
        );
        page.set("Resources", resources);
        page.set("Contents", Object::Reference(content_id));
        let page_id = pdf.add_object(page);
        let mut pages_dict = Dictionary::new();
        pages_dict.set("Type", Object::name("Pages"));
        pages_dict.set("Kids", Object::Array(vec![Object::Reference(page_id)]));
        pages_dict.set("Count", 1i64);
        pdf.objects.insert(pages_id, Object::Dictionary(pages_dict));
        let mut catalog = Dictionary::new();
        catalog.set("Type", Object::name("Catalog"));
        catalog.set("Pages", Object::Reference(pages_id));
        let catalog_id = pdf.add_object(catalog);
        pdf.trailer.set("Root", Object::Reference(catalog_id));
        pdf.save()
    };

    let opts = CompressOptions {
        images: ImagePolicy::Lossless,
        fonts: FontPolicy {
            dedupe: false,
            subset: true,
        },
    };
    let ok_doc = make_doc(FONT_PROGRAMS_MAX);
    let res = compress_with(&ok_doc, &opts).unwrap();
    assert_eq!(res.fonts.kept, FONT_PROGRAMS_MAX);

    let too_many = make_doc(FONT_PROGRAMS_MAX + 1);
    assert!(matches!(
        compress_with(&too_many, &opts),
        Err(OpsError::Limit(_))
    ));
}

#[test]
fn limits_program_bytes() {
    let make_doc = |len: usize| -> Vec<u8> {
        let mut pdf = Document::new();
        let ff_id = pdf.add_object(Stream::new(Dictionary::new(), vec![0u8; len]));
        let mut desc = Dictionary::new();
        desc.set("Type", Object::name("FontDescriptor"));
        desc.set("FontName", Object::name("BigZero"));
        desc.set("FontFile2", Object::Reference(ff_id));
        let desc_id = pdf.add_object(desc);

        let mut font = Dictionary::new();
        font.set("Type", Object::name("Font"));
        font.set("Subtype", Object::name("TrueType"));
        font.set("BaseFont", Object::name("BigZero"));
        font.set("FontDescriptor", Object::Reference(desc_id));
        let font_id = pdf.add_object(font);

        build_pdf_with_pages(vec![(vec![("F1", font_id)], Vec::new())], pdf, None)
    };

    let opts = CompressOptions {
        images: ImagePolicy::Lossless,
        fonts: FontPolicy {
            dedupe: false,
            subset: true,
        },
    };

    let at_limit = make_doc(FONT_PROGRAM_BYTES_MAX);
    let res = compress_with(&at_limit, &opts).unwrap();
    assert_eq!(res.fonts.kept, 1);

    let over_limit = make_doc(FONT_PROGRAM_BYTES_MAX + 1);
    assert!(matches!(
        compress_with(&over_limit, &opts),
        Err(OpsError::Limit(_))
    ));
}

#[test]
fn limits_total_font_bytes() {
    let chunk = pdfc_flate::zlib_compress(&vec![0u8; FONT_PROGRAM_BYTES_MAX], 1);
    let make_doc = |extra_one_byte: bool| -> Vec<u8> {
        let mut pdf = Document::new();
        let count = FONT_TOTAL_BYTES_MAX / FONT_PROGRAM_BYTES_MAX;
        let mut fonts = Vec::with_capacity(count + usize::from(extra_one_byte));
        for i in 0..count {
            let mut s_dict = Dictionary::new();
            s_dict.set("Filter", Object::name("FlateDecode"));
            let ff_id = pdf.add_object(Stream::new(s_dict, chunk.clone()));
            let mut desc = Dictionary::new();
            desc.set("Type", Object::name("FontDescriptor"));
            desc.set("FontName", Object::name(format!("Zero{i}")));
            desc.set("FontFile2", Object::Reference(ff_id));
            let desc_id = pdf.add_object(desc);
            let mut font = Dictionary::new();
            font.set("Type", Object::name("Font"));
            font.set("Subtype", Object::name("TrueType"));
            font.set("BaseFont", Object::name(format!("Zero{i}")));
            font.set("FontDescriptor", Object::Reference(desc_id));
            fonts.push((format!("F{i}"), pdf.add_object(font)));
        }
        if extra_one_byte {
            let ff_id = pdf.add_object(Stream::new(Dictionary::new(), vec![0u8; 1]));
            let mut desc = Dictionary::new();
            desc.set("Type", Object::name("FontDescriptor"));
            desc.set("FontName", Object::name("ZeroExtra"));
            desc.set("FontFile2", Object::Reference(ff_id));
            let desc_id = pdf.add_object(desc);
            let mut font = Dictionary::new();
            font.set("Type", Object::name("Font"));
            font.set("Subtype", Object::name("TrueType"));
            font.set("BaseFont", Object::name("ZeroExtra"));
            font.set("FontDescriptor", Object::Reference(desc_id));
            fonts.push(("FExtra".into(), pdf.add_object(font)));
        }
        let pages_id = pdf.new_object_id();
        let content_id = pdf.add_object(Stream::new(Dictionary::new(), Vec::new()));
        let mut font_res = Dictionary::new();
        for (name, id) in fonts {
            font_res.set(name, Object::Reference(id));
        }
        let mut resources = Dictionary::new();
        resources.set("Font", font_res);
        let mut page = Dictionary::new();
        page.set("Type", Object::name("Page"));
        page.set("Parent", Object::Reference(pages_id));
        page.set(
            "MediaBox",
            Object::Array(vec![0.into(), 0.into(), 612.into(), 792.into()]),
        );
        page.set("Resources", resources);
        page.set("Contents", Object::Reference(content_id));
        let page_id = pdf.add_object(page);
        let mut pages_dict = Dictionary::new();
        pages_dict.set("Type", Object::name("Pages"));
        pages_dict.set("Kids", Object::Array(vec![Object::Reference(page_id)]));
        pages_dict.set("Count", 1i64);
        pdf.objects.insert(pages_id, Object::Dictionary(pages_dict));
        let mut catalog = Dictionary::new();
        catalog.set("Type", Object::name("Catalog"));
        catalog.set("Pages", Object::Reference(pages_id));
        let catalog_id = pdf.add_object(catalog);
        pdf.trailer.set("Root", Object::Reference(catalog_id));
        pdf.save()
    };

    let opts = CompressOptions {
        images: ImagePolicy::Lossless,
        fonts: FontPolicy {
            dedupe: false,
            subset: true,
        },
    };
    let at_cap = make_doc(false);
    let res = compress_with(&at_cap, &opts).unwrap();
    assert_eq!(
        res.fonts.kept,
        FONT_TOTAL_BYTES_MAX / FONT_PROGRAM_BYTES_MAX
    );

    let over_cap = make_doc(true);
    assert!(matches!(
        compress_with(&over_cap, &opts),
        Err(OpsError::Limit(_))
    ));
}

fn add_simple_truetype_font(
    pdf: &mut Document<'static>,
    ttf: &[u8],
    base_name: &str,
    flags: i64,
    encoding: Object<'static>,
) -> ObjectId {
    let mut ff_dict = Dictionary::new();
    ff_dict.set("Length1", ttf.len() as i64);
    let ff_id = pdf.add_object(Stream::new(ff_dict, ttf.to_vec()));

    let mut desc = Dictionary::new();
    desc.set("Type", Object::name("FontDescriptor"));
    desc.set("FontName", Object::name(base_name));
    desc.set("Flags", flags);
    desc.set(
        "FontBBox",
        Object::Array(vec![0.into(), (-200).into(), 600.into(), 800.into()]),
    );
    desc.set("ItalicAngle", 0i64);
    desc.set("Ascent", 800i64);
    desc.set("Descent", -200i64);
    desc.set("CapHeight", 700i64);
    desc.set("StemV", 80i64);
    desc.set("FontFile2", Object::Reference(ff_id));
    let desc_id = pdf.add_object(desc);

    let widths: Vec<Object<'static>> = (65..=122).map(|_| Object::Integer(500)).collect();
    let mut font = Dictionary::new();
    font.set("Type", Object::name("Font"));
    font.set("Subtype", Object::name("TrueType"));
    font.set("BaseFont", Object::name(base_name));
    font.set("FirstChar", 65i64);
    font.set("LastChar", 122i64);
    font.set("Widths", Object::Array(widths));
    font.set("FontDescriptor", Object::Reference(desc_id));
    font.set("Encoding", encoding);
    pdf.add_object(font)
}

#[test]
fn simple_winansi_truetype_subsets_and_preserves_text_and_pixels() {
    let ttf = sixty_glyph_ttf();
    let mut pdf = Document::new();
    let font_id = add_simple_truetype_font(
        &mut pdf,
        &ttf,
        "SixtySans-Simple",
        32, // Nonsymbolic (bit 6)
        Object::name("WinAnsiEncoding"),
    );
    let content = b"BT /F1 12 Tf 72 700 Td (AB) Tj ET".to_vec();
    let input = build_pdf_with_pages(vec![(vec![("F1", font_id)], content)], pdf, None);

    let out = compress_with(
        &input,
        &CompressOptions {
            images: ImagePolicy::Lossless,
            fonts: FontPolicy {
                dedupe: false,
                subset: true,
            },
        },
    )
    .unwrap();
    assert_eq!(out.fonts.subset, 1);
    assert_eq!(out.fonts.kept, 0);
    assert!(out.bytes.len() < input.len());

    let before_doc = Document::load(&input).unwrap();
    let after_doc = Document::load(&out.bytes).unwrap();
    assert_eq!(
        pdfc_text::extract_text(&before_doc, 1).unwrap(),
        pdfc_text::extract_text(&after_doc, 1).unwrap()
    );
    assert_eq!(render_pixels(&before_doc, 1), render_pixels(&after_doc, 1));
}

#[test]
fn simple_symbolic_truetype_is_kept() {
    let ttf = sixty_glyph_ttf();
    let mut pdf = Document::new();
    let font_id = add_simple_truetype_font(
        &mut pdf,
        &ttf,
        "SixtySans-Symbolic",
        4, // Symbolic (bit 3)
        Object::name("WinAnsiEncoding"),
    );
    let content = b"BT /F1 12 Tf 72 700 Td (AB) Tj ET".to_vec();
    let input = build_pdf_with_pages(vec![(vec![("F1", font_id)], content)], pdf, None);

    let out = compress_with(
        &input,
        &CompressOptions {
            images: ImagePolicy::Lossless,
            fonts: FontPolicy {
                dedupe: false,
                subset: true,
            },
        },
    )
    .unwrap();
    assert_eq!(out.fonts.subset, 0);
    assert_eq!(out.fonts.kept, 1);

    let after_doc = Document::load(&out.bytes).unwrap();
    let ff2_stream = after_doc
        .objects
        .values()
        .find_map(|o| {
            let d = o.as_dict().ok()?;
            if !d.has_type(b"FontDescriptor") {
                return None;
            }
            let id = d.get(b"FontFile2").ok()?.as_reference().ok()?;
            after_doc.objects.get(&id)?.as_stream().ok()
        })
        .unwrap();
    let decoded = doc::decode_strict(ff2_stream, FONT_PROGRAM_BYTES_MAX).unwrap();
    assert_eq!(decoded, ttf);
}

#[test]
fn simple_non_agl_differences_is_kept() {
    let ttf = sixty_glyph_ttf();
    let mut pdf = Document::new();
    let mut enc = Dictionary::new();
    enc.set("Type", Object::name("Encoding"));
    enc.set("BaseEncoding", Object::name("WinAnsiEncoding"));
    enc.set(
        "Differences",
        Object::Array(vec![65.into(), Object::name("g123")]),
    );
    let font_id = add_simple_truetype_font(
        &mut pdf,
        &ttf,
        "SixtySans-NonAgl",
        32,
        Object::Dictionary(enc),
    );
    let content = b"BT /F1 12 Tf 72 700 Td (AB) Tj ET".to_vec();
    let input = build_pdf_with_pages(vec![(vec![("F1", font_id)], content)], pdf, None);

    let out = compress_with(
        &input,
        &CompressOptions {
            images: ImagePolicy::Lossless,
            fonts: FontPolicy {
                dedupe: false,
                subset: true,
            },
        },
    )
    .unwrap();
    assert_eq!(out.fonts.subset, 0);
    assert_eq!(out.fonts.kept, 1);
}
