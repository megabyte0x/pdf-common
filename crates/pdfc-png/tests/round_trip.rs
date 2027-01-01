//! Encode-then-decode round trips over every format, filter, level and
//! interlace mode, plus conversions and metadata.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_possible_truncation
)]

mod common;

use common::{ALL_FORMATS, Rng, options, pixels};
use pdfc_png::{
    BitDepth, ColorType, DecodeOptions, FilterStrategy, FilterType, Metadata, OutputFormat,
    PhysicalDimensions, PhysicalUnit, RenderingIntent, TextEntry, Transparency, decode,
    decode_with, encode, encode_to_writer, raw_image_data, read_info,
};

const SIZES_PX: [(u32, u32); 6] = [(1, 1), (3, 2), (7, 5), (8, 8), (33, 17), (130, 9)];

#[test]
fn every_format_round_trips() {
    let mut rng = Rng::new(1);
    for (color, depth) in ALL_FORMATS {
        for (width, height) in SIZES_PX {
            for interlaced in [false, true] {
                let input = pixels(&mut rng, color, depth, width, height);
                let mut opts = options(color, depth);
                opts.interlaced = interlaced;
                let file = encode(&input, width, height, &opts).unwrap();
                let image = decode(&file).unwrap();
                assert_eq!((image.color_type, image.bit_depth), (color, depth));
                assert_eq!(image.info.header.interlaced, interlaced);
                assert_eq!(image.pixels, input, "{color:?} {depth:?} {width}x{height}");
            }
        }
    }
}

#[test]
fn every_filter_and_level_round_trips() {
    let mut rng = Rng::new(2);
    let strategies = [
        FilterStrategy::Adaptive,
        FilterStrategy::Fixed(FilterType::None),
        FilterStrategy::Fixed(FilterType::Sub),
        FilterStrategy::Fixed(FilterType::Up),
        FilterStrategy::Fixed(FilterType::Average),
        FilterStrategy::Fixed(FilterType::Paeth),
    ];
    for (color, depth) in [
        (ColorType::Rgb, BitDepth::Eight),
        (ColorType::Rgba, BitDepth::Sixteen),
        (ColorType::Gray, BitDepth::Two),
    ] {
        let input = pixels(&mut rng, color, depth, 61, 23);
        for filter in strategies {
            for level in [0, 1, 2, 6, 9] {
                let mut opts = options(color, depth);
                opts.filter = filter;
                opts.level = level;
                let file = encode(&input, 61, 23, &opts).unwrap();
                assert_eq!(decode(&file).unwrap().pixels, input, "{filter:?} {level}");
            }
        }
    }
}

#[test]
fn fast_level_handles_large_and_runny_images() {
    // Several 256 KiB segments, long runs across segment edges, and
    // incompressible stretches.
    let (width, height) = (700u32, 400u32);
    let mut rng = Rng::new(3);
    let mut input = vec![0u8; width as usize * height as usize * 3];
    for (i, byte) in input.iter_mut().enumerate() {
        *byte = match (i / 50_000) % 3 {
            0 => 7,
            1 => rng.next_u64() as u8,
            _ => (i / 3 % 251) as u8,
        };
    }
    for level in [1, 6] {
        let mut opts = pdfc_png::EncodeOptions::new(ColorType::Rgb);
        opts.level = level;
        let file = encode(&input, width, height, &opts).unwrap();
        assert_eq!(decode(&file).unwrap().pixels, input);
    }
}

