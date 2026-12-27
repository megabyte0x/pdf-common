//! pdfc-png against the `png` crate: decoding (native output) and encoding.
#![allow(
    missing_docs,
    clippy::expect_used,
    clippy::print_stdout,
    clippy::too_many_arguments
)]

use std::collections::HashMap;
use std::hint::black_box;
use std::io::Cursor;

use pdfc_bench::harness::{Harness, Throughput};
use pdfc_bench::png_images::{photo_pixels, screenshot_pixels};
use pdfc_png::{ColorType, EncodeOptions};

const SIDE_PX: u32 = 2000;

/// Encodes with the reference at its default settings.
fn png_encode(
    pixels: &[u8],
    width: u32,
    height: u32,
    color: png::ColorType,
    depth: png::BitDepth,
    palette: Option<Vec<u8>>,
    compression: png::Compression,
    interlaced: bool,
) -> Vec<u8> {
    let mut out = Vec::new();
    let mut info = png::Info::with_size(width, height);
    info.color_type = color;
    info.bit_depth = depth;
    info.interlaced = interlaced;
    if let Some(palette) = palette {
        info.palette = Some(palette.into());
    }
    let mut encoder = png::Encoder::with_info(&mut out, info).expect("info");
    encoder.set_compression(compression);
    let mut writer = encoder.write_header().expect("header");
    writer.write_image_data(pixels).expect("data");
    writer.finish().expect("finish");
    out
}

fn png_decode(data: &[u8]) -> Vec<u8> {
    let mut decoder = png::Decoder::new(Cursor::new(data));
    decoder.set_transformations(png::Transformations::IDENTITY);
    let mut reader = decoder.read_info().expect("info");
    let mut out = vec![0; reader.output_buffer_size().expect("size")];
    reader.next_frame(&mut out).expect("frame");
    out
}

fn pdfc_decode(data: &[u8]) -> Vec<u8> {
    pdfc_png::decode(data).expect("decode").pixels
}

/// Reduces 8-bit RGB to palette indices (the image must have at most 256 colours).
fn to_indexed(rgb: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut lookup: HashMap<[u8; 3], u8> = HashMap::new();
    let mut palette = Vec::new();
    let indices = rgb
        .as_chunks::<3>()
        .0
        .iter()
        .map(|p| {
            let key = [p[0], p[1], p[2]];
            *lookup.entry(key).or_insert_with(|| {
                palette.extend_from_slice(&key);
                u8::try_from(palette.len() / 3 - 1).expect("at most 256 colours")
            })
        })
        .collect();
    (palette, indices)
}

fn decode_rows(h: &mut Harness) {
    let side = SIDE_PX as usize;
    let balanced = png::Compression::Balanced;
    let eight = png::BitDepth::Eight;
    let mut cases: Vec<(&str, Vec<u8>, usize)> = Vec::new();
    for (photo_name, shot_name, channels, color) in [
        ("rgb8-photo", "rgb8-screenshot", 3, png::ColorType::Rgb),
        ("rgba8-photo", "rgba8-screenshot", 4, png::ColorType::Rgba),
    ] {
        let photo = photo_pixels(side, side, channels);
        let shot = screenshot_pixels(side, side, channels);
        let photo_file = png_encode(
            &photo, SIDE_PX, SIDE_PX, color, eight, None, balanced, false,
        );
        let shot_file = png_encode(&shot, SIDE_PX, SIDE_PX, color, eight, None, balanced, false);
        cases.push((photo_name, photo_file, photo.len()));
        cases.push((shot_name, shot_file, shot.len()));
    }
    let (palette, indices) = to_indexed(&screenshot_pixels(side, side, 3));
    let indexed = png_encode(
        &indices,
        SIDE_PX,
        SIDE_PX,
        png::ColorType::Indexed,
        eight,
        Some(palette),
        balanced,
        false,
    );
    cases.push(("palette8-screenshot", indexed, indices.len()));
    let gray16: Vec<u8> = photo_pixels(side, side, 2)
        .as_chunks::<2>()
        .0
        .iter()
        .flat_map(|p| [p[0], p[1]])
        .collect();
    let gray16_file = png_encode(
        &gray16,
        SIDE_PX,
        SIDE_PX,
        png::ColorType::Grayscale,
        png::BitDepth::Sixteen,
        None,
        balanced,
        false,
    );
    cases.push(("gray16-photo", gray16_file, gray16.len()));
    let photo = photo_pixels(side, side, 3);
    let interlaced = pdfc_png::encode(
        &photo,
        SIDE_PX,
        SIDE_PX,
        &EncodeOptions {
            interlaced: true,
            ..EncodeOptions::new(ColorType::Rgb)
        },
    )
    .expect("encode");
    cases.push(("rgb8-photo-interlaced", interlaced, photo.len()));

    for (name, file, raw_bytes) in &cases {
        assert_eq!(pdfc_decode(file), png_decode(file), "{name}");
        h.group(format!("png-decode/{name}"))
            .throughput(Throughput::Bytes(*raw_bytes as u64))
            .sample_size(10)
            .ours("pdfc-png", || pdfc_decode(black_box(file)))
            .reference("png", || png_decode(black_box(file)));
    }
}

