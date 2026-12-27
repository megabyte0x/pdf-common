//! Subsetting synthetic fonts: glyph closure, renumbering, reparsing the
//! output, cmap and `ToUnicode` data, CFF name-keyed and CID-keyed output.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::gid;
use pdfc_font::{
    Font, FontError, GlyphId, Limits, OutlineBuilder, OutlineFormat, Segment, Subset, SubsetFormat,
    SubsetOptions,
};

fn outline(font: &Font<'_>, g: u16) -> Vec<Segment> {
    let mut b = OutlineBuilder::default();
    font.outline(GlyphId(g), &mut b).unwrap();
    b.segments
}

fn ids(glyphs: &[u16]) -> Vec<GlyphId> {
    glyphs.iter().copied().map(GlyphId).collect()
}

/// Every kept glyph draws, advances and maps characters as before.
fn check_same(source: &Font<'_>, subset: &Subset) {
    let font = Font::parse(&subset.data, Limits::default()).unwrap();
    assert_eq!(usize::from(font.num_glyphs()), subset.num_glyphs());
    for (new, old) in subset.old_glyphs.iter().enumerate() {
        let new = new as u16;
        match old {
            Some(old) => {
                assert_eq!(subset.new_glyph(*old), Some(GlyphId(new)));
                assert_eq!(outline(&font, new), outline(source, old.0), "glyph {old:?}");
                assert_eq!(font.advance_width(GlyphId(new)), source.advance_width(*old));
            }
            None => assert_eq!(outline(&font, new), Vec::<Segment>::new()),
        }
    }
    source.for_each_char(|c, g| {
        assert_eq!(font.glyph_for_char(c), subset.new_glyph(g), "{c:?}");
    });
    for &(g, c) in &subset.to_unicode {
        assert_eq!(font.glyph_for_char(c), Some(g));
    }
}

#[test]
fn truetype_subset_renumbers_and_closes_composites() {
    let data = common::sample_truetype().build();
    let source = Font::parse(&data, Limits::default()).unwrap();
    let s = source
        .subset(&ids(&[gid::AO, gid::V]), &SubsetOptions::default())
        .unwrap();
    assert_eq!(s.format, SubsetFormat::TrueType);
    // .notdef, A and O (components of AO), V, AO; in source order.
    assert_eq!(
        s.old_glyphs,
        ids(&[0, gid::A, gid::V, gid::O, gid::AO])
            .into_iter()
            .map(Some)
            .collect::<Vec<_>>()
    );
    assert_eq!(s.new_glyph(GlyphId(gid::F)), None);
    assert_eq!(
        s.to_unicode,
        [
            (GlyphId(1), 'A'),
            (GlyphId(2), 'V'),
            (GlyphId(3), 'O'),
            (GlyphId(4), '\u{C5}')
        ]
    );
    check_same(&source, &s);
    let font = Font::parse(&s.data, Limits::default()).unwrap();
    assert_eq!(font.outline_format(), OutlineFormat::TrueType);
    assert_eq!(font.family_name().as_deref(), Some("Synthetic Sans"));
    // The composite now names the renumbered components.
    assert_eq!(outline(&font, 4).len(), 5 + 6);
}

#[test]
fn truetype_subset_can_keep_glyph_ids() {
    let data = common::sample_truetype().build();
    let source = Font::parse(&data, Limits::default()).unwrap();
    let options = SubsetOptions {
        keep_glyph_ids: true,
        ..SubsetOptions::default()
    };
    let s = source.subset(&ids(&[gid::H, gid::A]), &options).unwrap();
    assert_eq!(s.num_glyphs(), usize::from(gid::H) + 1);
    assert_eq!(s.old_glyphs[usize::from(gid::V)], None);
    assert_eq!(s.new_glyph(GlyphId(gid::H)), Some(GlyphId(gid::H)));
    check_same(&source, &s);
    assert!(s.data.len() < data.len());
}

