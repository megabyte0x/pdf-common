//! The decoder: every scan structure and sampling layout against an
//! independent coefficient-level writer, colour spaces, scaling, threads,
//! metadata, restart-interval recovery, and truncated, random and hostile
//! input.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::writer::{self, Image, Options, Scan, Spec};
use common::{K1_LUMA, K2_CHROMA, Rng, smooth_rgb, to_gray};
use pdfc_jpeg::{
    ChromaSubsampling, Coding, ColorSpace, DecodeError, DecodeOptions, DecodedImage, Density,
    DensityUnit, EncodeOptions, Image16, Limits, OutputFormat, PixelFormat, Scale, Upsampling,
    decode, decode12, encode, read_metadata,
};

const FORMATS: [OutputFormat; 3] = [OutputFormat::Rgb8, OutputFormat::Rgba8, OutputFormat::Gray8];
const SCALES: [Scale; 4] = [Scale::Full, Scale::Half, Scale::Quarter, Scale::Eighth];

fn options(format: OutputFormat) -> DecodeOptions {
    DecodeOptions {
        format,
        threads: 1,
        ..DecodeOptions::default()
    }
}

fn decode_ok(jpeg: &[u8], options: &DecodeOptions) -> DecodedImage {
    decode(jpeg, options).unwrap_or_else(|e| panic!("{e} ({options:?})"))
}

/// Smooth planes with some texture, so that every band of coefficients and
/// every refinement bit is exercised.
fn plane(c: usize, x: usize, y: usize) -> f64 {
    let (fx, fy) = (x as f64, y as f64);
    let wave = 80.0 * (fx * 0.13 + c as f64).sin() * (fy * 0.09 - c as f64).cos();
    let texture = ((x * 7 + y * 13 + c * 5) % 17) as f64 * 3.0 - 24.0;
    (128.0 + wave + texture).clamp(0.0, 255.0)
}

/// Annex K tables divided by `divisor` (at least 1).
fn quant(divisor: u16) -> Vec<[u16; 64]> {
    let scale = |t: [u8; 64]| t.map(|q| (u16::from(q) / divisor).max(1));
    vec![scale(K1_LUMA), scale(K2_CHROMA)]
}

struct Layout {
    name: &'static str,
    specs: &'static [Spec],
    adobe: Option<u8>,
}

const LAYOUTS: [Layout; 11] = [
    Layout {
        name: "gray",
        specs: &[(1, 1, 1, 0)],
        adobe: None,
    },
    Layout {
        name: "4:4:4",
        specs: &[(1, 1, 1, 0), (2, 1, 1, 1), (3, 1, 1, 1)],
        adobe: None,
    },
    Layout {
        name: "4:2:2",
        specs: &[(1, 2, 1, 0), (2, 1, 1, 1), (3, 1, 1, 1)],
        adobe: None,
    },
    Layout {
        name: "4:2:0",
        specs: &[(1, 2, 2, 0), (2, 1, 1, 1), (3, 1, 1, 1)],
        adobe: None,
    },
    Layout {
        name: "4:4:0",
        specs: &[(1, 1, 2, 0), (2, 1, 1, 1), (3, 1, 1, 1)],
        adobe: None,
    },
    Layout {
        name: "4:1:1",
        specs: &[(1, 4, 1, 0), (2, 1, 1, 1), (3, 1, 1, 1)],
        adobe: None,
    },
    Layout {
        name: "4x2 luma",
        specs: &[(1, 4, 2, 0), (2, 1, 1, 1), (3, 1, 1, 1)],
        adobe: None,
    },
    Layout {
        name: "4x4 luma",
        specs: &[(1, 4, 4, 0), (2, 1, 1, 1), (3, 1, 1, 1)],
        adobe: None,
    },
    Layout {
        name: "mixed and non-integral",
        specs: &[(1, 3, 2, 0), (2, 2, 1, 1), (3, 1, 2, 1)],
        adobe: None,
    },
    Layout {
        name: "cmyk",
        specs: &[(1, 1, 1, 0), (2, 1, 1, 0), (3, 1, 1, 0), (4, 1, 1, 0)],
        adobe: Some(0),
    },
    Layout {
        name: "ycck 4:2:0",
        specs: &[(1, 2, 2, 0), (2, 1, 1, 1), (3, 1, 1, 1), (4, 2, 2, 0)],
        adobe: Some(2),
    },
];

impl Layout {
    /// Whether all components fit one interleaved MCU (at most 10 blocks).
    fn interleavable(&self) -> bool {
        self.specs
            .iter()
            .map(|s| usize::from(s.1) * usize::from(s.2))
            .sum::<usize>()
            <= 10
    }

    fn formats(&self) -> Vec<OutputFormat> {
        let mut formats = FORMATS.to_vec();
        if self.specs.len() == 4 {
            formats.push(OutputFormat::Cmyk8);
        }
        formats
    }

    fn options(&self) -> Options {
        Options {
            adobe_transform: self.adobe,
            jfif: self.adobe.is_none(),
            ..Options::default()
        }
    }

    /// `(name, frame marker, scans)` of every script that suits the layout.
    fn scripts(&self) -> Vec<(&'static str, u8, Vec<Scan>)> {
        let n = self.specs.len();
        let mut scripts = vec![
            ("non-interleaved", 0xC1, writer::non_interleaved(n)),
            (
                "successive, DC per component",
                0xC2,
                writer::successive(n, true),
            ),
        ];
        if self.interleavable() {
            scripts.push(("baseline", 0xC0, writer::baseline(n)));
            scripts.push(("spectral selection", 0xC2, writer::spectral(n)));
            scripts.push(("successive", 0xC2, writer::successive(n, false)));
        }
        scripts
    }
}

const SIZES: [(u16, u16); 5] = [(1, 1), (8, 8), (13, 7), (37, 29), (70, 41)];

/// Every scan script, restart interval and DNL variant of the same
/// coefficients decodes to the same pixels, in every format and scale.
#[test]
fn every_scan_structure_decodes_identically() {
    for layout in &LAYOUTS {
        for &(width, height) in &SIZES {
            let image = Image::from_planes(width, height, layout.specs, quant(2), plane);
            let reference_file = writer::write(
                &image,
                &Options {
                    sof: 0xC1,
                    ..layout.options()
                },
                &writer::non_interleaved(layout.specs.len()),
            );
            let mut variants = Vec::new();
            for (name, sof, scans) in layout.scripts() {
                for (restart_interval, dnl) in [(0, false), (1, true), (3, false)] {
                    let file_options = Options {
                        sof,
                        restart_interval,
                        dnl,
                        quant_16bit: dnl,
                        ..layout.options()
                    };
                    let label = format!("{name}, restart {restart_interval}, DNL {dnl}");
                    variants.push((label, writer::write(&image, &file_options, &scans)));
                }
            }
            for scale in SCALES {
                for format in layout.formats() {
                    let options = DecodeOptions {
                        scale,
                        ..options(format)
                    };
                    let reference = decode_ok(&reference_file, &options);
                    assert_eq!(reference.warnings, 0);
                    let scaled =
                        |side: u16| u32::from(side).div_ceil(8 / scale.block_size() as u32);
                    assert_eq!(
                        (reference.width, reference.height),
                        (scaled(width), scaled(height))
                    );
                    for (label, file) in &variants {
                        let strict = DecodeOptions {
                            strict: true,
                            ..options
                        };
                        let decoded = decode_ok(file, &strict);
                        assert!(
                            decoded.pixels == reference.pixels,
                            "{} {width}x{height} {label} {options:?}",
                            layout.name
                        );
                        assert_eq!(decoded.metadata.height, height);
                    }
                }
            }
        }
    }
}

/// Fine quantization reproduces the planes closely: checks the transform,
/// level shift and placement independently of any other decoder.
#[test]
fn fine_quantization_reproduces_the_samples() {
    let ones = vec![[1u16; 64]; 2];
    for &(width, height) in &SIZES {
        let gray = Image::from_planes(width, height, &[(1, 1, 1, 0)], ones.clone(), plane);
        let file = writer::write(&gray, &Options::default(), &writer::baseline(1));
        let decoded = decode_ok(&file, &options(OutputFormat::Gray8));
        for (i, &value) in decoded.pixels.iter().enumerate() {
            let (x, y) = (i % usize::from(width), i / usize::from(width));
            let expected = plane(0, x, y).round();
            assert!((f64::from(value) - expected).abs() <= 1.0, "gray {x},{y}");
        }

        let specs = [(b'R', 1, 1, 0), (b'G', 1, 1, 0), (b'B', 1, 1, 0)];
        let rgb = Image::from_planes(width, height, &specs, ones.clone(), plane);
        let options_rgb = Options {
            jfif: false,
            ..Options::default()
        };
        let file = writer::write(&rgb, &options_rgb, &writer::baseline(3));
        let decoded = decode_ok(&file, &options(OutputFormat::Rgb8));
        assert_eq!(decoded.metadata.color_space, ColorSpace::Rgb);
        for (i, &value) in decoded.pixels.iter().enumerate() {
            let (x, y) = ((i / 3) % usize::from(width), i / 3 / usize::from(width));
            let expected = plane(i % 3, x, y).round();
            assert!((f64::from(value) - expected).abs() <= 1.0, "rgb {x},{y}");
        }
    }
}

