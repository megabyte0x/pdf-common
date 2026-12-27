use std::hint::black_box;

use moxcms::{ColorProfile, DataColorSpace, Layout, RenderingIntent, TransformOptions};
use pdfc_color::{IccRgb, IccTransform, Lab, RenderingIntent as PdfcIntent};

const V2: &[u8] = include_bytes!("../../../pdfc-color/tests/data/v2.icc");
const V4: &[u8] = include_bytes!("../../../pdfc-color/tests/data/v4.icc");
const RGB_LUT16: &[u8] = include_bytes!("../../../pdfc-color/tests/data/rgb_lut16_lab.icc");
const RGB_MAB: &[u8] = include_bytes!("../../../pdfc-color/tests/data/rgb_mab_lab.icc");
const CMYK_LUT8: &[u8] = include_bytes!("../../../pdfc-color/tests/data/cmyk_lut8_lab.icc");
const CMYK_LUT16: &[u8] = include_bytes!("../../../pdfc-color/tests/data/cmyk_lut16_lab.icc");
const CMYK_MAB: &[u8] = include_bytes!("../../../pdfc-color/tests/data/cmyk_mab_xyz.icc");

fn rgb_grid() -> Vec<[u8; 3]> {
    // Match the LittleCMS test grid, including samples around curve breakpoints.
    let levels = (0_u16..=16).map(|i| u8::try_from((i * 255 + 8) / 16).expect("8-bit level"));
    let mut pixels = Vec::with_capacity(17 * 17 * 17 + 6);
    for r in levels.clone() {
        for g in levels.clone() {
            for b in levels.clone() {
                pixels.push([r, g, b]);
            }
        }
    }
    pixels.extend([31, 32, 33, 63, 64, 65].map(|x| [x; 3]));
    pixels
}

fn cmyk_grid() -> Vec<[u8; 4]> {
    let levels = (0_u16..=7).map(|i| u8::try_from((i * 255 + 3) / 7).expect("8-bit level"));
    let mut pixels = Vec::with_capacity(8 * 8 * 8 * 8);
    for c in levels.clone() {
        for m in levels.clone() {
            for y in levels.clone() {
                for k in levels.clone() {
                    pixels.push([c, m, y, k]);
                }
            }
        }
    }
    pixels
}

fn check_parity(name: &str, actual: &[[u8; 3]], expected: &[[u8; 3]], max_allowed: u8) {
    assert_eq!(actual.len(), expected.len(), "{name} length");
    let worst = actual
        .as_flattened()
        .iter()
        .zip(expected.as_flattened())
        .map(|(&a, &b)| a.abs_diff(b))
        .max()
        .expect("nonempty grid");
    assert!(
        worst <= max_allowed,
        "{name} maximum channel error {worst} > {max_allowed}"
    );
}