#[test]
fn cff_subsets_reparse_with_the_same_outlines() {
    let data = common::sample_cff();
    let source = Font::parse(&data, Limits::default()).unwrap();
    for (keep, cid) in [(false, false), (true, false), (false, true), (true, true)] {
        let options = SubsetOptions {
            keep_glyph_ids: keep,
            cff_to_cid: cid,
            cff_in_opentype: true,
        };
        let s = source
            .subset(&ids(&[gid::V, gid::O, gid::FI]), &options)
            .unwrap();
        assert_eq!(s.format, SubsetFormat::OpenTypeCff);
        assert_eq!(s.cid_keyed, cid);
        check_same(&source, &s);
        let font = Font::parse(&s.data, Limits::default()).unwrap();
        assert_eq!(font.outline_format(), OutlineFormat::Cff);
        if !cid {
            let fi = s.new_glyph(GlyphId(gid::FI)).unwrap();
            assert_eq!(font.glyph_name(fi).as_deref(), Some("fi"));
        }
        // The bare table is the wrapped font's CFF table.
        let bare = source
            .subset(
                &ids(&[gid::V, gid::O, gid::FI]),
                &SubsetOptions {
                    cff_in_opentype: false,
                    ..options
                },
            )
            .unwrap();
        assert_eq!(bare.format, SubsetFormat::Cff);
        assert_eq!(
            font.table(pdfc_font::Tag::new(b"CFF ")).unwrap(),
            &bare.data[..]
        );
    }
}

#[test]
fn cff_subset_follows_seac_accents() {
    let data = common::sample_cff_seac();
    let source = Font::parse(&data, Limits::default()).unwrap();
    let accented = outline(&source, gid::AO);
    // Base A, then the ring glyph moved by (50, 710).
    assert_eq!(accented.len(), 4 + 5);
    assert_eq!(accented[4], Segment::MoveTo(60.0, 710.0));
    let options = SubsetOptions {
        cff_in_opentype: true,
        ..SubsetOptions::default()
    };
    let s = source.subset(&ids(&[gid::AO]), &options).unwrap();
    assert_eq!(
        s.old_glyphs,
        [
            Some(GlyphId(0)),
            Some(GlyphId(gid::A)),
            Some(GlyphId(gid::AO)),
            Some(GlyphId(10))
        ]
    );
    check_same(&source, &s);
}

#[test]
fn subset_rejects_bad_glyphs() {
    let data = common::sample_truetype().build();
    let source = Font::parse(&data, Limits::default()).unwrap();
    assert_eq!(
        source
            .subset(&ids(&[500]), &SubsetOptions::default())
            .unwrap_err(),
        FontError::GlyphOutOfRange(500)
    );
    // Only .notdef.
    let s = source.subset(&[], &SubsetOptions::default()).unwrap();
    assert_eq!(s.num_glyphs(), 1);
    check_same(&source, &s);
}

#[test]
fn subsets_of_woff2_input_match() {
    let sfnt = common::sample_truetype().build();
    let woff2 = common::woff2(&sfnt);
    let a = Font::parse(&sfnt, Limits::default()).unwrap();
    let b = Font::parse(&woff2, Limits::default()).unwrap();
    let glyphs = ids(&[gid::A, gid::FI]);
    let sa = a.subset(&glyphs, &SubsetOptions::default()).unwrap();
    let sb = b.subset(&glyphs, &SubsetOptions::default()).unwrap();
    assert_eq!(sa.data, sb.data);
}

fn variable_face(broken: bool) -> Vec<u8> {
    let mut tables = common::tables_of(&common::sample_cff());
    tables.retain(|(tag, _)| tag != b"CFF ");
    // Top DICT points to FDArray, variation store and CharStrings.
    let mut data = vec![2, 0, 5, 0, 7, 155, 12, 36, 162, 24, 194, 17, 0, 0, 0, 0];
    data.extend([0, 0, 0, 1, 1, 1, 1]);
    data.extend([
        0, 30, 0, 1, 0, 0, 0, 20, 0, 1, 0, 0, 0, 12, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 1, 0, 0,
        0x40, 0, 0x40, 0,
    ]);
    let mut codes = vec![vec![]; 11];
    codes[2] = vec![
        139,
        15,
        149,
        144,
        if broken { 142 } else { 140 },
        16,
        139,
        21,
        189,
        239,
        5,
        139,
        149,
        149,
        139,
        149,
        129,
        8,
    ];
    data.extend([0, 0]);
    data.extend(common::index(&codes));
    tables.push((*b"CFF2", data));
    common::sfnt(u32::from_be_bytes(*b"OTTO"), &tables)
}

