use std::{
    hint::black_box,
    path::{Path, PathBuf},
};

use harfrust::{Buffer, Direction, Script, ShapeOptions, ShaperFont};
#[cfg(feature = "industry-refs")]
use pdfc_bench::harfbuzz::{self, Direction as HbDirection, ShapedBuffer as HbBuffer};
use pdfc_font::{Font, Limits};
use pdfc_shape::{ComplexScript, Direction as PdfcDirection};

pub(super) fn run(h: &mut Option<pdfc_bench::harness::Harness>) {
    let root = std::env::var_os("PDFC_BENCH_FONT_DIR");
    let dejavu_path = root
        .as_ref()
        .map_or_else(|| PathBuf::from("/usr/share/fonts"), PathBuf::from)
        .join("truetype/dejavu/DejaVuSans.ttf");
    if root.is_none() && !dejavu_path.exists() {
        eprintln!(
            "skipping DejaVu shape rows, missing {}",
            dejavu_path.display()
        );
    } else {
        let data = std::fs::read(&dejavu_path).expect("read truetype/dejavu/DejaVuSans.ttf");
        let font = Font::parse(&data, Limits::default()).expect("DejaVu Sans");
        #[cfg(feature = "industry-refs")]
        let hb_face = harfbuzz::Face::from_bytes(data.clone(), 0).expect("DejaVu Sans");
        let hr_font = harfrust::Font::new(data.clone(), 0).expect("DejaVu Sans");
        let shaper = ShaperFont::new(&hr_font);

        for (name, text, direction, sc, hb_sc) in [
            (
                "shape/latin",
                "AV fi To WA office",
                Direction::LeftToRight,
                Script::LATIN,
                b"Latn",
            ),
            (
                "shape/arabic",
                "بتب",
                Direction::RightToLeft,
                Script::ARABIC,
                b"Arab",
            ),
        ] {
            #[cfg(not(feature = "industry-refs"))]
            let _ = hb_sc;
            let rtl = direction == Direction::RightToLeft;
            let ours = || {
                let input = black_box(text);
                if rtl {
                    pdfc_shape::shape_arabic(&font, input)
                } else {
                    pdfc_shape::shape(&font, input, &[])
                }
                .expect("supported shaping fixture")
            };
            #[cfg(feature = "industry-refs")]
            let hb_ref = || {
                let hb_dir = if rtl {
                    HbDirection::Rtl
                } else {
                    HbDirection::Ltr
                };
                hb_face.shape(
                    black_box(text),
                    Some(hb_dir),
                    Some(harfbuzz::script_tag(hb_sc)),
                    &[],
                )
            };
            let hr_ctx = || shape_hr(&shaper, text, direction, sc);
            let out = ours();
            #[cfg(feature = "industry-refs")]
            assert_parity_hb(text, rtl, &out, &hb_ref());
            assert_parity(text, rtl, &out, &hr_ctx());
            if let Some(h) = h {
                let mut g = h.group(name);
                g.ours("pdfc-shape", ours);
                #[cfg(feature = "industry-refs")]
                g.reference("harfbuzz", hb_ref);
                g.context("harfrust", hr_ctx);
            }
        }

        // Stacked Latin combining marks and Arabic diacritics + join controls.
        for (name, text, cs, direction, sc, hb_sc) in [
            (
                "shape/marks-latin",
                "x\u{301}\u{323} e\u{301}\u{323} a\u{300}\u{302} o\u{308}\u{323}",
                ComplexScript::Default,
                Direction::LeftToRight,
                Script::LATIN,
                b"Latn",
            ),
            (
                "shape/marks-arabic",
                "سَلَام ب\u{651}\u{650}ي پچژ ب‌ب ب‍ب",
                ComplexScript::Arabic,
                Direction::RightToLeft,
                Script::ARABIC,
                b"Arab",
            ),
        ] {
            #[cfg(not(feature = "industry-refs"))]
            let _ = hb_sc;
            let rtl = direction == Direction::RightToLeft;
            let ours = || {
                pdfc_shape::shape_complex(&font, black_box(text), cs, &[])
                    .expect("supported mark shaping fixture")
            };
            #[cfg(feature = "industry-refs")]
            let hb_ref = || {
                let hb_dir = if rtl {
                    HbDirection::Rtl
                } else {
                    HbDirection::Ltr
                };
                hb_face.shape(
                    black_box(text),
                    Some(hb_dir),
                    Some(harfbuzz::script_tag(hb_sc)),
                    &[],
                )
            };
            let hr_ctx = || shape_hr(&shaper, text, direction, sc);
            let out = ours();
            #[cfg(feature = "industry-refs")]
            assert_parity_complex_hb(text, 0, rtl, &out, &hb_ref());
            assert_parity_complex(text, 0, rtl, &out, &hr_ctx());
            if let Some(h) = h {
                let mut g = h.group(name);
                g.ours("pdfc-shape", ours);
                #[cfg(feature = "industry-refs")]
                g.reference("harfbuzz", hb_ref);
                g.context("harfrust", hr_ctx);
            }
        }

        // Mixed bidi paragraph: pdfc-shape segments and shapes; harfbuzz/harfrust shape the
        // pre-segmented visual runs (neither has a bidi algorithm).
        let bidi_text = "A אב12גד B";
        let visual_runs: [(&str, Direction, Script, &[u8; 4]); 5] = [
            ("A ", Direction::LeftToRight, Script::LATIN, b"Latn"),
            ("גד", Direction::RightToLeft, Script::HEBREW, b"Hebr"),
            ("12", Direction::LeftToRight, Script::COMMON, b"Zyyy"),
            ("אב", Direction::RightToLeft, Script::HEBREW, b"Hebr"),
            (" B", Direction::LeftToRight, Script::LATIN, b"Latn"),
        ];
        let ours_bidi = || {
            pdfc_shape::shape_bidi(&font, black_box(bidi_text), PdfcDirection::Auto, &[])
                .expect("bidi shaping")
        };
        #[cfg(feature = "industry-refs")]
        let hb_bidi = || {
            visual_runs
                .iter()
                .map(|&(slice, dir, _, sc)| {
                    let hb_dir = if dir == Direction::RightToLeft {
                        HbDirection::Rtl
                    } else {
                        HbDirection::Ltr
                    };
                    hb_face.shape(
                        black_box(slice),
                        Some(hb_dir),
                        Some(harfbuzz::script_tag(sc)),
                        &[],
                    )
                })
                .collect::<Vec<_>>()
        };
        let hr_bidi = || {
            visual_runs
                .iter()
                .map(|&(slice, dir, sc, _)| shape_hr(&shaper, slice, dir, sc))
                .collect::<Vec<_>>()
        };
        let our_runs = ours_bidi();
        #[cfg(feature = "industry-refs")]
        {
            let hb_runs = hb_bidi();
            assert_eq!(our_runs.len(), hb_runs.len(), "bidi run count (harfbuzz)");
            for (our_run, (hb_buf, &(slice, dir, _, _))) in
                our_runs.iter().zip(hb_runs.iter().zip(&visual_runs))
            {
                assert_parity_complex_hb(
                    slice,
                    our_run.range.start,
                    dir == Direction::RightToLeft,
                    &our_run.run,
                    hb_buf,
                );
            }
        }
        let hr_runs = hr_bidi();
        assert_eq!(our_runs.len(), hr_runs.len(), "bidi run count (harfrust)");
        for (our_run, (hr_buf, &(slice, dir, _, _))) in
            our_runs.iter().zip(hr_runs.iter().zip(&visual_runs))
        {
            assert_eq!(
                &bidi_text[our_run.range.clone()],
                slice,
                "bidi visual order"
            );
            assert_parity_complex(
                slice,
                our_run.range.start,
                dir == Direction::RightToLeft,
                &our_run.run,
                hr_buf,
            );
        }
        if let Some(h) = h {
            let mut g = h.group("shape/bidi");
            g.ours("pdfc-shape", ours_bidi);
            #[cfg(feature = "industry-refs")]
            g.reference("harfbuzz", hb_bidi);
            g.context("harfrust", hr_bidi);
        }
    }

    // Indic shaping using macOS system fonts (skipped gracefully if not installed).
    for (name, path, cs, sc, hb_sc, text) in [
        (
            "shape/devanagari",
            "/System/Library/Fonts/Kohinoor.ttc",
            ComplexScript::Devanagari,
            Script::DEVANAGARI,
            b"Deva",
            "नमस्ते हिन्दी र्कि क्\u{200C}ष",
        ),
        (
            "shape/bengali",
            "/System/Library/Fonts/KohinoorBangla.ttc",
            ComplexScript::Bengali,
            Script::BENGALI,
            b"Beng",
            "কি কে ক্ষি কো কৌ র্ক র্কি কেকে",
        ),
        (
            "shape/gujarati",
            "/System/Library/Fonts/KohinoorGujarati.ttc",
            ComplexScript::Gujarati,
            Script::GUJARATI,
            b"Gujr",
            "કિ ક્ષિ ર્ક",
        ),
        (
            "shape/gurmukhi",
            "/System/Library/Fonts/Supplemental/Gurmukhi Sangam MN.ttc",
            ComplexScript::Gurmukhi,
            Script::GURMUKHI,
            b"Guru",
            "ਕਿ ਸਿ",
        ),
    ] {
        #[cfg(not(feature = "industry-refs"))]
        let _ = hb_sc;
        if !Path::new(path).exists() {
            eprintln!("skipping {name}, missing {path}");
            continue;
        }
        let data = std::fs::read(path).expect("read Indic system font");
        let font = Font::parse(&data, Limits::DEFAULT).expect("Indic font");
        #[cfg(feature = "industry-refs")]
        let hb_face = harfbuzz::Face::from_bytes(data.clone(), 0).expect("Indic font");
        let hr_font = harfrust::Font::new(data.clone(), 0).expect("Indic font");
        let shaper = ShaperFont::new(&hr_font);
        let ours = || {
            pdfc_shape::shape_complex(&font, black_box(text), cs, &[])
                .expect("supported Indic fixture")
        };
        #[cfg(feature = "industry-refs")]
        let hb_ref = || {
            hb_face.shape(
                black_box(text),
                Some(HbDirection::Ltr),
                Some(harfbuzz::script_tag(hb_sc)),
                &[],
            )
        };
        let hr_ctx = || shape_hr(&shaper, text, Direction::LeftToRight, sc);
        let out = ours();
        #[cfg(feature = "industry-refs")]
        assert_parity_complex_hb(text, 0, false, &out, &hb_ref());
        assert_parity_complex(text, 0, false, &out, &hr_ctx());
        if let Some(h) = h {
            let mut g = h.group(name);
            g.ours("pdfc-shape", ours);
            #[cfg(feature = "industry-refs")]
            g.reference("harfbuzz", hb_ref);
            g.context("harfrust", hr_ctx);
        }
    }
}

