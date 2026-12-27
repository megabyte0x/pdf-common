//! Original packed rows, calibrated/Lab vectors, PDF functions, and tint spaces.
use pdfc_color::{
    AlternateSpace, CalGray, ColorSpace, DeviceN, Error, Function, IccTransform, Indexed, Lab,
    MAX_COLORANT_NAME_BYTES, MAX_DEVICEN_COMPONENTS, MAX_FUNCTION_BYTES, MAX_FUNCTION_DEPTH,
    MAX_FUNCTION_OUTPUTS, MAX_FUNCTION_VALUES, MAX_PS_NESTING, MAX_PS_PROGRAM_BYTES, MAX_PS_STACK,
    MAX_PS_STEPS, MAX_PS_TOKENS, MAX_SAMPLED_INPUTS, MAX_STITCH_FUNCTIONS, RenderingIntent,
    SampledParams, Separation, StitchingParams,
};

#[test]
fn two_bit_rows_with_padding() -> Result<(), Error> {
    let palette = Indexed::new(3, &[1, 2, 3, 80, 0, 0, 0, 90, 0, 0, 0, 100])?;
    let mut pixels = Vec::new();
    for row in [0b0001_1011_u8, 0b1110_0100] {
        for shift in [6, 4, 2] {
            pixels.push(palette.rgb(f32::from((row >> shift) & 3))?);
        }
    }
    assert_eq!(
        pixels,
        [
            [1, 2, 3],
            [80, 0, 0],
            [0, 90, 0],
            [0, 0, 100],
            [0, 90, 0],
            [80, 0, 0]
        ]
    );
    assert_eq!(palette.rgb(1.49)?, [80, 0, 0]);
    assert_eq!(palette.rgb(1.5)?, [0, 90, 0]);
    Ok(())
}

#[test]
fn palette_bounds() -> Result<(), Error> {
    let mut table = [0; 768];
    table[765..].copy_from_slice(&[4, 5, 6]);
    let full = Indexed::new(255, &table)?;
    assert_eq!(full.hival(), 255);
    assert_eq!(full.rgb(f32::MAX)?, [4, 5, 6]);
    assert_eq!(full.rgb(f32::MIN)?, [0; 3]);
    assert_eq!(Indexed::new(0, &[7; 3])?.rgb(9.)?, [7; 3]);
    for high in [256, usize::MAX] {
        assert_eq!(Indexed::new(high, &[]).err(), Some(Error::Limit));
    }
    for len in [0, 2, 4] {
        assert_eq!(Indexed::new(0, &table[..len]).err(), Some(Error::Malformed));
    }
    assert_eq!(
        Indexed::new(255, &table[..767]).err(),
        Some(Error::Malformed)
    );
    Ok(())
}

const D50: [f32; 3] = [0.96422, 1., 0.82521];

#[test]
fn invalid_parameters() -> Result<(), Error> {
    let gray = CalGray::new(D50, [0.; 3], 1.)?;
    let palette = Indexed::new(0, &[0; 3])?;
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(gray.rgb(bad), Err(Error::Malformed));
        assert_eq!(palette.rgb(bad), Err(Error::Malformed));
    }
    for bad in [0., -1., f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(
            CalGray::new(D50, [0.; 3], bad).err(),
            Some(Error::Malformed)
        );
        for i in 0..3 {
            let mut white = D50;
            white[i] = bad;
            assert_eq!(
                CalGray::new(white, [0.; 3], 1.).err(),
                Some(Error::Malformed)
            );
            let mut black = [0.; 3];
            black[i] = bad;
            if bad != 0. {
                assert_eq!(CalGray::new(D50, black, 1.).err(), Some(Error::Malformed));
            }
        }
    }
    assert_eq!(
        CalGray::new([1., 1_f32.next_up(), 1.], [0.; 3], 1.).err(),
        Some(Error::Malformed)
    );
    assert_eq!(
        CalGray::new(D50, [0., 0.01, 0.], 1.).err(),
        Some(Error::Unsupported)
    );
    Ok(())
}

#[test]
fn calibrated_samples() -> Result<(), Error> {
    let gray = CalGray::new([0.95047, 1., 1.08883], [0.; 3], 1.)?;
    for (sample, expected) in [
        (-1., 0),
        (0., 0),
        (0.001, 3),
        (0.18, 118),
        (0.5, 188),
        (1., 255),
        (2., 255),
    ] {
        assert_eq!(gray.rgb(sample)?, [expected; 3]);
    }
    assert_eq!(CalGray::new(D50, [0.; 3], 2.2)?.rgb(0.5)?, [128; 3]);
    Ok(())
}

