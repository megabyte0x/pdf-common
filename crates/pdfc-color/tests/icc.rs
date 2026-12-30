//! Test profiles and relative-colorimetric `LittleCMS` output come from `generate.py`
//! and `generate_luts.py`.
use pdfc_color::{
    Error, IccColorSpace, IccRgb, IccTransform, MAX_CLUT_NODES, MAX_LUT_ENTRIES, MAX_PROFILE_BYTES,
    RenderingIntent,
};

const V2: &[u8] = include_bytes!("data/v2.icc");
const V4: &[u8] = include_bytes!("data/v4.icc");

#[test]
fn littlecms_grid_and_breakpoints() -> Result<(), Error> {
    for (data, expected) in [
        (V2, include_bytes!("data/v2.rgb")),
        (V4, include_bytes!("data/v4.rgb")),
    ] {
        let transform = IccRgb::parse(data)?;
        let levels = (0..=16)
            .map(|i| ((i * 255 + 8) / 16) as u8)
            .collect::<Vec<_>>();
        let mut inputs = Vec::new();
        for &r in &levels {
            for &g in &levels {
                for &b in &levels {
                    inputs.push([r, g, b]);
                }
            }
        }
        inputs.extend([31, 32, 33, 63, 64, 65].map(|x| [x; 3]));
        assert_eq!(inputs.len() * 3, expected.len());
        let mut worst = 0;
        for (input, reference) in inputs.into_iter().zip(expected.as_chunks::<3>().0) {
            let pixel = transform.rgb(input.map(|v| f32::from(v) / 255.))?;
            for (v, &target) in pixel.into_iter().zip(reference) {
                let error = v.abs_diff(target);
                assert!(
                    error <= 2,
                    "{input:?} produced {pixel:?}, expected {reference:?}"
                );
                worst = worst.max(error);
            }
        }
        eprintln!("v{} maximum channel difference {worst}", data[8]);
        assert!(transform.rgb([0.5; 3])?[0].abs_diff(128) > 5);
        assert_eq!(transform.rgb([-1., 2., 0.])?, transform.rgb([0., 1., 0.])?);
        assert_eq!(transform.rgb([0., f32::NAN, 0.]), Err(Error::Malformed));
    }
    Ok(())
}

fn put(data: &mut [u8], at: usize, value: usize) {
    data[at..at + 4].copy_from_slice(&(value as u32).to_be_bytes());
}

fn word(data: &[u8], at: usize) -> usize {
    u32::from_be_bytes(std::array::from_fn(|i| data[at + i])) as usize
}

fn resize_header(data: &mut [u8]) {
    let len = data.len();
    put(data, 0, len);
}

fn invalid(data: &[u8]) {
    assert_eq!(IccRgb::parse(data).err(), Some(Error::Malformed));
}

#[test]
fn header_and_directory() -> Result<(), Error> {
    for n in 0..V4.len() {
        let mut p = V4[..n].to_vec();
        if n >= 4 {
            resize_header(&mut p);
        }
        invalid(&p);
    }
    for (at, value) in [
        (0, 1),
        (36, 0),
        (64, 4),
        (128, 255),
        (136, 132),
        (136, 241),
        (136, usize::MAX - 3),
        (140, usize::MAX),
        (140, 7),
        (148, 244),
        (152, 16),
    ] {
        let mut p = V4.to_vec();
        put(&mut p, at, value);
        invalid(&p);
    }
    let mut p = V4.to_vec();
    p[12..16].copy_from_slice(b"scnr");
    IccRgb::parse(&p)?;
    p[144..148].copy_from_slice(b"wtpt");
    invalid(&p);
    p[144..148].copy_from_slice(b"test");
    invalid(&p);
    for (at, value) in [
        (8, b"\x03\0\0\0"),
        (12, b"prtr"),
        (16, b"CMYK"),
        (20, b"Lab "),
        (180, b"A2B0"),
        (180, b"D2B1"),
    ] {
        let mut p = V4.to_vec();
        p[at..at + 4].copy_from_slice(value);
        assert_eq!(IccRgb::parse(&p).err(), Some(Error::Unsupported));
    }
    let mut p = V2.to_vec();
    put(&mut p, 224, 524);
    invalid(&p);
    Ok(())
}

#[test]
fn matrix_and_curve_rejections() {
    let white = word(V4, 136);
    let red = word(V4, 148);
    let curve = word(V4, 208);
    for (at, value) in [
        (white + 8, 0),
        (red, 0),
        (148, word(V4, 160)),
        (curve, 0),
        (curve + 12, 0),
        (curve + 16, 0),
        (curve + 20, 0xffff_0000),
        (curve + 24, 65536),
        (curve + 28, 65537),
        (curve + 12, 0x7fff_ffff),
    ] {
        let mut p = V4.to_vec();
        put(&mut p, at, value);
        if value == 0x7fff_ffff {
            put(&mut p, curve + 16, 131_072);
        }
        invalid(&p);
    }
    let mut p = V2.to_vec();
    let table = word(&p, 208);
    p[table + 14..table + 16].fill(255);
    invalid(&p);
}

#[test]
fn exact_limits() -> Result<(), Error> {
    let mut p = V2.to_vec();
    p.resize(MAX_PROFILE_BYTES, 0);
    resize_header(&mut p);
    IccRgb::parse(&p)?;
    p.push(0);
    resize_header(&mut p);
    assert_eq!(IccRgb::parse(&p).err(), Some(Error::Limit));

    let mut p = V2[..240].to_vec();
    let extra = (256 - 9) * 12;
    p.resize(240 + extra, 0);
    p.extend_from_slice(&V2[240..]);
    for i in 0..256 {
        let at = 132 + 12 * i;
        if i < 9 {
            put(&mut p, at + 4, word(V2, at + 4) + extra);
        } else {
            put(&mut p, at, 0x7465_0000 + i);
            put(&mut p, at + 4, 240 + extra);
            put(&mut p, at + 8, 20);
        }
    }
    resize_header(&mut p);
    put(&mut p, 128, 256);
    IccRgb::parse(&p)?;
    put(&mut p, 128, 257);
    assert_eq!(IccRgb::parse(&p).err(), Some(Error::Limit));

    let table = word(V2, 208);
    let mut p = V2[..table + 12].to_vec();
    p.extend((0..=u16::MAX).flat_map(u16::to_be_bytes));
    resize_header(&mut p);
    for at in [212, 224, 236] {
        put(&mut p, at, 12 + 2 * 65536);
    }
    put(&mut p, table + 8, 65536);
    let transform = IccRgb::parse(&p)?;
    assert_eq!(transform.rgb([1.; 3])?, [255; 3]);
    put(&mut p, table + 8, 65537);
    assert_eq!(IccRgb::parse(&p).err(), Some(Error::Limit));
    Ok(())
}