/// Components, JFIF, Adobe transform, expected space, plane values.
type ColourCase<'a> = (&'a [Spec], bool, Option<u8>, ColorSpace, [f64; 4]);

/// The colour space follows the component count, JFIF, the Adobe
/// transform flag and the component identifiers.
#[test]
fn colour_spaces_and_conversions() {
    let constant = |values: [f64; 4]| move |c: usize, _: usize, _: usize| values[c];
    let three = [(1, 1, 1, 0), (2, 1, 1, 0), (3, 1, 1, 0)];
    // Identifiers 1, 2, 3 always mean YCbCr; others defer to the markers.
    let other = [(10, 1, 1, 0), (20, 1, 1, 0), (30, 1, 1, 0)];
    let four = [(1, 1, 1, 0), (2, 1, 1, 0), (3, 1, 1, 0), (4, 1, 1, 0)];
    let ones = vec![[1u16; 64]];
    let cases: [ColourCase<'_>; 8] = [
        (
            &three,
            true,
            None,
            ColorSpace::YCbCr,
            [100.0, 90.0, 200.0, 0.0],
        ),
        (
            &three,
            false,
            Some(1),
            ColorSpace::YCbCr,
            [100.0, 90.0, 200.0, 0.0],
        ),
        (
            &three,
            false,
            Some(0),
            ColorSpace::YCbCr,
            [100.0, 90.0, 200.0, 0.0],
        ),
        (
            &other,
            false,
            Some(0),
            ColorSpace::Rgb,
            [10.0, 120.0, 250.0, 0.0],
        ),
        (
            &other,
            false,
            None,
            ColorSpace::YCbCr,
            [100.0, 90.0, 200.0, 0.0],
        ),
        (
            &three,
            false,
            None,
            ColorSpace::YCbCr,
            [100.0, 90.0, 200.0, 0.0],
        ),
        (
            &four,
            false,
            Some(0),
            ColorSpace::Cmyk,
            [200.0, 100.0, 0.0, 128.0],
        ),
        (
            &four,
            false,
            Some(2),
            ColorSpace::Ycck,
            [200.0, 128.0, 128.0, 60.0],
        ),
    ];
    for (specs, jfif, adobe, space, values) in cases {
        let image = Image::from_planes(19, 11, specs, ones.clone(), constant(values));
        let file_options = Options {
            jfif,
            adobe_transform: adobe,
            ..Options::default()
        };
        let file = writer::write(&image, &file_options, &writer::baseline(specs.len()));
        let decoded = decode_ok(&file, &options(OutputFormat::Rgba8));
        assert_eq!(decoded.metadata.color_space, space);
        let [a, b, c, k] = values.map(|v| v as u8);
        let expected_rgb: [f64; 3] = match space {
            ColorSpace::YCbCr => {
                let (y, cb, cr) = (f64::from(a), f64::from(b) - 128.0, f64::from(c) - 128.0);
                [
                    y + 1.402 * cr,
                    y - 0.344_136 * cb - 0.714_136 * cr,
                    y + 1.772 * cb,
                ]
            }
            ColorSpace::Rgb => [a, b, c].map(f64::from),
            // Adobe CMYK is stored inverted: 255 is no ink.
            ColorSpace::Cmyk => [a, b, c].map(|v| f64::from(v) * f64::from(k) / 255.0),
            // Y = 200 with neutral chroma is C = M = Y = 200 (inverted).
            _ => [f64::from(a) * f64::from(k) / 255.0; 3],
        };
        for px in decoded.pixels.as_chunks::<4>().0 {
            for (got, want) in px[..3].iter().zip(expected_rgb) {
                assert!(
                    (f64::from(*got) - want.clamp(0.0, 255.0)).abs() <= 1.5,
                    "{space:?}"
                );
            }
            assert_eq!(px[3], 255);
        }
        let cmyk = decode(&file, &options(OutputFormat::Cmyk8));
        if specs.len() == 4 {
            let cmyk = cmyk.unwrap();
            let want = if space == ColorSpace::Ycck {
                [a, a, a, k]
            } else {
                [a, b, c, k]
            };
            for px in cmyk.pixels.as_chunks::<4>().0 {
                for (got, want) in px.iter().zip(want) {
                    assert!(got.abs_diff(want) <= 1, "{space:?} {px:?}");
                }
            }
        } else {
            assert_eq!(cmyk.unwrap_err(), DecodeError::InvalidOutputFormat);
        }
    }
}

/// Our own encoder's files decode close to their source pixels.
#[test]
fn encoder_round_trips() {
    for &(width, height) in &[(1u32, 1u32), (9, 17), (64, 48), (101, 67)] {
        let rgb = smooth_rgb(width as usize, height as usize);
        for subsampling in [
            ChromaSubsampling::Yuv444,
            ChromaSubsampling::Yuv422,
            ChromaSubsampling::Yuv420,
        ] {
            for restart_interval in [0, 2] {
                let encode_options = EncodeOptions {
                    quality: 95,
                    subsampling,
                    restart_interval,
                    density_dpi: Some(300),
                    ..EncodeOptions::default()
                };
                let jpeg = encode(&rgb, width, height, PixelFormat::Rgb8, &encode_options).unwrap();
                let decoded = decode_ok(&jpeg, &options(OutputFormat::Rgb8));
                assert_eq!((decoded.width, decoded.height), (width, height));
                let mean = mean_difference(&decoded.pixels, &rgb);
                assert!(mean < 5.0, "{width}x{height} {subsampling:?}: {mean}");
                let density = decoded.metadata.density.unwrap();
                assert_eq!(
                    (density.unit, density.x, density.y),
                    (DensityUnit::PerInch, 300, 300)
                );
                assert_eq!(decoded.metadata.coding, Coding::Baseline);
                assert_eq!(decoded.metadata.restart_interval, restart_interval);
            }
        }
        let gray = to_gray(&rgb);
        let jpeg = encode(
            &gray,
            width,
            height,
            PixelFormat::Gray8,
            &EncodeOptions::default(),
        )
        .unwrap();
        let decoded = decode_ok(&jpeg, &options(OutputFormat::Gray8));
        assert!(mean_difference(&decoded.pixels, &gray) < 2.0);
        assert_eq!(decoded.metadata.color_space, ColorSpace::Gray);
    }
}

fn mean_difference(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b)
        .map(|(x, y)| f64::from(x.abs_diff(*y)))
        .sum::<f64>()
        / a.len() as f64
}

/// A flat image decodes to the exact flat value at every scale.
#[test]
fn flat_images_stay_flat_at_every_scale() {
    let specs = [(1, 2, 2, 0), (2, 1, 1, 1), (3, 1, 1, 1)];
    let flat = |c: usize, _: usize, _: usize| if c == 0 { 77.0 } else { 128.0 };
    for &(width, height) in &SIZES {
        let image = Image::from_planes(width, height, &specs, vec![[1; 64]; 2], flat);
        for (_, sof, scans) in LAYOUTS[3].scripts() {
            let file_options = Options {
                sof,
                ..Options::default()
            };
            let file = writer::write(&image, &file_options, &scans);
            for scale in SCALES {
                for upsampling in [Upsampling::Fancy, Upsampling::Simple] {
                    let decoded = decode_ok(
                        &file,
                        &DecodeOptions {
                            scale,
                            upsampling,
                            ..options(OutputFormat::Rgb8)
                        },
                    );
                    assert!(decoded.pixels.iter().all(|&v| v == 77), "{scale:?}");
                }
            }
        }
    }
}

/// Large images are cut into bands for helper threads; the result does
/// not depend on the thread count, also for damaged data.
#[test]
fn thread_counts_agree() {
    let specs = [(1, 2, 2, 0), (2, 1, 1, 1), (3, 1, 1, 1)];
    let image = Image::from_planes(203, 389, &specs, quant(2), plane);
    for (_, sof, scans) in LAYOUTS[3].scripts() {
        let mut file = writer::write(
            &image,
            &Options {
                sof,
                restart_interval: 5,
                ..Options::default()
            },
            &scans,
        );
        for damaged in [false, true] {
            if damaged {
                let at = file.len() * 2 / 3;
                file[at..at + 40].fill(0x5A);
            }
            for format in FORMATS {
                for scale in [Scale::Full, Scale::Half] {
                    let base = DecodeOptions {
                        scale,
                        ..options(format)
                    };
                    let one = decode_ok(&file, &base);
                    for threads in [2, 3, 7, 0] {
                        let many = decode_ok(&file, &DecodeOptions { threads, ..base });
                        assert!(many == one, "threads {threads} {format:?} {scale:?}");
                    }
                }
            }
        }
    }
}

