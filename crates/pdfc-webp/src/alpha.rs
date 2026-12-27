//! The `ALPH` chunk (RFC 9649, "Alpha" chunk): decoding and
//! encoding of the alpha plane of lossy images.

use crate::error::DecodeError;
use crate::vp8l::decode::decode_headerless;
use crate::vp8l::transform::Sink;

/// Alpha filtering methods of the `ALPH` header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Filter {
    None = 0,
    Horizontal = 1,
    Vertical = 2,
    Gradient = 3,
}

/// Decodes an `ALPH` payload into a `width * height` alpha plane.
pub(crate) fn decode(payload: &[u8], width: usize, height: usize) -> Result<Vec<u8>, DecodeError> {
    let (&header, data) = payload.split_first().ok_or(DecodeError::Truncated)?;
    let compression = header & 3;
    let filter = match (header >> 2) & 3 {
        0 => Filter::None,
        1 => Filter::Horizontal,
        2 => Filter::Vertical,
        _ => Filter::Gradient,
    };
    let mut plane = vec![0u8; width * height];
    match compression {
        0 => {
            let raw = data.get(..width * height).ok_or(DecodeError::Truncated)?;
            plane.copy_from_slice(raw);
        }
        1 => decode_headerless(data, width, height, Sink::Green(&mut plane))?,
        _ => return Err(DecodeError::Malformed("unknown alpha compression method")),
    }
    unfilter(&mut plane, width, filter);
    Ok(plane)
}

/// Undoes the prediction filter in place.
pub(crate) fn unfilter(plane: &mut [u8], width: usize, filter: Filter) {
    if filter == Filter::None || plane.is_empty() {
        return;
    }
    assert!(width > 0 && plane.len().is_multiple_of(width));
    // First row: left prediction for every filter.
    for x in 1..width {
        plane[x] = plane[x].wrapping_add(plane[x - 1]);
    }
    for y in 1..plane.len() / width {
        let (above, rest) = plane.split_at_mut(y * width);
        let prev = &above[(y - 1) * width..];
        let row = &mut rest[..width];
        row[0] = row[0].wrapping_add(prev[0]);
        match filter {
            Filter::Horizontal => {
                for x in 1..width {
                    row[x] = row[x].wrapping_add(row[x - 1]);
                }
            }
            Filter::Vertical => {
                for x in 1..width {
                    row[x] = row[x].wrapping_add(prev[x]);
                }
            }
            Filter::Gradient => {
                for x in 1..width {
                    let pred = gradient(row[x - 1], prev[x], prev[x - 1]);
                    row[x] = row[x].wrapping_add(pred);
                }
            }
            Filter::None => {}
        }
    }
}

/// Applies the prediction filter (encoder side): residuals in `out`.
pub(crate) fn filter(plane: &[u8], width: usize, filter: Filter, out: &mut [u8]) {
    assert_eq!(plane.len(), out.len());
    if filter == Filter::None {
        out.copy_from_slice(plane);
        return;
    }
    let height = plane.len() / width;
    for y in 0..height {
        let row = &plane[y * width..(y + 1) * width];
        let dst = &mut out[y * width..(y + 1) * width];
        for x in 0..width {
            let pred = match (y, x) {
                (0, 0) => 0,
                (0, _) => row[x - 1],
                (_, 0) => plane[(y - 1) * width],
                _ => {
                    let prev = &plane[(y - 1) * width..y * width];
                    match filter {
                        Filter::Horizontal => row[x - 1],
                        Filter::Vertical => prev[x],
                        _ => gradient(row[x - 1], prev[x], prev[x - 1]),
                    }
                }
            };
            dst[x] = row[x].wrapping_sub(pred);
        }
    }
}

#[inline]
fn gradient(left: u8, top: u8, top_left: u8) -> u8 {
    (i32::from(left) + i32::from(top) - i32::from(top_left)).clamp(0, 255) as u8
}

/// Effort used for the alpha plane's lossless coding.
const ALPHA_EFFORT: u8 = 2;

/// Encodes the alpha channel of RGBA pixels as an `ALPH` payload
/// (lossless compression, the cheapest-looking filter), or `None` when
/// every pixel is opaque.
pub(crate) fn encode(rgba: &[u8], width: usize, height: usize) -> Option<Vec<u8>> {
    assert_eq!(rgba.len(), width * height * 4);
    let plane: Vec<u8> = rgba.as_chunks::<4>().0.iter().map(|p| p[3]).collect();
    if plane.iter().all(|&a| a == 0xff) {
        return None;
    }
    let mut best: Option<(f64, Filter, Vec<u8>)> = None;
    for f in [
        Filter::None,
        Filter::Horizontal,
        Filter::Vertical,
        Filter::Gradient,
    ] {
        let mut out = vec![0u8; plane.len()];
        filter(&plane, width, f, &mut out);
        let cost = estimate_bits(&out);
        if best.as_ref().is_none_or(|b| cost < b.0) {
            best = Some((cost, f, out));
        }
    }
    let (_, f, filtered) = best?;
    let argb: Vec<u32> = filtered
        .iter()
        .map(|&a| 0xff00_0000 | u32::from(a) << 8)
        .collect();
    let mut out = vec![1 | (f as u8) << 2];
    out.extend_from_slice(&crate::vp8l::encode::encode_headerless(
        argb,
        width,
        height,
        ALPHA_EFFORT,
    ));
    Some(out)
}

/// Zeroth-order entropy plus a run bonus: a cheap proxy for how well a
/// filtered plane compresses.
fn estimate_bits(values: &[u8]) -> f64 {
    let mut histogram = [0u32; 256];
    let mut runs = 0u32;
    for (i, &v) in values.iter().enumerate() {
        histogram[usize::from(v)] += 1;
        if i > 0 && values[i - 1] == v {
            runs += 1;
        }
    }
    crate::vp8l::huffman_enc::entropy_bits(&histogram) - f64::from(runs) * 0.5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_round_trip() {
        let width = 7;
        let plane: Vec<u8> = (0..63u32).map(|i| (i * 37 % 251) as u8).collect();
        for f in [
            Filter::None,
            Filter::Horizontal,
            Filter::Vertical,
            Filter::Gradient,
        ] {
            let mut residual = vec![0; plane.len()];
            filter(&plane, width, f, &mut residual);
            unfilter(&mut residual, width, f);
            assert_eq!(residual, plane, "{f:?}");
        }
    }
}
