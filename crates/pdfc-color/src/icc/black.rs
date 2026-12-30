//! Black point compensation (ISO 18619): the darkest colour that a profile
//! describes becomes black, and everything above it is stretched to fit.
//!
//! sRGB reaches black, so only the profile's own black point matters. As
//! the standard has it, the black point is taken as neutral and no lighter
//! than L* 50.

use super::{
    Budget, D50_ICC, IccColorSpace, LutPipeline, MAX_PROFILE_BYTES, PcsEncoding, PcsSpace,
    RenderingIntent, parse_mab_curves, word,
};

/// Y of the black point of the version 4 perceptual reference medium
/// (ICC.1:2010 Annex D.2.7).
pub(super) const REFERENCE_MEDIUM: f64 = 0.003_473_1;
/// Y of L* 50.
const LIGHTEST: f64 = 0.184_186_518_512_444_96;

/// Y of the black point of a profile with tables, for `intent`.
///
/// `b2a0` is the profile's perceptual table from the connection space back
/// to the device, which knows how much ink the printer takes. Without a
/// readable one, all inks together are the darkest colour.
pub(super) fn of_tables(
    lut: &LutPipeline,
    space: IccColorSpace,
    class: [u8; 4],
    intent: RenderingIntent,
    pcs: PcsSpace,
    b2a0: Option<&[u8]>,
) -> f64 {
    let darkest = match space {
        IccColorSpace::Gray | IccColorSpace::Rgb => [0.0; 4],
        IccColorSpace::Cmyk => {
            let printed = intent == RenderingIntent::RelativeColorimetric && class == *b"prtr";
            let inks = b2a0.filter(|_| printed);
            inks.and_then(|table| ink_of_black(table, pcs))
                .unwrap_or([1.0; 4])
        }
    };
    #[allow(clippy::cast_possible_truncation)]
    let darkest = darkest.map(|value| value as f32);
    let [_, y, _] = lut.connection(&darkest[..space.components()]);
    (y / D50_ICC[1]).clamp(0.0, LIGHTEST)
}

/// The inks that a `B2A0` table gives for L* 0.
fn ink_of_black(data: &[u8], pcs: PcsSpace) -> Option<[f64; 4]> {
    let encoding = match (data.get(..4)?, pcs) {
        (_, PcsSpace::Xyz) => PcsEncoding::Xyz,
        (b"mft2", PcsSpace::Lab) => PcsEncoding::LabV2,
        (_, PcsSpace::Lab) => PcsEncoding::LabV4,
    };
    let black = match encoding {
        PcsEncoding::Xyz => [0.0; 3],
        PcsEncoding::LabV4 => [0.0, 128.0 / 255.0, 128.0 / 255.0],
        PcsEncoding::LabV2 => [0.0, 32_768.0 / 65_535.0, 32_768.0 / 65_535.0],
    };
    if data.get(4..8)? != [0; 4] || data.get(8..10)? != [3, 4] {
        return None;
    }
    match &data[..4] {
        b"mft1" => tables(data, 48, [256, 256], 1, black),
        b"mft2" => {
            let length = |at: usize| Some(usize::from(be16(data, at)?));
            let lengths = [length(48)?, length(50)?];
            let sensible = lengths.iter().all(|length| (2..=4096).contains(length));
            sensible.then(|| tables(data, 52, lengths, 2, black))?
        }
        b"mBA " => back(data, black),
        _ => None,
    }
}

fn be16(data: &[u8], at: usize) -> Option<u16> {
    let bytes = data.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes([bytes[0], bytes[1]]))
}

/// Sample `index` of a table of `width` bytes a sample, from 0 to 1.
fn sample(data: &[u8], width: usize, index: usize) -> Option<f64> {
    let at = index.checked_mul(width)?;
    if width == 1 {
        data.get(at).map(|byte| f64::from(*byte) / 255.0)
    } else {
        be16(data, at).map(|value| f64::from(value) / 65_535.0)
    }
}