/// Positions of the `RSTn` markers in the first scan's data.
fn restart_markers(file: &[u8]) -> Vec<usize> {
    let sos = file.windows(2).position(|w| w == [0xFF, 0xDA]).unwrap();
    (sos..file.len() - 1)
        .filter(|&i| file[i] == 0xFF && (0xD0..=0xD7).contains(&file[i + 1]))
        .collect()
}

/// Damage stays inside its restart interval: every MCU of the other
/// intervals decodes exactly as in the intact file.
#[test]
fn restart_intervals_confine_damage() {
    // 64x48 4:2:0 = 4x3 MCUs of 16x16; two MCUs per interval.
    let specs = [(1, 2, 2, 0), (2, 1, 1, 1), (3, 1, 1, 1)];
    let image = Image::from_planes(64, 48, &specs, quant(2), plane);
    let file = writer::write(
        &image,
        &Options {
            restart_interval: 2,
            ..Options::default()
        },
        &writer::baseline(3),
    );
    let markers = restart_markers(&file);
    assert_eq!(markers.len(), 5);
    let base = DecodeOptions {
        upsampling: Upsampling::Simple,
        ..options(OutputFormat::Rgb8)
    };
    let clean = decode_ok(&file, &base);

    // Interval 2 (MCUs 4 and 5) is garbled.
    let mut garbled = file.clone();
    garbled[markers[1] + 2..markers[2]].fill(0xFE);
    // Interval 2 and the marker that starts it are gone.
    let mut dropped = file.clone();
    dropped.drain(markers[1]..markers[2]);
    // Interval 2 is cut short.
    let mut cut = file.clone();
    cut.drain(markers[1] + 3..markers[2]);
    // A stale copy of interval 1 is repeated before interval 2.
    let mut repeated = file.clone();
    let copy = file[markers[0]..markers[1]].to_vec();
    repeated.splice(markers[1]..markers[1], copy);

    for (name, damaged, lost) in [
        ("garbled", &garbled, &[4, 5][..]),
        ("dropped", &dropped, &[4, 5]),
        ("cut", &cut, &[4, 5]),
        ("repeated", &repeated, &[]),
    ] {
        let decoded = decode_ok(damaged, &base);
        if !lost.is_empty() || name == "repeated" {
            assert!(decoded.warnings > 0, "{name}");
        }
        for mcu in 0..12 {
            let same = mcu_pixels(&decoded, mcu) == mcu_pixels(&clean, mcu);
            assert!(same || lost.contains(&mcu), "{name}: MCU {mcu} differs");
        }
        let strict = decode(
            damaged,
            &DecodeOptions {
                strict: true,
                ..base
            },
        );
        assert!(
            matches!(strict, Err(DecodeError::Corrupt(_))),
            "{name}: {strict:?}"
        );
    }
}

fn mcu_pixels(image: &DecodedImage, mcu: usize) -> Vec<u8> {
    let (mx, my) = (mcu % 4, mcu / 4);
    let width = image.width as usize;
    (my * 16..my * 16 + 16)
        .flat_map(|y| {
            let start = (y * width + mx * 16) * 3;
            image.pixels[start..start + 48].to_vec()
        })
        .collect()
}

/// A file cut anywhere never panics; a cut inside the entropy-coded data
/// still yields an image unless strict.
#[test]
fn truncation_at_every_length() {
    let specs = [(1, 2, 2, 0), (2, 1, 1, 1), (3, 1, 1, 1)];
    let image = Image::from_planes(37, 29, &specs, quant(2), plane);
    for (name, sof, scans) in LAYOUTS[3].scripts() {
        let file = writer::write(
            &image,
            &Options {
                sof,
                restart_interval: 3,
                ..Options::default()
            },
            &scans,
        );
        let first_data = file.windows(2).position(|w| w == [0xFF, 0xDA]).unwrap() + 14;
        for len in 0..file.len() {
            let prefix = &file[..len];
            let _ = read_metadata(prefix, &Limits::default());
            let lenient = decode(prefix, &options(OutputFormat::Rgb8));
            if len > first_data {
                let decoded = lenient.unwrap_or_else(|e| panic!("{name} at {len}: {e}"));
                assert!(
                    len >= file.len() - 2 || decoded.warnings > 0,
                    "{name} at {len}"
                );
            }
            let strict = decode(
                prefix,
                &DecodeOptions {
                    strict: true,
                    ..options(OutputFormat::Gray8)
                },
            );
            assert!(len >= file.len() - 2 || strict.is_err(), "{name} at {len}");
        }
    }
}

/// Random bytes, mutated files and random entropy-coded data never panic.
#[test]
fn random_and_mutated_input_never_panics() {
    let mut rng = Rng::new(0x5EED);
    let specs = [(1, 2, 2, 0), (2, 1, 1, 1), (3, 1, 1, 1)];
    let image = Image::from_planes(45, 33, &specs, quant(2), plane);
    let mut files: Vec<Vec<u8>> = LAYOUTS[3]
        .scripts()
        .into_iter()
        .map(|(_, sof, scans)| {
            let file_options = Options {
                sof,
                restart_interval: 2,
                ..Options::default()
            };
            writer::write(&image, &file_options, &scans)
        })
        .collect();
    files.push(
        encode(
            &smooth_rgb(45, 33),
            45,
            33,
            PixelFormat::Rgb8,
            &EncodeOptions::default(),
        )
        .unwrap(),
    );
    let limits = Limits {
        max_pixels: 1 << 20,
        ..Limits::default()
    };
    let try_all = |data: &[u8], rng: &mut Rng| {
        let _ = read_metadata(data, &limits);
        let options = DecodeOptions {
            format: FORMATS[rng.below(3)],
            scale: SCALES[rng.below(4)],
            strict: rng.below(4) == 0,
            threads: 1 + rng.below(3),
            limits,
            ..DecodeOptions::default()
        };
        if let Ok(image) = decode(data, &options) {
            let expected =
                image.width as usize * image.height as usize * options.format.bytes_per_pixel();
            assert_eq!(image.pixels.len(), expected);
        }
    };
    for round in 0..3000 {
        let mut data = files[round % files.len()].clone();
        match rng.below(4) {
            0 => {
                for _ in 0..=rng.below(8) {
                    let at = rng.below(data.len());
                    data[at] = rng.byte();
                }
            }
            1 => {
                let at = rng.below(data.len());
                data.insert(at, rng.byte());
            }
            2 => {
                let at = rng.below(data.len());
                let end = (at + 1 + rng.below(16)).min(data.len());
                data.drain(at..end);
            }
            _ => {
                let sos = data.windows(2).rposition(|w| w == [0xFF, 0xDA]).unwrap() + 14;
                data.truncate(sos);
                data.extend(rng.bytes(200));
            }
        }
        try_all(&data, &mut rng);
    }
    for len in [0, 1, 2, 3, 10, 100, 1000] {
        let mut data = rng.bytes(len);
        try_all(&data, &mut rng);
        data.splice(0..0, [0xFF, 0xD8]);
        try_all(&data, &mut rng);
    }
}

/// A small valid 4:2:0 file whose header the hostile cases rewrite.
fn small_file(options: &Options, scans: &[Scan]) -> Vec<u8> {
    let specs = [(1, 2, 2, 0), (2, 1, 1, 1), (3, 1, 1, 1)];
    let image = Image::from_planes(24, 16, &specs, quant(2), plane);
    writer::write(&image, options, scans)
}

/// Offset of the payload of the first segment with `marker`.
fn payload(file: &[u8], marker: u8) -> usize {
    file.windows(2).position(|w| w == [0xFF, marker]).unwrap() + 4
}

fn edited(edit: impl Fn(&mut Vec<u8>)) -> Vec<u8> {
    let mut file = small_file(&Options::default(), &writer::baseline(3));
    edit(&mut file);
    file
}

fn progressive(edit: impl Fn(&mut Vec<u8>)) -> Vec<u8> {
    let options = Options {
        sof: 0xC2,
        ..Options::default()
    };
    let mut file = small_file(&options, &writer::spectral(3));
    edit(&mut file);
    file
}

