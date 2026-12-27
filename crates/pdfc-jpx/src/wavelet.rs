// Lift every other sample of an interleaved row. Mirrored neighbors stand in
// at both ends. Pairs of (current, next) keep the loop free of index checks
// and let the compiler use two-way interleaved vector loads.
fn lift_row<T: Copy>(row: &mut [T], start: usize, f: impl Fn(T, T, T) -> T) {
    debug_assert!(row.len() >= 2 && start < 2);
    let mut left = row[1 - start];
    let (pairs, tail) = row[start..].as_chunks_mut::<2>();
    for [current, next] in pairs {
        *current = f(*current, left, *next);
        left = *next;
    }
    if let [current] = tail {
        *current = f(*current, left, left);
    }
}

// Apply the same step down every column, one whole row at a time.
#[inline(never)]
fn lift_columns<T: Copy>(
    plane: &mut [T],
    size: (usize, usize),
    stride: usize,
    start: usize,
    f: impl Fn(T, T, T) -> T,
) {
    let (w, h) = size;
    debug_assert!(h >= 2 && start < 2 && w <= stride);
    for y in (start..h).step_by(2) {
        let (above, rest) = plane.split_at_mut(y * stride);
        let (current, below) = rest.split_at_mut(stride.min(rest.len()));
        // Two or more rows always leave at least one neighbor to mirror.
        let up = if y > 0 {
            &above[(y - 1) * stride..][..w]
        } else {
            &below[..w]
        };
        let down = if y + 1 < h { &below[..w] } else { up };
        for ((v, &a), &b) in current[..w].iter_mut().zip(up).zip(down) {
            *v = f(*v, a, b);
        }
    }
}

pub(super) trait Sample: Copy + Default {
    fn coefficient(value: i16, step: f32, midpoint: Midpoint) -> Self;
    /// Invert one decomposition of the interleaved `size` corner of a plane.
    fn lift(plane: &mut [Self], size: (usize, usize), stride: usize);
    fn rgb(y: Self, u: Self, v: Self) -> [u8; 3];
    fn byte(self) -> u8;
}

/// Spread the compact low band over even rows and columns of the next
/// resolution, and clear every high band position.
pub(super) fn spread<T: Copy + Default>(plane: &mut [T], size: (usize, usize), stride: usize) {
    let (w, h) = size;
    debug_assert!(w <= stride && (h - 1) * stride + w <= plane.len());
    let low = w.div_ceil(2);
    // Rows move down and samples move right, so walk backwards.
    for y in (0..h.div_ceil(2)).rev() {
        if 2 * y + 1 < h {
            plane[(2 * y + 1) * stride..][..w].fill(T::default());
        }
        if y == 0 {
            for x in (0..low).rev() {
                let v = plane[x];
                if 2 * x + 1 < w {
                    plane[2 * x + 1] = T::default();
                }
                plane[2 * x] = v;
            }
        } else {
            let (from, to) = plane.split_at_mut(2 * y * stride);
            let from = &from[y * stride..][..low];
            for (pair, &v) in to[..w].chunks_mut(2).zip(from) {
                pair.fill(T::default());
                pair[0] = v;
            }
        }
    }
}