#[test]
fn identity_gamma_and_implicit_thresholds() -> Result<(), Error> {
    let table = word(V2, 208);
    for (count, expected) in [(0, 188_u8), (1, 137)] {
        let mut p = V2.to_vec();
        for at in [212, 224, 236] {
            put(&mut p, at, 12 + 2 * count);
        }
        put(&mut p, table + 8, count);
        p[table + 12] = 2;
        let mid = IccRgb::parse(&p)?.rgb([0.5; 3])?;
        assert!(mid.iter().all(|v| v.abs_diff(expected) <= 1));
        if count == 1 {
            p[table + 12] = 0;
            invalid(&p);
        }
    }
    let curve = word(V4, 208);
    for (kind, expected) in [(1, 0_u8), (2, 137)] {
        let mut p = V4.to_vec();
        put(&mut p, curve + 8, kind << 16);
        put(&mut p, curve + 20, 0xffff_8000);
        for at in [208, 220, 232] {
            put(&mut p, at, curve);
            put(&mut p, at + 4, 20 + kind * 4);
        }
        let transform = IccRgb::parse(&p)?;
        assert_eq!(transform.rgb([0.5; 3])?, [expected; 3]);
        assert_eq!(transform.rgb([0.25; 3])?, [expected; 3]);
        assert!(transform.rgb([1.; 3])?[0] > expected);
    }
    Ok(())
}

#[test]
fn pcs_colorants_are_already_adapted() -> Result<(), Error> {
    let mut profile = V4.to_vec();
    let offset = profile.len();
    profile[180..184].copy_from_slice(b"chad");
    put(&mut profile, 184, offset);
    put(&mut profile, 188, 44);
    profile.extend_from_slice(b"sf32\0\0\0\0");
    for coefficient in [1.05, 0.02, -0.05, 0.03, 0.99, -0.02, -0.01, 0.01, 0.75] {
        profile.extend_from_slice(&((coefficient * 65536.) as i32).to_be_bytes());
    }
    resize_header(&mut profile);
    let original = IccRgb::parse(V4)?;
    let tagged = IccRgb::parse(&profile)?;
    for sample in [[0.25, 0.5, 0.75], [1.; 3], [0.75, 0.5, 0.25]] {
        assert_eq!(original.rgb(sample)?, tagged.rgb(sample)?);
    }
    Ok(())
}

#[test]
fn singular_matrix_with_large_dependent_columns() {
    let mut profile = V4.to_vec();
    let red = [10_000_001, 5_000_001, 2_000_001];
    let green = [1_200_003, 3_500_002, 8_700_003];
    let blue = std::array::from_fn(|i| red[i] + green[i]);
    for (record, column) in [(148, red), (160, green), (172, blue)] {
        let start = word(V4, record) + 8;
        for (i, component) in column.into_iter().enumerate() {
            put(&mut profile, start + 4 * i, component);
        }
    }
    invalid(&profile);
}

fn assert_patches_within_two(
    label: &str,
    transform: &IccTransform,
    inputs: &[Vec<f32>],
    expected: &[u8],
) -> Result<(), Error> {
    assert_eq!(inputs.len() * 3, expected.len(), "{label}: patch count");
    let mut worst = 0_u8;
    for (input, reference) in inputs.iter().zip(expected.as_chunks::<3>().0) {
        let actual = transform.to_srgb(input)?;
        for (v, &target) in actual.into_iter().zip(reference) {
            let diff = v.abs_diff(target);
            assert!(
                diff <= 2,
                "{label}: {input:?} produced {actual:?}, expected {reference:?} (diff {diff})"
            );
            worst = worst.max(diff);
        }
    }
    eprintln!("{label}: max channel diff vs LittleCMS = {worst}");
    Ok(())
}

#[test]
fn icc_transform_gray_profiles_match_littlecms() -> Result<(), Error> {
    let inputs: Vec<Vec<f32>> = (0..=16)
        .map(|i| vec![((i * 255 + 8) / 16) as f32 / 255.])
        .collect();
    let v2 = include_bytes!("data/gray_v2.icc");
    let v4 = include_bytes!("data/gray_v4.icc");

    let t_rel = IccTransform::parse(v2, RenderingIntent::RelativeColorimetric)?;
    assert_eq!(t_rel.color_space(), IccColorSpace::Gray);
    assert_eq!(t_rel.components(), 1);
    assert_eq!(t_rel.intent(), RenderingIntent::RelativeColorimetric);
    assert_patches_within_two(
        "gray_v2_rel",
        &t_rel,
        &inputs,
        include_bytes!("data/gray_v2_rel.rgb"),
    )?;

    let t_abs = IccTransform::parse(v2, RenderingIntent::AbsoluteColorimetric)?;
    assert_patches_within_two(
        "gray_v2_abs",
        &t_abs,
        &inputs,
        include_bytes!("data/gray_v2_abs.rgb"),
    )?;
    // Warm paper white shifts absolute colorimetric white away from neutral 255.
    assert_ne!(t_rel.to_srgb(&[1.])?, t_abs.to_srgb(&[1.])?);

    let t_v4 = IccTransform::parse(v4, RenderingIntent::RelativeColorimetric)?;
    assert_patches_within_two(
        "gray_v4_rel",
        &t_v4,
        &inputs,
        include_bytes!("data/gray_v4_rel.rgb"),
    )?;

    assert_eq!(t_v4.to_srgb(&[]), Err(Error::Malformed));
    assert_eq!(t_v4.to_srgb(&[0.5, 0.5]), Err(Error::Malformed));
    assert_eq!(t_v4.to_srgb(&[f32::NAN]), Err(Error::Malformed));

    // Also exercise 1D Gray CLUT (`mft1`) and CLUT-less 3->3 `mAB ` (M + Matrix + B).
    let mut gray_lut = vec![0_u8; 132 + 24 + 20 + 48 + 256 + 6 + 768];
    let total = gray_lut.len();
    put(&mut gray_lut, 0, total);
    gray_lut[8..24].copy_from_slice(b"\x02\x10\0\0mntrGRAYLab ");
    gray_lut[36..40].copy_from_slice(b"acsp");
    put(&mut gray_lut, 128, 2);
    // wtpt at 156, len 20
    gray_lut[132..136].copy_from_slice(b"wtpt");
    put(&mut gray_lut, 136, 156);
    put(&mut gray_lut, 140, 20);
    // A2B1 at 176, len 48+256+6+768 = 1078
    let mft_len = 48 + 256 + 6 + 768;
    gray_lut[144..148].copy_from_slice(b"A2B1");
    put(&mut gray_lut, 148, 176);
    put(&mut gray_lut, 152, mft_len);
    gray_lut[156..160].copy_from_slice(b"XYZ ");
    put(&mut gray_lut, 164, 0x0000_F6D6);
    put(&mut gray_lut, 168, 0x0001_0000);
    put(&mut gray_lut, 172, 0x0000_D32D);
    gray_lut[176..180].copy_from_slice(b"mft1");
    gray_lut[184] = 1; // in
    gray_lut[185] = 3; // out
    gray_lut[186] = 2; // 2-point 1D CLUT
    for i in 0..256 {
        gray_lut[176 + 48 + i] = i as u8;
    }
    // CLUT: 0 -> Lab(0,0,0), 1 -> Lab(100,0,0)
    gray_lut[176 + 48 + 256..176 + 48 + 262].copy_from_slice(&[0, 128, 128, 255, 128, 128]);
    for c in 0..3 {
        for i in 0..256 {
            gray_lut[176 + 48 + 262 + c * 256 + i] = i as u8;
        }
    }
    let t_gray_lut = IccTransform::parse(&gray_lut, RenderingIntent::RelativeColorimetric)?;
    assert_eq!(t_gray_lut.to_srgb(&[0.])?, [0, 0, 0]);
    assert_eq!(t_gray_lut.to_srgb(&[1.])?, [255, 255, 255]);
    assert!(t_gray_lut.to_srgb(&[0.5])?[0].abs_diff(119) <= 1);
    Ok(())
}