// Apply the Bradford D50 to D65 matrix and the XYZ to linear sRGB matrix.
// Compare in linear light using the inverse transfer at half-code boundaries.
#[test]
fn d50_ramp() -> Result<(), Error> {
    let gray = CalGray::new(D50, [0.; 3], 2.)?;
    for step in 0..=255 {
        let sample = step as f32 / 255.;
        let [x, y, z] = D50.map(|v| f64::from(v) * f64::from(sample).powi(2));
        let a = 0.955_576_6 * x - 0.023_039_3 * y + 0.063_163_6 * z;
        let b = -0.028_289_5 * x + 1.009_941_6 * y + 0.021_007_7 * z;
        let c = 0.012_298_2 * x - 0.020_483_0 * y + 1.329_909_8 * z;
        let linear = [
            3.240_454_2 * a - 1.537_138_5 * b - 0.498_531_4 * c,
            -0.969_266 * a + 1.876_010_8 * b + 0.041_556 * c,
            0.055_643_4 * a - 0.204_025_9 * b + 1.057_225_2 * c,
        ];
        for (code, value) in gray.rgb(sample)?.into_iter().zip(linear) {
            let inverse = |offset: f64| {
                let v = (f64::from(code) + offset) / 255.;
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            assert!(
                (inverse(-0.5)..=inverse(0.5)).contains(&value),
                "step {step}"
            );
        }
    }
    Ok(())
}

#[test]
fn lab_matches_littlecms_d50_and_adapts_whitepoints() -> Result<(), Error> {
    let lab_d50 = Lab::new(D50, [0.; 3], [-100., 100., -100., 100.])?;
    assert_eq!(
        lab_d50.range().map(f32::to_bits),
        [-100., 100., -100., 100.].map(f32::to_bits)
    );
    let patches: [[f32; 3]; 13] = [
        [0., 0., 0.],
        [25., 0., 0.],
        [50., 0., 0.],
        [75., 0., 0.],
        [100., 0., 0.],
        [50., 40., 0.],
        [50., -40., 0.],
        [50., 0., 40.],
        [50., 0., -40.],
        [60., 30., 50.],
        [70., -35., 30.],
        [40., 25., -45.],
        [85., -15., 65.],
    ];
    let expected = include_bytes!("data/lab_d50.rgb");
    assert_eq!(patches.len() * 3, expected.len());
    let mut worst = 0_u8;
    for (patch, reference) in patches.into_iter().zip(expected.as_chunks::<3>().0) {
        let actual = lab_d50.to_srgb(patch)?;
        assert_eq!(actual, lab_d50.rgb(patch)?);
        for (v, &target) in actual.into_iter().zip(reference) {
            let diff = v.abs_diff(target);
            assert!(
                diff <= 2,
                "Lab {patch:?} -> {actual:?}, expected {reference:?} (diff {diff})"
            );
            worst = worst.max(diff);
        }
    }
    eprintln!("lab_d50: max channel diff vs LittleCMS = {worst}");

    // D65 and warm Illuminant A both adapt neutrals (a*=0, b*=0) to neutral sRGB.
    let lab_d65 = Lab::new([0.95047, 1., 1.08883], [0.; 3], [-128., 127., -128., 127.])?;
    let lab_a = Lab::new(
        [1.0985, 1., 0.35585],
        [0.01, 0.01, 0.01],
        [-100., 100., -100., 100.],
    )?;
    for l in [0., 25., 50., 75., 100.] {
        let g65 = lab_d65.to_srgb([l, 0., 0.])?;
        let ga = lab_a.to_srgb([l, 0., 0.])?;
        assert_eq!(g65[0], g65[1]);
        assert_eq!(g65[1], g65[2]);
        assert_eq!(ga[0], ga[1]);
        assert_eq!(ga[1], ga[2]);
        assert!(g65[0].abs_diff(ga[0]) <= 1);
    }

    // Range and L* clamping.
    let narrow = Lab::new(D50, [0.; 3], [-20., 30., -10., 40.])?;
    assert_eq!(
        narrow.to_srgb([50., -90., 120.])?,
        narrow.to_srgb([50., -20., 40.])?
    );
    assert_eq!(narrow.to_srgb([-10., 0., 0.])?, [0; 3]);
    assert_eq!(narrow.to_srgb([150., 0., 0.])?, [255; 3]);
    Ok(())
}

#[test]
fn lab_rejects_invalid_parameters() -> Result<(), Error> {
    let valid_range = [-100., 100., -100., 100.];
    for bad in [0., -1., f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(
            Lab::new([bad, 1., 0.8], [0.; 3], valid_range).err(),
            Some(Error::Malformed)
        );
        assert_eq!(
            Lab::new([0.9, 1., bad], [0.; 3], valid_range).err(),
            Some(Error::Malformed)
        );
    }
    assert_eq!(
        Lab::new([0.96, 1_f32.next_up(), 0.82], [0.; 3], valid_range).err(),
        Some(Error::Malformed)
    );
    // BlackPoint negative, nonfinite, or >= WhitePoint.
    assert_eq!(
        Lab::new(D50, [-0.01, 0., 0.], valid_range).err(),
        Some(Error::Malformed)
    );
    assert_eq!(
        Lab::new(D50, [0., 1., 0.], valid_range).err(),
        Some(Error::Malformed)
    );
    assert_eq!(
        Lab::new(D50, [D50[0], 0., 0.], valid_range).err(),
        Some(Error::Malformed)
    );
    // Inverted or nonfinite ranges.
    assert_eq!(
        Lab::new(D50, [0.; 3], [10., -10., -100., 100.]).err(),
        Some(Error::Malformed)
    );
    assert_eq!(
        Lab::new(D50, [0.; 3], [-100., 100., 5., 4.]).err(),
        Some(Error::Malformed)
    );
    assert_eq!(
        Lab::new(D50, [0.; 3], [f32::NAN, 1., 0., 1.]).err(),
        Some(Error::Malformed)
    );
    // Degenerate white point whose Bradford cone response is nonpositive.
    assert_eq!(
        Lab::new([0.001, 1., 100.], [0.; 3], valid_range).err(),
        Some(Error::Malformed)
    );
    // Nonfinite samples.
    let lab = Lab::new(D50, [0.; 3], valid_range)?;
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(lab.to_srgb([bad, 0., 0.]), Err(Error::Malformed));
        assert_eq!(lab.to_srgb([50., bad, 0.]), Err(Error::Malformed));
        assert_eq!(lab.to_srgb([50., 0., bad]), Err(Error::Malformed));
    }
    Ok(())
}

#[test]
fn function_type2_exponential_and_bounds() -> Result<(), Error> {
    let f = Function::exponential(
        [0., 1.],
        Some(&[[0., 1.], [0.1, 0.9], [0., 1.]]),
        &[1., 0., 0.5],
        &[0., 1., 1.5],
        2.,
    )?;
    assert_eq!(f.inputs(), 1);
    assert_eq!(f.outputs(), 3);
    assert_eq!(f.eval(&[0.])?, vec![1., 0.1, 0.5]);
    assert_eq!(f.eval(&[1.])?, vec![0., 0.9, 1.]);
    let mid = f.eval(&[0.5])?;
    assert!((mid[0] - 0.75).abs() < 1e-6);
    assert!((mid[1] - 0.25).abs() < 1e-6);
    assert!((mid[2] - 0.75).abs() < 1e-6);
    // Clamping outside domain.
    assert_eq!(f.eval(&[-5.])?, f.eval(&[0.])?);
    assert_eq!(f.eval(&[5.])?, f.eval(&[1.])?);

    // Negative exponent on positive domain is valid; spanning 0 is malformed.
    let inv = Function::exponential([1., 4.], None, &[0.], &[1.], -1.)?;
    assert!((inv.eval(&[2.])?[0] - 0.5).abs() < 1e-6);
    assert_eq!(
        Function::exponential([0., 1.], None, &[0.], &[1.], -1.).err(),
        Some(Error::Malformed)
    );
    // Non-integer exponent on negative domain is malformed.
    assert_eq!(
        Function::exponential([-1., 1.], None, &[0.], &[1.], 0.5).err(),
        Some(Error::Malformed)
    );
    // Exact MAX_FUNCTION_OUTPUTS cap and +1 rejection.
    let max_c = vec![0.; MAX_FUNCTION_OUTPUTS];
    assert!(Function::exponential([0., 1.], None, &max_c, &max_c, 1.).is_ok());
    let over_c = vec![0.; MAX_FUNCTION_OUTPUTS + 1];
    assert_eq!(
        Function::exponential([0., 1.], None, &over_c, &over_c, 1.).err(),
        Some(Error::Limit)
    );
    Ok(())
}