#[cfg(feature = "industry-refs")]
fn assert_parity_hb(text: &str, rtl: bool, run: &pdfc_shape::Run, reference: &HbBuffer) {
    let infos = &reference.infos;
    let positions = &reference.positions;
    assert_eq!(run.glyphs.len(), infos.len(), "{text} (harfbuzz)");
    let width: i64 = positions.iter().map(|p| i64::from(p.x_advance)).sum();
    assert_eq!(run.advance, width, "{text} (harfbuzz)");

    let mut pen = if rtl { -width } else { 0 };
    let mut previous = text.len();
    for (i, (info, pos)) in infos.iter().zip(positions).enumerate() {
        let index = if rtl { infos.len() - 1 - i } else { i };
        let glyph = &run.glyphs[index];
        let start = info.cluster as usize;
        let end = if rtl {
            previous
        } else {
            infos
                .get(i + 1)
                .map_or(text.len(), |next| next.cluster as usize)
        };
        assert_eq!(u32::from(glyph.glyph.0), info.glyph_id, "{text} (harfbuzz)");
        assert_eq!(glyph.cluster, start..end, "{text} (harfbuzz)");
        assert_eq!(glyph.x_advance, pos.x_advance, "{text} (harfbuzz)");
        assert_eq!(pos.y_advance, 0, "{text} (harfbuzz)");
        assert_eq!(
            (glyph.x_offset, glyph.y_offset),
            (pos.x_offset, pos.y_offset),
            "{text} (harfbuzz)"
        );
        assert_eq!(glyph.x, pen + i64::from(pos.x_offset), "{text} (harfbuzz)");
        assert_eq!(glyph.y, i64::from(pos.y_offset), "{text} (harfbuzz)");
        previous = start;
        pen += i64::from(pos.x_advance);
    }
}