#[test]
fn icc_transform_rgb_luts_match_littlecms() -> Result<(), Error> {
    let levels = [0_u8, 64, 128, 192, 255];
    let mut inputs = Vec::new();
    for r in levels {
        for g in levels {
            for b in levels {
                inputs.push(vec![
                    f32::from(r) / 255.,
                    f32::from(g) / 255.,
                    f32::from(b) / 255.,
                ]);
            }
        }
    }
    for (label, profile, expected) in [
        (
            "rgb_lut8_xyz",
            &include_bytes!("data/rgb_lut8_xyz.icc")[..],
            &include_bytes!("data/rgb_lut8_xyz.rgb")[..],
        ),
        (
            "rgb_lut16_lab",
            &include_bytes!("data/rgb_lut16_lab.icc")[..],
            &include_bytes!("data/rgb_lut16_lab.rgb")[..],
        ),
        (
            "rgb_mab_lab",
            &include_bytes!("data/rgb_mab_lab.icc")[..],
            &include_bytes!("data/rgb_mab_lab.rgb")[..],
        ),
    ] {
        let transform = IccTransform::parse(profile, RenderingIntent::RelativeColorimetric)?;
        assert_eq!(transform.color_space(), IccColorSpace::Rgb);
        assert_eq!(transform.components(), 3);
        assert_patches_within_two(label, &transform, &inputs, expected)?;
    }
    let mab_perc = IccTransform::parse(
        include_bytes!("data/rgb_mab_lab.icc"),
        RenderingIntent::Perceptual,
    )?;
    assert_patches_within_two(
        "rgb_mab_perc",
        &mab_perc,
        &inputs,
        include_bytes!("data/rgb_mab_perc.rgb"),
    )?;

    // Matrix/TRC profiles match IccRgb identically and retain optional cache control.
    for data in [V2, V4] {
        let legacy = IccRgb::parse(data)?;
        let mut general = IccTransform::parse(data, RenderingIntent::RelativeColorimetric)?;
        for x in [0., 0.25, 0.5, 0.75, 1.] {
            assert_eq!(
                general.to_srgb(&[x, 1. - x, 0.5])?,
                legacy.rgb([x, 1. - x, 0.5])?
            );
        }
        for _ in 0..=256 {
            general.to_srgb(&[0., 0., 0.])?;
        }
        assert_eq!(general.cache_bytes(), 6144);
        general.disable_cache();
        assert_eq!(general.cache_bytes(), 0);
    }
    Ok(())
}

#[test]
fn icc_transform_cmyk_luts_and_intents_match_littlecms() -> Result<(), Error> {
    let levels = [0_u8, 85, 170, 255];
    let mut inputs = Vec::new();
    for c in levels {
        for m in levels {
            for y in levels {
                for k in levels {
                    inputs.push(vec![
                        f32::from(c) / 255.,
                        f32::from(m) / 255.,
                        f32::from(y) / 255.,
                        f32::from(k) / 255.,
                    ]);
                }
            }
        }
    }
    let lut8 = IccTransform::parse(
        include_bytes!("data/cmyk_lut8_lab.icc"),
        RenderingIntent::RelativeColorimetric,
    )?;
    assert_eq!(lut8.color_space(), IccColorSpace::Cmyk);
    assert_eq!(lut8.components(), 4);
    assert_patches_within_two(
        "cmyk_lut8_lab",
        &lut8,
        &inputs,
        include_bytes!("data/cmyk_lut8_lab.rgb"),
    )?;

    let lut16_bytes = include_bytes!("data/cmyk_lut16_lab.icc");
    let mut intent_samples = Vec::new();
    for (label, intent, expected) in [
        (
            "cmyk_lut16_perc",
            RenderingIntent::Perceptual,
            &include_bytes!("data/cmyk_lut16_perc.rgb")[..],
        ),
        (
            "cmyk_lut16_rel",
            RenderingIntent::RelativeColorimetric,
            &include_bytes!("data/cmyk_lut16_rel.rgb")[..],
        ),
        (
            "cmyk_lut16_sat",
            RenderingIntent::Saturation,
            &include_bytes!("data/cmyk_lut16_sat.rgb")[..],
        ),
        (
            "cmyk_lut16_abs",
            RenderingIntent::AbsoluteColorimetric,
            &include_bytes!("data/cmyk_lut16_abs.rgb")[..],
        ),
    ] {
        let t = IccTransform::parse(lut16_bytes, intent)?;
        assert_eq!(t.intent(), intent);
        assert_patches_within_two(label, &t, &inputs, expected)?;
        intent_samples.push(t.to_srgb(&[0.5, 0.25, 0.1, 0.0])?);
    }
    // Verify each intent actually selected a distinct transform.
    assert_ne!(intent_samples[0], intent_samples[1]);
    assert_ne!(intent_samples[1], intent_samples[2]);
    assert_ne!(intent_samples[1], intent_samples[3]);

    let mab = IccTransform::parse(
        include_bytes!("data/cmyk_mab_xyz.icc"),
        RenderingIntent::RelativeColorimetric,
    )?;
    assert_patches_within_two(
        "cmyk_mab_xyz",
        &mab,
        &inputs,
        include_bytes!("data/cmyk_mab_xyz.rgb"),
    )?;

    assert_eq!(mab.to_srgb(&[0., 0., 0.]), Err(Error::Malformed));
    assert_eq!(
        mab.to_srgb(&[0., 0., 0., f32::INFINITY]),
        Err(Error::Malformed)
    );
    Ok(())
}

fn find_tag_offset(profile: &[u8], key: [u8; 4]) -> Result<usize, Error> {
    let count = word(profile, 128);
    for i in 0..count {
        let rec = 132 + 12 * i;
        if profile[rec..rec + 4] == key {
            return Ok(word(profile, rec + 4));
        }
    }
    Err(Error::Malformed)
}