#[test]
fn conversions_to_eight_bit_formats() {
    // 2x1 grey 1-bit with tRNS on black.
    let mut opts = options(ColorType::Gray, BitDepth::One);
    opts.transparency = Some(Transparency::Gray(0));
    let file = encode(&[0b0100_0000], 2, 1, &opts).unwrap();
    let rgba = with_output(&file, OutputFormat::Rgba8);
    assert_eq!(rgba, [0, 0, 0, 0, 255, 255, 255, 255]);
    assert_eq!(with_output(&file, OutputFormat::Gray8), [0, 255]);

    // Palette with partial transparency.
    let mut opts = options(ColorType::Indexed, BitDepth::Eight);
    opts.palette = Some(vec![[10, 20, 30], [40, 50, 60]]);
    opts.transparency = Some(Transparency::Palette(vec![128]));
    let file = encode(&[0, 1], 2, 1, &opts).unwrap();
    assert_eq!(
        with_output(&file, OutputFormat::Rgba8),
        [10, 20, 30, 128, 40, 50, 60, 255]
    );
    assert_eq!(
        with_output(&file, OutputFormat::Rgb8),
        [10, 20, 30, 40, 50, 60]
    );

    // 16-bit RGBA keeps the high bytes.
    let opts = options(ColorType::Rgba, BitDepth::Sixteen);
    let file = encode(&[1, 2, 3, 4, 5, 6, 7, 8], 1, 1, &opts).unwrap();
    assert_eq!(with_output(&file, OutputFormat::Rgba8), [1, 3, 5, 7]);
    assert_eq!(with_output(&file, OutputFormat::Rgb8), [1, 3, 5]);

    // Grey from colour maps grey to itself.
    let opts = options(ColorType::Rgb, BitDepth::Eight);
    let file = encode(&[90, 90, 90, 255, 0, 0], 2, 1, &opts).unwrap();
    let grey = with_output(&file, OutputFormat::Gray8);
    assert_eq!(grey[0], 90);
    assert_eq!(grey[1], 77);
}

#[test]
fn every_format_converts_to_rgba8_consistently() {
    let mut rng = Rng::new(4);
    for (color, depth) in ALL_FORMATS {
        let input = pixels(&mut rng, color, depth, 9, 4);
        let file = encode(&input, 9, 4, &options(color, depth)).unwrap();
        let rgba = with_output(&file, OutputFormat::Rgba8);
        let rgb = with_output(&file, OutputFormat::Rgb8);
        let grey = with_output(&file, OutputFormat::Gray8);
        assert_eq!(rgba.len(), 9 * 4 * 4);
        assert_eq!(rgb.len(), 9 * 4 * 3);
        assert_eq!(grey.len(), 9 * 4);
        for (pixel, rgb_pixel) in rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(rgb.as_chunks::<3>().0.iter())
        {
            assert_eq!(&pixel[..3], rgb_pixel);
        }
    }
}

fn with_output(file: &[u8], output: OutputFormat) -> Vec<u8> {
    let options = DecodeOptions {
        output,
        ..DecodeOptions::default()
    };
    decode_with(file, &options).unwrap().pixels
}

#[test]
fn metadata_round_trips() {
    let mut opts = options(ColorType::Rgb, BitDepth::Eight);
    opts.metadata = Metadata {
        gamma: Some(45_455),
        chromaticities: None,
        srgb_intent: Some(RenderingIntent::Perceptual),
        icc_profile: None,
        physical_dimensions: Some(PhysicalDimensions {
            x_pixels_per_unit: 2835,
            y_pixels_per_unit: 2835,
            unit: PhysicalUnit::Meter,
        }),
        texts: vec![
            TextEntry::latin1("Title", "A test"),
            TextEntry::utf8("Description", "grün und blau", true),
            TextEntry::utf8("Comment", "plain", false),
        ],
    };
    let file = encode(&[1, 2, 3], 1, 1, &opts).unwrap();
    let info = read_info(&file, &DecodeOptions::default()).unwrap();
    assert_eq!(info.metadata, opts.metadata);
    let skipped = DecodeOptions {
        read_metadata: false,
        ..DecodeOptions::default()
    };
    let texts = read_info(&file, &skipped).unwrap().metadata.texts;
    assert_eq!(texts, []);
}

#[test]
fn auto_palette_shrinks_few_colour_images() {
    let mut input = Vec::new();
    for i in 0..64u32 {
        input.extend_from_slice(&[(i % 3) as u8 * 100, 5, 9, if i % 2 == 0 { 255 } else { 0 }]);
    }
    let mut opts = pdfc_png::EncodeOptions::new(ColorType::Rgba);
    opts.auto_palette = true;
    let file = encode(&input, 8, 8, &opts).unwrap();
    let info = read_info(&file, &DecodeOptions::default()).unwrap();
    assert_eq!(info.header.color_type, ColorType::Indexed);
    assert_eq!(with_output(&file, OutputFormat::Rgba8), input);
}