#[test]
fn cff2_default_blend_and_native_roundtrip() {
    let bytes = variable_face(false);
    let source = Font::parse(&bytes, Limits::DEFAULT).unwrap();
    assert_eq!(outline(&source, 2)[0], Segment::MoveTo(10., 0.));
    for keep_glyph_ids in [false, true] {
        let opts = SubsetOptions {
            keep_glyph_ids,
            cff_in_opentype: true,
            ..SubsetOptions::default()
        };
        let frozen = source.subset_static(&ids(&[2]), &opts).unwrap();
        assert!(frozen.cid_keyed);
        check_same(&source, &frozen);
        let native = source.subset_cff2(&ids(&[2]), &opts).unwrap();
        assert_eq!(
            Font::parse(&native.data, Limits::DEFAULT)
                .unwrap()
                .outline_format(),
            OutlineFormat::Cff2
        );
        check_same(&source, &native);
    }
    let bad = variable_face(true);
    let bad = Font::parse(&bad, Limits::DEFAULT).unwrap();
    assert!(
        bad.subset_static(&ids(&[2]), &SubsetOptions::default())
            .is_err()
    );
    assert!(
        bad.subset_cff2(&ids(&[2]), &SubsetOptions::default())
            .is_err()
    );
}

#[test]
#[ignore = "requires macOS SFIndia and HarfBuzz tools"]
fn cff2_harfbuzz_render() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::path::Path::new("/System/Library/Fonts/SFIndia.ttc");
    let bytes = std::fs::read(path)?;
    let source = Font::parse(&bytes, Limits::DEFAULT)?;
    let id = source.glyph_for_char('ব').ok_or("missing glyph")?;
    let options = SubsetOptions {
        cff_in_opentype: true,
        ..SubsetOptions::default()
    };
    let render =
        |face: &std::path::Path, weight: &str| -> Result<Vec<u8>, Box<dyn std::error::Error>> {
            let out = std::process::Command::new("hb-view")
                .arg(face)
                .args([
                    "বব",
                    "--shapers=fallback",
                    "--font-size=124",
                    "--output-format=png",
                    "--output-file=-",
                    weight,
                ])
                .output()?;
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(out.stdout.starts_with(b"\x89PNG"));
            Ok(out.stdout)
        };
    let tmp = std::env::temp_dir().join(format!("pdfc-cff2-{}.otf", std::process::id()));
    for native in [false, true] {
        let subset = if native {
            source.subset_cff2(&[id], &options)?
        } else {
            source.subset_static(&[id], &options)?
        };
        check_same(&source, &subset);
        std::fs::write(&tmp, &subset.data)?;
        for weight in ["--variations=", "--variations=wght=700"] {
            let expected = render(path, weight)?;
            let actual = render(&tmp, weight)?;
            assert!(
                expected == actual,
                "native={native} weight={weight} {} vs {}",
                expected.len(),
                actual.len()
            );
            if !native {
                break;
            }
        }
        std::fs::remove_file(&tmp)?;
    }
    Ok(())
}

#[test]
fn native_fdselect_range_sentinels() {
    for selector in [
        vec![0; 12],
        vec![3, 0, 1, 0, 0, 0, 0, 11],
        vec![4, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 11],
    ] {
        let mut tables = common::tables_of(&variable_face(false));
        let (_, data) = tables.iter_mut().find(|(tag, _)| tag == b"CFF2").unwrap();
        let offset = data.len() + 5;
        let mut header = vec![
            2,
            0,
            5,
            0,
            12,
            160,
            12,
            36,
            167,
            24,
            199,
            17,
            28,
            0,
            offset as u8,
            12,
            37,
        ];
        header.extend_from_slice(&data[12..]);
        header.extend(selector);
        *data = header;
        let bytes = common::sfnt(u32::from_be_bytes(*b"OTTO"), &tables);
        let source = Font::parse(&bytes, Limits::DEFAULT).unwrap();
        let subset = source
            .subset_cff2(&ids(&[2]), &SubsetOptions::default())
            .unwrap();
        check_same(&source, &subset);
    }
}