#[cfg(feature = "industry-refs")]
fn assert_parity_complex_hb(
    text: &str,
    base_offset: usize,
    rtl: bool,
    run: &pdfc_shape::Run,
    reference: &HbBuffer,
) {
    let infos = &reference.infos;
    let positions = &reference.positions;
    assert_eq!(run.glyphs.len(), infos.len(), "{text} (harfbuzz)");
    let width: i64 = positions.iter().map(|p| i64::from(p.x_advance)).sum();
    assert_eq!(run.advance, width, "{text} (harfbuzz)");

    let mut pen = if rtl { -width } else { 0 };
    for (i, (info, pos)) in infos.iter().zip(positions).enumerate() {
        let index = if rtl { infos.len() - 1 - i } else { i };
        let glyph = &run.glyphs[index];
        assert_eq!(
            u32::from(glyph.glyph.0),
            info.glyph_id,
            "{text} glyph {i} (harfbuzz)"
        );
        assert_eq!(
            glyph.cluster.start - base_offset,
            info.cluster as usize,
            "{text} cluster {i} (harfbuzz)"
        );
        assert_eq!(
            glyph.x_advance, pos.x_advance,
            "{text} x_advance {i} (harfbuzz)"
        );
        assert_eq!(pos.y_advance, 0, "{text} y_advance {i} (harfbuzz)");
        assert_eq!(
            (glyph.x_offset, glyph.y_offset),
            (pos.x_offset, pos.y_offset),
            "{text} offset {i} (harfbuzz)"
        );
        assert_eq!(
            glyph.x,
            pen + i64::from(pos.x_offset),
            "{text} x {i} (harfbuzz)"
        );
        assert_eq!(glyph.y, i64::from(pos.y_offset), "{text} y {i} (harfbuzz)");
        pen += i64::from(pos.x_advance);
    }
}