#[test]
fn function_type0_sampled_bit_depths_axes_and_limits() -> Result<(), Error> {
    // Verify all 8 PDF bit depths (1, 2, 4, 8, 12, 16, 24, 32) on a 2-point ramp [0 -> 1].
    for (bps, bytes) in [
        (1_u8, vec![0b0100_0000_u8]),
        (2, vec![0b0011_0000]),
        (4, vec![0x0F]),
        (8, vec![0x00, 0xFF]),
        (12, vec![0x00, 0x0F, 0xFF]),
        (16, vec![0x00, 0x00, 0xFF, 0xFF]),
        (24, vec![0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF]),
        (32, vec![0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF]),
    ] {
        let f = Function::sampled(SampledParams {
            domain: &[[0., 1.]],
            range: &[[0., 1.]],
            size: &[2],
            bits_per_sample: bps,
            order: 1,
            encode: None,
            decode: None,
            samples: &bytes,
        })?;
        assert!((f.eval(&[0.])?[0] - 0.).abs() < 1e-5, "bps {bps}");
        assert!((f.eval(&[0.5])?[0] - 0.5).abs() < 1e-5, "bps {bps}");
        assert!((f.eval(&[1.])?[0] - 1.).abs() < 1e-5, "bps {bps}");
    }

    // 2D sampled grid verifying PDF axis layout (first input varies MOST rapidly)
    // and reversed Encode on the second axis.
    // Grid size [2, 2]: samples in order (x=0,y=0), (x=1,y=0), (x=0,y=1), (x=1,y=1).
    let samples = [0_u8, 60, 120, 240];
    let f2 = Function::sampled(SampledParams {
        domain: &[[0., 1.], [0., 1.]],
        range: &[[0., 255.]],
        size: &[2, 2],
        bits_per_sample: 8,
        order: 3,
        encode: Some(&[[0., 1.], [1., 0.]]),
        decode: Some(&[[0., 255.]]),
        samples: &samples,
    })?;
    // Because y Encode is reversed [1, 0], y=0 reads row 1 (120, 240), y=1 reads row 0 (0, 60).
    assert!((f2.eval(&[0., 0.])?[0] - 120.).abs() < 1e-4);
    assert!((f2.eval(&[1., 0.])?[0] - 240.).abs() < 1e-4);
    assert!((f2.eval(&[0., 1.])?[0] - 0.).abs() < 1e-4);
    assert!((f2.eval(&[1., 1.])?[0] - 60.).abs() < 1e-4);
    assert!((f2.eval(&[0.5, 0.5])?[0] - 105.).abs() < 1e-4);

    // Invalid grids & parameters.
    assert_eq!(
        Function::sampled(SampledParams {
            domain: &[[0., 1.]],
            range: &[[0., 1.]],
            size: &[0],
            bits_per_sample: 8,
            order: 1,
            encode: None,
            decode: None,
            samples: &[0],
        })
        .err(),
        Some(Error::Malformed)
    );
    assert_eq!(
        Function::sampled(SampledParams {
            domain: &[[0., 1.]],
            range: &[[0., 1.]],
            size: &[2],
            bits_per_sample: 7,
            order: 1,
            encode: None,
            decode: None,
            samples: &[0, 0],
        })
        .err(),
        Some(Error::Malformed)
    );
    assert_eq!(
        Function::sampled(SampledParams {
            domain: &[[0., 1.]],
            range: &[[0., 1.]],
            size: &[2],
            bits_per_sample: 8,
            order: 2,
            encode: None,
            decode: None,
            samples: &[0, 0],
        })
        .err(),
        Some(Error::Malformed)
    );
    // Truncated sample stream.
    assert_eq!(
        Function::sampled(SampledParams {
            domain: &[[0., 1.]],
            range: &[[0., 1.]],
            size: &[3],
            bits_per_sample: 8,
            order: 1,
            encode: None,
            decode: None,
            samples: &[0, 128],
        })
        .err(),
        Some(Error::Malformed)
    );

    // Exact dimension limit: MAX_SAMPLED_INPUTS (8) passes, 9 fails with Limit.
    let d8 = [[0., 1.]; MAX_SAMPLED_INPUTS];
    let s8 = [1_u32; MAX_SAMPLED_INPUTS];
    assert!(
        Function::sampled(SampledParams {
            domain: &d8,
            range: &[[0., 1.]],
            size: &s8,
            bits_per_sample: 8,
            order: 1,
            encode: None,
            decode: None,
            samples: &[128],
        })
        .is_ok()
    );
    let d9 = [[0., 1.]; MAX_SAMPLED_INPUTS + 1];
    let s9 = [1_u32; MAX_SAMPLED_INPUTS + 1];
    assert_eq!(
        Function::sampled(SampledParams {
            domain: &d9,
            range: &[[0., 1.]],
            size: &s9,
            bits_per_sample: 8,
            order: 1,
            encode: None,
            decode: None,
            samples: &[128],
        })
        .err(),
        Some(Error::Limit)
    );
    // Exact MAX_FUNCTION_VALUES + 1 fails with Limit before allocating.
    assert_eq!(
        Function::sampled(SampledParams {
            domain: &[[0., 1.]],
            range: &[[0., 1.]],
            size: &[(MAX_FUNCTION_VALUES + 1) as u32],
            bits_per_sample: 1,
            order: 1,
            encode: None,
            decode: None,
            samples: &[],
        })
        .err(),
        Some(Error::Limit)
    );
    // Oversized sample buffer fails with Limit.
    let huge = vec![0_u8; MAX_FUNCTION_BYTES + 1];
    assert_eq!(
        Function::sampled(SampledParams {
            domain: &[[0., 1.]],
            range: &[[0., 1.]],
            size: &[1],
            bits_per_sample: 8,
            order: 1,
            encode: None,
            decode: None,
            samples: &huge,
        })
        .err(),
        Some(Error::Limit)
    );
    Ok(())
}