#[test]
fn icc_transform_invalid_grids_and_budgets() -> Result<(), Error> {
    // 1. mft1 invalid grid points (0 and 1) and truncation.
    let rgb_lut8 = include_bytes!("data/rgb_lut8_xyz.icc");
    let tag_off = find_tag_offset(rgb_lut8, *b"A2B1")?;
    for bad_grid in [0_u8, 1] {
        let mut p = rgb_lut8.to_vec();
        p[tag_off + 10] = bad_grid;
        assert_eq!(
            IccTransform::parse(&p, RenderingIntent::RelativeColorimetric).err(),
            Some(Error::Malformed)
        );
    }
    // Oversized mft1 4D grid exceeding MAX_CLUT_NODES (27^4 = 531,441 > 524,288).
    {
        let mut p = include_bytes!("data/cmyk_lut8_lab.icc").to_vec();
        let off = find_tag_offset(&p, *b"A2B1")?;
        p[off + 10] = 27;
        assert!(27_usize.pow(4) > MAX_CLUT_NODES);
        assert_eq!(
            IccTransform::parse(&p, RenderingIntent::RelativeColorimetric).err(),
            Some(Error::Limit)
        );
    }

    // 2. mft2 invalid input/output table entries (1 -> Malformed, MAX_LUT_ENTRIES + 1 -> Limit).
    let rgb_lut16 = include_bytes!("data/rgb_lut16_lab.icc");
    let off16 = find_tag_offset(rgb_lut16, *b"A2B1")?;
    {
        let mut p = rgb_lut16.to_vec();
        p[off16 + 48..off16 + 50].copy_from_slice(&1_u16.to_be_bytes());
        assert_eq!(
            IccTransform::parse(&p, RenderingIntent::RelativeColorimetric).err(),
            Some(Error::Malformed)
        );
        p[off16 + 48..off16 + 50].copy_from_slice(&((MAX_LUT_ENTRIES + 1) as u16).to_be_bytes());
        assert_eq!(
            IccTransform::parse(&p, RenderingIntent::RelativeColorimetric).err(),
            Some(Error::Limit)
        );
    }

    // 3. mAB invalid grids, missing B-curves, invalid precision, and v2 rejection.
    let mab_rgb = include_bytes!("data/rgb_mab_lab.icc");
    let off_mab = find_tag_offset(mab_rgb, *b"A2B1")?;
    {
        let mut p = mab_rgb.to_vec();
        // Zero B-curves offset -> Malformed.
        put(&mut p, off_mab + 12, 0);
        assert_eq!(
            IccTransform::parse(&p, RenderingIntent::RelativeColorimetric).err(),
            Some(Error::Malformed)
        );
    }
    {
        let mut p = mab_rgb.to_vec();
        // A-curves without CLUT -> Malformed.
        put(&mut p, off_mab + 24, 0);
        assert_eq!(
            IccTransform::parse(&p, RenderingIntent::RelativeColorimetric).err(),
            Some(Error::Malformed)
        );
    }
    {
        let mut p = mab_rgb.to_vec();
        let clut_off = off_mab + word(&p, off_mab + 24);
        // Invalid grid dimension = 1 -> Malformed.
        p[clut_off + 1] = 1;
        assert_eq!(
            IccTransform::parse(&p, RenderingIntent::RelativeColorimetric).err(),
            Some(Error::Malformed)
        );
        // Invalid CLUT precision = 3 -> Malformed.
        p[clut_off + 1] = 7;
        p[clut_off + 16] = 3;
        assert_eq!(
            IccTransform::parse(&p, RenderingIntent::RelativeColorimetric).err(),
            Some(Error::Malformed)
        );
    }
    {
        // mAB in v2 profile -> Unsupported.
        let mut p = mab_rgb.to_vec();
        p[8] = 2;
        assert_eq!(
            IccTransform::parse(&p, RenderingIntent::RelativeColorimetric).err(),
            Some(Error::Unsupported)
        );
    }
    {
        // Unsupported profile classes (link, abst) and D2B-only profiles.
        let mut p = mab_rgb.to_vec();
        p[12..16].copy_from_slice(b"link");
        assert_eq!(
            IccTransform::parse(&p, RenderingIntent::RelativeColorimetric).err(),
            Some(Error::Unsupported)
        );
        let mut d2b = include_bytes!("data/cmyk_mab_xyz.icc").to_vec();
        let count = word(&d2b, 128);
        for i in 0..count {
            let rec = 132 + 12 * i;
            if &d2b[rec..rec + 4] == b"A2B1" {
                d2b[rec..rec + 4].copy_from_slice(b"D2B1");
            }
        }
        assert_eq!(
            IccTransform::parse(&d2b, RenderingIntent::RelativeColorimetric).err(),
            Some(Error::Unsupported)
        );
    }

    // 4. Profile budgets: exact profile size & parsed memory pass; 1 byte below fails with Limit.
    let cmyk_lut16 = include_bytes!("data/cmyk_lut16_lab.icc");
    let parsed = IccTransform::parse(cmyk_lut16, RenderingIntent::RelativeColorimetric)?;
    let exact_budget = cmyk_lut16.len().max(parsed.memory_bytes());
    let ok = IccTransform::parse_with_limit(
        cmyk_lut16,
        RenderingIntent::RelativeColorimetric,
        exact_budget,
    )?;
    assert!(ok.memory_bytes() <= exact_budget);
    assert_eq!(
        IccTransform::parse_with_limit(
            cmyk_lut16,
            RenderingIntent::RelativeColorimetric,
            cmyk_lut16.len() - 1,
        )
        .err(),
        Some(Error::Limit)
    );
    Ok(())
}

#[test]
fn icc_mab_high_offsets_do_not_overflow() -> Result<(), Error> {
    let mab_rgb = include_bytes!("data/rgb_mab_lab.icc");
    let off_mab = find_tag_offset(mab_rgb, *b"A2B1")?;
    for (field_off, bad_val) in [(24_usize, 0xFFFF_FFFC_usize), (16, 0xFFFF_FFDC)] {
        let mut p = mab_rgb.to_vec();
        put(&mut p, off_mab + field_off, bad_val);
        assert_eq!(
            IccTransform::parse(&p, RenderingIntent::RelativeColorimetric).err(),
            Some(Error::Malformed)
        );
    }
    Ok(())
}

#[test]
fn icc_v4_prmg_follows_selected_tag_not_requested_intent() -> Result<(), Error> {
    // cmyk_mab_xyz.icc is a v4 profile with only A2B1 (no A2B0).
    let only_a2b1 = include_bytes!("data/cmyk_mab_xyz.icc");
    assert!(find_tag_offset(only_a2b1, *b"A2B0").is_err());
    assert!(find_tag_offset(only_a2b1, *b"A2B1").is_ok());

    let rel_on_a2b1 = IccTransform::parse(only_a2b1, RenderingIntent::RelativeColorimetric)?;
    let perc_on_a2b1 = IccTransform::parse(only_a2b1, RenderingIntent::Perceptual)?;
    // Falling back from Perceptual to A2B1 must not apply v4 PRMG black-point scaling.
    for sample in [[0., 0., 0., 1.], [1., 1., 1., 1.], [0.5, 0.5, 0.5, 0.5]] {
        assert_eq!(
            perc_on_a2b1.to_srgb(&sample)?,
            rel_on_a2b1.to_srgb(&sample)?
        );
    }

    // Rename A2B1 -> A2B0 so the profile has only A2B0.
    let mut only_a2b0 = only_a2b1.to_vec();
    let count = word(&only_a2b0, 128);
    for i in 0..count {
        let rec = 132 + 12 * i;
        if &only_a2b0[rec..rec + 4] == b"A2B1" {
            only_a2b0[rec..rec + 4].copy_from_slice(b"A2B0");
        }
    }
    let perc_on_a2b0 = IccTransform::parse(&only_a2b0, RenderingIntent::Perceptual)?;
    let rel_on_a2b0 = IccTransform::parse(&only_a2b0, RenderingIntent::RelativeColorimetric)?;
    // Falling back from RelativeColorimetric to A2B0 must apply v4 PRMG matching Perceptual.
    for sample in [[0., 0., 0., 1.], [1., 1., 1., 1.], [0.5, 0.5, 0.5, 0.5]] {
        assert_eq!(
            rel_on_a2b0.to_srgb(&sample)?,
            perc_on_a2b0.to_srgb(&sample)?
        );
    }
    Ok(())
}