fn shape_hr(shaper: &ShaperFont<'_, '_>, text: &str, direction: Direction, sc: Script) -> Buffer {
    let mut buffer = Buffer::new();
    buffer.push_str(black_box(text));
    buffer.set_direction(direction);
    buffer.set_script(Some(sc));
    harfrust::shape(shaper, &mut buffer, ShapeOptions::default()).expect("harfrust shape");
    buffer
}

fn assert_parity(text: &str, rtl: bool, run: &pdfc_shape::Run, reference: &Buffer) {
    let infos = reference.glyph_infos();
    let positions = reference.glyph_positions();
    assert_eq!(run.glyphs.len(), infos.len(), "{text}");
    let width: i64 = positions.iter().map(|p| i64::from(p.x_advance)).sum();
    assert_eq!(run.advance, width, "{text}");

    // HarfRust emits visual order. pdfc keeps source order and anchors RTL at the right edge.
    let mut pen = if rtl { -width } else { 0 };
    let mut previous = text.len();
    for (i, (info, pos)) in infos.iter().zip(positions).enumerate() {
        let index = if rtl { infos.len() - 1 - i } else { i };
        let glyph = &run.glyphs[index];
        let start = info.cluster as usize;
        let end = if rtl {
            previous
        } else {
            infos
                .get(i + 1)
                .map_or(text.len(), |next| next.cluster as usize)
        };
        assert_eq!(u32::from(glyph.glyph.0), info.glyph_id, "{text}");
        assert_eq!(glyph.cluster, start..end, "{text}");
        assert_eq!(glyph.x_advance, pos.x_advance, "{text}");
        assert_eq!(pos.y_advance, 0, "{text}");
        assert_eq!(
            (glyph.x_offset, glyph.y_offset),
            (pos.x_offset, pos.y_offset),
            "{text}"
        );
        assert_eq!(glyph.x, pen + i64::from(pos.x_offset), "{text}");
        assert_eq!(glyph.y, i64::from(pos.y_offset), "{text}");
        previous = start;
        pen += i64::from(pos.x_advance);
    }
}

fn assert_parity_complex(
    text: &str,
    base_offset: usize,
    rtl: bool,
    run: &pdfc_shape::Run,
    reference: &Buffer,
) {
    let infos = reference.glyph_infos();
    let positions = reference.glyph_positions();
    assert_eq!(run.glyphs.len(), infos.len(), "{text}");
    let width: i64 = positions.iter().map(|p| i64::from(p.x_advance)).sum();
    assert_eq!(run.advance, width, "{text}");

    let mut pen = if rtl { -width } else { 0 };
    for (i, (info, pos)) in infos.iter().zip(positions).enumerate() {
        let index = if rtl { infos.len() - 1 - i } else { i };
        let glyph = &run.glyphs[index];
        assert_eq!(u32::from(glyph.glyph.0), info.glyph_id, "{text} glyph {i}");
        assert_eq!(
            glyph.cluster.start - base_offset,
            info.cluster as usize,
            "{text} cluster {i}"
        );
        assert_eq!(glyph.x_advance, pos.x_advance, "{text} x_advance {i}");
        assert_eq!(pos.y_advance, 0, "{text} y_advance {i}");
        assert_eq!(
            (glyph.x_offset, glyph.y_offset),
            (pos.x_offset, pos.y_offset),
            "{text} offset {i}"
        );
        assert_eq!(glyph.x, pen + i64::from(pos.x_offset), "{text} x {i}");
        assert_eq!(glyph.y, i64::from(pos.y_offset), "{text} y {i}");
        pen += i64::from(pos.x_advance);
    }
}
