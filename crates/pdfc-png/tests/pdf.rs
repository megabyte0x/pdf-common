//! The PDF helpers: pass-through, alpha splitting, colour keys and the
//! predictor parameters that decode each stream.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_possible_truncation
)]

mod common;

use common::{Rng, options, pixels};
use pdfc_png::{
    BitDepth, ColorType, DecodeOptions, PdfColorSpace, PdfStream, Transparency, decode, encode,
    raw_image_data, split_alpha, to_pdf_image,
};

/// Decodes a `FlateDecode` stream with PNG predictors (predictor 15), as a
/// PDF reader would.
fn read_stream(stream: &PdfStream, height_px: usize) -> Vec<u8> {
    let params = stream.params;
    assert_eq!(params.predictor, 15);
    let bits = usize::from(params.colors) * usize::from(params.bits_per_component);
    let row = (bits * params.columns as usize).div_ceil(8);
    let stride = bits.div_ceil(8);
    let filtered = pdfc_flate::zlib_decompress(&stream.data).unwrap();
    assert_eq!(filtered.len(), (row + 1) * height_px);
    let mut out = vec![0u8; row * height_px];
    for y in 0..height_px {
        let filter = filtered[y * (row + 1)];
        for x in 0..row {
            let raw = filtered[y * (row + 1) + 1 + x];
            let a = if x >= stride {
                out[y * row + x - stride]
            } else {
                0
            };
            let b = if y > 0 { out[(y - 1) * row + x] } else { 0 };
            let c = if x >= stride && y > 0 {
                out[(y - 1) * row + x - stride]
            } else {
                0
            };
            let predicted = match filter {
                0 => 0,
                1 => a,
                2 => b,
                3 => a.midpoint(b),
                4 => paeth(a, b, c),
                _ => panic!("bad filter {filter}"),
            };
            out[y * row + x] = raw.wrapping_add(predicted);
        }
    }
    out
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = i16::from(a) + i16::from(b) - i16::from(c);
    let (pa, pb, pc) = (
        (p - i16::from(a)).abs(),
        (p - i16::from(b)).abs(),
        (p - i16::from(c)).abs(),
    );
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

#[test]
fn opaque_images_pass_through() {
    let mut rng = Rng::new(30);
    for (color, depth) in [
        (ColorType::Rgb, BitDepth::Eight),
        (ColorType::Gray, BitDepth::Four),
        (ColorType::Indexed, BitDepth::Two),
        (ColorType::Rgb, BitDepth::Sixteen),
    ] {
        let input = pixels(&mut rng, color, depth, 13, 7);
        let file = encode(&input, 13, 7, &options(color, depth)).unwrap();
        let raw = raw_image_data(&file, &DecodeOptions::default()).unwrap();
        let pdf = to_pdf_image(&file, &DecodeOptions::default(), 6).unwrap();
        assert!(pdf.passthrough);
        assert!(pdf.soft_mask.is_none());
        assert_eq!(pdf.image.data, raw.data);
        assert_eq!(pdf.image.params, raw.params);
        assert_eq!(pdf.image.params.columns, 13);
        assert_eq!(pdf.image.params.bits_per_component, depth.bits());
        assert_eq!(read_stream(&pdf.image, 7), input);
        let expected_space = match color {
            ColorType::Rgb => PdfColorSpace::Rgb,
            ColorType::Gray => PdfColorSpace::Gray,
            _ => PdfColorSpace::Indexed(common::palette(depth)),
        };
        assert_eq!(pdf.color_space, expected_space);
    }
}

#[test]
fn alpha_goes_to_a_soft_mask() {
    let mut rng = Rng::new(31);
    for (color, depth) in [
        (ColorType::Rgba, BitDepth::Eight),
        (ColorType::Rgba, BitDepth::Sixteen),
        (ColorType::GrayAlpha, BitDepth::Eight),
        (ColorType::GrayAlpha, BitDepth::Sixteen),
    ] {
        for interlaced in [false, true] {
            let input = pixels(&mut rng, color, depth, 11, 5);
            let mut opts = options(color, depth);
            opts.interlaced = interlaced;
            let file = encode(&input, 11, 5, &opts).unwrap();
            for level in [1, 6] {
                let pdf = to_pdf_image(&file, &DecodeOptions::default(), level).unwrap();
                assert!(!pdf.passthrough);
                let (color_plane, alpha_plane) = split_alpha(&input, color, depth).unwrap();
                assert_eq!(read_stream(&pdf.image, 5), color_plane);
                let mask = pdf.soft_mask.as_ref().unwrap();
                assert_eq!(mask.params.colors, 1);
                assert_eq!(read_stream(mask, 5), alpha_plane);
            }
        }
    }
}

#[test]
fn palette_transparency_becomes_an_eight_bit_mask() {
    let mut opts = options(ColorType::Indexed, BitDepth::Two);
    opts.palette = Some(vec![[1, 1, 1], [2, 2, 2], [3, 3, 3]]);
    opts.transparency = Some(Transparency::Palette(vec![0, 77]));
    // Indices 0, 1, 2, 2 in one row.
    let file = encode(&[0b0001_1010], 4, 1, &opts).unwrap();
    let pdf = to_pdf_image(&file, &DecodeOptions::default(), 6).unwrap();
    let mask = pdf.soft_mask.as_ref().unwrap();
    assert_eq!(mask.params.bits_per_component, 8);
    assert_eq!(read_stream(mask, 1), [0, 77, 255, 255]);
    assert_eq!(read_stream(&pdf.image, 1), [0b0001_1010]);
}

#[test]
fn colour_keys_come_from_transparency() {
    let mut opts = options(ColorType::Rgb, BitDepth::Eight);
    opts.transparency = Some(Transparency::Rgb([4, 5, 6]));
    let file = encode(&[4, 5, 6, 7, 8, 9], 2, 1, &opts).unwrap();
    let pdf = to_pdf_image(&file, &DecodeOptions::default(), 6).unwrap();
    assert!(pdf.passthrough);
    assert_eq!(pdf.color_key, Some(vec![4, 4, 5, 5, 6, 6]));
}

#[test]
fn interlaced_opaque_images_are_recompressed() {
    let mut rng = Rng::new(32);
    let input = pixels(&mut rng, ColorType::Rgb, BitDepth::Eight, 17, 9);
    let mut opts = options(ColorType::Rgb, BitDepth::Eight);
    opts.interlaced = true;
    let file = encode(&input, 17, 9, &opts).unwrap();
    assert!(raw_image_data(&file, &DecodeOptions::default()).is_err());
    let pdf = to_pdf_image(&file, &DecodeOptions::default(), 6).unwrap();
    assert!(!pdf.passthrough);
    assert_eq!(read_stream(&pdf.image, 9), decode(&file).unwrap().pixels);
}
