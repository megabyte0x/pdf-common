//! Adam7 interlacing (PNG specification, clause 8.2): pass geometry and
//! moving pixels between pass images and the full image.

use crate::types::row_bytes;

/// Number of Adam7 passes.
pub(crate) const PASS_COUNT: usize = 7;

/// Per pass: first column, first row, column step, row step.
const PASSES: [(u32, u32, u32, u32); PASS_COUNT] = [
    (0, 0, 8, 8),
    (4, 0, 8, 8),
    (0, 4, 4, 8),
    (2, 0, 4, 4),
    (0, 2, 2, 4),
    (1, 0, 2, 2),
    (0, 1, 1, 2),
];

/// One pass's place in the full image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_field_names)] // Every field is in pixels.
pub(crate) struct Pass {
    pub(crate) x_start_px: u32,
    pub(crate) y_start_px: u32,
    pub(crate) x_step_px: u32,
    pub(crate) y_step_px: u32,
    /// Width of the pass image (0 when the pass is empty).
    pub(crate) width_px: u32,
    /// Height of the pass image (0 when the pass is empty).
    pub(crate) height_px: u32,
}

/// The seven passes of a `width_px` x `height_px` image.
pub(crate) fn passes(width_px: u32, height_px: u32) -> [Pass; PASS_COUNT] {
    PASSES.map(|(x0, y0, dx, dy)| {
        let extent = |size: u32, start: u32, step: u32| {
            if size > start {
                (size - start).div_ceil(step)
            } else {
                0
            }
        };
        let (width, height) = (extent(width_px, x0, dx), extent(height_px, y0, dy));
        // An empty pass contributes no rows at all, not even filter bytes.
        let (width, height) = if width == 0 || height == 0 {
            (0, 0)
        } else {
            (width, height)
        };
        Pass {
            x_start_px: x0,
            y_start_px: y0,
            x_step_px: dx,
            y_step_px: dy,
            width_px: width,
            height_px: height,
        }
    })
}

/// Bytes of filtered data for all passes, or `None` on overflow.
pub(crate) fn filtered_bytes(bits_per_pixel: u32, width_px: u32, height_px: u32) -> Option<usize> {
    let mut total: usize = 0;
    for pass in passes(width_px, height_px) {
        let bytes = crate::types::filtered_bytes(bits_per_pixel, pass.width_px, pass.height_px)?;
        total = total.checked_add(bytes)?;
    }
    Some(total)
}

/// Reads the `index`-th `bits`-bit sample (1, 2 or 4 bits) of a packed row.
#[inline]
fn packed_get(row: &[u8], index: usize, bits: usize) -> u8 {
    let bit = index * bits;
    let shift = 8 - bits - (bit & 7);
    (row[bit >> 3] >> shift) & ((1u8 << bits) - 1)
}

/// Writes the `index`-th `bits`-bit sample of a packed row.
#[inline]
fn packed_set(row: &mut [u8], index: usize, bits: usize, value: u8) {
    let bit = index * bits;
    let shift = 8 - bits - (bit & 7);
    let mask = ((1u8 << bits) - 1) << shift;
    row[bit >> 3] = (row[bit >> 3] & !mask) | ((value << shift) & mask);
}

/// Copies the pixels of one pass image (rows of `pass_row_bytes`) into
/// their places in the full image (rows of `image_row_bytes`). The decoder
/// assembles rows with [`image_row`] instead; this is the tests' inverse
/// of [`gather`].
#[cfg(test)]
pub(crate) fn scatter(
    pass: &Pass,
    bits_per_pixel: u32,
    pass_pixels: &[u8],
    image: &mut [u8],
    image_row_bytes: usize,
) {
    let pass_row_bytes = row_bytes(bits_per_pixel, pass.width_px).unwrap_or(0);
    assert!(pass_pixels.len() >= pass_row_bytes * pass.height_px as usize);
    if pass.width_px == 0 {
        return;
    }
    let rows = pass_pixels
        .chunks_exact(pass_row_bytes)
        .take(pass.height_px as usize);
    for (r, source) in rows.enumerate() {
        let y = pass.y_start_px as usize + r * pass.y_step_px as usize;
        let target = &mut image[y * image_row_bytes..(y + 1) * image_row_bytes];
        scatter_row(pass, bits_per_pixel, source, target);
    }
}

