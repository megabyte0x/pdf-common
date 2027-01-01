//! `pdfc-tjbench`: libjpeg-turbo's `tjbench` method (3.2.2, src/tjbench.c)
//! applied to pdfc-jpeg.
//!
//! Like `tjbench`, each test runs the operation back to back for `-warmup`
//! seconds untimed, then for at least `-benchtime` seconds, and reports
//! megapixels of the full-size image per second (`w * h * iterations /
//! elapsed`), also for scaled decodes. One thread, unless `-threads` says
//! otherwise.
//!
//! ```text
//! pdfc-tjbench <image.ppm|pgm|bmp|png> <quality> [options]   compress, then decompress the result
//! pdfc-tjbench <image.jpg> [options]                         decompress only
//! options: -subsamp 444|422|420|GRAY  -optimize  -progressive  -scale 1/2|1/4|1/8
//!          -warmup T  -benchtime T  -threads N  -componly  -write out.jpg
//! ```
//! Without `-subsamp`, compression tests 4:2:0, 4:2:2 and 4:4:4 (and GRAY
//! for a grey input), as `tjbench` does.
#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::hint::black_box;
use std::process::ExitCode;
use std::time::Instant;

use pdfc_jpeg::{
    ChromaSubsampling, DecodeOptions, EncodeLimits, EncodeOptions, PixelFormat, Scale,
};

/// A packed 8-bit image.
struct Raster {
    width: u32,
    height: u32,
    gray: bool,
    pixels: Vec<u8>,
}

struct Options {
    subsamp: Option<Subsamp>,
    optimize: bool,
    progressive: bool,
    scale: Scale,
    warmup: f64,
    benchtime: f64,
    threads: usize,
    componly: bool,
    write: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Subsamp {
    Gray,
    S420,
    S422,
    S444,
}

impl Subsamp {
    fn label(self) -> &'static str {
        match self {
            Self::Gray => "GRAY",
            Self::S420 => "4:2:0",
            Self::S422 => "4:2:2",
            Self::S444 => "4:4:4",
        }
    }
}

fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut o = Options {
        subsamp: None,
        optimize: false,
        progressive: false,
        scale: Scale::Full,
        warmup: 1.0,
        benchtime: 5.0,
        threads: 1,
        componly: false,
        write: None,
    };
    let mut i = 0;
    while i < args.len() {
        let value = args.get(i + 1);
        let number = |v: Option<&String>| -> Result<f64, String> {
            v.and_then(|v| v.parse::<f64>().ok())
                .filter(|v| *v >= 0.0)
                .ok_or_else(|| format!("{} needs a number", args[i]))
        };
        match args[i].as_str() {
            "-subsamp" => {
                o.subsamp = Some(match value.map(String::as_str) {
                    Some("444") => Subsamp::S444,
                    Some("422") => Subsamp::S422,
                    Some("420") => Subsamp::S420,
                    Some("GRAY" | "gray") => Subsamp::Gray,
                    _ => return Err("-subsamp takes 444, 422, 420 or GRAY".into()),
                });
                i += 1;
            }
            "-scale" => {
                o.scale = match value.map(String::as_str) {
                    Some("1/1") => Scale::Full,
                    Some("1/2") => Scale::Half,
                    Some("1/4") => Scale::Quarter,
                    Some("1/8") => Scale::Eighth,
                    _ => return Err("-scale takes 1/1, 1/2, 1/4 or 1/8".into()),
                };
                i += 1;
            }
            "-warmup" => {
                o.warmup = number(value)?;
                i += 1;
            }
            "-benchtime" => {
                o.benchtime = number(value)?;
                i += 1;
            }
            "-threads" => {
                o.threads = number(value)? as usize;
                i += 1;
            }
            "-write" => {
                o.write = value.cloned();
                i += 1;
            }
            "-optimize" => o.optimize = true,
            // As in tjbench, progressive implies optimized tables.
            "-progressive" => {
                o.progressive = true;
                o.optimize = true;
            }
            "-componly" => o.componly = true,
            other => return Err(format!("unknown option {other}")),
        }
        i += 1;
    }
    Ok(o)
}