#[test]
fn cff2_remap_fds_rejects_out_of_range_emptied_fd_and_overlap() {
    // 1. Out-of-range FD index on an emptied glyph (gid 1) when keep_glyph_ids = true.
    {
        let mut tables = common::tables_of(&variable_face(false));
        let (_, data) = tables.iter_mut().find(|(tag, _)| tag == b"CFF2").unwrap();
        let offset = data.len() + 5;
        let mut header = vec![
            2,
            0,
            5,
            0,
            12,
            160,
            12,
            36,
            167,
            24,
            199,
            17,
            28,
            0,
            offset as u8,
            12,
            37,
        ];
        header.extend_from_slice(&data[12..]);
        // Format 0 FDSelect for 11 glyphs: gid 1 has FD index 1 (out of range; only FD 0 exists).
        let mut fd_sel = vec![0u8; 12];
        fd_sel[2] = 1; // gid 1 -> FD 1
        header.extend(fd_sel);
        *data = header;
        let bytes = common::sfnt(u32::from_be_bytes(*b"OTTO"), &tables);
        let source = Font::parse(&bytes, Limits::DEFAULT).unwrap();
        let opts = SubsetOptions {
            keep_glyph_ids: true,
            ..SubsetOptions::default()
        };
        assert!(source.subset_cff2(&ids(&[2]), &opts).is_err());
    }

    // 2. FDSelect offset pointing into the CFF2 header/Top DICT/FDArray (overlap).
    {
        let mut tables = common::tables_of(&variable_face(false));
        let (_, data) = tables.iter_mut().find(|(tag, _)| tag == b"CFF2").unwrap();
        // Put FDSelect offset at 1 (inside CFF2 header where byte 1 is 0 -> Format 0).
        let mut header = vec![
            2, 0, 5, 0, 12, 160, 12, 36, 167, 24, 199, 17, 28, 0, 1, 12, 37,
        ];
        header.extend_from_slice(&data[12..]);
        *data = header;
        let bytes = common::sfnt(u32::from_be_bytes(*b"OTTO"), &tables);
        let source = Font::parse(&bytes, Limits::DEFAULT).unwrap();
        assert!(
            source
                .subset_cff2(&ids(&[2]), &SubsetOptions::default())
                .is_err()
        );
    }
}

#[test]
fn hvar_rejects_null_item_and_preserves_valid_empty_slots() {
    use common::W;

    fn make_hvar(item_offset: u32, map_entry: Option<u32>) -> Vec<u8> {
        let mut h = W::default();
        // Header (20 bytes): version 1.0, storeOff=20, advMapOff, lsbMapOff=0, rsbMapOff=0.
        let store_off = 20u32;
        let store_len = 26u32; // 12-byte store header + 6-byte region list + 8-byte item data
        let map_off = if map_entry.is_some() {
            store_off + store_len
        } else {
            0
        };
        h.u32(0x0001_0000).u32(store_off).u32(map_off).u32(0).u32(0);
        assert_eq!(h.0.len(), store_off as usize);
        // ItemVariationStore at offset 20:
        // format=1, regionListOff=12, itemVariationDataCount=1, itemVariationDataOffsets[0]
        h.u16(1).u32(12).u16(1).u32(item_offset);
        // VariationRegionList at store+12 (6 bytes): axisCount=1, regionCount=0
        h.u16(1).u16(0).u16(0);
        // ItemVariationData at store+18 (8 bytes): itemCount=11, wordDeltaCount=0, regionIndexCount=0
        h.u16(11).u16(0).u16(0).u16(0);
        assert_eq!(h.0.len(), (store_off + store_len) as usize);
        if let Some(entry) = map_entry {
            // DeltaSetIndexMap format 0, entryFormat=0x3f (4 bytes, 16 inner bits), mapCount=1.
            h.bytes(&[0, 0x3f]).u16(1).u32(entry);
        }
        h.0
    }

    // 1. Valid HVAR with keep_glyph_ids = true must emit valid indices for emptied slots
    //    (not u32::MAX), so re-subsetting the emitted font succeeds.
    {
        let mut tables = common::tables_of(&variable_face(false));
        tables.push((*b"HVAR", make_hvar(18, None)));
        let bytes = common::sfnt(u32::from_be_bytes(*b"OTTO"), &tables);
        let source = Font::parse(&bytes, Limits::DEFAULT).unwrap();
        let opts = SubsetOptions {
            keep_glyph_ids: true,
            ..SubsetOptions::default()
        };
        let sub1 = source.subset_cff2(&ids(&[2]), &opts).unwrap();
        let reparsed = Font::parse(&sub1.data, Limits::DEFAULT).unwrap();
        assert!(reparsed.subset_cff2(&ids(&[2]), &opts).is_ok());
    }

    // 2. NULL ItemVariationData offset (item == 0) must be rejected.
    {
        let mut tables = common::tables_of(&variable_face(false));
        tables.push((*b"HVAR", make_hvar(0, None)));
        let bytes = common::sfnt(u32::from_be_bytes(*b"OTTO"), &tables);
        let source = Font::parse(&bytes, Limits::DEFAULT).unwrap();
        assert!(
            source
                .subset_cff2(&ids(&[2]), &SubsetOptions::default())
                .is_err()
        );
    }

    // 3. Untrusted 0xFFFF_FFFF delta index must be rejected (not bypassed).
    {
        let mut tables = common::tables_of(&variable_face(false));
        tables.push((*b"HVAR", make_hvar(18, Some(u32::MAX))));
        let bytes = common::sfnt(u32::from_be_bytes(*b"OTTO"), &tables);
        let source = Font::parse(&bytes, Limits::DEFAULT).unwrap();
        assert!(
            source
                .subset_cff2(&ids(&[2]), &SubsetOptions::default())
                .is_err()
        );
    }
}