/// The value of a table of `length` samples at `x`.
fn along(data: &[u8], width: usize, length: usize, x: f64) -> Option<f64> {
    let (index, part) = place(length, x);
    let low = sample(data, width, index)?;
    let high = sample(data, width, index + 1)?;
    Some(low + (high - low) * part)
}

/// The interval of `length` even steps that holds `x`, and where in it.
fn place(length: usize, x: f64) -> (usize, f64) {
    let at = x.clamp(0.0, 1.0) * (length - 1) as f64;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let index = (at as usize).min(length - 2);
    (index, at - index as f64)
}

/// The four values of a grid at `point`, between its eight neighbours.
fn grid(data: &[u8], width: usize, grid: [usize; 3], point: [f64; 3]) -> Option<[f64; 4]> {
    if grid.iter().any(|points| !(2..=255).contains(points)) {
        return None;
    }
    let places: [_; 3] = std::array::from_fn(|axis| place(grid[axis], point[axis]));
    let mut out = [0.0; 4];
    for corner in 0..8_usize {
        let mut node = 0;
        let mut weight = 1.0;
        for (axis, (index, part)) in places.into_iter().enumerate() {
            let up = corner >> axis & 1;
            node = node * grid[axis] + index + up;
            weight *= if up == 1 { part } else { 1.0 - part };
        }
        for (channel, out) in out.iter_mut().enumerate() {
            *out += weight * sample(data, width, node * 4 + channel)?;
        }
    }
    Some(out)
}

/// `lut8Type` and `lut16Type`: curves, grid, curves. The matrix is only for
/// XYZ, where black is zero whatever it holds.
fn tables(
    data: &[u8],
    from: usize,
    lengths: [usize; 2],
    width: usize,
    mut point: [f64; 3],
) -> Option<[f64; 4]> {
    let points = usize::from(*data.get(10)?);
    let curves = data.get(from..)?;
    for (channel, value) in point.iter_mut().enumerate() {
        let curve = curves.get(channel * lengths[0] * width..)?;
        *value = along(curve, width, lengths[0], *value)?;
    }
    let nodes = curves.get(3 * lengths[0] * width..)?;
    let mut inks = grid(nodes, width, [points; 3], point)?;
    let curves = nodes.get(points.pow(3) * 4 * width..)?;
    for (channel, value) in inks.iter_mut().enumerate() {
        let curve = curves.get(channel * lengths[1] * width..)?;
        *value = along(curve, width, lengths[1], *value)?;
    }
    Some(inks)
}