#[test]
fn function_type3_stitching_and_depth_limits() -> Result<(), Error> {
    let seg0 = Function::exponential([0., 1.], None, &[0., 1.], &[1., 0.], 1.)?;
    let seg1 = Function::exponential([0., 1.], None, &[1., 0.], &[0.5, 0.5], 1.)?;
    let stitch = Function::stitching(StitchingParams {
        domain: [0., 1.],
        range: Some(&[[0., 1.], [0., 1.]]),
        functions: vec![seg0, seg1],
        bounds: &[0.4],
        encode: &[[0., 1.], [0., 1.]],
    })?;
    assert!((stitch.eval(&[0.])?[0] - 0.).abs() < 1e-6);
    assert!((stitch.eval(&[0.2])?[0] - 0.5).abs() < 1e-6);
    assert!((stitch.eval(&[0.4])?[0] - 1.).abs() < 1e-6);
    assert!((stitch.eval(&[0.7])?[0] - 0.75).abs() < 1e-6);
    assert!((stitch.eval(&[1.])?[0] - 0.5).abs() < 1e-6);

    // Exact MAX_FUNCTION_DEPTH passes, one deeper returns Limit.
    let mut nested = Function::exponential([0., 1.], None, &[0.], &[1.], 1.)?;
    for _ in 1..MAX_FUNCTION_DEPTH {
        nested = Function::stitching(StitchingParams {
            domain: [0., 1.],
            range: None,
            functions: vec![nested],
            bounds: &[],
            encode: &[[0., 1.]],
        })?;
    }
    assert!((nested.eval(&[0.25])?[0] - 0.25).abs() < 1e-6);
    assert_eq!(
        Function::stitching(StitchingParams {
            domain: [0., 1.],
            range: None,
            functions: vec![nested],
            bounds: &[],
            encode: &[[0., 1.]],
        })
        .err(),
        Some(Error::Limit)
    );

    // Exact MAX_STITCH_FUNCTIONS passes, +1 returns Limit.
    let leaf = Function::exponential([0., 1.], None, &[0.], &[1.], 1.)?;
    let bounds_ok: Vec<f32> = (1..MAX_STITCH_FUNCTIONS)
        .map(|i| i as f32 / MAX_STITCH_FUNCTIONS as f32)
        .collect();
    let enc_ok = vec![[0., 1.]; MAX_STITCH_FUNCTIONS];
    assert!(
        Function::stitching(StitchingParams {
            domain: [0., 1.],
            range: None,
            functions: vec![leaf.clone(); MAX_STITCH_FUNCTIONS],
            bounds: &bounds_ok,
            encode: &enc_ok,
        })
        .is_ok()
    );
    let bounds_over: Vec<f32> = (1..=MAX_STITCH_FUNCTIONS)
        .map(|i| i as f32 / (MAX_STITCH_FUNCTIONS + 1) as f32)
        .collect();
    let enc_over = vec![[0., 1.]; MAX_STITCH_FUNCTIONS + 1];
    assert_eq!(
        Function::stitching(StitchingParams {
            domain: [0., 1.],
            range: None,
            functions: vec![leaf; MAX_STITCH_FUNCTIONS + 1],
            bounds: &bounds_over,
            encode: &enc_over,
        })
        .err(),
        Some(Error::Limit)
    );
    Ok(())
}

