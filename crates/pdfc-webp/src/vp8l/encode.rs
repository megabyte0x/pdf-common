//! VP8L encoder: chooses transforms, finds backward references, groups
//! statistics into prefix codes and writes the bitstream of the lossless
//! bitstream specification (RFC 9649, section 3 onwards).

use super::bit_writer::BitWriter;
use super::enc_transform::{
    CrossColorSearch, MODES_ALL, MODES_FEW, PredictorSearch, apply_cross_color, apply_palette,
    apply_predictor, delta_palette, find_palette, subtract_green,
};
use super::entropy::{self, GroupCodes, Groups, Histogram, write_tokens};
use super::lz77::{SearchParams, Token, apply_cache, backward_refs};
use super::{SIGNATURE, cache_index};
use crate::{LosslessOptions, PixelLayout};

/// Effort levels accepted (higher values are clamped).
pub(crate) const EFFORT_MAX: u8 = 9;

/// Encoder settings derived from the effort level.
#[derive(Clone, Copy, Debug)]
struct Params {
    predictor: PredictorSearch,
    cross_color: Option<CrossColorSearch>,
    search: SearchParams,
    /// Colour cache sizes tried.
    cache_bits: &'static [u32],
    /// Tile size of the entropy image, or 0 for a single group.
    histogram_bits: u32,
    /// Also try coding without the predictor and keep the smaller.
    try_plain: bool,
}

fn params(effort: u8) -> Params {
    let effort = effort.min(EFFORT_MAX);
    let predictor = |bits, modes: &'static [u32], entropy| PredictorSearch {
        bits,
        modes,
        entropy,
    };
    let search = |chain_max, lazy| SearchParams { chain_max, lazy };
    match effort {
        0 => Params {
            predictor: predictor(6, &MODES_FEW, false),
            cross_color: None,
            search: search(0, false),
            cache_bits: &[0],
            histogram_bits: 0,
            try_plain: false,
        },
        1 | 2 => Params {
            predictor: predictor(5, &MODES_FEW, false),
            cross_color: Some(CrossColorSearch { bits: 6, step: 32 }),
            search: search(4 << effort, false),
            cache_bits: &[0, 10],
            histogram_bits: 0,
            try_plain: false,
        },
        3 | 4 => Params {
            predictor: predictor(5, &MODES_ALL, true),
            cross_color: Some(CrossColorSearch { bits: 5, step: 16 }),
            search: search(16 << (effort - 3), true),
            cache_bits: &[0, 4, 7, 10],
            histogram_bits: 6,
            try_plain: false,
        },
        _ => Params {
            predictor: predictor(4, &MODES_ALL, true),
            cross_color: Some(CrossColorSearch { bits: 5, step: 8 }),
            search: search(64 << (effort - 5), true),
            cache_bits: &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
            histogram_bits: if effort >= 7 { 5 } else { 6 },
            try_plain: effort >= 6,
        },
    }
}

/// Converts input pixels to ARGB words. Unless `exact`, fully transparent
/// pixels have their colour cleared, which compresses better.
fn to_argb(pixels: &[u8], layout: PixelLayout, exact: bool) -> Vec<u32> {
    match layout {
        PixelLayout::Rgba8 => pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| {
                if p[3] == 0 && !exact {
                    0
                } else {
                    u32::from_be_bytes([p[3], p[0], p[1], p[2]])
                }
            })
            .collect(),
        PixelLayout::Rgb8 => pixels
            .as_chunks::<3>()
            .0
            .iter()
            .map(|p| u32::from_be_bytes([0xff, p[0], p[1], p[2]]))
            .collect(),
    }
}

/// Encodes a complete VP8L bitstream (with header).
pub(crate) fn encode_image(
    pixels: &[u8],
    width: u32,
    height: u32,
    layout: PixelLayout,
    options: LosslessOptions,
) -> Vec<u8> {
    assert!((1..=1 << 14).contains(&width) && (1..=1 << 14).contains(&height));
    let argb = to_argb(pixels, layout, options.exact);
    let alpha_used = argb.iter().any(|&p| p >> 24 != 0xff);
    let body = encode_body(
        argb,
        width as usize,
        height as usize,
        params(options.effort),
    );
    let mut bw = BitWriter::with_capacity(body.len() + 5);
    bw.write(u32::from(SIGNATURE), 8);
    bw.write(width - 1, 14);
    bw.write(height - 1, 14);
    bw.write(u32::from(alpha_used), 1);
    bw.write(0, 3);
    let mut out = bw.finish();
    out.extend_from_slice(&body);
    out
}