#[test]
fn rgb_and_grey_transparency_round_trip() {
    let mut opts = options(ColorType::Rgb, BitDepth::Sixteen);
    opts.transparency = Some(Transparency::Rgb([1, 2, 3]));
    let file = encode(&[0, 1, 0, 2, 0, 3], 1, 1, &opts).unwrap();
    let image = decode(&file).unwrap();
    assert_eq!(image.info.transparency, Some(Transparency::Rgb([1, 2, 3])));
    assert_eq!(with_output(&file, OutputFormat::Rgba8)[3], 0);
}

#[test]
fn encode_to_writer_matches_encode_across_formats_and_levels() {
    let mut rng = Rng::new(5);
    for (color, depth) in ALL_FORMATS {
        for interlaced in [false, true] {
            let input = pixels(&mut rng, color, depth, 37, 19);
            let mut opts = options(color, depth);
            opts.interlaced = interlaced;
            let mut streamed = Vec::new();
            encode_to_writer(&input, 37, 19, &opts, &mut streamed).unwrap();
            let decoded = decode(&streamed).unwrap();
            assert_eq!((decoded.color_type, decoded.bit_depth), (color, depth));
            assert_eq!(decoded.info.header.interlaced, interlaced);
            assert_eq!(
                decoded.pixels, input,
                "{color:?} {depth:?} interlaced={interlaced}"
            );
        }
    }

    // Large multi-IDAT image: verify exact zlib stream parity with `encode`
    // across level 0, level 1, and levels 2..=9.
    let (width, height) = (512u32, 384u32);
    let mut input = vec![0u8; width as usize * height as usize * 3];
    for (i, byte) in input.iter_mut().enumerate() {
        *byte = if (i / 30_000) % 2 == 0 {
            rng.next_u64() as u8
        } else {
            ((i / 3) % 251) as u8
        };
    }
    for level in [0u8, 1, 2, 6, 9] {
        let mut opts = pdfc_png::EncodeOptions::new(ColorType::Rgb);
        opts.level = level;
        let in_mem = encode(&input, width, height, &opts).unwrap();
        let mut streamed = Vec::new();
        encode_to_writer(&input, width, height, &opts, &mut streamed).unwrap();

        let decoded = decode(&streamed).unwrap();
        assert_eq!(decoded.pixels, input, "level {level}");

        let mem_raw = raw_image_data(&in_mem, &DecodeOptions::default()).unwrap();
        let stream_raw = raw_image_data(&streamed, &DecodeOptions::default()).unwrap();
        assert_eq!(
            stream_raw.data, mem_raw.data,
            "IDAT zlib stream differed between encode and encode_to_writer at level {level}"
        );
    }

    // Auto-palette and metadata through `encode_to_writer`.
    let mut palette_input = Vec::new();
    for i in 0..64u32 {
        palette_input.extend_from_slice(&[(i % 4) as u8 * 60, 10, 20, 255]);
    }
    let mut opts = pdfc_png::EncodeOptions::new(ColorType::Rgba);
    opts.auto_palette = true;
    opts.metadata
        .texts
        .push(TextEntry::latin1("Author", "pdfc"));
    let mut streamed = Vec::new();
    encode_to_writer(&palette_input, 8, 8, &opts, &mut streamed).unwrap();
    let info = read_info(&streamed, &DecodeOptions::default()).unwrap();
    assert_eq!(info.header.color_type, ColorType::Indexed);
    assert_eq!(info.metadata.texts, opts.metadata.texts);
    assert_eq!(with_output(&streamed, OutputFormat::Rgba8), palette_input);

    // Wide single-row image exercises multi-segment streaming without quadratic
    // sliding.
    let wide: Vec<u8> = (0..300_000usize).map(|i| (i % 199) as u8).collect();
    let mut streamed_wide = Vec::new();
    encode_to_writer(
        &wide,
        300_000,
        1,
        &pdfc_png::EncodeOptions::new(ColorType::Gray),
        &mut streamed_wide,
    )
    .unwrap();
    assert_eq!(decode(&streamed_wide).unwrap().pixels, wide);
}