#[test]
fn function_type4_postscript_ops_and_limits() -> Result<(), Error> {
    // Spot color CMYK tint program with comments, stack manipulation, and conditional.
    let ps = Function::postscript(
        &[[0., 1.]],
        &[[0., 1.], [0., 1.], [0., 1.], [0., 1.]],
        b"{ % spot orange\n dup 0.5 lt { 0.0 exch 0.8 mul dup 1.2 mul 0.0 } { dup 0.1 mul exch dup 0.9 mul exch 0.7 mul 0.05 } ifelse }",
    )?;
    let low = ps.eval(&[0.25])?;
    assert!((low[0] - 0.).abs() < 1e-5);
    assert!((low[1] - 0.2).abs() < 1e-5);
    assert!((low[2] - 0.24).abs() < 1e-5);
    assert!((low[3] - 0.).abs() < 1e-5);
    let high = ps.eval(&[1.])?;
    assert!((high[0] - 0.1).abs() < 1e-5);
    assert!((high[1] - 0.9).abs() < 1e-5);
    assert!((high[2] - 0.7).abs() < 1e-5);
    assert!((high[3] - 0.05).abs() < 1e-5);

    // Verify PostScript-specific semantics: round(-1.5) == -1, atan in [0, 360), roll, bitshift.
    let math = Function::postscript(
        &[[-10., 10.]],
        &[[-10., 10.], [0., 360.], [0., 100.], [0., 100.]],
        b"{ pop -1.5 round  -1 0 atan  1 2 3 3 1 roll pop pop  4 2 bitshift }",
    )?;
    let res = math.eval(&[0.])?;
    assert!((res[0] - (-1.)).abs() < 1e-5);
    assert!((res[1] - 270.).abs() < 1e-4);
    assert!((res[2] - 3.).abs() < 1e-5);
    assert!((res[3] - 16.).abs() < 1e-5);

    // Exercise remaining arithmetic, trig, bitwise, stack, and integer-overflow promotion ops.
    let extra = Function::postscript(
        &[[0., 1.]],
        &[[-100., 100.], [-100., 100.], [-100., 100.], [-100., 100.]],
        b"{ pop 90 sin 0 cos add  9 sqrt 100 log add  -3.7 truncate abs 7 3 idiv 7 3 mod add add  1 2 2 copy pop pop pop 0 index add 5 3 and 2 or 1 xor not neg cvi cvr add }",
    )?;
    let ex = extra.eval(&[0.])?;
    assert!((ex[0] - 2.).abs() < 1e-5); // sin(90) + cos(0) = 2
    assert!((ex[1] - 5.).abs() < 1e-5); // sqrt(9) + log10(100) = 5
    assert!((ex[2] - 6.).abs() < 1e-5); // abs(-3) + (2 + 1) = 6
    assert!((ex[3] - 5.).abs() < 1e-5); // (1 + 1) + (-(!(((5 & 3) | 2) ^ 1))) = 2 + 3 = 5

    // 4D sampled interpolation (verifying multi-axis strides).
    let mut grid4 = vec![0_u8; 16];
    for i3 in 0..2 {
        for i2 in 0..2 {
            for i1 in 0..2 {
                for i0 in 0..2 {
                    let idx = i0 + 2 * (i1 + 2 * (i2 + 2 * i3));
                    grid4[idx] = (i0 * 10 + i1 * 20 + i2 * 40 + i3 * 80) as u8;
                }
            }
        }
    }
    let f4 = Function::sampled(SampledParams {
        domain: &[[0., 1.]; 4],
        range: &[[0., 255.]],
        size: &[2, 2, 2, 2],
        bits_per_sample: 8,
        order: 1,
        encode: None,
        decode: Some(&[[0., 255.]]),
        samples: &grid4,
    })?;
    assert!((f4.eval(&[0.5, 0.25, 0.75, 0.5])?[0] - (5. + 5. + 30. + 40.)).abs() < 1e-4);

    // Runtime & syntax rejections.
    let div0 = Function::postscript(&[[0., 1.]], &[[0., 1.]], b"{ 0 div }")?;
    assert_eq!(div0.eval(&[1.]), Err(Error::Malformed));
    let bad_stack = Function::postscript(&[[0., 1.]], &[[0., 1.]], b"{ dup }")?;
    assert_eq!(bad_stack.eval(&[0.5]), Err(Error::Malformed));
    assert_eq!(
        Function::postscript(&[[0., 1.]], &[[0., 1.]], b"{ unknown_op }").err(),
        Some(Error::Malformed)
    );
    assert_eq!(
        Function::postscript(&[[0., 1.]], &[[0., 1.]], b"{ 1 add").err(),
        Some(Error::Malformed)
    );

    // Exact program size, token, nesting, stack, and step limits.
    let mut big_prog = vec![b' '; MAX_PS_PROGRAM_BYTES + 1];
    big_prog[0] = b'{';
    big_prog[MAX_PS_PROGRAM_BYTES] = b'}';
    assert_eq!(
        Function::postscript(&[[0., 1.]], &[[0., 1.]], &big_prog).err(),
        Some(Error::Limit)
    );

    let mut deep = vec![b'{'; MAX_PS_NESTING + 2];
    deep.extend(std::iter::repeat_n(b'}', MAX_PS_NESTING + 2));
    assert_eq!(
        Function::postscript(&[[0., 1.]], &[[0., 1.]], &deep).err(),
        Some(Error::Limit)
    );

    let mut too_many_tokens = b"{ ".to_vec();
    for _ in 0..=MAX_PS_TOKENS {
        too_many_tokens.extend_from_slice(b"1 ");
    }
    too_many_tokens.push(b'}');
    assert_eq!(
        Function::postscript(&[[0., 1.]], &[[0., 1.]], &too_many_tokens).err(),
        Some(Error::Limit)
    );

    let mut stack_overflow = b"{ ".to_vec();
    for _ in 0..MAX_PS_STACK {
        stack_overflow.extend_from_slice(b"dup ");
    }
    stack_overflow.push(b'}');
    let f_stack = Function::postscript(&[[0., 1.]], &[[0., 1.]], &stack_overflow)?;
    assert_eq!(f_stack.eval(&[0.5]), Err(Error::Limit));

    // Step exhaustion via nested conditional calls without blowing token limit:
    // 256 dup/pop pairs = 512 ops * (MAX_PS_STEPS / 512 + 1) calls > MAX_PS_STEPS.
    let mut step_small = b"{ { ".to_vec();
    for _ in 0..256 {
        step_small.extend_from_slice(b"dup pop ");
    }
    step_small.extend_from_slice(b"} ");
    for _ in 0..=MAX_PS_STEPS / 512 {
        step_small.extend_from_slice(b"dup true exch if ");
    }
    step_small.extend_from_slice(b"pop }");
    let f_steps = Function::postscript(&[[0., 1.]], &[[0., 1.]], &step_small)?;
    assert_eq!(f_steps.eval(&[0.5]), Err(Error::Limit));
    Ok(())
}