fn build_minimal_profile(version: u8, color_space: [u8; 4], a2b1: &[u8]) -> Vec<u8> {
    let mut header = vec![0_u8; 132 + 24];
    header[8] = version;
    header[12..16].copy_from_slice(b"prtr");
    header[16..20].copy_from_slice(&color_space);
    header[20..24].copy_from_slice(b"XYZ ");
    header[36..40].copy_from_slice(b"acsp");
    // D50 illuminant at bytes 68..80.
    put(&mut header, 68, 0x0000_F6D6);
    put(&mut header, 72, 0x0001_0000);
    put(&mut header, 76, 0x0000_D32D);
    put(&mut header, 128, 2); // 2 tags: wtpt + A2B1

    let wtpt_off = 132 + 24;
    let mut wtpt = vec![0_u8; 20];
    wtpt[0..4].copy_from_slice(b"XYZ ");
    put(&mut wtpt, 8, 0x0000_F6D6);
    put(&mut wtpt, 12, 0x0001_0000);
    put(&mut wtpt, 16, 0x0000_D32D);

    let a2b1_off = wtpt_off + wtpt.len();
    // Tag record 0: wtpt
    header[132..136].copy_from_slice(b"wtpt");
    put(&mut header, 136, wtpt_off);
    put(&mut header, 140, wtpt.len());
    // Tag record 1: A2B1
    header[144..148].copy_from_slice(b"A2B1");
    put(&mut header, 148, a2b1_off);
    put(&mut header, 152, a2b1.len());

    let mut out = header;
    out.extend_from_slice(&wtpt);
    out.extend_from_slice(a2b1);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
    resize_header(&mut out);
    out
}

#[test]
fn icc_exact_clut_nodes_and_lut_entries_boundaries() {
    // Exact MAX_CLUT_NODES (524,288 = 32 * 32 * 32 * 16) in a v4 CMYK mAB tag succeeds.
    assert_eq!(32 * 32 * 32 * 16, MAX_CLUT_NODES);
    let mut mab = vec![0_u8; 32];
    mab[0..4].copy_from_slice(b"mAB ");
    mab[8] = 4; // in_ch = CMYK
    mab[9] = 3; // out_ch = XYZ
    // B-curves at offset 32 (3 identity curv tags of 12 bytes each = 36 bytes).
    put(&mut mab, 12, 32);
    for _ in 0..3 {
        mab.extend_from_slice(b"curv\0\0\0\0\0\0\0\0");
    }
    // CLUT at offset 68: 20-byte header + MAX_CLUT_NODES * 3 bytes (precision 1).
    let clut_off = mab.len();
    put(&mut mab, 24, clut_off);
    let mut clut_hdr = [0_u8; 20];
    clut_hdr[0] = 32;
    clut_hdr[1] = 32;
    clut_hdr[2] = 32;
    clut_hdr[3] = 16;
    clut_hdr[16] = 1; // 8-bit precision
    mab.extend_from_slice(&clut_hdr);
    mab.resize(mab.len() + MAX_CLUT_NODES * 3, 0);

    let prof_clut_ok = build_minimal_profile(4, *b"CMYK", &mab);
    assert!(IccTransform::parse(&prof_clut_ok, RenderingIntent::RelativeColorimetric).is_ok());
    // 32 * 32 * 32 * 17 = MAX_CLUT_NODES + 32,768 > MAX_CLUT_NODES fails with Limit.
    let mut mab_over = mab;
    mab_over[clut_off + 3] = 17;
    let prof_clut_over = build_minimal_profile(4, *b"CMYK", &mab_over);
    assert_eq!(
        IccTransform::parse(&prof_clut_over, RenderingIntent::RelativeColorimetric).err(),
        Some(Error::Limit)
    );

    // Exact MAX_LUT_ENTRIES (4096) in a v2 RGB mft2 tag succeeds; MAX_LUT_ENTRIES + 1 fails.
    let mut mft2 = vec![0_u8; 52];
    mft2[0..4].copy_from_slice(b"mft2");
    mft2[8] = 3; // in_ch
    mft2[9] = 3; // out_ch
    mft2[10] = 2; // grid = 2 (2^3 = 8 nodes)
    // Identity 3x3 matrix at bytes 12..48.
    put(&mut mft2, 12, 0x0001_0000);
    put(&mut mft2, 28, 0x0001_0000);
    put(&mut mft2, 44, 0x0001_0000);
    let n_entries = MAX_LUT_ENTRIES as u16;
    mft2[48..50].copy_from_slice(&n_entries.to_be_bytes());
    mft2[50..52].copy_from_slice(&n_entries.to_be_bytes());
    // Input tables (3 * 4096 * 2) + CLUT (8 * 3 * 2) + Output tables (3 * 4096 * 2).
    mft2.resize(
        52 + (3 * MAX_LUT_ENTRIES + 8 * 3 + 3 * MAX_LUT_ENTRIES) * 2,
        0,
    );

    let prof_lut_ok = build_minimal_profile(2, *b"RGB ", &mft2);
    assert!(IccTransform::parse(&prof_lut_ok, RenderingIntent::RelativeColorimetric).is_ok());

    mft2[48..50].copy_from_slice(&((MAX_LUT_ENTRIES + 1) as u16).to_be_bytes());
    let prof_lut_over = build_minimal_profile(2, *b"RGB ", &mft2);
    assert_eq!(
        IccTransform::parse(&prof_lut_over, RenderingIntent::RelativeColorimetric).err(),
        Some(Error::Limit)
    );
}

fn lcg_pixels(count: usize, components: usize, seed: u64) -> Vec<u8> {
    let mut state = seed;
    let mut buf = Vec::with_capacity((count + 2) * components);
    buf.extend(std::iter::repeat_n(0, components));
    buf.extend(std::iter::repeat_n(255, components));
    for _ in 0..count * components {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        buf.push((state >> 56) as u8);
    }
    buf
}