/// Encodes a header-less image stream (the ALPH payload).
pub(crate) fn encode_headerless(
    argb: Vec<u32>,
    width: usize,
    height: usize,
    effort: u8,
) -> Vec<u8> {
    encode_body(argb, width, height, params(effort))
}

/// Transforms plus entropy-coded image, byte aligned (the header is 40
/// bits, so the body starts on a byte boundary).
fn encode_body(argb: Vec<u32>, width: usize, height: usize, p: Params) -> Vec<u8> {
    assert_eq!(argb.len(), width * height);
    if let Some(palette) = find_palette(&argb) {
        let mut bw = BitWriter::with_capacity(argb.len() / 4);
        write_palette_transform(&mut bw, &palette);
        let (packed, packed_width) = apply_palette(&argb, width, &palette);
        bw.write(0, 1);
        write_entropy_coded(&mut bw, &packed, packed_width, height, p, true);
        return bw.finish();
    }
    let spatial = encode_spatial(argb.clone(), width, height, p);
    if !p.try_plain {
        return spatial;
    }
    let mut bw = BitWriter::with_capacity(argb.len());
    let mut plain = argb;
    bw.write(1, 1);
    bw.write(2, 2);
    subtract_green(&mut plain);
    bw.write(0, 1);
    write_entropy_coded(&mut bw, &plain, width, height, p, true);
    let plain = bw.finish();
    if plain.len() < spatial.len() {
        plain
    } else {
        spatial
    }
}

/// Subtract green, predictor and cross colour, then the entropy coding.
fn encode_spatial(mut argb: Vec<u32>, width: usize, height: usize, p: Params) -> Vec<u8> {
    let mut bw = BitWriter::with_capacity(argb.len());
    bw.write(1, 1);
    bw.write(2, 2);
    subtract_green(&mut argb);
    let modes = apply_predictor(&mut argb, width, height, p.predictor);
    write_transform_image(&mut bw, 0, p.predictor.bits, &modes, width, height);
    if let Some(cc) = p.cross_color {
        let image = apply_cross_color(&mut argb, width, height, cc);
        write_transform_image(&mut bw, 1, cc.bits, &image, width, height);
    }
    bw.write(0, 1);
    write_entropy_coded(&mut bw, &argb, width, height, p, true);
    bw.finish()
}

fn write_transform_image(
    bw: &mut BitWriter,
    kind: u32,
    bits: u32,
    image: &[u32],
    width: usize,
    height: usize,
) {
    debug_assert!((2..=9).contains(&bits));
    bw.write(1, 1);
    bw.write(kind, 2);
    bw.write(bits - 2, 3);
    let w = super::subsample_size(width, bits);
    debug_assert_eq!(image.len(), w * super::subsample_size(height, bits));
    write_sub_image(bw, image, w);
}

fn write_palette_transform(bw: &mut BitWriter, palette: &[u32]) {
    bw.write(1, 1);
    bw.write(3, 2);
    bw.write(palette.len() as u32 - 1, 8);
    write_sub_image(bw, &delta_palette(palette), palette.len());
}

/// A sub-resolution image: no colour cache, a single group.
fn write_sub_image(bw: &mut BitWriter, argb: &[u32], width: usize) {
    let tokens = backward_refs(
        argb,
        width,
        SearchParams {
            chain_max: 16,
            lazy: false,
        },
    );
    bw.write(0, 1);
    let mut histogram = Histogram::new(0);
    for &t in &tokens {
        histogram.add(t);
    }
    let groups = Groups {
        histograms: vec![histogram],
        per_tile: Vec::new(),
        bits: 0,
        tiles_x: 0,
    };
    let codes = [GroupCodes::new(&groups.histograms[0])];
    codes[0].write_headers(bw);
    write_tokens(bw, &tokens, width, &groups, &codes);
}