#[test]
fn separation_devicen_endpoints_and_recursive_alternates() -> Result<(), Error> {
    // 1. Separation with Type 2 exponential tint into DeviceRGB.
    let tint_rgb = Function::exponential([0., 1.], None, &[1., 1., 1.], &[0.8, 0.2, 0.0], 1.)?;
    let spot = Separation::new(b"PANTONE 165 C", AlternateSpace::DeviceRgb, tint_rgb)?;
    assert_eq!(spot.name(), b"PANTONE 165 C");
    assert!(!spot.is_none());
    assert!(!spot.is_all());
    assert_eq!(spot.to_srgb(0.)?, [255, 255, 255]);
    assert_eq!(spot.to_srgb(1.)?, [204, 51, 0]);
    assert_eq!(spot.to_srgb(-0.5)?, spot.to_srgb(0.)?);
    assert_eq!(spot.to_srgb(1.5)?, spot.to_srgb(1.)?);
    assert_eq!(spot.to_srgb(f32::NAN), Err(Error::Malformed));

    // 2. Separation with DeviceCMYK alternate keeps raw CMYK accessible via eval_alternate
    //    separately from ICC CMYK.
    let tint_cmyk =
        Function::exponential([0., 1.], None, &[0., 0., 0., 0.], &[0., 0.8, 1., 0.1], 1.)?;
    let spot_cmyk = Separation::new(b"All", AlternateSpace::DeviceCmyk, tint_cmyk)?;
    assert!(spot_cmyk.is_all());
    let mut alt = [0.; 4];
    assert_eq!(spot_cmyk.eval_alternate(0.5, &mut alt)?, 4);
    assert!((alt[1] - 0.4).abs() < 1e-6);
    assert!((alt[2] - 0.5).abs() < 1e-6);
    assert!((alt[3] - 0.05).abs() < 1e-6);
    assert_eq!(spot_cmyk.to_srgb(0.)?, [255, 255, 255]);

    // 3. Separation with ICC CMYK alternate (distinct from DeviceCMYK) and Lab alternate.
    let icc_cmyk = IccTransform::parse(
        include_bytes!("data/cmyk_lut16_lab.icc"),
        RenderingIntent::RelativeColorimetric,
    )?;
    let tint_icc = Function::exponential([0., 1.], None, &[0., 0., 0., 0.], &[1., 0., 0., 0.], 1.)?;
    let spot_icc = Separation::new(b"CyanSpot", AlternateSpace::Icc(icc_cmyk.clone()), tint_icc)?;
    assert_eq!(spot_icc.to_srgb(0.)?, icc_cmyk.to_srgb(&[0., 0., 0., 0.])?);
    assert_eq!(spot_icc.to_srgb(1.)?, icc_cmyk.to_srgb(&[1., 0., 0., 0.])?);

    // 4. DeviceN with Type 0 sampled 2D tint transform into Lab alternate.
    // Samples for (t0=0,t1=0)=Lab(100,0,0), (1,0)=Lab(50,40,0), (0,1)=Lab(50,0,-40), (1,1)=Lab(25,20,-20).
    let lab_alt = Lab::new(D50, [0.; 3], [-100., 100., -100., 100.])?;
    let samples = [
        255_u8, 128, 128, // (0, 0)
        128, 179, 128, // (1, 0)
        128, 128, 77, // (0, 1)
        64, 153, 102, // (1, 1)
    ];
    let tint_2d = Function::sampled(SampledParams {
        domain: &[[0., 1.], [0., 1.]],
        range: &[[0., 100.], [-100., 100.], [-100., 100.]],
        size: &[2, 2],
        bits_per_sample: 8,
        order: 1,
        encode: None,
        decode: Some(&[[0., 100.], [-128., 127.], [-128., 127.]]),
        samples: &samples,
    })?;
    let devn = DeviceN::new(
        &[b"SpotRed", b"SpotBlue"],
        AlternateSpace::Lab(lab_alt),
        tint_2d,
    )?;
    assert_eq!(devn.components(), 2);
    assert!(!devn.all_none());
    assert_eq!(devn.to_srgb(&[0., 0.])?, [255, 255, 255]);
    assert_eq!(
        devn.to_srgb(&[1., 0.])?,
        lab_alt.to_srgb([128. * 100. / 255., 51., 0.])?
    );
    assert_eq!(devn.to_srgb(&[0.5]), Err(Error::Malformed));

    // Multiple /None colorants are allowed in DeviceN, /All and duplicates are rejected.
    let ps_none = Function::postscript(&[[0., 1.], [0., 1.]], &[[0., 1.]], b"{ pop pop 1.0 }")?;
    let all_none = DeviceN::new(
        &[b"None", b"None"],
        AlternateSpace::DeviceGray,
        ps_none.clone(),
    )?;
    assert!(all_none.all_none());
    assert_eq!(
        DeviceN::new(
            &[b"All", b"Cyan"],
            AlternateSpace::DeviceGray,
            ps_none.clone()
        )
        .err(),
        Some(Error::Malformed)
    );
    assert_eq!(
        DeviceN::new(&[b"Spot", b"Spot"], AlternateSpace::DeviceGray, ps_none).err(),
        Some(Error::Malformed)
    );

    // Exact MAX_COLORANT_NAME_BYTES and MAX_DEVICEN_COMPONENTS bounds.
    let max_name = vec![b'A'; MAX_COLORANT_NAME_BYTES];
    let ok_fn = Function::exponential([0., 1.], None, &[0.], &[1.], 1.)?;
    assert!(Separation::new(&max_name, AlternateSpace::DeviceGray, ok_fn.clone()).is_ok());
    let over_name = vec![b'A'; MAX_COLORANT_NAME_BYTES + 1];
    assert_eq!(
        Separation::new(&over_name, AlternateSpace::DeviceGray, ok_fn.clone()).err(),
        Some(Error::Limit)
    );
    let many_names: Vec<Vec<u8>> = (0..MAX_DEVICEN_COMPONENTS)
        .map(|i| format!("Ink{i}").into_bytes())
        .collect();
    let many_refs: Vec<&[u8]> = many_names.iter().map(Vec::as_slice).collect();
    let ps16 = Function::postscript(
        &[[0., 1.]; MAX_DEVICEN_COMPONENTS],
        &[[0., 1.]],
        b"{ pop pop pop pop pop pop pop pop pop pop pop pop pop pop pop pop 0.5 }",
    )?;
    assert!(DeviceN::new(&many_refs, AlternateSpace::DeviceGray, ps16).is_ok());
    let mut over_refs = many_refs;
    over_refs.push(b"Extra");
    assert_eq!(
        DeviceN::new(&over_refs, AlternateSpace::DeviceGray, ok_fn).err(),
        Some(Error::Limit)
    );

    // 5. Recursive and illegal alternates are explicitly rejected via TryFrom<ColorSpace>.
    let indexed = Indexed::new(0, &[10, 20, 30])?;
    assert_eq!(
        AlternateSpace::try_from(ColorSpace::Indexed(indexed)).err(),
        Some(Error::Malformed)
    );
    assert_eq!(
        AlternateSpace::try_from(ColorSpace::Separation(Box::new(spot))).err(),
        Some(Error::Malformed)
    );
    assert_eq!(
        AlternateSpace::try_from(ColorSpace::DeviceN(Box::new(devn))).err(),
        Some(Error::Malformed)
    );
    // Valid spaces convert cleanly.
    assert!(AlternateSpace::try_from(ColorSpace::DeviceGray).is_ok());
    assert!(AlternateSpace::try_from(ColorSpace::DeviceRgb).is_ok());
    assert!(AlternateSpace::try_from(ColorSpace::DeviceCmyk).is_ok());
    assert!(AlternateSpace::try_from(ColorSpace::Lab(lab_alt)).is_ok());
    assert!(AlternateSpace::try_from(ColorSpace::Icc(icc_cmyk)).is_ok());
    Ok(())
}

#[test]
fn function_type4_round_no_double_rounding() -> Result<(), Error> {
    // 0.5_f64.next_down() must round to 0 (not 1), and 2^52 + 1 must round to itself.
    let f_half = Function::postscript(
        &[[0., 1.]],
        &[[0., 1.]],
        b"{ pop 0.49999999999999994 round }",
    )?;
    assert_eq!(f_half.eval(&[0.])?, vec![0.]);

    let f_large = Function::postscript(
        &[[0., 1.]],
        &[[-10., 10.]],
        b"{ pop 4503599627370497.0 dup round sub }",
    )?;
    assert_eq!(f_large.eval(&[0.])?, vec![0.]);
    Ok(())
}