pub(super) fn run(h: &mut Option<pdfc_bench::harness::Harness>) {
    let input = rgb_grid();
    let srgb = ColorProfile::new_srgb();
    #[cfg(feature = "industry-refs")]
    let lcms_srgb = lcms2::Profile::new_srgb();
    let rel_opts = TransformOptions {
        rendering_intent: RenderingIntent::RelativeColorimetric,
        ..TransformOptions::default()
    };

    for (name, profile) in [("icc-rgb/v2", V2), ("icc-rgb/v4", V4)] {
        let pdfc = IccRgb::parse(profile).expect("RGB matrix profile");
        #[cfg(feature = "industry-refs")]
        let lcms_src = lcms2::Profile::new_icc(profile).expect("lcms2 RGB profile");
        #[cfg(feature = "industry-refs")]
        let lcms_xform = lcms2::Transform::<[u8; 3], [u8; 3]>::new(
            &lcms_src,
            lcms2::PixelFormat::RGB_8,
            &lcms_srgb,
            lcms2::PixelFormat::RGB_8,
            lcms2::Intent::RelativeColorimetric,
        )
        .expect("lcms2 RGB transform");
        let mox = ColorProfile::new_from_slice(profile)
            .expect("RGB matrix profile")
            .create_transform_8bit(Layout::Rgb, &srgb, Layout::Rgb, rel_opts)
            .expect("RGB to sRGB transform");

        let ours = || {
            let mut output = vec![[0; 3]; input.len()];
            pdfc.convert_u8(black_box(input.as_flattened()), output.as_flattened_mut())
                .expect("matching RGB buffers");
            output
        };
        #[cfg(feature = "industry-refs")]
        let lcms_ref = || {
            let mut output = vec![[0; 3]; input.len()];
            lcms_xform.transform_pixels(black_box(&input), &mut output);
            output
        };
        let mox_ctx = || {
            let mut output = vec![[0; 3]; input.len()];
            mox.transform(black_box(input.as_flattened()), output.as_flattened_mut())
                .expect("matching RGB buffers");
            output
        };

        let out = ours();
        #[cfg(feature = "industry-refs")]
        check_parity(name, &out, &lcms_ref(), 2);
        check_parity(name, &out, &mox_ctx(), 2);
        if let Some(h) = h {
            let mut g = h.group(name);
            g.ours("pdfc-color", ours);
            #[cfg(feature = "industry-refs")]
            g.reference("lcms2", lcms_ref);
            g.context("moxcms", mox_ctx);
        }
    }

    for (name, profile) in [
        ("icc-lut/rgb-lut16", RGB_LUT16),
        ("icc-lut/rgb-mab", RGB_MAB),
    ] {
        let pdfc = IccTransform::parse(profile, PdfcIntent::RelativeColorimetric).expect("RGB LUT");
        #[cfg(feature = "industry-refs")]
        let lcms_src = lcms2::Profile::new_icc(profile).expect("lcms2 RGB LUT profile");
        #[cfg(feature = "industry-refs")]
        let lcms_xform = lcms2::Transform::<[u8; 3], [u8; 3]>::new(
            &lcms_src,
            lcms2::PixelFormat::RGB_8,
            &lcms_srgb,
            lcms2::PixelFormat::RGB_8,
            lcms2::Intent::RelativeColorimetric,
        )
        .expect("lcms2 RGB LUT transform");
        let mox = ColorProfile::new_from_slice(profile)
            .expect("RGB LUT profile")
            .create_transform_8bit(Layout::Rgb, &srgb, Layout::Rgb, rel_opts)
            .expect("RGB LUT to sRGB transform");

        let ours = || {
            let mut output = vec![[0; 3]; input.len()];
            pdfc.convert_u8(black_box(input.as_flattened()), output.as_flattened_mut())
                .expect("matching RGB buffers");
            output
        };
        #[cfg(feature = "industry-refs")]
        let lcms_ref = || {
            let mut output = vec![[0; 3]; input.len()];
            lcms_xform.transform_pixels(black_box(&input), &mut output);
            output
        };
        let mox_ctx = || {
            let mut output = vec![[0; 3]; input.len()];
            mox.transform(black_box(input.as_flattened()), output.as_flattened_mut())
                .expect("matching RGB buffers");
            output
        };

        let out = ours();
        // LittleCMS's default 8-bit optimizer re-bakes multi-stage mAB LUTs (diff <= 4);
        // moxcms re-bakes LUT profiles into a 33^3 8-bit grid (diff <= 16).
        #[cfg(feature = "industry-refs")]
        check_parity(name, &out, &lcms_ref(), 4);
        check_parity(name, &out, &mox_ctx(), 16);
        if let Some(h) = h {
            let mut g = h.group(name);
            g.ours("pdfc-color", ours);
            #[cfg(feature = "industry-refs")]
            g.reference("lcms2", lcms_ref);
            g.context("moxcms", mox_ctx);
        }
    }

    let cmyk_input = cmyk_grid();
    for (name, profile) in [
        ("icc-cmyk/lut8", CMYK_LUT8),
        ("icc-cmyk/lut16", CMYK_LUT16),
        ("icc-cmyk/mab", CMYK_MAB),
    ] {
        let pdfc =
            IccTransform::parse(profile, PdfcIntent::RelativeColorimetric).expect("CMYK LUT");
        #[cfg(feature = "industry-refs")]
        let lcms_src = lcms2::Profile::new_icc(profile).expect("lcms2 CMYK profile");
        #[cfg(feature = "industry-refs")]
        let lcms_xform = lcms2::Transform::<[u8; 4], [u8; 3]>::new(
            &lcms_src,
            lcms2::PixelFormat::CMYK_8,
            &lcms_srgb,
            lcms2::PixelFormat::RGB_8,
            lcms2::Intent::RelativeColorimetric,
        )
        .expect("lcms2 CMYK transform");
        let mox = ColorProfile::new_from_slice(profile)
            .expect("CMYK LUT profile")
            .create_transform_8bit(Layout::Rgba, &srgb, Layout::Rgb, rel_opts)
            .expect("CMYK to sRGB transform");

        let ours = || {
            let mut output = vec![[0; 3]; cmyk_input.len()];
            pdfc.convert_u8(
                black_box(cmyk_input.as_flattened()),
                output.as_flattened_mut(),
            )
            .expect("matching CMYK buffers");
            output
        };
        #[cfg(feature = "industry-refs")]
        let lcms_ref = || {
            let mut output = vec![[0; 3]; cmyk_input.len()];
            lcms_xform.transform_pixels(black_box(&cmyk_input), &mut output);
            output
        };
        let mox_ctx = || {
            let mut output = vec![[0; 3]; cmyk_input.len()];
            mox.transform(
                black_box(cmyk_input.as_flattened()),
                output.as_flattened_mut(),
            )
            .expect("matching CMYK buffers");
            output
        };

        let out = ours();
        // LittleCMS's default 8-bit optimizer re-bakes multi-stage mAB LUTs (diff <= 4);
        // moxcms re-bakes LUT profiles into a 33^3 8-bit grid (diff <= 16).
        #[cfg(feature = "industry-refs")]
        check_parity(name, &out, &lcms_ref(), 4);
        check_parity(name, &out, &mox_ctx(), 16);
        if let Some(h) = h {
            let mut g = h.group(name);
            g.ours("pdfc-color", ours);
            #[cfg(feature = "industry-refs")]
            g.reference("lcms2", lcms_ref);
            g.context("moxcms", mox_ctx);
        }
    }

    // CIE Lab (D50) -> sRGB on 4,919 encoded Lab pixels (matching ICC 8-bit Lab encoding).
    let lab_pdfc = Lab::new(
        [0.9642, 1.0, 0.8249],
        [0.0; 3],
        [-128.0, 127.0, -128.0, 127.0],
    )
    .expect("D50 Lab");
    #[cfg(feature = "industry-refs")]
    let lcms_lab =
        lcms2::Profile::new_lab4_context(lcms2::GlobalContext::new(), lcms2::CIExyY::d50())
            .expect("lcms2 Lab4 profile");
    #[cfg(feature = "industry-refs")]
    let lcms_lab_xform = lcms2::Transform::<[u8; 3], [u8; 3]>::new(
        &lcms_lab,
        lcms2::PixelFormat::Lab_8,
        &lcms_srgb,
        lcms2::PixelFormat::RGB_8,
        lcms2::Intent::RelativeColorimetric,
    )
    .expect("lcms2 Lab transform");
    let mut lab_profile = ColorProfile::new_lab();
    lab_profile.pcs = DataColorSpace::Lab;
    let lab_mox = lab_profile
        .create_transform_8bit(Layout::Rgb, &srgb, Layout::Rgb, rel_opts)
        .expect("Lab to sRGB transform");
    let ours = || {
        let mut output = vec![[0; 3]; input.len()];
        lab_pdfc
            .convert_u8(black_box(input.as_flattened()), output.as_flattened_mut())
            .expect("matching Lab buffers");
        output
    };
    #[cfg(feature = "industry-refs")]
    let lcms_ref = || {
        let mut output = vec![[0; 3]; input.len()];
        lcms_lab_xform.transform_pixels(black_box(&input), &mut output);
        output
    };
    let mox_ctx = || {
        let mut output = vec![[0; 3]; input.len()];
        lab_mox
            .transform(black_box(input.as_flattened()), output.as_flattened_mut())
            .expect("matching Lab buffers");
        output
    };
    let out = ours();
    // Both lcms2 and moxcms use ICC v4 8-bit Lab encoding + 8-bit fast-path grid;
    // pdfc-color maps [0..255] linearly onto [-128..127], differing by <= 16 in steep dark sRGB.
    #[cfg(feature = "industry-refs")]
    check_parity("lab/d50 (lcms2)", &out, &lcms_ref(), 16);
    check_parity("lab/d50 (moxcms)", &out, &mox_ctx(), 16);
    if let Some(h) = h {
        let mut g = h.group("lab/d50");
        g.ours("pdfc-color", ours);
        #[cfg(feature = "industry-refs")]
        g.reference("lcms2", lcms_ref);
        g.context("moxcms", mox_ctx);
    }
}
