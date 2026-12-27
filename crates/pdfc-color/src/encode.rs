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

const fn ceil_u64(v: f64) -> u64 {
    let i = v as u64;
    if (i as f64) < v { i + 1 } else { i }
}

const fn build_tq() -> [u64; 257] {
    let mut tq = [0_u64; 257];
    let mut k = 1;
    while k <= 255 {
        tq[k] = ceil_u64(THRESHOLD_TABLE[k] * 4_294_967_296.0);
        k += 1;
    }
    tq[256] = u64::MAX;
    tq
}

const TQ_TABLE: [u64; 257] = build_tq();

// Consecutive Q32 thresholds must be at least one bin (2^20) apart so no bin
// holds two thresholds.
const _: () = {
    let mut k = 1;
    while k < 255 {
        assert!(TQ_TABLE[k + 1] - TQ_TABLE[k] >= 1 << 20);
        k += 1;
    }
};

const fn build_level_q32() -> [u32; 4096] {
    let mut table = [0_u32; 4096];
    let mut i = 0_usize;
    let mut base = 0_usize;
    while i < 4096 {
        let lo = (i as u64) << 20;
        let hi = lo + (1 << 20);
        while base < 255 && TQ_TABLE[base + 1] <= lo {
            base += 1;
        }
        let edge = if base < 255 && TQ_TABLE[base + 1] < hi {
            (TQ_TABLE[base + 1] - lo) as u32
        } else {
            1 << 21
        };
        table[i] = (((base as u32) << 21) + ((1 << 21) - edge)).wrapping_sub((i as u32) << 20);
        i += 1;
    }
    table
}

pub(crate) static LEVEL_Q32: [u32; 4096] = build_level_q32();

/// Pixels per block for batched `f32` -> Q32 -> sRGB loops so block buffers stay in L1.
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

/// Converts a linear value to Q32, saturating: negatives and NaN give 0, values >= 1 give `u32::MAX`.
#[allow(
    clippy::inline_always,
    reason = "Hot per-pixel Q32 conversion in the baked CLUT post loop"
)]
#[inline(always)]
pub(crate) fn to_q32(linear: f32) -> u32 {
    (linear * 4_294_967_296.0) as u32
}

/// The sRGB level of a Q32 linear value.
#[allow(
    clippy::inline_always,
    reason = "Hot per-pixel sRGB encoder in the baked CLUT encode loop"
)]
#[inline(always)]
pub(crate) fn srgb_q32(q: u32) -> u8 {
    (LEVEL_Q32[(q >> 20) as usize].wrapping_add(q) >> 21) as u8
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
    use super::{THRESHOLDS, TQ_TABLE, srgb, srgb_q32, srgb_reference, to_q32};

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
    fn srgb_q32_matches_thresholds_and_sweep() {
        for k in 1_u8..=255 {
            let t = TQ_TABLE[usize::from(k)] as u32;
            assert_eq!(srgb_q32(t), k, "at threshold k={k}");
            assert_eq!(srgb_q32(t - 1), k - 1, "below threshold k={k}");
        }
        assert_eq!(srgb_q32(0), 0);
        assert_eq!(srgb_q32(u32::MAX), 255);

        let mut q = 0_u32;
        loop {
            assert_eq!(
                srgb_q32(q),
                srgb(f64::from(q) / 4_294_967_296.0),
                "sweep mismatch at q={q}"
            );
            let Some(next) = q.checked_add(997) else {
                break;
            };
            q = next;
        }

        assert_eq!(to_q32(-1.0), 0);
        assert_eq!(to_q32(f32::NAN), 0);
        assert_eq!(to_q32(1.0), u32::MAX);
        assert_eq!(to_q32(2.0), u32::MAX);
    }
}