#[test]
fn function_type3_stitching_memory_budget_includes_vec_slots() -> Result<(), Error> {
    let leaf = Function::exponential([0., 1.], None, &[0.], &[1.], 1.)?;
    let leaf_bytes = leaf.memory_bytes();
    let stitch = Function::stitching(StitchingParams {
        domain: [0., 1.],
        range: None,
        functions: vec![leaf.clone(); 4],
        bounds: &[0.25, 0.5, 0.75],
        encode: &[[0., 1.]; 4],
    })?;
    assert!(
        stitch.memory_bytes() >= 4 * (leaf_bytes + size_of::<Function>()),
        "memory_bytes must account for child Vec<Function> slots"
    );

    // Depth-3 stitching tree of 256*256 = 65,536 leaves exceeds MAX_FUNCTION_BYTES once
    // Vec<Function> slot overhead (~104 B/slot -> >6.8 MiB) is counted.
    let bounds256: Vec<f32> = (1..256).map(|i| i as f32 / 256.0).collect();
    let enc256 = vec![[0., 1.]; 256];
    let level1 = Function::stitching(StitchingParams {
        domain: [0., 1.],
        range: None,
        functions: vec![leaf; 256],
        bounds: &bounds256,
        encode: &enc256,
    })?;
    assert_eq!(
        Function::stitching(StitchingParams {
            domain: [0., 1.],
            range: None,
            functions: vec![level1; 256],
            bounds: &bounds256,
            encode: &enc256,
        })
        .err(),
        Some(Error::Limit)
    );
    Ok(())
}

#[test]
fn function_type4_if_nesting_exact_boundary() -> Result<(), Error> {
    // Recursive proc: each n > 0 adds 2 frames (proc + if-body), n == 0 adds 1 frame.
    // Total nested frames for count n is 2*n + 1.
    // Wrapping in one `true { ... } if` adds 1 nested frame -> 2*7 + 2 = 16 == MAX_PS_NESTING.
    let ok_prog = b"{ true { { dup 0 gt { 1 sub 1 index true exch if } if } 7 1 index true exch if pop pop } if }";
    let f_ok = Function::postscript(&[[0., 1.]], &[[0., 1.]], ok_prog)?;
    assert_eq!(f_ok.eval(&[0.5])?, vec![0.5]);

    // Without wrapper, count = 8 adds 2*8 + 1 = 17 == MAX_PS_NESTING + 1 nested frames -> Limit.
    let over_prog =
        b"{ { dup 0 gt { 1 sub 1 index true exch if } if } 8 1 index true exch if pop pop }";
    let f_over = Function::postscript(&[[0., 1.]], &[[0., 1.]], over_prog)?;
    assert_eq!(f_over.eval(&[0.5]), Err(Error::Limit));
    Ok(())
}

#[test]
fn function_exact_cap_boundaries() -> Result<(), Error> {
    // Exact MAX_FUNCTION_VALUES passes.
    let bits_exact = vec![0_u8; MAX_FUNCTION_VALUES / 8];
    assert!(
        Function::sampled(SampledParams {
            domain: &[[0., 1.]],
            range: &[[0., 1.]],
            size: &[MAX_FUNCTION_VALUES as u32],
            bits_per_sample: 1,
            order: 1,
            encode: None,
            decode: None,
            samples: &bits_exact,
        })
        .is_ok()
    );

    // Exact MAX_FUNCTION_BYTES sample buffer passes.
    let bytes_exact = vec![0_u8; MAX_FUNCTION_BYTES];
    assert!(
        Function::sampled(SampledParams {
            domain: &[[0., 1.]],
            range: &[[0., 1.]],
            size: &[1],
            bits_per_sample: 8,
            order: 1,
            encode: None,
            decode: None,
            samples: &bytes_exact,
        })
        .is_ok()
    );

    // Exact MAX_PS_PROGRAM_BYTES passes.
    let mut prog_exact = vec![b' '; MAX_PS_PROGRAM_BYTES];
    prog_exact[0] = b'{';
    prog_exact[MAX_PS_PROGRAM_BYTES - 1] = b'}';
    assert!(Function::postscript(&[[0., 1.]], &[[0., 1.]], &prog_exact).is_ok());

    // Exact MAX_PS_NESTING nested procs inside root `{ ... }` passes.
    let mut nest_exact = vec![b'{'; MAX_PS_NESTING + 1];
    nest_exact.extend(std::iter::repeat_n(b'}', MAX_PS_NESTING + 1));
    assert!(Function::postscript(&[[0., 1.]], &[[0., 1.]], &nest_exact).is_ok());

    // Exact MAX_PS_TOKENS tokens passes.
    let mut tok_exact = b"{ ".to_vec();
    for _ in 0..MAX_PS_TOKENS / 2 {
        tok_exact.extend_from_slice(b"dup pop ");
    }
    tok_exact.push(b'}');
    let f_tok = Function::postscript(&[[0., 1.]], &[[0., 1.]], &tok_exact)?;
    assert_eq!(f_tok.eval(&[0.25])?, vec![0.25]);

    // Exact MAX_PS_STACK depth passes (1 input + MAX_PS_STACK - 1 dups = MAX_PS_STACK).
    let mut stack_exact = b"{ ".to_vec();
    for _ in 0..MAX_PS_STACK - 1 {
        stack_exact.extend_from_slice(b"dup ");
    }
    for _ in 0..MAX_PS_STACK - 1 {
        stack_exact.extend_from_slice(b"pop ");
    }
    stack_exact.push(b'}');
    let f_stack = Function::postscript(&[[0., 1.]], &[[0., 1.]], &stack_exact)?;
    assert_eq!(f_stack.eval(&[0.5])?, vec![0.5]);

    // Exact MAX_PS_STEPS executed steps passes; MAX_PS_STEPS + 1 fails with Limit.
    // Helper proc has 512 ops (256 dup/pop). Each call takes 4 ops (dup true exch if) + 512 = 516 ops.
    // Root has 1 op (push proc) + k * 516 + 1 op (pop) + r * 2 (dup pop).
    let k = (MAX_PS_STEPS - 2) / 516;
    let rem = MAX_PS_STEPS - (2 + k * 516);
    assert!(rem.is_multiple_of(2));
    let build_steps = |extra_nop_ops: usize| -> Result<Function, Error> {
        let mut prog = b"{ { ".to_vec();
        for _ in 0..256 {
            prog.extend_from_slice(b"dup pop ");
        }
        prog.extend_from_slice(b"} ");
        for _ in 0..k {
            prog.extend_from_slice(b"dup true exch if ");
        }
        prog.extend_from_slice(b"pop ");
        for _ in 0..usize::midpoint(rem, extra_nop_ops) {
            prog.extend_from_slice(b"dup pop ");
        }
        if (rem + extra_nop_ops) % 2 == 1 {
            prog.extend_from_slice(b"abs ");
        }
        prog.push(b'}');
        Function::postscript(&[[0., 1.]], &[[0., 1.]], &prog)
    };
    let f_exact_steps = build_steps(0)?;
    assert_eq!(f_exact_steps.eval(&[0.5])?, vec![0.5]);
    let f_over_steps = build_steps(1)?;
    assert_eq!(f_over_steps.eval(&[0.5]), Err(Error::Limit));
    Ok(())
}

