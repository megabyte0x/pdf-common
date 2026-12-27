use std::hint::black_box;

use hayro_jpeg2000::{DecodeSettings, DecoderContext, Image};

// Pillow 11.3.0 with OpenJPEG 2.5.3, mode L, lossless defaults.
// Save with num_resolutions=1 for JP2 and num_resolutions=2, no_jp2=True for J2K.
// Reconstruct the source pixels here to check both decoders independently.
fn source_gray(width: usize, height: usize) -> Vec<u8> {
    let mut pixels = Vec::with_capacity(width * height);
    for y in 0..height {
        for x in 0..width {
            pixels.push(((3 * x + 5 * y + x * y % 97) % 256) as u8);
        }
    }
    pixels
}

// Pillow 11.3.0 with OpenJPEG 2.5.3, mode RGB, num_resolutions=5, codeblock_size=(32, 32), mct=1.
fn source_rgb(width: usize, height: usize) -> Vec<u8> {
    let mut pixels = Vec::with_capacity(width * height * 3);
    for y in 0..height {
        for x in 0..width {
            for c in 0..3 {
                pixels.push(((3 * x + 5 * y + c * 79 + ((x ^ y) * (c + 1)) % 31) % 256) as u8);
            }
        }
    }
    pixels
}

pub(super) fn run(h: &mut Option<pdfc_bench::harness::Harness>) {
    let gray_fixtures: [(&str, &[u8], usize, usize); 2] = [
        ("jpx/jp2-64x64", include_bytes!("jpx-64x64.jp2"), 64, 64),
        (
            "jpx/j2k-119x101",
            include_bytes!("jpx-119x101.j2k"),
            119,
            101,
        ),
    ];
    for (name, data, width, height) in gray_fixtures {
        let ours =
            || pdfc_jpx::decode(black_box(data), 1 << 20).expect("decode grayscale JPEG 2000");
        let reference = || {
            let mut ctx = DecoderContext::default();
            Image::new(black_box(data), &DecodeSettings::default())
                .expect("parse grayscale JPEG 2000")
                .decode(&mut ctx)
                .expect("decode grayscale JPEG 2000")
                .data_u8()
                .expect("grayscale JPEG 2000 bytes")
        };
        let expected = source_gray(width, height);
        assert_eq!(ours(), expected, "pdfc-jpx {name}");
        assert_eq!(reference(), expected, "hayro-jpeg2000 {name}");
        if let Some(h) = h {
            h.group(name)
                .ours("pdfc-jpx", ours)
                .reference("hayro-jpeg2000", reference);
        }
    }

    let rgb_fixtures: [(&str, &[u8], bool); 2] = [
        ("jpx/rgb-53-128x128", include_bytes!("jpx-rgb-53.jp2"), true),
        (
            "jpx/rgb-97-128x128",
            include_bytes!("jpx-rgb-97.jp2"),
            false,
        ),
    ];
    let expected_rgb = source_rgb(128, 128);
    for (name, data, lossless) in rgb_fixtures {
        let ours = || pdfc_jpx::decode(black_box(data), 1 << 22).expect("decode RGB JPEG 2000");
        let reference = || {
            let mut ctx = DecoderContext::default();
            Image::new(black_box(data), &DecodeSettings::default())
                .expect("parse RGB JPEG 2000")
                .decode(&mut ctx)
                .expect("decode RGB JPEG 2000")
                .data_u8()
                .expect("RGB JPEG 2000 bytes")
        };
        let actual = ours();
        let ref_pixels = reference();
        assert_eq!(actual.len(), expected_rgb.len(), "pdfc-jpx {name} len");
        assert_eq!(
            ref_pixels.len(),
            expected_rgb.len(),
            "hayro-jpeg2000 {name} len"
        );
        if lossless {
            assert_eq!(actual, expected_rgb, "pdfc-jpx {name}");
            assert_eq!(ref_pixels, expected_rgb, "hayro-jpeg2000 {name}");
        } else {
            // Check both decoders against the original source pixels so neither can silently
            // decode corrupt output identically, then check decoder-to-decoder agreement.
            for (label, decoded) in [("pdfc-jpx", &actual), ("hayro-jpeg2000", &ref_pixels)] {
                let sum_diff: u64 = decoded
                    .iter()
                    .zip(&expected_rgb)
                    .map(|(&a, &b)| u64::from(a.abs_diff(b)))
                    .sum();
                let mean_diff = sum_diff as f64 / expected_rgb.len() as f64;
                assert!(
                    mean_diff <= 2.0,
                    "{label} {name} mean diff vs source was {mean_diff:.3}"
                );
            }
            let max_diff = actual
                .iter()
                .zip(&ref_pixels)
                .map(|(&a, &b)| a.abs_diff(b))
                .max()
                .expect("nonempty RGB output");
            assert!(
                max_diff <= 4,
                "{name} max diff vs hayro-jpeg2000 was {max_diff}"
            );
        }
        if let Some(h) = h {
            h.group(name)
                .ours("pdfc-jpx", ours)
                .reference("hayro-jpeg2000", reference);
        }
    }
}