/// Reads `count` whitespace-separated decimal header fields of a PNM file
/// and returns them with the offset of the pixel data.
fn pnm_header(data: &[u8], count: usize) -> Option<(Vec<usize>, usize)> {
    let mut fields = Vec::new();
    let mut at = 2;
    while fields.len() < count {
        while data.get(at)?.is_ascii_whitespace() {
            at += 1;
        }
        if *data.get(at)? == b'#' {
            while *data.get(at)? != b'\n' {
                at += 1;
            }
            continue;
        }
        let start = at;
        while data.get(at)?.is_ascii_digit() {
            at += 1;
        }
        fields.push(std::str::from_utf8(&data[start..at]).ok()?.parse().ok()?);
    }
    // One whitespace byte ends the header.
    Some((fields, at + 1))
}

fn read_raster(path: &str, data: &[u8]) -> Result<Raster, String> {
    let bad = || format!("{path}: unsupported or damaged image");
    if data.starts_with(b"P6") || data.starts_with(b"P5") {
        let gray = data.starts_with(b"P5");
        let (f, start) = pnm_header(data, 3).ok_or_else(bad)?;
        if f[2] != 255 {
            return Err(format!("{path}: only 8-bit PNM is supported"));
        }
        let bytes = f[0] * f[1] * if gray { 1 } else { 3 };
        let pixels = data.get(start..start + bytes).ok_or_else(bad)?.to_vec();
        return Ok(Raster {
            width: f[0] as u32,
            height: f[1] as u32,
            gray,
            pixels,
        });
    }
    if data.starts_with(b"BM") {
        let word = |at: usize| -> Option<u32> {
            Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
        };
        let offset = word(10).ok_or_else(bad)? as usize;
        let width = word(18).ok_or_else(bad)? as usize;
        let raw_height = word(22).ok_or_else(bad)? as i32;
        let bits = u16::from_le_bytes([data[28], data[29]]);
        let compression = word(30).ok_or_else(bad)?;
        if bits != 24 || compression != 0 {
            return Err(format!("{path}: only uncompressed 24-bit BMP is supported"));
        }
        let height = raw_height.unsigned_abs() as usize;
        let stride = (width * 3).next_multiple_of(4);
        let mut pixels = Vec::with_capacity(width * height * 3);
        for row in 0..height {
            // Rows are stored bottom-up unless the height is negative.
            let source_row = if raw_height > 0 {
                height - 1 - row
            } else {
                row
            };
            let line = data
                .get(offset + source_row * stride..offset + source_row * stride + width * 3)
                .ok_or_else(bad)?;
            for bgr in line.chunks_exact(3) {
                pixels.extend_from_slice(&[bgr[2], bgr[1], bgr[0]]);
            }
        }
        return Ok(Raster {
            width: width as u32,
            height: height as u32,
            gray: false,
            pixels,
        });
    }
    if data.starts_with(b"\x89PNG") {
        let header = pdfc_png::decode(data).map_err(|e| format!("{path}: {e}"))?;
        let gray = matches!(
            header.color_type,
            pdfc_png::ColorType::Gray | pdfc_png::ColorType::GrayAlpha
        );
        let options = pdfc_png::DecodeOptions {
            output: if gray {
                pdfc_png::OutputFormat::Gray8
            } else {
                pdfc_png::OutputFormat::Rgb8
            },
            ..pdfc_png::DecodeOptions::default()
        };
        let image = pdfc_png::decode_with(data, &options).map_err(|e| format!("{path}: {e}"))?;
        let h = image.info.header;
        return Ok(Raster {
            width: h.width_px,
            height: h.height_px,
            gray,
            pixels: image.pixels,
        });
    }
    Err(bad())
}

/// Runs `op` as tjbench does; returns (iterations, seconds).
fn bench(warmup: f64, benchtime: f64, mut op: impl FnMut()) -> (u64, f64) {
    let mut iterations: Option<u64> = None;
    let mut elapsed = 0.0;
    // Each pass runs `op` once; the loop ends once warm-up and bench time
    // have both passed.
    loop {
        let start = Instant::now();
        op();
        elapsed += start.elapsed().as_secs_f64();
        match iterations.as_mut() {
            Some(count) => {
                *count += 1;
                if elapsed >= benchtime {
                    return (*count, elapsed);
                }
            }
            None if elapsed >= warmup => {
                iterations = Some(0);
                elapsed = 0.0;
            }
            None => {}
        }
    }
}

fn mpixels(width: u32, height: u32, (iterations, seconds): (u64, f64)) -> f64 {
    f64::from(width) * f64::from(height) / 1e6 * iterations as f64 / seconds
}