fn lab_ref_pixel(lab: &Lab, [l, a, b]: [u8; 3]) -> Result<[u8; 3], Error> {
    let range = lab.range();
    lab.to_srgb([
        f32::from(l) * (100.0 / 255.0),
        range[0] + f32::from(a) * (range[1] - range[0]) / 255.0,
        range[2] + f32::from(b) * (range[3] - range[2]) / 255.0,
    ])
}

#[test]
fn lab_convert_u8_matches_to_srgb() -> Result<(), Error> {
    let spaces = [
        (
            "d50_icc_range",
            Lab::new(
                [0.9642, 1.0, 0.8249],
                [0.0; 3],
                [-128.0, 127.0, -128.0, 127.0],
            )?,
        ),
        (
            "d65_default_range",
            Lab::new(
                [0.9505, 1.0, 1.089],
                [0.0; 3],
                [-100.0, 100.0, -100.0, 100.0],
            )?,
        ),
        (
            "d50_asymmetric_range",
            Lab::new([0.9642, 1.0, 0.8249], [0.0; 3], [-60.0, 90.0, -110.0, 40.0])?,
        ),
    ];

    for (idx, (name, lab)) in spaces.into_iter().enumerate() {
        let mut src = Vec::with_capacity((20_000 + 8) * 3);
        for l in [0_u8, 255] {
            for a in [0_u8, 255] {
                for b in [0_u8, 255] {
                    src.extend_from_slice(&[l, a, b]);
                }
            }
        }
        let mut state = 0x1234_5678_9abc_def0_u64 + idx as u64;
        for _ in 0..20_000 * 3 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            src.push((state >> 56) as u8);
        }
        let pixels = src.len() / 3;
        let mut dst = vec![0_u8; src.len()];
        lab.convert_u8(&src, &mut dst)?;

        let mut diff_pixels = 0_usize;
        for (i, (s_px, d_px)) in src
            .as_chunks::<3>()
            .0
            .iter()
            .zip(dst.as_chunks::<3>().0)
            .enumerate()
        {
            let expected = lab_ref_pixel(&lab, *s_px)?;
            if *d_px != expected {
                diff_pixels += 1;
                for (c, e) in d_px.iter().zip(expected) {
                    assert!(
                        c.abs_diff(e) <= 1,
                        "Lab {name} diff > 1 at pixel {i} ({s_px:?}): got {d_px:?}, expected {expected:?}"
                    );
                }
            }
        }
        eprintln!("lab {name}: {diff_pixels} / {pixels} pixels differed by 1");
        assert!(
            diff_pixels * 1000 < pixels,
            "Lab {name}: {diff_pixels} / {pixels} >= 0.1%"
        );

        // Chunking invariance for prefixes 1, 63, 64, 65, 129, 200.
        let mut one_by_one = vec![0_u8; 200 * 3];
        for i in 0..200 {
            lab.convert_u8(
                &src[i * 3..(i + 1) * 3],
                &mut one_by_one[i * 3..(i + 1) * 3],
            )?;
        }
        for count in [1_usize, 63, 64, 65, 129, 200] {
            let mut batch = vec![0_u8; count * 3];
            lab.convert_u8(&src[..count * 3], &mut batch)?;
            assert_eq!(
                batch,
                one_by_one[..count * 3],
                "Lab {name} chunking mismatch at prefix {count}"
            );
        }
    }

    // Empty and length-error cases.
    let lab = spaces[0].1;
    lab.convert_u8(&[], &mut [])?;
    assert_eq!(lab.convert_u8(&[0; 3], &mut [0; 6]), Err(Error::Malformed));
    assert_eq!(lab.convert_u8(&[0; 4], &mut [0; 4]), Err(Error::Malformed));
    assert_eq!(lab.convert_u8(&[0; 2], &mut [0; 2]), Err(Error::Malformed));
    Ok(())
}

#[test]
#[ignore = "exhaustive 2^24 Lab::convert_u8 comparison against to_srgb"]
fn exhaustive_lab_convert_u8_matches_to_srgb() -> Result<(), Error> {
    let lab = Lab::new(
        [0.9642, 1.0, 0.8249],
        [0.0; 3],
        [-128.0, 127.0, -128.0, 127.0],
    )?;
    let mut slice_src = vec![0_u8; 256 * 256 * 3];
    let mut slice_dst = vec![0_u8; 256 * 256 * 3];
    let mut mismatches = 0_u64;
    for l in 0_u8..=255 {
        for a in 0_u8..=255 {
            for b in 0_u8..=255 {
                let idx = (usize::from(a) * 256 + usize::from(b)) * 3;
                slice_src[idx] = l;
                slice_src[idx + 1] = a;
                slice_src[idx + 2] = b;
            }
        }
        lab.convert_u8(&slice_src, &mut slice_dst)?;
        for (s_px, d_px) in slice_src
            .as_chunks::<3>()
            .0
            .iter()
            .zip(slice_dst.as_chunks::<3>().0)
        {
            let expected = lab_ref_pixel(&lab, *s_px)?;
            if *d_px != expected {
                mismatches += 1;
                for (c, e) in d_px.iter().zip(expected) {
                    assert!(
                        c.abs_diff(e) <= 1,
                        "Lab exhaustive diff > 1 at {s_px:?}: got {d_px:?}, expected {expected:?}"
                    );
                }
            }
        }
    }
    eprintln!("exhaustive lab d50_icc_range: {mismatches} / 16777216 pixels differed by 1");
    Ok(())
}