/// Builds image rows from the reconstructed pass images, with scratch
/// rows kept from one row to the next.
///
/// With whole-byte pixels a row is a chain of interleavings: odd rows are
/// pass 7; an even row alternates its even columns with pass 6; the even
/// columns of a row `y = 2 mod 4` are pass 5, otherwise they alternate the
/// columns `0 mod 4` with pass 4; and those are pass 3 (`y = 4 mod 8`) or
/// pass 1 alternating with pass 2 (`y = 0 mod 8`). Each interleaving
/// writes its output in order. Packed pixels take [`image_row`].
pub(crate) struct RowAssembler {
    passes: [Pass; PASS_COUNT],
    bits_per_pixel: u32,
    row: Vec<u8>,
    /// The even columns of a row.
    half: Vec<u8>,
    /// The columns `0 mod 4` of a row.
    quarter: Vec<u8>,
}

impl RowAssembler {
    pub(crate) fn new(
        width_px: u32,
        height_px: u32,
        bits_per_pixel: u32,
        row_bytes: usize,
    ) -> Self {
        let pixel_bytes = (bits_per_pixel / 8) as usize;
        let width = width_px as usize;
        Self {
            passes: passes(width_px, height_px),
            bits_per_pixel,
            row: vec![0; row_bytes],
            half: vec![0; width.div_ceil(2) * pixel_bytes],
            quarter: vec![0; width.div_ceil(4) * pixel_bytes],
        }
    }

    /// Image row `y` from `pass_pixels` (each pass's rows, empty for an
    /// empty pass).
    pub(crate) fn row<'a>(
        &'a mut self,
        pass_pixels: &[&'a [u8]; PASS_COUNT],
        y: usize,
    ) -> &'a [u8] {
        match self.bits_per_pixel {
            8 => self.wide_row::<1>(pass_pixels, y),
            16 => self.wide_row::<2>(pass_pixels, y),
            24 => self.wide_row::<3>(pass_pixels, y),
            32 => self.wide_row::<4>(pass_pixels, y),
            48 => self.wide_row::<6>(pass_pixels, y),
            64 => self.wide_row::<8>(pass_pixels, y),
            _ => image_row(
                &self.passes,
                self.bits_per_pixel,
                pass_pixels,
                y,
                &mut self.row,
            ),
        }
    }

    fn wide_row<'a, const N: usize>(
        &'a mut self,
        pass_pixels: &[&'a [u8]; PASS_COUNT],
        y: usize,
    ) -> &'a [u8] {
        let Self {
            passes,
            row,
            half,
            quarter,
            ..
        } = self;
        // Row `r` of pass `p` (0-based), or nothing for an empty pass.
        let pass_row = |p: usize, r: usize| -> &'a [u8] {
            let bytes = passes[p].width_px as usize * N;
            if bytes == 0 {
                return &[];
            }
            &pass_pixels[p][r * bytes..(r + 1) * bytes]
        };
        if y % 2 == 1 {
            return pass_row(6, y / 2);
        }
        let even: &[u8] = if y % 4 == 2 {
            pass_row(4, y / 4)
        } else {
            let columns: &[u8] = if y % 8 == 4 {
                pass_row(2, y / 8)
            } else {
                let (first, second) = (pass_row(0, y / 8), pass_row(1, y / 8));
                let out = &mut quarter[..first.len() + second.len()];
                interleave::<N>(first, second, out);
                out
            };
            let between = pass_row(3, y / 4);
            let out = &mut half[..columns.len() + between.len()];
            interleave::<N>(columns, between, out);
            out
        };
        interleave::<N>(even, pass_row(5, y / 2), row);
        row
    }
}

/// Writes the pixels of `first` and `second` alternately to `out`,
/// starting with `first`, which has as many pixels as `second` or one more.
fn interleave<const N: usize>(first: &[u8], second: &[u8], out: &mut [u8]) {
    let (first, _) = first.as_chunks::<N>();
    let (second, _) = second.as_chunks::<N>();
    assert!(first.len() == second.len() || first.len() == second.len() + 1);
    assert_eq!(out.len(), (first.len() + second.len()) * N);
    for ((pair, a), b) in out.chunks_exact_mut(2 * N).zip(first).zip(second) {
        pair[..N].copy_from_slice(a);
        pair[N..].copy_from_slice(b);
    }
    if first.len() > second.len() {
        out[2 * N * second.len()..].copy_from_slice(&first[second.len()]);
    }
}

