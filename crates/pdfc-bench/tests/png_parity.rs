//! Parity with the `png` crate: files written by png decode to identical
//! pixels with pdfc-png (native layout and expanded 8-bit), every file
//! pdfc-png writes decodes with png to the input pixels, and png's
//! animated files decode frame by frame.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_possible_truncation,
    clippy::too_many_lines,
    missing_docs
)]

use std::io::Cursor;

use pdfc_png::{
    BitDepth, ColorType, DecodeOptions, EncodeOptions, FilterStrategy, FilterType, OutputFormat,
    Transparency,
};

const FORMATS: [(ColorType, BitDepth); 15] = [
    (ColorType::Gray, BitDepth::One),
    (ColorType::Gray, BitDepth::Two),
    (ColorType::Gray, BitDepth::Four),
    (ColorType::Gray, BitDepth::Eight),
    (ColorType::Gray, BitDepth::Sixteen),
    (ColorType::Rgb, BitDepth::Eight),
    (ColorType::Rgb, BitDepth::Sixteen),
    (ColorType::Indexed, BitDepth::One),
    (ColorType::Indexed, BitDepth::Two),
    (ColorType::Indexed, BitDepth::Four),
    (ColorType::Indexed, BitDepth::Eight),
    (ColorType::GrayAlpha, BitDepth::Eight),
    (ColorType::GrayAlpha, BitDepth::Sixteen),
    (ColorType::Rgba, BitDepth::Eight),
    (ColorType::Rgba, BitDepth::Sixteen),
];

const SIZES_PX: [(u32, u32); 5] = [(1, 1), (5, 3), (9, 9), (31, 7), (64, 40)];

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

fn reference_color(color: ColorType) -> png::ColorType {
    match color {
        ColorType::Gray => png::ColorType::Grayscale,
        ColorType::Rgb => png::ColorType::Rgb,
        ColorType::Indexed => png::ColorType::Indexed,
        ColorType::GrayAlpha => png::ColorType::GrayscaleAlpha,
        ColorType::Rgba => png::ColorType::Rgba,
    }
}

fn reference_depth(depth: BitDepth) -> png::BitDepth {
    match depth {
        BitDepth::One => png::BitDepth::One,
        BitDepth::Two => png::BitDepth::Two,
        BitDepth::Four => png::BitDepth::Four,
        BitDepth::Eight => png::BitDepth::Eight,
        BitDepth::Sixteen => png::BitDepth::Sixteen,
    }
}

fn palette(depth: BitDepth) -> Vec<[u8; 3]> {
    let entries = 1usize << depth.bits().min(8);
    (0..entries)
        .map(|i| [i as u8, (i * 5) as u8, 255 - i as u8])
        .collect()
}

fn row_bytes(color: ColorType, depth: BitDepth, width_px: u32) -> usize {
    (usize::from(color.channels()) * usize::from(depth.bits()) * width_px as usize).div_ceil(8)
}

/// Pixels with zero padding bits: half smooth rows, half noise.
fn pixels(
    rng: &mut Rng,
    color: ColorType,
    depth: BitDepth,
    width_px: u32,
    height_px: u32,
) -> Vec<u8> {
    let row = row_bytes(color, depth, width_px);
    let used_bits = usize::from(color.channels()) * usize::from(depth.bits()) * width_px as usize;
    let mut out = Vec::new();
    for y in 0..height_px as usize {
        for x in 0..row {
            let mut byte = if y % 2 == 0 {
                (x * 3 + y) as u8
            } else {
                rng.next() as u8
            };
            let tail_bits = used_bits.saturating_sub(x * 8).min(8);
            byte &= !(0xffu8.checked_shr(tail_bits as u32).unwrap_or(0));
            out.push(byte);
        }
    }
    out
}

/// png's encoder, default settings at `compression`.
fn reference_encode(
    pixels: &[u8],
    (width, height): (u32, u32),
    color: ColorType,
    depth: BitDepth,
    transparency: Option<&[u8]>,
    compression: png::Compression,
) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(reference_color(color));
    encoder.set_depth(reference_depth(depth));
    encoder.set_compression(compression);
    if color == ColorType::Indexed {
        encoder.set_palette(palette(depth).concat());
    }
    if let Some(trns) = transparency {
        encoder.set_trns(trns.to_vec());
    }
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(pixels).unwrap();
    writer.finish().unwrap();
    out
}

fn reference_decode(data: &[u8], transformations: png::Transformations) -> Vec<u8> {
    let mut decoder = png::Decoder::new(Cursor::new(data));
    decoder.set_transformations(transformations);
    let mut reader = decoder.read_info().unwrap();
    let mut out = vec![0; reader.output_buffer_size().unwrap()];
    let frame = reader.next_frame(&mut out).unwrap();
    out.truncate(frame.buffer_size());
    out
}

fn ours(data: &[u8], output: OutputFormat) -> Vec<u8> {
    let options = DecodeOptions {
        output,
        check_adler32: true,
        ..DecodeOptions::default()
    };
    pdfc_png::decode_with(data, &options).unwrap().pixels
}