/// Midpoint reconstruction for one block, in half units of the last plane.
#[derive(Clone, Copy)]
pub(super) struct Midpoint {
    unit: i32,
    unrefined: i32,
}
impl Midpoint {
    pub(super) fn new(planes: usize, passes: usize) -> Self {
        debug_assert!((1..=15).contains(&planes));
        debug_assert!((1..=3 * planes - 2).contains(&passes));
        let unit = 1 << (planes - 1 - (passes - 1).div_ceil(3));
        // After propagation alone, newly significant values have the low bit
        // set. Older values still have twice the uncertainty until
        // refinement runs.
        let unrefined = if passes % 3 == 2 { unit } else { 0 };
        Self { unit, unrefined }
    }
    fn doubled(self, value: i16) -> i32 {
        let v = i32::from(value);
        v * 2 + v.signum() * (self.unit + (!v & self.unrefined))
    }
}
impl Sample for i32 {
    fn coefficient(value: i16, _: f32, midpoint: Midpoint) -> Self {
        midpoint.doubled(value) / 2
    }
    #[inline(never)]
    fn lift(plane: &mut [Self], size: (usize, usize), stride: usize) {
        let even = |v, l, r| v - ((l + r + 2) >> 2);
        let odd = |v, l, r| v + ((l + r) >> 1);
        let (w, h) = size;
        if w >= 2 {
            for row in plane.chunks_mut(stride).take(h) {
                lift_row(&mut row[..w], 0, even);
                lift_row(&mut row[..w], 1, odd);
            }
        }
        if h >= 2 {
            lift_columns(plane, size, stride, 0, even);
            lift_columns(plane, size, stride, 1, odd);
        }
    }
    fn rgb(y: Self, u: Self, v: Self) -> [u8; 3] {
        let g = y - ((u + v) >> 2);
        [(g + v).byte(), g.byte(), (g + u).byte()]
    }
    fn byte(self) -> u8 {
        (self + 128).clamp(0, 255) as u8
    }
}
impl Sample for f32 {
    fn coefficient(value: i16, step: f32, midpoint: Midpoint) -> Self {
        midpoint.doubled(value) as f32 * 0.5 * step
    }
    #[inline(never)]
    fn lift(plane: &mut [Self], size: (usize, usize), stride: usize) {
        const K: f32 = 1.230_174_1;
        // Round 2/K to 13 fractional bits for OpenJPEG reconstruction parity.
        const HIGH: f32 = 13_318.0 / 8192.0;
        const STEPS: [(usize, f32); 4] = [
            (0, -0.443_506_87),
            (1, -0.882_911_1),
            (0, 0.052_980_117),
            (1, 1.586_134_3),
        ];
        let (w, h) = size;
        if w >= 2 {
            for row in plane.chunks_mut(stride).take(h) {
                let row = &mut row[..w];
                for pair in row.chunks_mut(2) {
                    pair[0] *= K;
                    if let Some(high) = pair.get_mut(1) {
                        *high *= HIGH;
                    }
                }
                for (start, factor) in STEPS {
                    lift_row(row, start, |v, l, r| v + factor * (l + r));
                }
            }
        }
        if h >= 2 {
            for (y, row) in plane.chunks_mut(stride).take(h).enumerate() {
                let gain = if y % 2 == 0 { K } else { HIGH };
                for v in &mut row[..w] {
                    *v *= gain;
                }
            }
            for (start, factor) in STEPS {
                lift_columns(plane, size, stride, start, |v, a, b| v + factor * (a + b));
            }
        }
    }
    fn rgb(y: Self, u: Self, v: Self) -> [u8; 3] {
        [
            (y + 1.402 * v).byte(),
            (y - 0.344_13 * u - 0.714_14 * v).byte(),
            (y + 1.772 * u).byte(),
        ]
    }
    fn byte(self) -> u8 {
        // Round half to even without `round_ties_even`, which is a libm call
        // on x86-64 without SSE4.1. Adding 1.5 * 2^23 rounds in the default
        // mode, exactly for magnitudes below 2^22, and leaves the integer in
        // the low mantissa bits, offset by 2^22. Values past the clamp give 0
        // or 255 either way. NaN becomes zero, as the float to integer cast
        // made it.
        const ROUNDING: f32 = 12_582_912.0;
        const OFFSET: i32 = 1 << 22;
        const MANTISSA: u32 = (1 << 23) - 1;
        const LIMIT: f32 = 1024.0;
        let clamped = if self.is_nan() {
            0.0
        } else {
            self.clamp(-LIMIT, LIMIT)
        };
        let rounded = ((clamped + ROUNDING).to_bits() & MANTISSA) as i32 - OFFSET;
        (rounded + 128).clamp(0, 255) as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn float_bytes_round_half_to_even() {
        let reference = |x: f32| {
            (x.round_ties_even() as i32)
                .saturating_add(128)
                .clamp(0, 255) as u8
        };
        let mut values = vec![
            f32::NAN,
            -f32::NAN,
            f32::from_bits(0x7f80_0001),
            f32::from_bits(0xffbf_ffff),
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::MAX,
            f32::MIN,
            0.0,
            -0.0,
            1e30,
            -1e30,
            1023.5,
            1024.5,
            -1024.5,
            4_194_304.5,
        ];
        // Every half and quarter step through the range that matters, and
        // the neighbors of each half.
        for i in -2400..=2400 {
            let x = i as f32 / 4.0;
            values.extend([
                x,
                f32::from_bits(x.to_bits() + 1),
                f32::from_bits(x.to_bits().saturating_sub(1)),
            ]);
        }
        for x in values {
            assert_eq!(x.byte(), reference(x), "{x}");
        }
    }

    // Textbook strided lifting, one sample at a time.
    fn lift_53(line: &mut [i32], n: usize, stride: usize) {
        if n < 2 {
            return;
        }
        for (start, even) in [(0, true), (1, false)] {
            for i in (start..n).step_by(2) {
                let l = if i == 0 { 1 } else { i - 1 };
                let r = if i + 1 < n { i + 1 } else { l };
                let sum = line[l * stride] + line[r * stride];
                line[i * stride] += if even { -((sum + 2) >> 2) } else { sum >> 1 };
            }
        }
    }

    fn lift_97(line: &mut [f32], n: usize, stride: usize) {
        if n < 2 {
            return;
        }
        for i in 0..n {
            line[i * stride] *= if i % 2 == 0 {
                1.230_174_1
            } else {
                13_318.0 / 8192.0
            };
        }
        for (start, factor) in [
            (0, -0.443_506_87),
            (1, -0.882_911_1),
            (0, 0.052_980_117),
            (1, 1.586_134_3),
        ] {
            for i in (start..n).step_by(2) {
                let l = if i == 0 { 1 } else { i - 1 };
                let r = if i + 1 < n { i + 1 } else { l };
                line[i * stride] += factor * (line[l * stride] + line[r * stride]);
            }
        }
    }

    fn compare<T: Sample + PartialEq + std::fmt::Debug>(
        scalar: fn(&mut [T], usize, usize),
        sample: impl Fn(i32) -> T,
    ) {
        for w in (1..=19).chain([64, 65]) {
            for h in 1..=19 {
                // A wider pitch leaves samples that must not change.
                let stride = w + 3;
                let mut seed = 1_u32;
                let mut plane: Vec<T> = (0..stride * h)
                    .map(|_| {
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        sample((seed >> 20) as i32 - 2048)
                    })
                    .collect();
                let mut expected = plane.clone();
                for row in expected.chunks_mut(stride) {
                    scalar(row, w, 1);
                }
                for x in 0..w {
                    scalar(&mut expected[x..], h, stride);
                }
                T::lift(&mut plane, (w, h), stride);
                assert_eq!(plane, expected, "{w}x{h}");
            }
        }
    }

    #[test]
    fn plane_lifting_matches_strided_scalar_lifting_exactly() {
        compare::<i32>(lift_53, |v| v);
        compare::<f32>(lift_97, |v| v as f32 * 0.37);
    }

    #[test]
    fn spread_places_the_low_band_and_clears_the_rest() {
        for w in 1..=9 {
            for h in 1..=9 {
                let stride = w + 2;
                let source: Vec<i32> = (1..=(stride * h) as i32).collect();
                let mut plane = source.clone();
                spread(&mut plane, (w, h), stride);
                for (i, &v) in plane.iter().enumerate() {
                    let (x, y) = (i % stride, i / stride);
                    let expected = if x >= w {
                        source[i]
                    } else if x % 2 == 0 && y % 2 == 0 {
                        source[y / 2 * stride + x / 2]
                    } else {
                        0
                    };
                    assert_eq!(v, expected, "{w}x{h} at ({x},{y})");
                }
            }
        }
    }

    #[test]
    fn midpoints_match_the_per_sample_definition() {
        for planes in 1..=15_usize {
            for passes in 1..=3 * planes - 2 {
                let midpoint = Midpoint::new(planes, passes);
                let unit = 1_i32 << (planes - 1 - (passes - 1).div_ceil(3));
                // Decoded magnitudes are multiples of the last unit.
                for v in (0..1 << planes)
                    .step_by(unit as usize)
                    .flat_map(|v| [v, -v])
                {
                    let half = if passes % 3 == 2 && v & unit == 0 {
                        2 * unit
                    } else {
                        unit
                    };
                    let expected = v * 2 + v.signum() * half;
                    assert_eq!(midpoint.doubled(v as i16), expected);
                }
            }
        }
    }
}