#[test]
fn cff2_bare_and_limits() {
    let bytes = variable_face(false);
    let source = Font::parse(&bytes, Limits::DEFAULT).unwrap();
    let bare = source
        .subset_static(&ids(&[2]), &SubsetOptions::default())
        .unwrap();
    assert_eq!(bare.format, SubsetFormat::Cff);
    let program = pdfc_font::CffProgram::parse(bare.data, Limits::DEFAULT).unwrap();
    let mut path = OutlineBuilder::default();
    program
        .outline(program.glyph(Some(1), None).unwrap(), &mut path)
        .unwrap();
    assert_eq!(path.segments, outline(&source, 2));
    let limited = Font::parse(
        &bytes,
        Limits {
            max_charstring_ops: 1,
            ..Limits::DEFAULT
        },
    )
    .unwrap();
    assert!(matches!(
        limited.subset_static(&ids(&[2]), &SubsetOptions::default()),
        Err(FontError::LimitExceeded(_))
    ));
    assert!(matches!(
        source.subset_cff2(&ids(&[11]), &SubsetOptions::default()),
        Err(FontError::GlyphOutOfRange(11))
    ));
}

#[test]
fn cff2_empty_local_subrs_index_subsets_and_rejects_overlap() {
    let build = |fd_select_at: Option<u16>| -> Vec<u8> {
        let mut tables = common::tables_of(&common::sample_cff());
        tables.retain(|(tag, _)| tag != b"CFF ");

        let top_len: u16 = if fd_select_at.is_some() { 18 } else { 13 };
        let global_subrs_at = 5 + top_len;
        let fd_array_at = global_subrs_at + 4;
        // FDArray: 4 (count) + 1 (offSize) + 2 (offsets) + 5 (Font DICT) = 12 bytes
        let vstore_at = fd_array_at + 12;
        let private_at = vstore_at + 32;
        // Private DICT: 2 bytes (`[141, 19]` => Subrs offset 2), followed by 4-byte empty Subrs INDEX.
        let local_subrs_at = private_at + 2;
        let char_strings_at = if fd_select_at.is_some() {
            // Leave 12 bytes starting at `local_subrs_at` so Format 0 FDSelect (1 + 11 glyphs)
            // overlaps only the empty local Subrs INDEX and not CharStrings.
            local_subrs_at + 12
        } else {
            local_subrs_at + 4
        };

        let mut data = vec![2, 0, 5];
        data.extend_from_slice(&top_len.to_be_bytes());
        // Top DICT
        data.push(28);
        data.extend_from_slice(&fd_array_at.to_be_bytes());
        data.extend_from_slice(&[12, 36]); // FDArray
        data.push(28);
        data.extend_from_slice(&vstore_at.to_be_bytes());
        data.push(24); // vstore
        data.push(28);
        data.extend_from_slice(&char_strings_at.to_be_bytes());
        data.push(17); // CharStrings
        if let Some(fd_sel) = fd_select_at {
            data.push(28);
            data.extend_from_slice(&fd_sel.to_be_bytes());
            data.extend_from_slice(&[12, 37]); // FDSelect
        }
        assert_eq!(data.len(), usize::from(global_subrs_at));
        // Empty Global Subrs INDEX
        data.extend_from_slice(&[0, 0, 0, 0]);
        assert_eq!(data.len(), usize::from(fd_array_at));
        // FDArray INDEX with 1 Font DICT pointing to Private DICT (size=2, offset=private_at)
        data.extend_from_slice(&[0, 0, 0, 1, 1, 1, 6, 141, 28]);
        data.extend_from_slice(&private_at.to_be_bytes());
        data.push(18);
        assert_eq!(data.len(), usize::from(vstore_at));
        // VariationStore (32 bytes)
        data.extend_from_slice(&[
            0, 30, 0, 1, 0, 0, 0, 20, 0, 1, 0, 0, 0, 12, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 1, 0, 0,
            0x40, 0, 0x40, 0,
        ]);
        assert_eq!(data.len(), usize::from(private_at));
        // Private DICT: Subrs at relative offset 2
        data.extend_from_slice(&[141, 19]);
        assert_eq!(data.len(), usize::from(local_subrs_at));
        // Empty 4-byte local Subrs INDEX (plus optional zero padding for FDSelect Format 0)
        data.resize(usize::from(char_strings_at), 0);
        // CharStrings INDEX
        let mut codes = vec![vec![]; 11];
        codes[2] = vec![
            139, 15, 149, 144, 140, 16, 139, 21, 189, 239, 5, 139, 149, 149, 139, 149, 129, 8,
        ];
        data.extend_from_slice(&[0, 0]);
        data.extend_from_slice(&common::index(&codes));

        tables.push((*b"CFF2", data));
        common::sfnt(u32::from_be_bytes(*b"OTTO"), &tables)
    };

    // Valid CFF2 font with an empty local Subrs INDEX must subset and round-trip.
    let valid_bytes = build(None);
    let source = Font::parse(&valid_bytes, Limits::DEFAULT).unwrap();
    let subset = source
        .subset_cff2(&ids(&[2]), &SubsetOptions::default())
        .unwrap();
    check_same(&source, &subset);

    // FDSelect overlapping the empty 4-byte local Subrs INDEX header must be rejected.
    let overlap_bytes = build(Some(5 + 18 + 4 + 12 + 32 + 2));
    let overlap_source = Font::parse(&overlap_bytes, Limits::DEFAULT).unwrap();
    assert!(
        overlap_source
            .subset_cff2(&ids(&[2]), &SubsetOptions::default())
            .is_err()
    );
}