#[test]
fn png_files_decode_identically() {
    let mut rng = Rng(0x1234_5678_9abc_def1);
    for (color, depth) in FORMATS {
        for size in SIZES_PX {
            for compression in [png::Compression::Fast, png::Compression::Balanced] {
                let input = pixels(&mut rng, color, depth, size.0, size.1);
                let file = reference_encode(&input, size, color, depth, None, compression);
                let native = ours(&file, OutputFormat::Native);
                assert_eq!(native, input, "{color:?} {depth:?} {size:?}");
                assert_eq!(
                    native,
                    reference_decode(&file, png::Transformations::IDENTITY)
                );
            }
        }
    }
}

#[test]
fn expanded_output_matches_png() {
    let mut rng = Rng(0x0bad_cafe_1234_5679);
    let eight_bit = png::Transformations::EXPAND | png::Transformations::STRIP_16;
    for (color, depth) in FORMATS {
        let size = (13, 6);
        let input = pixels(&mut rng, color, depth, size.0, size.1);
        let trns: Option<Vec<u8>> = match color {
            ColorType::Indexed => Some(
                (0..1u16 << depth.bits())
                    .map(|i| (i as u8).wrapping_mul(37))
                    .collect(),
            ),
            ColorType::Rgb => Some(vec![0, 0, 0, 0, 0, 0]),
            ColorType::Gray => Some(vec![0, 0]),
            _ => None,
        };
        let file = reference_encode(
            &input,
            size,
            color,
            depth,
            trns.as_deref(),
            png::Compression::Balanced,
        );
        let expanded = reference_decode(&file, eight_bit);
        // png's EXPAND gives grey+alpha for grey with tRNS, RGB(A) otherwise.
        let mine = match color {
            ColorType::Gray => {
                let rgba = ours(&file, OutputFormat::Rgba8);
                rgba.as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|p| [p[0], p[3]])
                    .collect()
            }
            ColorType::GrayAlpha => {
                let rgba = ours(&file, OutputFormat::Rgba8);
                rgba.as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|p| [p[0], p[3]])
                    .collect()
            }
            _ => ours(&file, OutputFormat::Rgba8),
        };
        assert_eq!(mine, expanded, "{color:?} {depth:?}");
    }
}

#[test]
fn our_files_decode_with_png() {
    let mut rng = Rng(0x5555_aaaa_1234_4321);
    let filters = [
        FilterStrategy::Adaptive,
        FilterStrategy::Fixed(FilterType::Sub),
        FilterStrategy::Fixed(FilterType::Paeth),
    ];
    for (color, depth) in FORMATS {
        for size in SIZES_PX {
            for interlaced in [false, true] {
                for (level, filter) in [
                    (0, filters[0]),
                    (1, filters[0]),
                    (6, filters[1]),
                    (9, filters[2]),
                ] {
                    let input = pixels(&mut rng, color, depth, size.0, size.1);
                    let mut options = EncodeOptions::new(color);
                    options.bit_depth = depth;
                    options.level = level;
                    options.filter = filter;
                    options.interlaced = interlaced;
                    if color == ColorType::Indexed {
                        options.palette = Some(palette(depth));
                    }
                    if color == ColorType::Rgb {
                        options.transparency = Some(Transparency::Rgb([1, 2, 3]));
                    }
                    let file = pdfc_png::encode(&input, size.0, size.1, &options).unwrap();
                    let decoded = reference_decode(&file, png::Transformations::IDENTITY);
                    assert_eq!(
                        decoded, input,
                        "{color:?} {depth:?} {size:?} {interlaced} {level}"
                    );
                }
            }
        }
    }
}

#[test]
fn large_images_round_trip_through_both() {
    for (name, input) in [
        ("photo", pdfc_bench::png_images::photo_pixels(400, 300, 3)),
        (
            "screenshot",
            pdfc_bench::png_images::screenshot_pixels(400, 300, 3),
        ),
    ] {
        for level in [1, 6] {
            let mut options = EncodeOptions::new(ColorType::Rgb);
            options.level = level;
            let file = pdfc_png::encode(&input, 400, 300, &options).unwrap();
            assert_eq!(
                reference_decode(&file, png::Transformations::IDENTITY),
                input,
                "{name} {level}"
            );
        }
        let file = reference_encode(
            &input,
            (400, 300),
            ColorType::Rgb,
            BitDepth::Eight,
            None,
            png::Compression::Balanced,
        );
        assert_eq!(ours(&file, OutputFormat::Native), input, "{name}");
    }
}

#[test]
fn png_animations_decode_frame_by_frame() {
    let mut rng = Rng(0x7777_1111_2222_3333);
    let (width, height) = (10u32, 6u32);
    let frames: Vec<Vec<u8>> = (0..3)
        .map(|_| pixels(&mut rng, ColorType::Rgba, BitDepth::Eight, width, height))
        .collect();
    let mut file = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut file, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_animated(3, 2).unwrap();
        encoder.set_frame_delay(1, 25).unwrap();
        let mut writer = encoder.write_header().unwrap();
        for frame in &frames {
            writer.write_image_data(frame).unwrap();
        }
        writer.finish().unwrap();
    }
    let animation = pdfc_png::decode_animation(&file, &DecodeOptions::default()).unwrap();
    let control = animation.info.animation.unwrap();
    assert_eq!((control.frame_count, control.play_count), (3, 2));
    assert_eq!(animation.frames.len(), 3);
    for (decoded, expected) in animation.frames.iter().zip(&frames) {
        assert_eq!(&decoded.pixels, expected);
        assert_eq!(
            (
                decoded.control.delay_numerator,
                decoded.control.delay_denominator
            ),
            (1, 25)
        );
    }
}
