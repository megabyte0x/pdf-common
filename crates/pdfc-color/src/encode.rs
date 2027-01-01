//! Exact table-lookup sRGB OETF encoder.

/// Computes `x^2.4 = x^2 * (x^(1/5))^2` for `x` in `(0.08, 1.0]`.
///
/// Finds `r = x^(1/5)` by Newton iteration `r <- (4*r + x / r^4) / 5` starting
/// from `r = 1.0`, which converges monotonically from above on `(0.08, 1.0]`.
const fn pow_2_4(x: f64) -> f64 {
    let mut r = 1.0;
    let mut i = 0;
    while i < 64 {
        let next = (4.0 * r + x / (r * r * r * r)) / 5.0;
        if next.to_bits() == r.to_bits() {
            break;
        }
        r = next;
        i += 1;
    }
    x * x * r * r
}

const fn build_thresholds() -> [f64; 257] {
    let mut t = [0.0; 257];
    let mut k = 1;
    while k <= 255 {
        let e = (k as f64 - 0.5) / 255.0;
        let linear = e / 12.92;
        t[k] = if linear <= 0.003_130_8 {
            linear
        } else {
            pow_2_4((e + 0.055) / 1.055)
        };
        k += 1;
    }
    t[256] = f64::INFINITY;
    t
}

const fn build_base(thresholds: &[f64; 257]) -> [u8; 8192] {
    let mut base = [255_u8; 8192];
    let mut i = 0;
    let mut level = 0;
    while i <= 4096 {
        let edge = i as f64 / 4096.0;
        while level < 255 && thresholds[level + 1] <= edge {
            level += 1;
        }
        base[i] = level as u8;
        i += 1;
    }
    base
}

const THRESHOLD_TABLE: [f64; 257] = build_thresholds();

// Consecutive thresholds must be more than one bin (1/4096) apart so no bin
// contains two thresholds.
const _: () = {
    let mut k = 1;
    while k < 255 {
        assert!(THRESHOLD_TABLE[k + 1] - THRESHOLD_TABLE[k] > 1.0 / 4096.0);
        k += 1;
    }
};

static THRESHOLDS: [f64; 257] = THRESHOLD_TABLE;
static BASE: [u8; 8192] = build_base(&THRESHOLD_TABLE);

/// Compile-time sRGB OETF level for `linear` via binary search on `THRESHOLD_TABLE`.
pub(crate) const fn level(linear: f64) -> u8 {
    if linear <= 0.0 || linear.is_nan() {
        return 0;
    }
    if linear >= 1.0 {
        return 255;
    }
    let mut lo = 0_usize;
    let mut hi = 255_usize;
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if linear >= THRESHOLD_TABLE[mid] {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo as u8
}

/// The least `f32` that is not below `v`, which is positive and finite.
const fn ceil_f32(v: f64) -> f32 {
    let nearest = v as f32;
    if (nearest as f64) < v {
        f32::from_bits(nearest.to_bits() + 1)
    } else {
        nearest
    }
}

/// A value below the first threshold, so of level 0.
const LEAST: f32 = 1.0 / 8192.0;
/// The largest `f32` below 1, of level 255.
const LARGEST: f32 = f32::from_bits(1.0_f32.to_bits() - 1);
const _: () = assert!((LEAST as f64) < THRESHOLD_TABLE[1]);

/// Bins of the `f32` values from [`LEAST`] to [`LARGEST`]: the exponent and
/// the top seven bits of the mantissa.
const BIN_SHIFT: u32 = 16;
const BINS: usize = 2048;
// The index is the low bits of a bin's number, which are its own.
const _: () = assert!((LARGEST.to_bits() >> BIN_SHIFT) - (LEAST.to_bits() >> BIN_SHIFT) < 2048);
const _: () = assert!(
    (LARGEST.to_bits() >> BIN_SHIFT) as usize / BINS
        == (LEAST.to_bits() >> BIN_SHIFT) as usize / BINS
);

/// For each bin, what to add to the bits of a value in it so that its level is
/// in bits 16 to 24: the level at the start of the bin, and a carry from the
/// low bits at the threshold in it.
const fn build_level_bins() -> [u32; BINS] {
    let mut table = [0_u32; BINS];
    let mut bin = LEAST.to_bits() >> BIN_SHIFT;
    let last = LARGEST.to_bits() >> BIN_SHIFT;
    let mut level = 0_usize;
    while bin <= last {
        let start = bin << BIN_SHIFT;
        let end = start + (1 << BIN_SHIFT);
        let mut edge = end;
        if level < 255 {
            let next = ceil_f32(THRESHOLD_TABLE[level + 1]).to_bits();
            assert!(next >= start);
            if next < end {
                edge = next;
            }
        }
        table[bin as usize % BINS] = ((level as u32) << BIN_SHIFT)
            .wrapping_add(end - edge)
            .wrapping_sub(start);
        if edge < end {
            level += 1;
            // No bin holds two thresholds.
            assert!(level == 255 || ceil_f32(THRESHOLD_TABLE[level + 1]).to_bits() >= end);
        }
        bin += 1;
    }
    assert!(level == 255);
    table
}

static LEVEL_BINS: [u32; BINS] = build_level_bins();

/// Pixels per block for batched `f32` -> sRGB loops so block buffers stay in L1.
pub(crate) const BLOCK: usize = 64;

/// Fused multiply-add on aarch64, plain `a * b + c` elsewhere (avoiding libm `fmaf`).
#[allow(clippy::inline_always, reason = "Per-lane FMA in hot color kernels")]
#[inline(always)]
pub(crate) fn fma(a: f32, b: f32, c: f32) -> f32 {
    #[cfg(target_arch = "aarch64")]
    {
        a.mul_add(b, c)
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        a * b + c
    }
}

/// Brings a linear value into the range that [`srgb_bins`] takes, without
/// changing its level: NaN and what is below the first threshold become
/// [`LEAST`], and 1 and more [`LARGEST`].
#[allow(
    clippy::inline_always,
    reason = "Hot per-lane range reduction before the sRGB table"
)]
#[inline(always)]
pub(crate) fn to_bins(linear: f32) -> f32 {
    let x = if linear > LEAST { linear } else { LEAST };
    if x < LARGEST { x } else { LARGEST }
}