#[test]
fn cff2_vstore_parsing_stays_inside_declared_length() {
    let build = |declared_len: u8| {
        let mut tables = common::tables_of(&variable_face(false));
        let (_, data) = tables.iter_mut().find(|(tag, _)| tag == b"CFF2").unwrap();
        assert_eq!(data[23..25], [0, 30]);
        data[24] = declared_len;
        // FDArray 21, vstore 28, CharStrings 60, FDSelect 42 (= store start 30 + 12).
        let mut header = vec![
            2, 0, 5, 0, 12, 160, 12, 36, 167, 24, 199, 17, 28, 0, 42, 12, 37,
        ];
        header.extend_from_slice(&data[12..]);
        *data = header;
        common::sfnt(u32::from_be_bytes(*b"OTTO"), &tables)
    };

    // Honest length: FDSelect overlaps the store, and subsetting refuses to overwrite it.
    let honest_bytes = build(30);
    let honest = Font::parse(&honest_bytes, Limits::DEFAULT).unwrap();
    assert!(
        honest
            .subset_cff2(&ids(&[2]), &SubsetOptions::default())
            .is_err()
    );

    // Declared length 0 with the store bytes still present: before the fix this parsed,
    // vstore_range was only the 2-byte prefix, and subset_cff2 overwrote the variation
    // data with FDSelect. Now the store's reads stay inside zero bytes and fail.
    assert!(matches!(
        Font::parse(&build(0), Limits::DEFAULT),
        Err(FontError::Truncated)
    ));

    // A zero VariationStore offset (pointing at the CFF2 header) is rejected as invalid.
    let mut tables = common::tables_of(&variable_face(false));
    let (_, data) = tables.iter_mut().find(|(tag, _)| tag == b"CFF2").unwrap();
    assert_eq!(data[8], 162); // vstore operand 23
    data[8] = 139; // operand 0
    let zero = common::sfnt(u32::from_be_bytes(*b"OTTO"), &tables);
    assert!(matches!(
        Font::parse(&zero, Limits::DEFAULT),
        Err(FontError::Invalid(_))
    ));
}