/// Image row `y`, assembled from the reconstructed pass images
/// (`pass_pixels`, whole rows, empty for an empty pass). A row that one
/// pass covers whole (pass 7) is returned from that pass's pixels;
/// otherwise its pixels are placed in `scratch`, one image row long.
pub(crate) fn image_row<'a>(
    passes: &[Pass; PASS_COUNT],
    bits_per_pixel: u32,
    pass_pixels: &[&'a [u8]; PASS_COUNT],
    y: usize,
    scratch: &'a mut [u8],
) -> &'a [u8] {
    if bits_per_pixel < 8 {
        // Padding bits past the last pixel are written by no pass.
        scratch.fill(0);
    }
    for (pass, pixels) in passes.iter().zip(pass_pixels) {
        let (y0, dy) = (pass.y_start_px as usize, pass.y_step_px as usize);
        if pass.width_px == 0 || y < y0 || !(y - y0).is_multiple_of(dy) {
            continue;
        }
        let r = (y - y0) / dy;
        if r >= pass.height_px as usize {
            continue;
        }
        let pass_row_bytes = row_bytes(bits_per_pixel, pass.width_px).unwrap_or(0);
        let source = &pixels[r * pass_row_bytes..(r + 1) * pass_row_bytes];
        if pass.x_step_px == 1 {
            debug_assert_eq!(source.len(), scratch.len());
            return source;
        }
        scatter_row(pass, bits_per_pixel, source, scratch);
    }
    scratch
}

fn scatter_row(pass: &Pass, bits_per_pixel: u32, source: &[u8], target: &mut [u8]) {
    let (x0, dx) = (pass.x_start_px as usize, pass.x_step_px as usize);
    if dx == 1 && bits_per_pixel >= 8 {
        debug_assert_eq!(x0, 0);
        target.copy_from_slice(source);
    } else if bits_per_pixel >= 8 {
        match bits_per_pixel / 8 {
            1 => scatter_pixels::<1>(source, target, x0, dx),
            2 => scatter_pixels::<2>(source, target, x0, dx),
            3 => scatter_pixels::<3>(source, target, x0, dx),
            4 => scatter_pixels::<4>(source, target, x0, dx),
            6 => scatter_pixels::<6>(source, target, x0, dx),
            8 => scatter_pixels::<8>(source, target, x0, dx),
            _ => unreachable!("pixels hold 1, 2, 3, 4, 6 or 8 bytes"),
        }
    } else {
        let bits = bits_per_pixel as usize;
        for i in 0..pass.width_px as usize {
            packed_set(target, x0 + i * dx, bits, packed_get(source, i, bits));
        }
    }
}

/// Copies whole pixels of `N` bytes from `source` to every `dx`-th pixel
/// of `target`, starting at pixel `x0`.
fn scatter_pixels<const N: usize>(source: &[u8], target: &mut [u8], x0: usize, dx: usize) {
    debug_assert!(dx > 0);
    let pixels = source.as_chunks::<N>().0.iter();
    let places = target[x0 * N..].chunks_mut(N * dx);
    for (pixel, place) in pixels.zip(places) {
        place[..N].copy_from_slice(pixel);
    }
}