/// The sRGB level of a linear value that [`to_bins`] returned.
#[allow(
    clippy::inline_always,
    reason = "Hot per-pixel sRGB encoder in the baked CLUT encode loop"
)]
#[inline(always)]
pub(crate) fn srgb_bins(linear: f32) -> u8 {
    let bits = linear.to_bits();
    (LEVEL_BINS[(bits >> BIN_SHIFT) as usize % BINS].wrapping_add(bits) >> BIN_SHIFT) as u8
}

/// Encodes a linear RGB channel value in `[0, 1]` to an 8-bit sRGB level.
#[inline]
pub(crate) fn srgb(linear: f64) -> u8 {
    // NaN fails the comparison and encodes as 0, like the saturating cast did.
    let x = if linear > 0. { linear.min(1.) } else { 0. };
    let base = BASE[(x * 4096.) as usize & 8191];
    base + u8::from(x >= THRESHOLDS[usize::from(base) + 1])
}

#[cfg(test)]
fn srgb_reference(linear: f64) -> u8 {
    let linear = linear.clamp(0., 1.);
    let encoded = if linear <= 0.003_130_8 {
        12.92 * linear
    } else {
        1.055 * linear.powf(1. / 2.4) - 0.055
    };
    (255. * encoded).round() as u8
}

#[cfg(test)]
mod tests {
    use super::{LEAST, THRESHOLDS, ceil_f32, srgb, srgb_bins, srgb_reference, to_bins};

    #[test]
    fn exact_at_every_threshold() {
        for k in 1_u8..=255 {
            let t = THRESHOLDS[usize::from(k)];
            assert_eq!(srgb(t), k, "at threshold k={k}");
            assert_eq!(srgb(t.next_down()), k - 1, "below threshold k={k}");
            assert_eq!(
                srgb_reference(t * (1. + 1e-9)),
                k,
                "reference above threshold k={k}"
            );
            assert_eq!(
                srgb_reference(t * (1. - 1e-9)),
                k - 1,
                "reference below threshold k={k}"
            );
        }
    }

    #[test]
    fn sweep_matches_reference() {
        const STEPS: u32 = 3_000_000;
        let mut k = 1_usize;
        for i in 0..=STEPS {
            let x = -0.25 + 1.5 * (f64::from(i) / f64::from(STEPS));
            while k <= 255 && THRESHOLDS[k] < x {
                k += 1;
            }
            if (k <= 255 && (x - THRESHOLDS[k]).abs() <= 1e-12 * THRESHOLDS[k])
                || (k > 1 && (x - THRESHOLDS[k - 1]).abs() <= 1e-12 * THRESHOLDS[k - 1])
            {
                continue;
            }
            assert_eq!(srgb(x), srgb_reference(x), "mismatch at i={i}, x={x}");
        }
    }

    #[test]
    fn special_values_match_reference() {
        let specials = [
            f64::NAN,
            -0.0,
            0.0,
            f64::MIN_POSITIVE,
            1.0,
            1.0_f64.next_up(),
            2.0,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ];
        for x in specials {
            assert_eq!(srgb(x), srgb_reference(x), "mismatch at special x={x}");
        }
    }

    #[test]
    fn bins_match_thresholds_and_sweep() {
        let level = |x: f32| srgb_bins(to_bins(x));
        for k in 1_u8..=255 {
            let t = ceil_f32(THRESHOLDS[usize::from(k)]);
            assert_eq!(level(t), k, "at threshold k={k}");
            assert_eq!(level(t.next_down()), k - 1, "below threshold k={k}");
        }
        for bits in (0.5 * LEAST).to_bits()..=1.5_f32.to_bits() {
            let x = f32::from_bits(bits);
            // Every value near a bin's edges, and one in 61 elsewhere.
            if (bits & 0xffff).wrapping_add(2) & 0xffff > 4 && !bits.is_multiple_of(61) {
                continue;
            }
            assert_eq!(level(x), srgb(f64::from(x)), "x={x}");
        }
        for x in [
            f32::NAN,
            f32::NEG_INFINITY,
            -1.0,
            -0.0,
            0.0,
            f32::MIN_POSITIVE,
        ] {
            assert_eq!(level(x), 0, "x={x}");
        }
        for x in [1.0_f32.next_down(), 1.0, 2.0, f32::INFINITY] {
            assert_eq!(level(x), 255, "x={x}");
        }
    }
}