fn decode_perf(
    jpeg: &[u8],
    width: u32,
    height: u32,
    gray: bool,
    o: &Options,
) -> Result<f64, String> {
    let options = DecodeOptions {
        format: if gray {
            pdfc_jpeg::OutputFormat::Gray8
        } else {
            pdfc_jpeg::OutputFormat::Rgb8
        },
        scale: o.scale,
        threads: o.threads,
        ..DecodeOptions::default()
    };
    pdfc_jpeg::decode(jpeg, &options).map_err(|e| e.to_string())?;
    let run = bench(o.warmup, o.benchtime, || {
        black_box(
            pdfc_jpeg::decode(black_box(jpeg), &options)
                .map(|d| d.pixels)
                .ok(),
        );
    });
    Ok(mpixels(width, height, run))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("pdfc-tjbench: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let path = args
        .first()
        .ok_or("usage: pdfc-tjbench <image> [quality] [options]")?;
    let data = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    println!(
        "Format   Subsamp  Qual  Width  Height  CompPerf  CompRatio  DecompPerf  (Mpixels/s, threads)"
    );
    if data.starts_with(&[0xFF, 0xD8]) {
        let o = parse_args(&args[1..])?;
        let info = pdfc_jpeg::read_info(&data).map_err(|e| e.to_string())?;
        let gray = info.components == 1;
        let perf = decode_perf(
            &data,
            u32::from(info.width),
            u32::from(info.height),
            gray,
            &o,
        )?;
        println!(
            "{:<8} {:<8} {:<5} {:<6} {:<7} {:<9} {:<10} {:<11.2} {}",
            if gray { "Gray" } else { "RGB" },
            "file",
            "-",
            info.width,
            info.height,
            "-",
            "-",
            perf,
            o.threads
        );
        return Ok(());
    }
    let quality: u8 = args
        .get(1)
        .and_then(|q| q.parse().ok())
        .filter(|q| (1..=100).contains(q))
        .ok_or("quality must be 1..=100")?;
    let o = parse_args(&args[2..])?;
    let raster = read_raster(path, &data)?;
    let subsamps: Vec<Subsamp> = match o.subsamp {
        Some(s) => vec![s],
        None if raster.gray => vec![Subsamp::Gray],
        None => vec![Subsamp::S420, Subsamp::S422, Subsamp::S444],
    };
    for subsamp in subsamps {
        if (subsamp == Subsamp::Gray) != raster.gray {
            // tjbench converts between RGB and grey inside the codec; this
            // crate's encoder takes the pixels as given.
            println!(
                "{:<8} {:<8} skipped: input and subsampling disagree on colour",
                "-",
                subsamp.label()
            );
            continue;
        }
        let options = EncodeOptions {
            quality,
            subsampling: match subsamp {
                Subsamp::S420 => ChromaSubsampling::Yuv420,
                Subsamp::S422 => ChromaSubsampling::Yuv422,
                Subsamp::S444 | Subsamp::Gray => ChromaSubsampling::Yuv444,
            },
            optimize_huffman: o.optimize,
            ..EncodeOptions::default()
        };
        let format = if raster.gray {
            PixelFormat::Gray8
        } else {
            PixelFormat::Rgb8
        };
        let limits = EncodeLimits::default();
        let encode = || {
            if o.progressive {
                pdfc_jpeg::encode_progressive(
                    &raster.pixels,
                    raster.width,
                    raster.height,
                    format,
                    &options,
                    &limits,
                )
            } else {
                pdfc_jpeg::encode(
                    &raster.pixels,
                    raster.width,
                    raster.height,
                    format,
                    &options,
                )
            }
        };
        let jpeg = encode().map_err(|e| e.to_string())?;
        if let Some(out) = &o.write {
            std::fs::write(out, &jpeg).map_err(|e| format!("{out}: {e}"))?;
        }
        let comp = mpixels(
            raster.width,
            raster.height,
            bench(o.warmup, o.benchtime, || {
                black_box(encode().ok());
            }),
        );
        let ratio = raster.pixels.len() as f64 / jpeg.len() as f64;
        let decomp = if o.componly {
            "-".to_string()
        } else {
            format!(
                "{:.2}",
                decode_perf(&jpeg, raster.width, raster.height, raster.gray, &o)?
            )
        };
        println!(
            "{:<8} {:<8} {:<5} {:<6} {:<7} {:<9.2} {:<10.3} {:<11} {}",
            if raster.gray { "Gray" } else { "RGB" },
            subsamp.label(),
            quality,
            raster.width,
            raster.height,
            comp,
            ratio,
            decomp,
            o.threads
        );
    }
    Ok(())
}