/// Estimated bits of `tokens` with a colour cache of `bits`.
fn cost_with_cache(tokens: &[Token], argb: &[u32], bits: u32) -> f64 {
    let mut histogram = Histogram::new(bits);
    let mut cache = vec![0u32; if bits > 0 { 1 << bits } else { 0 }];
    let mut pos = 0usize;
    for &t in tokens {
        match t {
            Token::Literal(p) if bits > 0 => {
                let i = cache_index(p, bits);
                if cache[i] == p {
                    histogram.add(Token::Cache(i as u32));
                } else {
                    cache[i] = p;
                    histogram.add(t);
                }
            }
            Token::Copy { length, .. } if bits > 0 => {
                for &p in &argb[pos..pos + length as usize] {
                    cache[cache_index(p, bits)] = p;
                }
                histogram.add(t);
            }
            _ => histogram.add(t),
        }
        pos += t.pixels();
    }
    histogram.cost()
}

/// The main image: colour cache, entropy image, prefix codes, pixels.
fn write_entropy_coded(
    bw: &mut BitWriter,
    argb: &[u32],
    width: usize,
    height: usize,
    p: Params,
    main: bool,
) {
    debug_assert!(main);
    let mut tokens = backward_refs(argb, width, p.search);
    let cache_bits = if p.cache_bits.len() == 1 {
        p.cache_bits[0]
    } else {
        let mut best = (f64::MAX, 0u32);
        for &bits in p.cache_bits {
            let cost = cost_with_cache(&tokens, argb, bits);
            if cost < best.0 {
                best = (cost, bits);
            }
        }
        best.1
    };
    apply_cache(&mut tokens, argb, cache_bits);
    if cache_bits > 0 {
        bw.write(1, 1);
        bw.write(cache_bits, 4);
    } else {
        bw.write(0, 1);
    }
    let groups = if p.histogram_bits > 0 && width * height > 1 << (2 * p.histogram_bits) {
        entropy::cluster(&tokens, width, height, p.histogram_bits, cache_bits)
    } else {
        let mut h = Histogram::new(cache_bits);
        for &t in &tokens {
            h.add(t);
        }
        Groups {
            histograms: vec![h],
            per_tile: Vec::new(),
            bits: 0,
            tiles_x: 0,
        }
    };
    if groups.per_tile.is_empty() {
        bw.write(0, 1);
    } else {
        bw.write(1, 1);
        bw.write(groups.bits - 2, 3);
        let image: Vec<u32> = groups.per_tile.iter().map(|&g| u32::from(g) << 8).collect();
        write_sub_image(bw, &image, groups.tiles_x);
    }
    let codes: Vec<GroupCodes> = groups.histograms.iter().map(GroupCodes::new).collect();
    for c in &codes {
        c.write_headers(bw);
    }
    write_tokens(bw, &tokens, width, &groups, &codes);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vp8l::decode::decode;
    use crate::vp8l::transform::Sink;

    fn round_trip(rgba: &[u8], width: u32, height: u32, effort: u8) {
        let options = LosslessOptions {
            effort,
            exact: true,
        };
        let data = encode_image(rgba, width, height, PixelLayout::Rgba8, options);
        let mut out = Vec::with_capacity(rgba.len());
        decode(&data, 1, Sink::Rgba(&mut out)).unwrap_or_else(|e| panic!("effort {effort}: {e}"));
        assert!(out == rgba, "effort {effort} {width}x{height}");
    }

    #[test]
    fn round_trips_at_every_effort() {
        let (w, h) = (67u32, 45u32);
        let mut rgba = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let v = (x * 3 + y * 5) as u8;
                rgba.extend_from_slice(&[
                    v,
                    v.wrapping_mul(3),
                    (x ^ y) as u8,
                    if x > 50 { 128 } else { 255 },
                ]);
            }
        }
        let few: Vec<u8> = rgba
            .chunks(4)
            .flat_map(|p| [p[0] & 0xc0, 0, 0, 255])
            .collect();
        for effort in 0..=EFFORT_MAX {
            round_trip(&rgba, w, h, effort);
            round_trip(&few, w, h, effort);
            round_trip(&[1, 2, 3, 4], 1, 1, effort);
        }
    }
}