#[test]
fn convert_u8_matches_per_pixel() -> Result<(), Error> {
    let rgb_buf = lcg_pixels(20_000, 3, 0x1234_5678_9abc_def0);
    for (name, profile) in [("v2", V2), ("v4", V4)] {
        let batch_rgb = IccRgb::parse(profile)?;
        let scalar_rgb = IccRgb::parse(profile)?;
        let mut dst = vec![0_u8; rgb_buf.len()];
        batch_rgb.convert_u8(&rgb_buf, &mut dst)?;
        for (idx, (src_px, dst_px)) in rgb_buf
            .as_chunks::<3>()
            .0
            .iter()
            .zip(dst.as_chunks::<3>().0)
            .enumerate()
        {
            let expected = scalar_rgb.rgb(src_px.map(|v| f32::from(v) / 255.))?;
            assert_eq!(*dst_px, expected, "IccRgb {name} mismatch at pixel {idx}");
        }
    }

    let exact_profiles: [(&str, &[u8]); 4] = [
        ("v2", V2),
        ("v4", V4),
        ("gray_v2", include_bytes!("data/gray_v2.icc")),
        ("gray_v4", include_bytes!("data/gray_v4.icc")),
    ];

    for (index, (name, profile)) in exact_profiles.into_iter().enumerate() {
        let batch = IccTransform::parse(profile, RenderingIntent::RelativeColorimetric)?;
        let scalar = IccTransform::parse(profile, RenderingIntent::RelativeColorimetric)?;
        let n = batch.components();
        let src = lcg_pixels(20_000, n, 0xdead_beef_0000_0001_u64 + index as u64);
        let pixels = src.len() / n;
        let mut dst = vec![0_u8; pixels * 3];
        batch.convert_u8(&src, &mut dst)?;
        let mut samples = [0.0_f32; 4];
        for (idx, (src_px, dst_px)) in src.chunks_exact(n).zip(dst.as_chunks::<3>().0).enumerate() {
            for (slot, &b) in samples[..n].iter_mut().zip(src_px) {
                *slot = f32::from(b) / 255.;
            }
            let expected = scalar.to_srgb(&samples[..n])?;
            assert_eq!(
                *dst_px, expected,
                "IccTransform {name} mismatch at pixel {idx}"
            );
        }
    }

    let clut_profiles: [(&str, &[u8], RenderingIntent); 9] = [
        (
            "rgb_lut8_xyz",
            include_bytes!("data/rgb_lut8_xyz.icc"),
            RenderingIntent::RelativeColorimetric,
        ),
        (
            "rgb_lut16_lab",
            include_bytes!("data/rgb_lut16_lab.icc"),
            RenderingIntent::RelativeColorimetric,
        ),
        (
            "rgb_mab_lab",
            include_bytes!("data/rgb_mab_lab.icc"),
            RenderingIntent::RelativeColorimetric,
        ),
        (
            "rgb_mab_lab/perceptual",
            include_bytes!("data/rgb_mab_lab.icc"),
            RenderingIntent::Perceptual,
        ),
        (
            "cmyk_lut8_lab",
            include_bytes!("data/cmyk_lut8_lab.icc"),
            RenderingIntent::RelativeColorimetric,
        ),
        (
            "cmyk_lut16_lab",
            include_bytes!("data/cmyk_lut16_lab.icc"),
            RenderingIntent::RelativeColorimetric,
        ),
        (
            "cmyk_lut16_lab/perceptual",
            include_bytes!("data/cmyk_lut16_lab.icc"),
            RenderingIntent::Perceptual,
        ),
        (
            "cmyk_lut16_lab/absolute",
            include_bytes!("data/cmyk_lut16_lab.icc"),
            RenderingIntent::AbsoluteColorimetric,
        ),
        (
            "cmyk_mab_xyz",
            include_bytes!("data/cmyk_mab_xyz.icc"),
            RenderingIntent::RelativeColorimetric,
        ),
    ];

    for (index, (name, profile, intent)) in clut_profiles.into_iter().enumerate() {
        let mut batch = IccTransform::parse(profile, intent)?;
        let scalar = IccTransform::parse(profile, intent)?;
        let n = batch.components();
        let src = lcg_pixels(20_000, n, 0xdead_beef_0001_0001_u64 + index as u64);
        let pixels = src.len() / n;
        let mut dst = vec![0_u8; pixels * 3];
        batch.convert_u8(&src, &mut dst)?;
        assert!(
            batch.cache_bytes() > 0,
            "{name} should use baked CLUT fast path"
        );
        let mut samples = [0.0_f32; 4];
        let mut diff_pixels = 0_usize;
        for (idx, (src_px, dst_px)) in src.chunks_exact(n).zip(dst.as_chunks::<3>().0).enumerate() {
            for (slot, &b) in samples[..n].iter_mut().zip(src_px) {
                *slot = f32::from(b) / 255.;
            }
            let expected = scalar.to_srgb(&samples[..n])?;
            if *dst_px != expected {
                diff_pixels += 1;
                for (a, b) in dst_px.iter().zip(expected) {
                    assert!(
                        a.abs_diff(b) <= 1,
                        "IccTransform {name} diff > 1 at pixel {idx}: got {dst_px:?}, expected {expected:?}"
                    );
                }
            }
        }
        eprintln!("{name}: {diff_pixels} / {pixels} pixels differed by 1");
        assert!(
            diff_pixels * 200 <= pixels,
            "{name}: {diff_pixels} / {pixels} exceeds 0.5%"
        );

        // After disable_cache(), cache_bytes() is 0 and results match to_srgb exactly.
        batch.disable_cache();
        assert_eq!(batch.cache_bytes(), 0);
        let mut exact_dst = vec![0_u8; 300 * 3];
        batch.convert_u8(&src[..300 * n], &mut exact_dst)?;
        assert_eq!(batch.cache_bytes(), 0);
        for (idx, (src_px, dst_px)) in src[..300 * n]
            .chunks_exact(n)
            .zip(exact_dst.as_chunks::<3>().0)
            .enumerate()
        {
            for (slot, &b) in samples[..n].iter_mut().zip(src_px) {
                *slot = f32::from(b) / 255.;
            }
            assert_eq!(
                *dst_px,
                scalar.to_srgb(&samples[..n])?,
                "{name} disabled-cache mismatch at pixel {idx}"
            );
        }
    }

    // Short-call case (10 pixels, table not yet built).
    let short_rgb = lcg_pixels(8, 3, 0x55aa_55aa_1122_3344);
    assert_eq!(short_rgb.len(), 10 * 3);
    {
        let batch = IccRgb::parse(V4)?;
        let scalar = IccRgb::parse(V4)?;
        let mut dst = vec![0_u8; short_rgb.len()];
        batch.convert_u8(&short_rgb, &mut dst)?;
        assert_eq!(batch.cache_bytes(), 0);
        for (src_px, dst_px) in short_rgb
            .as_chunks::<3>()
            .0
            .iter()
            .zip(dst.as_chunks::<3>().0)
        {
            assert_eq!(*dst_px, scalar.rgb(src_px.map(|v| f32::from(v) / 255.))?);
        }
    }
    {
        let gray_v4 = include_bytes!("data/gray_v4.icc");
        let batch = IccTransform::parse(gray_v4, RenderingIntent::RelativeColorimetric)?;
        let scalar = IccTransform::parse(gray_v4, RenderingIntent::RelativeColorimetric)?;
        let short_gray = lcg_pixels(8, 1, 0x7788_99aa_bbcc_ddee);
        let mut dst = vec![0_u8; short_gray.len() * 3];
        batch.convert_u8(&short_gray, &mut dst)?;
        for (&g, dst_px) in short_gray.iter().zip(dst.as_chunks::<3>().0) {
            assert_eq!(*dst_px, scalar.to_srgb(&[f32::from(g) / 255.])?);
        }
    }

    // Disabled-cache case for V4.
    {
        let mut batch = IccRgb::parse(V4)?;
        batch.disable_cache();
        let scalar = IccRgb::parse(V4)?;
        let mut dst = vec![0_u8; rgb_buf.len()];
        batch.convert_u8(&rgb_buf, &mut dst)?;
        assert_eq!(batch.cache_bytes(), 0);
        for (src_px, dst_px) in rgb_buf
            .as_chunks::<3>()
            .0
            .iter()
            .zip(dst.as_chunks::<3>().0)
        {
            assert_eq!(*dst_px, scalar.rgb(src_px.map(|v| f32::from(v) / 255.))?);
        }
    }
    {
        let mut batch = IccTransform::parse(V4, RenderingIntent::RelativeColorimetric)?;
        batch.disable_cache();
        let scalar = IccTransform::parse(V4, RenderingIntent::RelativeColorimetric)?;
        let mut dst = vec![0_u8; rgb_buf.len()];
        batch.convert_u8(&rgb_buf, &mut dst)?;
        assert_eq!(batch.cache_bytes(), 0);
        for (src_px, dst_px) in rgb_buf
            .as_chunks::<3>()
            .0
            .iter()
            .zip(dst.as_chunks::<3>().0)
        {
            let samples = src_px.map(|v| f32::from(v) / 255.);
            assert_eq!(*dst_px, scalar.to_srgb(&samples)?);
        }
    }

    // Cache size after convert_u8 on >= 256 pixels of V4.
    {
        let rgb = IccRgb::parse(V4)?;
        let src = lcg_pixels(254, 3, 0x9999);
        assert_eq!(src.len(), 256 * 3);
        let mut dst = vec![0_u8; src.len()];
        rgb.convert_u8(&src, &mut dst)?;
        assert!(matches!(rgb.cache_bytes(), 6144 | 12_288));
    }
    {
        let xform = IccTransform::parse(V4, RenderingIntent::RelativeColorimetric)?;
        let src = lcg_pixels(254, 3, 0x9999);
        let mut dst = vec![0_u8; src.len()];
        xform.convert_u8(&src, &mut dst)?;
        assert!(matches!(xform.cache_bytes(), 6144 | 12_288));
    }
    // Per-pixel warming builds only the byte-grid table (6,144 bytes), not the
    // batch exact-path table.
    {
        let rgb = IccRgb::parse(V4)?;
        for i in 0..300 {
            let v = f32::from((i % 256) as u8) / 255.;
            rgb.rgb([v, v, v])?;
        }
        assert_eq!(rgb.cache_bytes(), 6144);
    }

    // Length-error cases.
    {
        let rgb = IccRgb::parse(V4)?;
        let mut dst = [0_u8; 6];
        assert_eq!(rgb.convert_u8(&[0; 4], &mut [0; 4]), Err(Error::Malformed));
        assert_eq!(rgb.convert_u8(&[0; 3], &mut dst), Err(Error::Malformed));

        let xform_rgb = IccTransform::parse(V4, RenderingIntent::RelativeColorimetric)?;
        assert_eq!(
            xform_rgb.convert_u8(&[0; 4], &mut [0; 3]),
            Err(Error::Malformed)
        );
        assert_eq!(
            xform_rgb.convert_u8(&[0; 3], &mut dst),
            Err(Error::Malformed)
        );

        let xform_gray = IccTransform::parse(
            include_bytes!("data/gray_v4.icc"),
            RenderingIntent::RelativeColorimetric,
        )?;
        assert_eq!(
            xform_gray.convert_u8(&[0; 2], &mut [0; 5]),
            Err(Error::Malformed)
        );

        let xform_cmyk = IccTransform::parse(
            include_bytes!("data/cmyk_lut8_lab.icc"),
            RenderingIntent::RelativeColorimetric,
        )?;
        assert_eq!(
            xform_cmyk.convert_u8(&[0; 5], &mut [0; 3]),
            Err(Error::Malformed)
        );
        assert_eq!(
            xform_cmyk.convert_u8(&[0; 4], &mut [0; 6]),
            Err(Error::Malformed)
        );
    }

    Ok(())
}