fn encode_rows(h: &mut Harness) {
    let side = SIDE_PX as usize;
    for (name, pixels) in [
        ("rgb8-photo", photo_pixels(side, side, 3)),
        ("rgb8-screenshot", screenshot_pixels(side, side, 3)),
    ] {
        for (level_name, ours_level, theirs) in [
            ("fast", 1u8, png::Compression::Fast),
            ("default", 6, png::Compression::Balanced),
        ] {
            let options = EncodeOptions {
                level: ours_level,
                ..EncodeOptions::new(ColorType::Rgb)
            };
            let ours = || pdfc_png::encode(&pixels, SIDE_PX, SIDE_PX, &options).expect("encode");
            let theirs_encode = || {
                png_encode(
                    &pixels,
                    SIDE_PX,
                    SIDE_PX,
                    png::ColorType::Rgb,
                    png::BitDepth::Eight,
                    None,
                    theirs,
                    false,
                )
            };
            let (ours_size, theirs_size) = (ours().len(), theirs_encode().len());
            println!(
                "png-encode/{name}/{level_name}: size pdfc-png {ours_size} B, png {theirs_size} B ({:+.2}%)",
                (ours_size as f64 / theirs_size as f64 - 1.0) * 100.0
            );
            h.group(format!("png-encode/{name}/{level_name}"))
                .throughput(Throughput::Bytes(pixels.len() as u64))
                .sample_size(10)
                .ours("pdfc-png", ours)
                .reference("png", theirs_encode);
        }
    }
}

fn apng_encode_rows(h: &mut Harness) {
    // APNG compositing (Animation::visit_rgba8_frames) has no built-in equivalent in
    // the `png` crate (which returns raw sub-frames), so only APNG encoding is paired here.
    let side = 512usize;
    let side_u32 = side as u32;
    let frame_count = 8usize;
    let base = photo_pixels(side, side, 4);
    let frames: Vec<Vec<u8>> = (0..frame_count)
        .map(|i| {
            let mut f = base.clone();
            let shift = (i * 19) as u8;
            for px in f.as_chunks_mut::<4>().0 {
                px[0] = px[0].wrapping_add(shift);
                px[2] = px[2].wrapping_sub(shift);
            }
            f
        })
        .collect();
    let total_bytes = (side * side * 4 * frame_count) as u64;
    let animation = pdfc_png::Animation {
        info: pdfc_png::ImageInfo {
            header: pdfc_png::Header {
                width_px: side_u32,
                height_px: side_u32,
                color_type: ColorType::Rgba,
                bit_depth: pdfc_png::BitDepth::Eight,
                interlaced: false,
            },
            palette: None,
            transparency: None,
            animation: Some(pdfc_png::AnimationControl {
                frame_count: frame_count as u32,
                play_count: 0,
            }),
            metadata: pdfc_png::Metadata::default(),
        },
        color_type: ColorType::Rgba,
        bit_depth: pdfc_png::BitDepth::Eight,
        hidden_image: None,
        frames: frames
            .iter()
            .enumerate()
            .map(|(idx, pixels)| pdfc_png::Frame {
                control: pdfc_png::FrameControl {
                    sequence_number: idx as u32,
                    width_px: side_u32,
                    height_px: side_u32,
                    x_offset_px: 0,
                    y_offset_px: 0,
                    delay_numerator: 1,
                    delay_denominator: 20,
                    dispose_op: pdfc_png::DisposeOp::None,
                    blend_op: pdfc_png::BlendOp::Source,
                },
                pixels: pixels.clone(),
            })
            .collect(),
    };
    let limits = pdfc_png::Limits::default();
    let decode_opts = pdfc_png::DecodeOptions::default();
    for (level_name, ours_level, theirs) in [
        ("fast", 1u8, png::Compression::Fast),
        ("default", 6, png::Compression::Balanced),
    ] {
        let options = EncodeOptions {
            level: ours_level,
            ..EncodeOptions::new(ColorType::Rgba)
        };
        let ours = || {
            pdfc_png::encode_animation(black_box(&animation), &options, &limits)
                .expect("encode APNG")
        };
        let theirs_encode = || {
            let mut out = Vec::new();
            let mut encoder = png::Encoder::new(&mut out, side_u32, side_u32);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_compression(theirs);
            encoder
                .set_animated(frame_count as u32, 0)
                .expect("animated");
            let mut writer = encoder.write_header().expect("header");
            writer.set_frame_delay(1, 20).expect("delay");
            writer
                .set_dispose_op(png::DisposeOp::None)
                .expect("dispose");
            writer.set_blend_op(png::BlendOp::Source).expect("blend");
            for frame in &frames {
                writer.write_image_data(black_box(frame)).expect("frame");
            }
            writer.finish().expect("finish");
            out
        };
        let ours_bytes = ours();
        let theirs_bytes = theirs_encode();
        let decoded_ours =
            pdfc_png::decode_animation(&ours_bytes, &decode_opts).expect("decode ours APNG");
        let decoded_theirs =
            pdfc_png::decode_animation(&theirs_bytes, &decode_opts).expect("decode png APNG");
        assert_eq!(decoded_ours.frames.len(), frame_count);
        assert_eq!(decoded_theirs.frames.len(), frame_count);
        for (i, frame) in frames.iter().enumerate() {
            assert_eq!(decoded_ours.frames[i].pixels, *frame);
            assert_eq!(decoded_theirs.frames[i].pixels, *frame);
        }
        println!(
            "apng-encode/rgba8-8x512/{level_name}: size pdfc-png {} B, png {} B ({:+.2}%)",
            ours_bytes.len(),
            theirs_bytes.len(),
            (ours_bytes.len() as f64 / theirs_bytes.len() as f64 - 1.0) * 100.0
        );
        h.group(format!("apng-encode/rgba8-8x512/{level_name}"))
            .throughput(Throughput::Bytes(total_bytes))
            .sample_size(10)
            .ours("pdfc-png", ours)
            .reference("png", theirs_encode);
    }
}

fn main() {
    let mut h = Harness::from_args();
    decode_rows(&mut h);
    encode_rows(&mut h);
    apng_encode_rows(&mut h);
    h.finish();
}