/// `lutBToAType`: B curves, matrix, M curves, grid, A curves.
fn back(data: &[u8], mut point: [f64; 3]) -> Option<[f64; 4]> {
    if data.len() < 32 {
        return None;
    }
    let part = |at: usize| {
        let offset = word(data, at);
        (offset != 0).then(|| data.get(offset..)).flatten()
    };
    // The curves of the table are counted against the size of a profile.
    let mut budget = Budget::new(MAX_PROFILE_BYTES);
    let mut through = |at: usize, values: &mut [f64]| -> Option<()> {
        let offset = word(data, at);
        if offset == 0 {
            return Some(());
        }
        let curves = parse_mab_curves(data, offset, values.len(), &mut budget).ok()?;
        for (value, curve) in values.iter_mut().zip(curves) {
            *value = curve.eval(*value);
        }
        Some(())
    };
    through(12, &mut point)?;
    if let Some(matrix) = part(16) {
        let number = |index: usize| {
            let bytes = matrix.get(index * 4..index * 4 + 4)?;
            let fixed = i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            Some(f64::from(fixed) / 65_536.0)
        };
        let mut turned = [0.0; 3];
        for (row, turned) in turned.iter_mut().enumerate() {
            *turned = number(9 + row)?;
            for (column, value) in point.iter().enumerate() {
                *turned += number(row * 3 + column)? * value;
            }
        }
        point = turned.map(|value| value.clamp(0.0, 1.0));
    }
    through(20, &mut point)?;
    let clut = part(24)?;
    let header = clut.get(..20)?;
    let width = usize::from(header[16]);
    if !matches!(width, 1 | 2) {
        return None;
    }
    let points = [header[0], header[1], header[2]].map(usize::from);
    let mut inks = grid(&clut[20..], width, points, point)?;
    through(28, &mut inks)?;
    Some(inks)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Nodes of a 2x2x2 grid: at L* 0 the inks are `INKS` in the middle of
    /// a and b, on slopes along both; at L* 100 there is no ink.
    const INKS: [f64; 4] = [0.75, 0.5, 0.25, 1.0];

    fn nodes(wide: bool) -> Vec<u8> {
        let mut out = Vec::new();
        for corner in 0..8 {
            for ink in INKS {
                let tilt = f64::from((corner & 1) + (corner >> 1 & 1)) - 1.0;
                let value = if corner < 4 {
                    (ink * (1.0 + 0.2 * tilt)).min(1.0)
                } else {
                    0.0
                };
                if wide {
                    let value = (value * 65_535.0).round() as u16;
                    out.extend(value.to_be_bytes());
                } else {
                    out.push((value * 255.0).round() as u8);
                }
            }
        }
        out
    }

    fn legacy(kind: [u8; 4]) -> Vec<u8> {
        let wide = kind == *b"mft2";
        let mut out = [kind.as_slice(), &[0; 4], &[3, 4, 2, 0], &[0; 36]].concat();
        let ramp: Vec<u8> = if wide {
            out.extend([0, 2, 0, 2]);
            vec![0, 0, 0xFF, 0xFF]
        } else {
            (0..=255).collect()
        };
        out.extend(ramp.repeat(3));
        out.extend(nodes(wide));
        out.extend(ramp.repeat(4));
        out
    }

    fn modern() -> Vec<u8> {
        let curve = [b"curv".as_slice(), &[0; 8]].concat();
        let mut parts = vec![curve.repeat(3)];
        // A matrix that changes nothing.
        let mut matrix = Vec::new();
        for value in [1_i32, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0] {
            matrix.extend((value << 16).to_be_bytes());
        }
        parts.push(matrix);
        parts.push(curve.repeat(3));
        let mut clut = vec![2, 2, 2];
        clut.resize(16, 0);
        clut.extend([2, 0, 0, 0]);
        clut.extend(nodes(true));
        parts.push(clut);
        parts.push(curve.repeat(4));
        let mut out = [b"mBA ".as_slice(), &[0; 4], &[3, 4, 0, 0]].concat();
        let mut at = 32_u32;
        for part in &parts {
            out.extend(at.to_be_bytes());
            at += u32::try_from(part.len()).unwrap();
        }
        out.extend(parts.concat());
        out
    }

    #[test]
    fn a_table_back_to_the_device_gives_the_inks_of_black() {
        for table in [legacy(*b"mft1"), legacy(*b"mft2"), modern()] {
            let inks = ink_of_black(&table, PcsSpace::Lab).unwrap();
            for (channel, (found, meant)) in inks.into_iter().zip(INKS).enumerate() {
                // The last ink is cut off at 1 on the upper slope.
                let meant = if channel == 3 { 0.95 } else { meant };
                assert!((found - meant).abs() < 0.01, "{inks:?}");
            }
            // The lowest corner of the grid, for XYZ.
            let inks = ink_of_black(&table, PcsSpace::Xyz).unwrap();
            assert!((inks[0] - 0.6).abs() < 0.01, "{inks:?}");
            for length in 0..table.len() {
                let _ = ink_of_black(&table[..length], PcsSpace::Lab);
            }
            for at in 0..table.len().min(400) {
                for value in [0, 1, 0x7F, 0xFF] {
                    let mut damaged = table.clone();
                    damaged[at] = value;
                    let _ = ink_of_black(&damaged, PcsSpace::Lab);
                }
            }
        }
    }
}