fn assert_patches_u8_within_two(
    label: &str,
    transform: &IccTransform,
    patches: &[u8],
    expected: &[u8],
) -> Result<(), Error> {
    let n = transform.components();
    let patch_count = patches.len() / n;
    assert_eq!(patch_count * 3, expected.len(), "{label} fixture length");
    let reps = 256_usize.div_ceil(patch_count);
    let mut src = Vec::with_capacity(patches.len() * reps);
    for _ in 0..reps {
        src.extend_from_slice(patches);
    }
    let mut dst = vec![0_u8; patch_count * reps * 3];
    transform.convert_u8(&src, &mut dst)?;
    assert!(
        transform.cache_bytes() > 0,
        "{label} should use baked CLUT fast path"
    );
    for (idx, (actual, target)) in dst[..expected.len()]
        .as_chunks::<3>()
        .0
        .iter()
        .zip(expected.as_chunks::<3>().0)
        .enumerate()
    {
        for (a, b) in actual.iter().zip(target) {
            let err = a.abs_diff(*b);
            assert!(
                err <= 2,
                "{label} patch {idx}: got {actual:?}, expected {target:?} (diff {err})"
            );
        }
    }
    Ok(())
}

#[test]
fn convert_u8_luts_match_littlecms_golden() -> Result<(), Error> {
    let rgb_levels = [0_u8, 64, 128, 192, 255];
    let mut rgb_patches = Vec::with_capacity(5 * 5 * 5 * 3);
    for r in rgb_levels {
        for g in rgb_levels {
            for b in rgb_levels {
                rgb_patches.extend_from_slice(&[r, g, b]);
            }
        }
    }
    for (label, profile, intent, expected) in [
        (
            "rgb_lut8_xyz",
            &include_bytes!("data/rgb_lut8_xyz.icc")[..],
            RenderingIntent::RelativeColorimetric,
            &include_bytes!("data/rgb_lut8_xyz.rgb")[..],
        ),
        (
            "rgb_lut16_lab",
            &include_bytes!("data/rgb_lut16_lab.icc")[..],
            RenderingIntent::RelativeColorimetric,
            &include_bytes!("data/rgb_lut16_lab.rgb")[..],
        ),
        (
            "rgb_mab_lab",
            &include_bytes!("data/rgb_mab_lab.icc")[..],
            RenderingIntent::RelativeColorimetric,
            &include_bytes!("data/rgb_mab_lab.rgb")[..],
        ),
        (
            "rgb_mab_perc",
            &include_bytes!("data/rgb_mab_lab.icc")[..],
            RenderingIntent::Perceptual,
            &include_bytes!("data/rgb_mab_perc.rgb")[..],
        ),
    ] {
        let t = IccTransform::parse(profile, intent)?;
        assert_patches_u8_within_two(label, &t, &rgb_patches, expected)?;
    }

    let cmyk_levels = [0_u8, 85, 170, 255];
    let mut cmyk_patches = Vec::with_capacity(4 * 4 * 4 * 4 * 4);
    for c in cmyk_levels {
        for m in cmyk_levels {
            for y in cmyk_levels {
                for k in cmyk_levels {
                    cmyk_patches.extend_from_slice(&[c, m, y, k]);
                }
            }
        }
    }
    let lut16 = include_bytes!("data/cmyk_lut16_lab.icc");
    for (label, profile, intent, expected) in [
        (
            "cmyk_lut8_lab",
            &include_bytes!("data/cmyk_lut8_lab.icc")[..],
            RenderingIntent::RelativeColorimetric,
            &include_bytes!("data/cmyk_lut8_lab.rgb")[..],
        ),
        (
            "cmyk_lut16_perc",
            &lut16[..],
            RenderingIntent::Perceptual,
            &include_bytes!("data/cmyk_lut16_perc.rgb")[..],
        ),
        (
            "cmyk_lut16_rel",
            &lut16[..],
            RenderingIntent::RelativeColorimetric,
            &include_bytes!("data/cmyk_lut16_rel.rgb")[..],
        ),
        (
            "cmyk_lut16_sat",
            &lut16[..],
            RenderingIntent::Saturation,
            &include_bytes!("data/cmyk_lut16_sat.rgb")[..],
        ),
        (
            "cmyk_lut16_abs",
            &lut16[..],
            RenderingIntent::AbsoluteColorimetric,
            &include_bytes!("data/cmyk_lut16_abs.rgb")[..],
        ),
        (
            "cmyk_mab_xyz",
            &include_bytes!("data/cmyk_mab_xyz.icc")[..],
            RenderingIntent::RelativeColorimetric,
            &include_bytes!("data/cmyk_mab_xyz.rgb")[..],
        ),
    ] {
        let t = IccTransform::parse(profile, intent)?;
        assert_patches_u8_within_two(label, &t, &cmyk_patches, expected)?;
    }
    Ok(())
}