/// Name, file and the errors it may give.
type HostileCase = (&'static str, Vec<u8>, fn(&DecodeError) -> bool);

/// Malformed, unsupported and oversized headers are errors, not panics or
/// huge allocations.
#[test]
fn hostile_headers_are_rejected() {
    let sof = |file: &[u8]| payload(file, 0xC0);
    let cases: Vec<HostileCase> = vec![
        ("not a JPEG", b"\x89PNG\r\n\x1a\n".to_vec(), |e| {
            *e == DecodeError::NotJpeg
        }),
        ("empty", Vec::new(), |e| {
            matches!(e, DecodeError::NotJpeg | DecodeError::Truncated)
        }),
        (
            "no scan",
            edited(|f| {
                let at = payload(f, 0xDA) - 4;
                f.truncate(at);
                f.extend_from_slice(&[0xFF, 0xD9]);
            }),
            |e| matches!(e, DecodeError::Malformed(_)),
        ),
        (
            "huge frame",
            edited(|f| {
                let at = sof(f);
                f[at + 1..at + 5].copy_from_slice(&[0xFF; 4]);
            }),
            |e| matches!(e, DecodeError::LimitExceeded(_)),
        ),
        (
            "zero width",
            edited(|f| {
                let at = sof(f);
                f[at + 3..at + 5].fill(0);
            }),
            |e| matches!(e, DecodeError::Malformed(_)),
        ),
        (
            "two components",
            edited(|f| {
                let at = sof(f);
                f[at + 5] = 2;
            }),
            |e| matches!(e, DecodeError::Unsupported(_) | DecodeError::Malformed(_)),
        ),
        (
            "sampling 0",
            edited(|f| {
                let at = sof(f);
                f[at + 7] = 0x20;
            }),
            |e| matches!(e, DecodeError::Malformed(_)),
        ),
        (
            "sampling 5",
            edited(|f| {
                let at = sof(f);
                f[at + 7] = 0x51;
            }),
            |e| matches!(e, DecodeError::Malformed(_)),
        ),
        (
            "undefined quantization table",
            edited(|f| {
                let at = sof(f);
                f[at + 8] = 3;
            }),
            |e| matches!(e, DecodeError::Malformed(_)),
        ),
        (
            "12-bit",
            edited(|f| {
                let at = sof(f);
                f[at - 3] = 0xC1;
                f[at] = 12;
            }),
            |e| matches!(e, DecodeError::Unsupported(_)),
        ),
        (
            "arithmetic",
            edited(|f| {
                let at = sof(f);
                f[at - 3] = 0xC9;
            }),
            |e| matches!(e, DecodeError::Unsupported(_)),
        ),
        (
            "lossless",
            edited(|f| {
                let at = sof(f);
                f[at - 3] = 0xC3;
            }),
            |e| matches!(e, DecodeError::Unsupported(_)),
        ),
        (
            "unknown scan component",
            edited(|f| {
                let at = payload(f, 0xDA);
                f[at + 1] = 9;
            }),
            |e| matches!(e, DecodeError::Malformed(_)),
        ),
        (
            "DC scan with AC coefficients",
            progressive(|f| {
                let at = payload(f, 0xDA);
                f[at + 8] = 5;
            }),
            |e| matches!(e, DecodeError::Malformed(_)),
        ),
        (
            "spectral band past 63",
            progressive(|f| {
                let first = payload(f, 0xDA);
                let at = first + payload(&f[first..], 0xDA);
                f[at + 4] = 64;
            }),
            |e| matches!(e, DecodeError::Malformed(_)),
        ),
        (
            "interleaved AC scan",
            progressive(|f| {
                let at = payload(f, 0xDA);
                f[at + 7] = 1;
            }),
            |e| matches!(e, DecodeError::Malformed(_)),
        ),
        (
            "over-subscribed Huffman table",
            edited(|f| {
                let at = payload(f, 0xC4);
                f[at + 1] = 3;
            }),
            |e| matches!(e, DecodeError::Malformed(_)),
        ),
        (
            "missing quantization tables",
            edited(|f| {
                let at = payload(f, 0xDB);
                f[at - 2..at].copy_from_slice(&[0xFF, 0xF0]);
            }),
            |e| matches!(e, DecodeError::Malformed(_) | DecodeError::Truncated),
        ),
        (
            "DNL of zero",
            {
                let mut f = small_file(
                    &Options {
                        dnl: true,
                        ..Options::default()
                    },
                    &writer::baseline(3),
                );
                let at = payload(&f, 0xDC);
                f[at..at + 2].fill(0);
                f
            },
            |e| matches!(e, DecodeError::Malformed(_)),
        ),
        (
            "missing DNL",
            {
                let mut f = small_file(
                    &Options {
                        dnl: true,
                        ..Options::default()
                    },
                    &writer::baseline(3),
                );
                let at = payload(&f, 0xDC) - 4;
                f.drain(at..at + 6);
                f
            },
            |e| matches!(e, DecodeError::Malformed(_)),
        ),
    ];
    for (name, file, expected) in cases {
        let strict = DecodeOptions {
            strict: true,
            ..options(OutputFormat::Rgb8)
        };
        match decode(&file, &strict) {
            Err(e) => assert!(expected(&e), "{name}: {e:?}"),
            Ok(_) => panic!("{name}: decoded"),
        }
        // Without `strict`, a bad header after the first scan only ends
        // the image early.
        match decode(&file, &options(OutputFormat::Rgb8)) {
            Err(e) => assert!(expected(&e), "{name}: {e:?}"),
            Ok(image) => assert!(image.warnings > 0, "{name}"),
        }
    }
}

/// Each limit is enforced.
#[test]
fn limits_are_enforced() {
    let file = small_file(
        &Options {
            sof: 0xC2,
            ..Options::default()
        },
        &writer::successive(3, false),
    );
    let check = |limits: Limits, ok: bool| {
        let result = decode(
            &file,
            &DecodeOptions {
                limits,
                ..options(OutputFormat::Rgb8)
            },
        );
        assert_eq!(result.is_ok(), ok, "{limits:?}: {result:?}");
        if !ok {
            assert!(matches!(result, Err(DecodeError::LimitExceeded(_))));
        }
    };
    let defaults = Limits::default();
    check(defaults, true);
    check(
        Limits {
            max_pixels: 24 * 16,
            ..defaults
        },
        true,
    );
    check(
        Limits {
            max_pixels: 24 * 16 - 1,
            ..defaults
        },
        false,
    );
    let scans = writer::successive(3, false).len() as u32;
    check(
        Limits {
            max_scans: scans,
            ..defaults
        },
        true,
    );
    check(
        Limits {
            max_scans: scans - 1,
            ..defaults
        },
        false,
    );
    check(
        Limits {
            max_memory_bytes: 1000,
            ..defaults
        },
        false,
    );
    let metadata = read_metadata(
        &file,
        &Limits {
            max_pixels: 10,
            ..defaults
        },
    );
    assert!(matches!(metadata, Err(DecodeError::LimitExceeded(_))));
}

fn exif(big_endian: bool, orientation: u16) -> Vec<u8> {
    let mut tiff = Vec::new();
    let u16b = |v: u16| {
        if big_endian {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    };
    let u32b = |v: u32| {
        if big_endian {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    };
    tiff.extend_from_slice(if big_endian { b"MM" } else { b"II" });
    tiff.extend_from_slice(&u16b(42));
    tiff.extend_from_slice(&u32b(8));
    tiff.extend_from_slice(&u16b(1));
    tiff.extend_from_slice(&u16b(0x0112));
    tiff.extend_from_slice(&u16b(3));
    tiff.extend_from_slice(&u32b(1));
    tiff.extend_from_slice(&u16b(orientation));
    tiff.extend_from_slice(&[0, 0]);
    tiff.extend_from_slice(&u32b(0));
    tiff
}

fn icc_chunk(index: u8, count: u8, data: &[u8]) -> Vec<u8> {
    let mut payload = b"ICC_PROFILE\0".to_vec();
    payload.extend_from_slice(&[index, count]);
    payload.extend_from_slice(data);
    payload
}

/// EXIF orientation, chunked ICC profiles and density are reported the
/// same by `read_metadata` and `decode`.
#[test]
fn metadata_is_reported() {
    for big_endian in [true, false] {
        let tiff = exif(big_endian, 6);
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend_from_slice(&tiff);
        let profile: Vec<u8> = (0..=255).cycle().take(1000).collect();
        // Chunks out of order, as some writers emit them.
        let segments = vec![
            (0xE1, app1),
            (0xE2, icc_chunk(2, 2, &profile[600..])),
            (0xE2, icc_chunk(1, 2, &profile[..600])),
            (0xFE, b"a comment".to_vec()),
        ];
        let file = small_file(
            &Options {
                segments,
                restart_interval: 7,
                ..Options::default()
            },
            &writer::baseline(3),
        );
        let metadata = read_metadata(&file, &Limits::default()).unwrap();
        assert_eq!(
            metadata,
            decode_ok(&file, &options(OutputFormat::Rgb8)).metadata
        );
        assert_eq!(
            (metadata.width, metadata.height, metadata.components),
            (24, 16, 3)
        );
        assert_eq!(metadata.precision, 8);
        assert_eq!(metadata.sampling, vec![(2, 2), (1, 1), (1, 1)]);
        assert_eq!(metadata.orientation, Some(6));
        assert_eq!(metadata.exif.as_deref(), Some(&tiff[..]));
        assert_eq!(metadata.icc_profile.as_deref(), Some(&profile[..]));
        assert_eq!(
            metadata.density,
            Some(Density {
                unit: DensityUnit::AspectRatio,
                x: 1,
                y: 1
            })
        );
        assert_eq!(metadata.restart_interval, 7);
        assert_eq!(metadata.adobe_transform, None);
        assert!(!metadata.arithmetic);

        let tight = Limits {
            max_metadata_bytes: 999,
            ..Limits::default()
        };
        let metadata = read_metadata(&file, &tight).unwrap();
        assert_eq!(metadata.icc_profile, None);
        assert_eq!(metadata.orientation, Some(6));
    }
    let progressive = small_file(
        &Options {
            sof: 0xC2,
            ..Options::default()
        },
        &writer::spectral(3),
    );
    let metadata = read_metadata(&progressive, &Limits::default()).unwrap();
    assert_eq!(metadata.coding, Coding::Progressive);
    assert_eq!(
        (metadata.orientation, metadata.icc_profile, metadata.exif),
        (None, None, None)
    );
}

/// A frame whose height comes from DNL reports it.
#[test]
fn dnl_defines_the_height() {
    let file = small_file(
        &Options {
            dnl: true,
            restart_interval: 1,
            ..Options::default()
        },
        &writer::baseline(3),
    );
    let decoded = decode_ok(&file, &options(OutputFormat::Gray8));
    assert_eq!((decoded.width, decoded.height), (24, 16));
    assert_eq!(read_metadata(&file, &Limits::default()).unwrap().height, 16);
}

// ----- 12-bit decoder (SOF1 and SOF2) --------------------------------------------

fn decode12_ok(jpeg: &[u8], options: &DecodeOptions) -> Image16 {
    decode12(jpeg, options).unwrap_or_else(|e| panic!("{e} ({options:?})"))
}

/// Smooth 12-bit planes spanning 0..=4095 with texture.
fn plane_12(c: usize, x: usize, y: usize) -> f64 {
    let (fx, fy) = (x as f64, y as f64);
    let wave = 1400.0 * (fx * 0.17 + c as f64).sin() * (fy * 0.11 - c as f64).cos();
    let texture = ((x * 7 + y * 13 + c * 5) % 17) as f64 * 48.0 - 384.0;
    (2048.0 + wave + texture).clamp(0.0, 4095.0)
}

/// 12-bit quantization tables (16-bit entries scaled for 12-bit range).
fn quant_12(scale: u16) -> Vec<[u16; 64]> {
    let build = |t: [u8; 64]| t.map(|q| (u16::from(q) * scale).max(1));
    vec![build(K1_LUMA), build(K2_CHROMA)]
}

#[test]
fn decode12_sof1_and_sof2_every_layout_and_scan_script() {
    let layouts: [&Layout; 7] = [
        &LAYOUTS[0],  // gray
        &LAYOUTS[1],  // 4:4:4
        &LAYOUTS[2],  // 4:2:2
        &LAYOUTS[3],  // 4:2:0
        &LAYOUTS[8],  // mixed and non-integral
        &LAYOUTS[9],  // cmyk
        &LAYOUTS[10], // ycck 4:2:0
    ];
    let sizes: [(u16, u16); 5] = [(1, 1), (7, 7), (9, 17), (17, 9), (33, 31)];

    for layout in layouts {
        for &(width, height) in &sizes {
            let image = Image::from_planes_12(width, height, layout.specs, quant_12(2), plane_12);
            let n = layout.specs.len();
            let reference_file = writer::write(
                &image,
                &Options {
                    sof: 0xC1,
                    precision: 12,
                    quant_16bit: true,
                    ..layout.options()
                },
                &writer::non_interleaved(n),
            );
            let mut scripts: Vec<(&str, u8, Vec<Scan>)> = vec![
                ("SOF1 non-interleaved", 0xC1, writer::non_interleaved(n)),
                (
                    "SOF2 successive per-comp DC",
                    0xC2,
                    writer::successive(n, true),
                ),
            ];
            if layout.interleavable() {
                scripts.push(("SOF1 interleaved", 0xC1, writer::baseline(n)));
                scripts.push(("SOF2 spectral", 0xC2, writer::spectral(n)));
                scripts.push(("SOF2 successive", 0xC2, writer::successive(n, false)));
            }
            let mut variants = Vec::new();
            for (name, sof, scans) in scripts {
                for (restart_interval, dnl, quant_16bit) in
                    [(0, false, true), (1, true, true), (3, false, false)]
                {
                    let opts = Options {
                        sof,
                        precision: 12,
                        restart_interval,
                        dnl,
                        quant_16bit,
                        ..layout.options()
                    };
                    // 8-bit DQT needs values <= 255.
                    let img_for_dqt = if quant_16bit {
                        image.clone()
                    } else {
                        Image::from_planes_12(width, height, layout.specs, quant_12(1), plane_12)
                    };
                    variants.push((
                        format!("{name} rst={restart_interval} dnl={dnl} q16={quant_16bit}"),
                        quant_16bit,
                        writer::write(&img_for_dqt, &opts, &scans),
                    ));
                }
            }

            for scale in SCALES {
                for format in layout.formats() {
                    let dec_opts = DecodeOptions {
                        scale,
                        strict: true,
                        ..options(format)
                    };
                    let reference = decode12_ok(&reference_file, &dec_opts);
                    assert_eq!(reference.warnings, 0);
                    assert_eq!(reference.precision, 12);
                    assert_eq!(reference.metadata.precision, 12);
                    assert!(reference.pixels.iter().all(|&v| v <= 4095));
                    let expected_len =
                        reference.width as usize * reference.height as usize * format.channels();
                    assert_eq!(reference.pixels.len(), expected_len);

                    for (label, quant_16bit, file) in &variants {
                        let decoded = decode12_ok(file, &dec_opts);
                        assert_eq!(decoded.warnings, 0, "{label}");
                        assert_eq!(decoded.precision, 12, "{label}");
                        assert_eq!(decoded.metadata.height, height, "{label}");
                        assert!(decoded.pixels.iter().all(|&v| v <= 4095), "{label}");
                        if *quant_16bit {
                            assert_eq!(
                                decoded.pixels, reference.pixels,
                                "{} {width}x{height} {label} {format:?} {scale:?}",
                                layout.name
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn decode12_ramps_and_extremes() {
    let ones = vec![[1u16; 64]];
    // Full 0..=4095 grayscale ramp (64x64 = 4096 pixels, every 12-bit code value).
    let ramp = |_: usize, x: usize, y: usize| (y * 64 + x) as f64;
    let gray_img = Image::from_planes_12(64, 64, &[(1, 1, 1, 0)], ones.clone(), ramp);
    for (sof, scans) in [
        (0xC1, writer::baseline(1)),
        (0xC2, writer::successive(1, false)),
    ] {
        let file = writer::write(
            &gray_img,
            &Options {
                sof,
                precision: 12,
                quant_16bit: true,
                ..Options::default()
            },
            &scans,
        );
        let decoded = decode12_ok(
            &file,
            &DecodeOptions {
                strict: true,
                ..options(OutputFormat::Gray8)
            },
        );
        assert_eq!(decoded.pixels.len(), 64 * 64);
        for (i, &got) in decoded.pixels.iter().enumerate() {
            let want = i as u16;
            assert!(
                got.abs_diff(want) <= 1,
                "sof={sof:#x} idx={i}: got {got}, want {want}"
            );
        }
        assert_eq!(decoded.pixels[0], 0);
        assert_eq!(decoded.pixels[2048], 2048);
        assert_eq!(decoded.pixels[4095], 4095);
    }

    // Extreme alternating 0 and 4095 blocks (exercises DC category 15 and large AC
    // categories up to 14!) in both SOF1 and SOF2.
    let extremes = |_: usize, x: usize, y: usize| {
        if (x / 8 + y / 8).is_multiple_of(2) {
            if (x + y).is_multiple_of(2) {
                0.0
            } else {
                4095.0
            }
        } else if (x / 8).is_multiple_of(2) {
            0.0
        } else {
            4095.0
        }
    };
    let ext_img = Image::from_planes_12(32, 16, &[(1, 1, 1, 0)], ones.clone(), extremes);
    let sof1_ext = writer::write(
        &ext_img,
        &Options {
            sof: 0xC1,
            precision: 12,
            quant_16bit: true,
            ..Options::default()
        },
        &writer::baseline(1),
    );
    let sof2_ext = writer::write(
        &ext_img,
        &Options {
            sof: 0xC2,
            precision: 12,
            quant_16bit: true,
            ..Options::default()
        },
        &writer::successive(1, false),
    );
    let dec_opts = DecodeOptions {
        strict: true,
        ..options(OutputFormat::Gray8)
    };
    let d1 = decode12_ok(&sof1_ext, &dec_opts);
    let d2 = decode12_ok(&sof2_ext, &dec_opts);
    assert_eq!(d1.pixels, d2.pixels);
    for y in 0..16 {
        for x in 0..32 {
            let want = extremes(0, x, y) as u16;
            let got = d1.pixels[y * 32 + x];
            assert!(got.abs_diff(want) <= 1, "({x},{y}): got {got}, want {want}");
        }
    }

    // Direct 12-bit RGB ramp (0..=4095 on R, G, B) with RGBA output checking alpha = 4095.
    let rgb_specs = [(b'R', 1, 1, 0), (b'G', 1, 1, 0), (b'B', 1, 1, 0)];
    let rgb_ramp = |c: usize, x: usize, y: usize| match c {
        0 => (x * 4095 / 15) as f64,
        1 => (y * 4095 / 15) as f64,
        _ => ((15 - x) * 4095 / 15) as f64,
    };
    let rgb_img = Image::from_planes_12(16, 16, &rgb_specs, ones, rgb_ramp);
    let rgb_file = writer::write(
        &rgb_img,
        &Options {
            sof: 0xC2,
            precision: 12,
            jfif: false,
            ..Options::default()
        },
        &writer::spectral(3),
    );
    let rgba = decode12_ok(
        &rgb_file,
        &DecodeOptions {
            strict: true,
            ..options(OutputFormat::Rgba8)
        },
    );
    assert_eq!(rgba.metadata.color_space, ColorSpace::Rgb);
    for (i, px) in rgba.pixels.as_chunks::<4>().0.iter().enumerate() {
        let (x, y) = (i % 16, i / 16);
        for (c, &sample) in px.iter().enumerate().take(3) {
            let want = rgb_ramp(c, x, y).round() as u16;
            assert!(
                sample.abs_diff(want) <= 1,
                "c={c} ({x},{y}): {sample} vs {want}"
            );
        }
        assert_eq!(px[3], 4095);
    }
}

/// Builds a minimal single-component 8x8 12-bit JPEG with custom DHT tables and
/// raw scan bytes, used to inject invalid DC/AC categories directly.
fn hand_built_12bit(
    sof: u8,
    dc_syms: &[u8],
    ac_syms: &[u8],
    scans: &[(u8, u8, u8, &[u8])],
) -> Vec<u8> {
    fn seg(out: &mut Vec<u8>, marker: u8, payload: &[u8]) {
        out.extend_from_slice(&[0xFF, marker]);
        out.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(payload);
    }
    fn dht_entry(class_id: u8, syms: &[u8]) -> Vec<u8> {
        // Assign all symbols 4-bit codes (requires syms.len() <= 15 so Kraft < 1).
        assert!(!syms.is_empty() && syms.len() <= 15);
        let mut p = vec![class_id];
        let mut bits = [0u8; 16];
        bits[3] = syms.len() as u8;
        p.extend_from_slice(&bits);
        p.extend_from_slice(syms);
        p
    }
    let mut out = vec![0xFF, 0xD8];
    let mut dqt = vec![0x00];
    dqt.extend_from_slice(&[1u8; 64]);
    seg(&mut out, 0xDB, &dqt);
    seg(&mut out, sof, &[12, 0, 8, 0, 8, 1, 1, 0x11, 0]);
    let mut dht = dht_entry(0x00, dc_syms);
    dht.extend_from_slice(&dht_entry(0x10, ac_syms));
    seg(&mut out, 0xC4, &dht);
    for &(ss, se, ah_al, entropy) in scans {
        seg(&mut out, 0xDA, &[1, 1, 0x00, ss, se, ah_al]);
        out.extend_from_slice(entropy);
    }
    out.extend_from_slice(&[0xFF, 0xD9]);
    out
}

#[test]
fn decode12_invalid_categories_rejected() {
    // 4-bit codes: symbol index 0 -> 0000, index 1 -> 0001, index 2 -> 0010.
    let cases: [(&str, Vec<u8>); 6] = [
        (
            "SOF1 DC category 16",
            // DC table: [0x10 (invalid cat 16)]. First 4 bits 0000 -> symbol 0x10.
            hand_built_12bit(0xC1, &[0x10], &[0x00], &[(0, 63, 0, &[0x00, 0x00])]),
        ),
        (
            "SOF1 AC category 15",
            // DC=0 (0000), AC=0x0F (0001, invalid AC cat 15), followed by 15 bits.
            hand_built_12bit(
                0xC1,
                &[0x00],
                &[0x00, 0x0F],
                &[(0, 63, 0, &[0x01, 0x00, 0x00])],
            ),
        ),
        (
            "SOF1 invalid AC EOB1 (0x10)",
            // DC=0 (0000), AC=0x10 (0001, invalid in sequential SOF1).
            hand_built_12bit(0xC1, &[0x00], &[0x00, 0x10], &[(0, 63, 0, &[0x01, 0x00])]),
        ),
        (
            "SOF2 DC first category 16",
            hand_built_12bit(0xC2, &[0x10], &[0x00], &[(0, 0, 0, &[0x00, 0x00])]),
        ),
        (
            "SOF2 AC first category 15",
            // DC scan: 0 (0000 -> padded 0x0F); AC first scan 1..=63: 0x0F (0001) + 15 bits.
            hand_built_12bit(
                0xC2,
                &[0x00],
                &[0x00, 0x0F],
                &[(0, 0, 0, &[0x0F]), (1, 63, 0, &[0x10, 0x00, 0x00])],
            ),
        ),
        (
            "SOF2 AC refine invalid size 2",
            // DC scan, AC first (EOB0), AC refine (Ah=1, Al=0) with symbol 0x02 (invalid size 2).
            hand_built_12bit(
                0xC2,
                &[0x00],
                &[0x00, 0x02],
                &[
                    (0, 0, 0, &[0x0F]),
                    (1, 63, 0x01, &[0x0F]),
                    (1, 63, 0x10, &[0x10, 0x00]),
                ],
            ),
        ),
    ];

    for (name, jpeg) in cases {
        let strict = decode12(
            &jpeg,
            &DecodeOptions {
                strict: true,
                ..options(OutputFormat::Gray8)
            },
        );
        assert!(
            matches!(strict, Err(DecodeError::Corrupt(_))),
            "{name}: expected Corrupt in strict mode, got {strict:?}"
        );
        let lenient = decode12(&jpeg, &options(OutputFormat::Gray8)).expect(name);
        assert!(lenient.warnings > 0, "{name}: expected warning");
        assert!(lenient.pixels.iter().all(|&v| v <= 4095), "{name}");
    }
}

#[test]
fn decode12_rejects_wrong_precision_enforces_limits_and_survives_truncation() {
    // 8-bit files rejected by decode12.
    let jpeg8 = encode(
        &smooth_rgb(16, 16),
        16,
        16,
        PixelFormat::Rgb8,
        &EncodeOptions::default(),
    )
    .unwrap();
    assert!(matches!(
        decode12(&jpeg8, &options(OutputFormat::Rgb8)),
        Err(DecodeError::Unsupported(_))
    ));

    // 12-bit SOF1 and SOF2 rejected by 8-bit decode (unchanged caller contract).
    let specs = [(1, 2, 2, 0), (2, 1, 1, 1), (3, 1, 1, 1)];
    let img12 = Image::from_planes_12(24, 16, &specs, quant_12(2), plane_12);
    let sof1 = writer::write(
        &img12,
        &Options {
            sof: 0xC1,
            precision: 12,
            quant_16bit: true,
            ..Options::default()
        },
        &writer::baseline(3),
    );
    let sof2 = writer::write(
        &img12,
        &Options {
            sof: 0xC2,
            precision: 12,
            quant_16bit: true,
            restart_interval: 2,
            ..Options::default()
        },
        &writer::successive(3, false),
    );
    assert!(matches!(
        decode(&sof1, &options(OutputFormat::Rgb8)),
        Err(DecodeError::Unsupported(_))
    ));
    assert!(matches!(
        decode(&sof2, &options(OutputFormat::Rgb8)),
        Err(DecodeError::Unsupported(_))
    ));

    // 12-bit SOF0 is malformed per T.81.
    let mut sof0_12 = sof1.clone();
    let sof_at = payload(&sof0_12, 0xC1);
    sof0_12[sof_at - 3] = 0xC0;
    assert!(matches!(
        decode12(&sof0_12, &options(OutputFormat::Rgb8)),
        Err(DecodeError::Malformed(_))
    ));

    // 12-bit arithmetic SOF9 is unsupported.
    let mut sof9_12 = sof1.clone();
    let sof_at = payload(&sof9_12, 0xC1);
    sof9_12[sof_at - 3] = 0xC9;
    assert!(matches!(
        decode12(&sof9_12, &options(OutputFormat::Rgb8)),
        Err(DecodeError::Unsupported(_))
    ));

    // CMYK output on 3-component 12-bit image returns InvalidOutputFormat.
    assert_eq!(
        decode12(&sof1, &options(OutputFormat::Cmyk8)),
        Err(DecodeError::InvalidOutputFormat)
    );

    // Limits enforcement: max_pixels, max_scans, max_memory_bytes.
    let defaults = Limits::default();
    let check_limit = |limits: Limits, ok: bool| {
        let res = decode12(
            &sof2,
            &DecodeOptions {
                limits,
                ..options(OutputFormat::Rgb8)
            },
        );
        assert_eq!(res.is_ok(), ok, "{limits:?}: {res:?}");
        if !ok {
            assert!(matches!(res, Err(DecodeError::LimitExceeded(_))));
        }
    };
    check_limit(
        Limits {
            max_pixels: 24 * 16,
            ..defaults
        },
        true,
    );
    check_limit(
        Limits {
            max_pixels: 24 * 16 - 1,
            ..defaults
        },
        false,
    );
    let scans = writer::successive(3, false).len() as u32;
    check_limit(
        Limits {
            max_scans: scans,
            ..defaults
        },
        true,
    );
    check_limit(
        Limits {
            max_scans: scans - 1,
            ..defaults
        },
        false,
    );
    // Exact max_memory_bytes boundary: needed passes, needed - 1 fails.
    let mut lo = 0u64;
    let mut hi = 1u64 << 20;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let ok = decode12(
            &sof2,
            &DecodeOptions {
                limits: Limits {
                    max_memory_bytes: mid,
                    ..defaults
                },
                ..options(OutputFormat::Rgb8)
            },
        )
        .is_ok();
        if ok {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    assert!(lo > 1000 && lo < (1 << 20));
    check_limit(
        Limits {
            max_memory_bytes: lo,
            ..defaults
        },
        true,
    );
    check_limit(
        Limits {
            max_memory_bytes: lo - 1,
            ..defaults
        },
        false,
    );

    // Truncation at every prefix length of 12-bit SOF1 and SOF2 never panics.
    for file in [&sof1, &sof2] {
        for len in 0..file.len() {
            let prefix = &file[..len];
            let _ = decode12(prefix, &options(OutputFormat::Rgb8));
            let strict = decode12(
                prefix,
                &DecodeOptions {
                    strict: true,
                    ..options(OutputFormat::Gray8)
                },
            );
            assert!(len >= file.len() - 2 || strict.is_err());
        }
    }
}

/// Parses a 12-bit binary PNM (P5 PGM or P6 PPM, maxval 4095) emitted by `djpeg`.
fn parse_pnm_12(bytes: &[u8]) -> (usize, usize, usize, Vec<u16>) {
    let mut i = 0;
    let next_token = |i: &mut usize| -> String {
        while *i < bytes.len() && bytes[*i].is_ascii_whitespace() {
            *i += 1;
        }
        if *i < bytes.len() && bytes[*i] == b'#' {
            while *i < bytes.len() && bytes[*i] != b'\n' {
                *i += 1;
            }
            while *i < bytes.len() && bytes[*i].is_ascii_whitespace() {
                *i += 1;
            }
        }
        let start = *i;
        while *i < bytes.len() && !bytes[*i].is_ascii_whitespace() {
            *i += 1;
        }
        String::from_utf8(bytes[start..*i].to_vec()).unwrap()
    };
    let magic = next_token(&mut i);
    let channels = match magic.as_str() {
        "P5" => 1,
        "P6" => 3,
        other => panic!("unexpected PNM magic {other}"),
    };
    let w: usize = next_token(&mut i).parse().unwrap();
    let h: usize = next_token(&mut i).parse().unwrap();
    let maxval: usize = next_token(&mut i).parse().unwrap();
    assert_eq!(maxval, 4095);
    // Single whitespace byte separates header from binary big-endian u16 payload.
    i += 1;
    let data = &bytes[i..];
    assert_eq!(data.len(), w * h * channels * 2);
    let samples = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_be_bytes(pair))
        .collect();
    (w, h, channels, samples)
}

#[test]
fn decode12_matches_cjpeg_djpeg_references() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let has_tools = Command::new("cjpeg")
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok()
        && Command::new("djpeg")
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok();
    if !has_tools {
        return;
    }

    let run = |cmd: &str, args: &[&str], input: &[u8]| -> Vec<u8> {
        let mut child = Command::new(cmd)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.as_mut().unwrap().write_all(input).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "{cmd} {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    };

    // 1. Grayscale 12-bit ramp + extremes (odd size 33x25).
    let (w, h) = (33usize, 25usize);
    let mut pgm = format!("P5\n{w} {h}\n4095\n").into_bytes();
    for y in 0..h {
        for x in 0..w {
            let v: u16 = if y == 0 && x < 4 {
                0
            } else if y == 0 && x < 8 {
                4095
            } else {
                ((x * 4095 / (w - 1)) + (y * 4095 / (h - 1))) as u16 / 2
            };
            pgm.extend_from_slice(&v.to_be_bytes());
        }
    }
    let sof1_gray = run("cjpeg", &["-precision", "12", "-quality", "95"], &pgm);
    let sof2_gray = run(
        "cjpeg",
        &[
            "-precision",
            "12",
            "-progressive",
            "-quality",
            "95",
            "-restart",
            "2",
        ],
        &pgm,
    );
    let (rw, rh, rc, ref_gray) = parse_pnm_12(&run("djpeg", &[], &sof1_gray));
    assert_eq!((rw, rh, rc), (w, h, 1));
    let dec_opts_gray = DecodeOptions {
        format: OutputFormat::Gray8,
        strict: true,
        ..DecodeOptions::default()
    };
    let ours_sof1 = decode12_ok(&sof1_gray, &dec_opts_gray);
    let ours_sof2 = decode12_ok(&sof2_gray, &dec_opts_gray);
    assert_eq!(ours_sof1.metadata.coding, Coding::Extended);
    assert_eq!(ours_sof2.metadata.coding, Coding::Progressive);
    assert_eq!(ours_sof1.pixels, ours_sof2.pixels);
    let max_diff = ours_sof1
        .pixels
        .iter()
        .zip(&ref_gray)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap();
    assert!(max_diff <= 2, "12-bit gray max diff vs djpeg = {max_diff}");

    // 2. Colour 12-bit PPM (odd size 33x25) across 4:4:4, 4:2:2, 4:2:0, -rgb, SOF1 & SOF2.
    let mut ppm = format!("P6\n{w} {h}\n4095\n").into_bytes();
    for y in 0..h {
        for x in 0..w {
            let r = (x * 4095 / (w - 1)) as u16;
            let g = (y * 4095 / (h - 1)) as u16;
            let b = ((x + y) * 4095 / (w + h - 2)) as u16;
            ppm.extend_from_slice(&r.to_be_bytes());
            ppm.extend_from_slice(&g.to_be_bytes());
            ppm.extend_from_slice(&b.to_be_bytes());
        }
    }
    let color_cases: &[&[&str]] = &[
        &["-precision", "12", "-quality", "95", "-sample", "1x1"],
        &[
            "-precision",
            "12",
            "-progressive",
            "-quality",
            "95",
            "-sample",
            "1x1",
        ],
        &["-precision", "12", "-quality", "95", "-sample", "2x1"],
        &[
            "-precision",
            "12",
            "-progressive",
            "-quality",
            "95",
            "-sample",
            "2x2",
            "-restart",
            "2",
        ],
        &["-precision", "12", "-quality", "95", "-rgb"],
        &["-precision", "12", "-progressive", "-quality", "95", "-rgb"],
    ];
    let dec_opts_rgb = DecodeOptions {
        format: OutputFormat::Rgb8,
        strict: true,
        ..DecodeOptions::default()
    };
    for &args in color_cases {
        let jpg = run("cjpeg", args, &ppm);
        let (rw, rh, rc, ref_rgb) = parse_pnm_12(&run("djpeg", &[], &jpg));
        assert_eq!((rw, rh, rc), (w, h, 3));
        let ours = decode12_ok(&jpg, &dec_opts_rgb);
        assert_eq!(ours.warnings, 0);
        assert_eq!(ours.precision, 12);
        let max_diff = ours
            .pixels
            .iter()
            .zip(&ref_rgb)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap();
        assert!(
            max_diff <= 4,
            "12-bit color {args:?}: max diff vs djpeg = {max_diff}"
        );
    }
}

#[test]
fn progressive_12_truncated_scans_and_eobrun_fast_forward() {
    // 2048x2048 12-bit grayscale SOF2 (65,536 blocks) with DRI=0, 1000 empty SOS
    // markers (hitting max_scans=1000), and an EOB14 AC-first scan. Before the
    // M1 fix, 1000 empty scans executed 65.5M iterations.
    let mut jpg = Vec::new();
    jpg.extend_from_slice(&[0xFF, 0xD8]); // SOI
    // DQT: 16-bit table 0 (all 1s)
    jpg.extend_from_slice(&[0xFF, 0xDB, 0x00, 0x83, 0x10]);
    for _ in 0..64 {
        jpg.extend_from_slice(&[0x00, 0x01]);
    }
    // SOF2: precision=12, height=2048, width=2048, 1 component (id=1, 1x1, qt=0)
    jpg.extend_from_slice(&[
        0xFF, 0xC2, 0x00, 0x0B, 12, 0x08, 0x00, 0x08, 0x00, 1, 1, 0x11, 0,
    ]);
    // DHT: DC table 0 with 1 symbol (0 -> code "0"), AC table 0 with 1 symbol (0xE0 = EOB14 -> code "0")
    let mut dht_dc = vec![0xFF, 0xC4, 0x00, 0x14, 0x00, 1];
    dht_dc.extend_from_slice(&[0; 15]);
    dht_dc.push(0x00);
    jpg.extend_from_slice(&dht_dc);
    let mut dht_ac = vec![0xFF, 0xC4, 0x00, 0x14, 0x10, 1];
    dht_ac.extend_from_slice(&[0; 15]);
    dht_ac.push(0xE0); // EOB14: skips 16384..32767 blocks per codeword
    jpg.extend_from_slice(&dht_ac);
    // 1 AC-first scan with 4 EOB14 runs (4 * 32767 > 65536 blocks) using 8 bytes.
    jpg.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x08, 1, 1, 0x00, 1, 63, 0x00]);
    // Code "0" + 14 bits of 1s (0x7FFF -> 15 bits) x 4 = 60 bits:
    // 0_1111111 1111111_0 11111111 111111_01 11111111 11111_011 11111111 1111_0000
    // Stuff 0xFF bytes as 0xFF 0x00.
    for &b in &[
        0x7Fu8, 0xFE, 0xFF, 0x00, 0xFD, 0xFF, 0x00, 0xFB, 0xFF, 0x00, 0xF0,
    ] {
        jpg.push(b);
    }
    // 999 empty DC SOS scans (total 1000 scans = default max_scans).
    for _ in 0..999 {
        jpg.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x08, 1, 1, 0x00, 0, 0, 0x00]);
    }
    jpg.extend_from_slice(&[0xFF, 0xD9]); // EOI

    let start = std::time::Instant::now();
    let img = decode12(&jpg, &options(OutputFormat::Gray8)).expect("non-strict 12-bit decode");
    let elapsed = start.elapsed();
    assert_eq!((img.width, img.height), (2048, 2048));
    assert!(img.warnings >= 999);
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "truncated 12-bit progressive scans took too long: {elapsed:?}"
    );
}

#[test]
fn progressive_ac_refine_eobrun_fast_forward_8_and_12bit() {
    // 4096x4096 grayscale SOF2 (262,144 blocks) with 1,000 AC refinement scans
    // (ss=1, se=63, ah=1, al=0), each carrying 9 EOB14 runs (9 * 32,767 > 262,144).
    // Without skipping empty blocks during AC refinement EOB runs, this performs
    // ~262M per-block iterations.
    let mut eob_scan_bytes = Vec::new();
    {
        let mut acc = 0u32;
        let mut bits = 0u32;
        let mut push_bits = |val: u32, n: u32| {
            acc = (acc << n) | (val & ((1u32 << n) - 1));
            bits += n;
            while bits >= 8 {
                bits -= 8;
                let byte = ((acc >> bits) & 0xFF) as u8;
                eob_scan_bytes.push(byte);
                if byte == 0xFF {
                    eob_scan_bytes.push(0x00);
                }
            }
        };
        for _ in 0..9 {
            // Huffman code "0" (symbol 0xE0 = EOB14) + 14 extra bits (0x3FFF).
            push_bits(0, 1);
            push_bits(0x3FFF, 14);
        }
        if bits > 0 {
            let pad = 8 - bits;
            let byte = (((acc << pad) | ((1u32 << pad) - 1)) & 0xFF) as u8;
            eob_scan_bytes.push(byte);
            if byte == 0xFF {
                eob_scan_bytes.push(0x00);
            }
        }
    }

    let build = |precision: u8| -> Vec<u8> {
        let mut jpg = Vec::new();
        jpg.extend_from_slice(&[0xFF, 0xD8]); // SOI
        if precision == 8 {
            jpg.extend_from_slice(&[0xFF, 0xDB, 0x00, 0x43, 0x00]);
            jpg.extend_from_slice(&[1u8; 64]);
        } else {
            jpg.extend_from_slice(&[0xFF, 0xDB, 0x00, 0x83, 0x10]);
            for _ in 0..64 {
                jpg.extend_from_slice(&[0x00, 0x01]);
            }
        }
        // SOF2: height=4096 (0x1000), width=4096 (0x1000), 1 component (id=1, 1x1, qt=0)
        jpg.extend_from_slice(&[
            0xFF, 0xC2, 0x00, 0x0B, precision, 0x10, 0x00, 0x10, 0x00, 1, 1, 0x11, 0,
        ]);
        // DHT: AC table 0 with 1 symbol (0xE0 = EOB14 -> code "0")
        let mut dht_ac = vec![0xFF, 0xC4, 0x00, 0x14, 0x10, 1];
        dht_ac.extend_from_slice(&[0; 15]);
        dht_ac.push(0xE0);
        jpg.extend_from_slice(&dht_ac);
        // 1,000 AC refinement scans (ss=1, se=63, ah=1, al=0)
        for _ in 0..1000 {
            jpg.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x08, 1, 1, 0x00, 1, 63, 0x10]);
            jpg.extend_from_slice(&eob_scan_bytes);
        }
        jpg.extend_from_slice(&[0xFF, 0xD9]); // EOI
        jpg
    };

    let opts = DecodeOptions {
        format: OutputFormat::Gray8,
        strict: true,
        ..DecodeOptions::default()
    };

    let jpg8 = build(8);
    let start8 = std::time::Instant::now();
    let img8 = decode(&jpg8, &opts).expect("strict 8-bit AC refine decode");
    let elapsed8 = start8.elapsed();
    assert_eq!((img8.width, img8.height), (4096, 4096));
    assert_eq!(img8.warnings, 0);
    assert!(
        elapsed8 < std::time::Duration::from_secs(5),
        "8-bit progressive AC refine EOB runs took too long: {elapsed8:?}"
    );

    let jpg12 = build(12);
    let start12 = std::time::Instant::now();
    let img12 = decode12(&jpg12, &opts).expect("strict 12-bit AC refine decode");
    let elapsed12 = start12.elapsed();
    assert_eq!((img12.width, img12.height), (4096, 4096));
    assert_eq!(img12.warnings, 0);
    assert!(
        elapsed12 < std::time::Duration::from_secs(5),
        "12-bit progressive AC refine EOB runs took too long: {elapsed12:?}"
    );
}

/// Progressive scans of different components decoded on several threads
/// give exactly what one thread gives: pixels, concealment warnings and
/// errors, on intact, truncated and corrupted files, strict or not, with
/// and without restart markers.
#[test]
fn progressive_scan_groups_match_one_thread() {
    let mut rng = Rng::new(0x5CA9_6A0B);
    let (width, height) = (80usize, 72usize);
    let rgb = smooth_rgb(width, height);
    let mut files = Vec::new();
    for (subsampling, restart_interval) in [
        (ChromaSubsampling::Yuv420, 0u16),
        (ChromaSubsampling::Yuv444, 3),
        (ChromaSubsampling::Yuv422, 0),
    ] {
        let options = EncodeOptions {
            quality: 80,
            subsampling,
            restart_interval,
            ..EncodeOptions::default()
        };
        let limits = pdfc_jpeg::EncodeLimits::default();
        let jpeg = pdfc_jpeg::encode_progressive(
            &rgb,
            width as u32,
            height as u32,
            PixelFormat::Rgb8,
            &options,
            &limits,
        )
        .unwrap();
        files.push(jpeg.clone());
        // Truncations, including inside headers between scans.
        for _ in 0..12 {
            files.push(jpeg[..jpeg.len() * (20 + rng.below(80)) / 100].to_vec());
        }
        // Corrupted bytes, in entropy-coded data and in marker segments.
        for _ in 0..24 {
            let mut bad = jpeg.clone();
            for _ in 0..=rng.below(4) {
                let at = 200 + rng.below(bad.len() - 202);
                bad[at] = rng.byte();
            }
            files.push(bad);
        }
    }
    let mut decoded = 0;
    for file in &files {
        for strict in [false, true] {
            let options = |threads| DecodeOptions {
                format: OutputFormat::Rgb8,
                threads,
                strict,
                ..DecodeOptions::default()
            };
            let one = decode(file, &options(1));
            for threads in [2, 3, 4] {
                let many = decode(file, &options(threads));
                match (&one, &many) {
                    (Ok(a), Ok(b)) => {
                        assert_eq!(a.pixels, b.pixels, "threads {threads}, strict {strict}");
                        assert_eq!(a.warnings, b.warnings, "threads {threads}, strict {strict}");
                        decoded += 1;
                    }
                    (Err(a), Err(b)) => assert_eq!(a, b, "threads {threads}, strict {strict}"),
                    _ => panic!("threads {threads}, strict {strict}: {one:?} vs {many:?}"),
                }
            }
        }
    }
    assert!(decoded > 100, "{decoded}");
}
