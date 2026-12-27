//! Pixel-format conversion to level-shifted planes (JFIF YCbCr, T.871 §7)
//! and chroma downsampling.

use crate::PixelFormat;

pub(crate) const YR: f32 = 0.299;
pub(crate) const YG: f32 = 0.587;
pub(crate) const YB: f32 = 0.114;
pub(crate) const CBR: f32 = -0.168_735_9;
pub(crate) const CBG: f32 = -0.331_264_1;
pub(crate) const CBB: f32 = 0.5;
pub(crate) const CRR: f32 = 0.5;
pub(crate) const CRG: f32 = -0.418_687_6;
pub(crate) const CRB: f32 = -0.081_312_4;

#[inline]
fn rgb_to_ycc(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let (r, g, b) = (f32::from(r), f32::from(g), f32::from(b));
    (
        YR * r + YG * g + YB * b - 128.0,
        CBR * r + CBG * g + CBB * b,
        CRR * r + CRG * g + CRB * b,
    )
}

/// Converts one source row into level-shifted Y (and, for colour formats,
/// centred Cb/Cr) samples. `src` holds exactly `width` pixels; the output
/// slices may be wider and their tail is filled by repeating the last pixel.
pub(crate) fn convert_row(
    src: &[u8],
    format: PixelFormat,
    y: &mut [f32],
    cb: &mut [f32],
    cr: &mut [f32],
) {
    assert!(src.len().is_multiple_of(format.bytes_per_pixel()));
    assert!(y.len() >= src.len() / format.bytes_per_pixel());
    // Chroma planes either match the luma row or are absent (greyscale).
    assert!(cb.len() == cr.len() && (cb.is_empty() || cb.len() == y.len()));
    let width = match format {
        PixelFormat::Gray8 => {
            for (dst, &v) in y.iter_mut().zip(src.iter()) {
                *dst = f32::from(v) - 128.0;
            }
            src.len()
        }
        PixelFormat::Rgb8 => {
            let done = convert_rgb_simd(src, 3, y, cb, cr);
            let px = src.as_chunks::<3>().0;
            for (((p, yo), cbo), cro) in px
                .iter()
                .zip(y.iter_mut())
                .zip(cb.iter_mut())
                .zip(cr.iter_mut())
                .skip(done)
            {
                (*yo, *cbo, *cro) = rgb_to_ycc(p[0], p[1], p[2]);
            }
            src.len() / 3
        }
        PixelFormat::Rgba8 => {
            let done = convert_rgb_simd(src, 4, y, cb, cr);
            let px = src.as_chunks::<4>().0;
            for (((p, yo), cbo), cro) in px
                .iter()
                .zip(y.iter_mut())
                .zip(cb.iter_mut())
                .zip(cr.iter_mut())
                .skip(done)
            {
                (*yo, *cbo, *cro) = rgb_to_ycc(p[0], p[1], p[2]);
            }
            src.len() / 4
        }
    };
    replicate_tail(y, width);
    replicate_tail(cb, width);
    replicate_tail(cr, width);
}

/// Converts the leading pixels of `src` with a CPU-specific kernel where
/// one is available; returns how many it converted (possibly none).
#[inline]
fn convert_rgb_simd(
    src: &[u8],
    bytes_per_pixel: usize,
    y: &mut [f32],
    cb: &mut [f32],
    cr: &mut [f32],
) -> usize {
    #[cfg(target_arch = "x86_64")]
    if crate::dct::has_avx2() {
        #[allow(unsafe_code)]
        // SAFETY: the kernel only requires AVX2, which `has_avx2` has just
        // confirmed.
        let done = unsafe { crate::color_x86::convert_rgb(src, bytes_per_pixel, y, cb, cr) };
        return done;
    }
    let _ = (src, bytes_per_pixel, y, cb, cr);
    0
}

/// Copies `plane[width - 1]` over `plane[width..]`.
fn replicate_tail(plane: &mut [f32], width: usize) {
    if width == 0 || width >= plane.len() {
        return;
    }
    let last = plane[width - 1];
    plane[width..].fill(last);
}

/// Box-filters a `source_width` × `rows` plane by `sampling_h` (2)
/// horizontally and `sampling_v` (1 or 2) vertically into `target`.
pub(crate) fn downsample(
    source: &[f32],
    source_width: usize,
    rows: usize,
    sampling_h: usize,
    sampling_v: usize,
    target: &mut [f32],
) {
    // Only 4:2:2 and 4:2:0 subsample; 4:4:4 never calls this.
    assert_eq!(sampling_h, 2);
    assert!(sampling_v == 1 || sampling_v == 2);
    assert!(source_width.is_multiple_of(2) && source.len() >= source_width * rows);
    let target_width = source_width / 2;
    assert!(target.len() >= target_width * (rows / sampling_v));
    if sampling_v == 2 {
        for (r, out) in target
            .chunks_exact_mut(target_width)
            .take(rows / 2)
            .enumerate()
        {
            let a = &source[2 * r * source_width..(2 * r + 1) * source_width];
            let b = &source[(2 * r + 1) * source_width..(2 * r + 2) * source_width];
            for ((o, pa), pb) in out
                .iter_mut()
                .zip(a.as_chunks::<2>().0)
                .zip(b.as_chunks::<2>().0)
            {
                *o = (pa[0] + pa[1] + pb[0] + pb[1]) * 0.25;
            }
        }
    } else {
        for (out, row) in target
            .chunks_exact_mut(target_width)
            .zip(source.chunks_exact(source_width))
            .take(rows)
        {
            for (o, p) in out.iter_mut().zip(row.as_chunks::<2>().0) {
                *o = f32::midpoint(p[0], p[1]);
            }
        }
    }
}

/// Copies the 8×8 block whose top-left sample is at (`x0`, `y0`) out of a
/// plane with row stride `stride`.
#[inline]
pub(crate) fn load_block(
    plane: &[f32],
    stride: usize,
    x0: usize,
    y0: usize,
    block: &mut [[f32; 8]; 8],
) {
    debug_assert!(x0 + 8 <= stride && (y0 + 8) * stride <= plane.len());
    for (r, row) in block.iter_mut().enumerate() {
        let start = (y0 + r) * stride + x0;
        row.copy_from_slice(&plane[start..start + 8]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The CPU-specific conversion must match `rgb_to_ycc` bit for bit at
    /// every width, including the scalar tail and the replicated padding.
    #[test]
    fn simd_conversion_matches_scalar() {
        let mut seed = 0x2545_F491_4F6C_DD1D_u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for width in 1..=70usize {
            for (format, bpp) in [(PixelFormat::Rgb8, 3), (PixelFormat::Rgba8, 4)] {
                let src: Vec<u8> = (0..width * bpp).map(|_| next() as u8).collect();
                let padded = width.next_multiple_of(16);
                let (mut y, mut cb, mut cr) =
                    (vec![0f32; padded], vec![0f32; padded], vec![0f32; padded]);
                convert_row(&src, format, &mut y, &mut cb, &mut cr);
                for x in 0..padded {
                    let p = &src[x.min(width - 1) * bpp..];
                    let expected = rgb_to_ycc(p[0], p[1], p[2]);
                    let got = (y[x], cb[x], cr[x]);
                    assert_eq!(
                        (got.0.to_bits(), got.1.to_bits(), got.2.to_bits()),
                        (
                            expected.0.to_bits(),
                            expected.1.to_bits(),
                            expected.2.to_bits()
                        ),
                        "width {width}, pixel {x}"
                    );
                }
            }
        }
    }
}