#[test]
fn convert_u8_is_independent_of_chunking() -> Result<(), Error> {
    let profiles: [(&str, &[u8]); 6] = [
        ("rgb_lut8_xyz", include_bytes!("data/rgb_lut8_xyz.icc")),
        ("rgb_lut16_lab", include_bytes!("data/rgb_lut16_lab.icc")),
        ("rgb_mab_lab", include_bytes!("data/rgb_mab_lab.icc")),
        ("cmyk_lut8_lab", include_bytes!("data/cmyk_lut8_lab.icc")),
        ("cmyk_lut16_lab", include_bytes!("data/cmyk_lut16_lab.icc")),
        ("cmyk_mab_xyz", include_bytes!("data/cmyk_mab_xyz.icc")),
    ];

    for (index, (name, profile)) in profiles.into_iter().enumerate() {
        let t = IccTransform::parse(profile, RenderingIntent::RelativeColorimetric)?;
        let n = t.components();
        // Warm up the baked transform with a >= 256 pixel call.
        let warmup_src = vec![0_u8; 256 * n];
        let mut warmup_dst = vec![0_u8; 256 * 3];
        t.convert_u8(&warmup_src, &mut warmup_dst)?;
        assert!(t.cache_bytes() > 0, "{name} should be baked");

        // lcg_pixels(198, n, ...) produces 198 + 2 = 200 pixels.
        let src = lcg_pixels(198, n, 0xfeed_face_0000_0001_u64 + index as u64);
        assert_eq!(src.len(), 200 * n);

        // Reference: convert one pixel at a time on the same baked transform.
        let mut one_by_one = vec![0_u8; 200 * 3];
        for i in 0..200 {
            t.convert_u8(
                &src[i * n..(i + 1) * n],
                &mut one_by_one[i * 3..(i + 1) * 3],
            )?;
        }

        for count in [1_usize, 63, 64, 65, 127, 128, 129, 200] {
            let mut batch_dst = vec![0_u8; count * 3];
            t.convert_u8(&src[..count * n], &mut batch_dst)?;
            assert_eq!(
                batch_dst,
                one_by_one[..count * 3],
                "{name} chunking mismatch for prefix of {count} pixels"
            );
        }
    }
    Ok(())
}

/// Some profiles in old PDF files have tags that do not start on a multiple
/// of four, which readers put up with.
#[test]
fn icc_transform_reads_unaligned_tags() -> Result<(), Error> {
    let whole = include_bytes!("data/rgb_lut8_xyz.icc");
    let count = word(whole, 128);
    let start = 132 + 12 * count;
    let mut moved = whole[..start].to_vec();
    moved.extend_from_slice(&[0; 2]);
    moved.extend_from_slice(&whole[start..]);
    for i in 0..count {
        let at = 132 + 12 * i + 4;
        let offset = word(whole, at) as u32 + 2;
        moved[at..at + 4].copy_from_slice(&offset.to_be_bytes());
    }
    let size = moved.len() as u32;
    moved[..4].copy_from_slice(&size.to_be_bytes());
    let intent = RenderingIntent::RelativeColorimetric;
    let (a, b) = (
        IccTransform::parse(whole, intent)?,
        IccTransform::parse(&moved, intent)?,
    );
    for c in [[0.1, 0.5, 0.9], [0.8, 0.2, 0.4]] {
        assert_eq!(a.to_srgb(&c)?, b.to_srgb(&c)?);
    }
    Ok(())
}

#[test]
fn compensation_maps_the_darkest_colour_to_black() -> Result<(), Error> {
    let profiles: [(&[u8], usize); 3] = [
        (include_bytes!("data/rgb_mab_lab.icc"), 3),
        (include_bytes!("data/cmyk_lut16_lab.icc"), 4),
        (include_bytes!("data/gray_v2.icc"), 1),
    ];
    for (profile, components) in profiles {
        let darkest = vec![if components == 4 { 1.0 } else { 0.0 }; components];
        let white = vec![if components == 4 { 0.0 } else { 1.0 }; components];
        for intent in [
            RenderingIntent::Perceptual,
            RenderingIntent::RelativeColorimetric,
            RenderingIntent::Saturation,
        ] {
            let plain = IccTransform::parse(profile, intent)?;
            let stretched = IccTransform::parse_compensated(profile, intent, MAX_PROFILE_BYTES)?;
            let black = stretched.to_srgb(&darkest)?;
            assert!(black.iter().all(|value| *value <= 4), "{black:?}");
            assert_eq!(stretched.to_srgb(&white)?, plain.to_srgb(&white)?);
            // Bytes and numbers agree, and nothing gets lighter.
            let pixels: Vec<u8> = (0..=255_u8).flat_map(|v| vec![v; components]).collect();
            let (mut before, mut after) = (vec![0; 768], vec![0; 768]);
            plain.convert_u8(&pixels, &mut before)?;
            stretched.convert_u8(&pixels, &mut after)?;
            for (index, pixel) in pixels.chunks_exact(components).enumerate() {
                let samples: Vec<f32> = pixel.iter().map(|b| f32::from(*b) / 255.0).collect();
                let single = stretched.to_srgb(&samples)?;
                for (channel, value) in single.into_iter().enumerate() {
                    let at = index * 3 + channel;
                    assert!(after[at].abs_diff(value) <= 1);
                    assert!(after[at] <= before[at].saturating_add(1), "{index}");
                }
            }
        }
        // The medium as it is stays as it is.
        let absolute = RenderingIntent::AbsoluteColorimetric;
        let plain = IccTransform::parse(profile, absolute)?;
        let same = IccTransform::parse_compensated(profile, absolute, MAX_PROFILE_BYTES)?;
        assert_eq!(same.to_srgb(&darkest)?, plain.to_srgb(&darkest)?);
    }
    let dark = include_bytes!("data/rgb_mab_lab.icc");
    let intent = RenderingIntent::RelativeColorimetric;
    assert!(IccTransform::parse(dark, intent)?.to_srgb(&[0.; 3])?[0] > 10);
    Ok(())
}