/// The inverse of [`scatter`]: collects one pass image from the full image.
pub(crate) fn gather(
    pass: &Pass,
    bits_per_pixel: u32,
    image: &[u8],
    image_row_bytes: usize,
    pass_pixels: &mut Vec<u8>,
) {
    pass_pixels.clear();
    if pass.width_px == 0 {
        return;
    }
    let pass_row_bytes = row_bytes(bits_per_pixel, pass.width_px).unwrap_or(0);
    pass_pixels.resize(pass_row_bytes * pass.height_px as usize, 0);
    let (x0, dx) = (pass.x_start_px as usize, pass.x_step_px as usize);
    for (r, target) in pass_pixels.chunks_exact_mut(pass_row_bytes).enumerate() {
        let y = pass.y_start_px as usize + r * pass.y_step_px as usize;
        let source = &image[y * image_row_bytes..(y + 1) * image_row_bytes];
        if bits_per_pixel >= 8 {
            let n = (bits_per_pixel / 8) as usize;
            for (i, pixel) in target.chunks_exact_mut(n).enumerate() {
                let x = x0 + i * dx;
                pixel.copy_from_slice(&source[x * n..x * n + n]);
            }
        } else {
            let bits = bits_per_pixel as usize;
            for i in 0..pass.width_px as usize {
                packed_set(target, i, bits, packed_get(source, x0 + i * dx, bits));
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn passes_cover_every_pixel_once() {
        for (w, h) in [(1u32, 1u32), (3, 5), (8, 8), (9, 17), (33, 2)] {
            let mut seen = vec![0u8; (w * h) as usize];
            for pass in passes(w, h) {
                for r in 0..pass.height_px {
                    for i in 0..pass.width_px {
                        let x = pass.x_start_px + i * pass.x_step_px;
                        let y = pass.y_start_px + r * pass.y_step_px;
                        seen[(y * w + x) as usize] += 1;
                    }
                }
            }
            assert!(seen.iter().all(|&n| n == 1), "{w}x{h}");
        }
    }

    #[test]
    fn gather_then_scatter_restores_the_image() {
        for bits in [1u32, 2, 4, 8, 24, 64] {
            let (w, h) = (13u32, 11u32);
            let row = row_bytes(bits, w).expect("small");
            let mut image: Vec<u8> = (0..row * h as usize).map(|i| (i * 37 + 11) as u8).collect();
            // Padding bits past the last pixel are not part of the image.
            let pad = (row * 8) - (w as usize * bits as usize);
            if pad > 0 {
                for line in image.chunks_exact_mut(row) {
                    line[row - 1] &= !((1u8 << pad) - 1);
                }
            }
            let mut rebuilt = vec![0u8; image.len()];
            let mut pass_pixels = Vec::new();
            for pass in passes(w, h) {
                gather(&pass, bits, &image, row, &mut pass_pixels);
                scatter(&pass, bits, &pass_pixels, &mut rebuilt, row);
            }
            assert_eq!(rebuilt, image, "{bits} bits");
        }
    }

    #[test]
    fn rows_assembled_from_passes_restore_the_image() {
        for bits in [1u32, 2, 4, 8, 16, 24, 32, 48, 64] {
            for (w, h) in [
                (1u32, 1u32),
                (2, 3),
                (3, 2),
                (4, 5),
                (5, 9),
                (8, 8),
                (13, 11),
                (17, 2),
                (9, 17),
                (40, 33),
            ] {
                let row = row_bytes(bits, w).expect("small");
                let mut image: Vec<u8> =
                    (0..row * h as usize).map(|i| (i * 37 + 11) as u8).collect();
                let pad = (row * 8) - (w as usize * bits as usize);
                if pad > 0 {
                    for line in image.chunks_exact_mut(row) {
                        line[row - 1] &= !((1u8 << pad) - 1);
                    }
                }
                let all = passes(w, h);
                let gathered: Vec<Vec<u8>> = all
                    .iter()
                    .map(|pass| {
                        let mut pixels = Vec::new();
                        gather(pass, bits, &image, row, &mut pixels);
                        pixels
                    })
                    .collect();
                let pass_pixels: [&[u8]; PASS_COUNT] = core::array::from_fn(|p| &gathered[p][..]);
                // Stale bytes must not show through.
                let mut scratch = vec![0xA5u8; row];
                let mut rebuilt = Vec::new();
                for y in 0..h as usize {
                    rebuilt.extend_from_slice(image_row(&all, bits, &pass_pixels, y, &mut scratch));
                }
                assert_eq!(rebuilt, image, "{bits} bits {w}x{h}");
                let mut assembler = RowAssembler::new(w, h, bits, row);
                let mut assembled = Vec::new();
                for y in 0..h as usize {
                    assembled.extend_from_slice(assembler.row(&pass_pixels, y));
                }
                assert_eq!(assembled, image, "assembler, {bits} bits {w}x{h}");
            }
        }
    }
}
