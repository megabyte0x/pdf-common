//! `base^e mod n` with the AVX-512 instructions that multiply 52-bit
//! integers (IFMA), for the small exponents of public keys.
//!
//! A number of 2048 bits is 40 limbs of 52 bits, eight to a register.
//! Products are Montgomery products that take one limb of a factor at a
//! time. `VPMADD52LUQ` adds the low halves of eight limb products to a
//! vector of 64-bit sums, the sums move down by one lane, and then
//! `VPMADD52HUQ` adds the high halves. The sum in the lowest lane decides
//! what the next step adds, so it is kept in a scalar register as well.
//!
//! No branch and no address depends on the numbers, apart from the
//! exponent and the modulus, and one subtraction at the very end.

use core::arch::x86_64::{
    __m512i, _mm_cvtsi128_si64, _mm512_add_epi64, _mm512_alignr_epi64, _mm512_and_si512,
    _mm512_castsi512_si128, _mm512_cmpeq_epu64_mask, _mm512_cmpgt_epu64_mask, _mm512_loadu_si512,
    _mm512_madd52hi_epu64, _mm512_madd52lo_epu64, _mm512_mask_set1_epi64, _mm512_mask_sub_epi64,
    _mm512_set1_epi64, _mm512_setzero_si512, _mm512_srli_epi64, _mm512_storeu_si512,
};
use std::cmp::Ordering;

use crate::bigint::{self, Modulus};

/// Bits of a limb.
const BITS: usize = 52;
const MASK: u64 = (1 << BITS) - 1;
/// Limbs in a register.
const LANES: usize = 8;
/// Registers for a number of up to 2048, 3072 and 4096 bits (two more
/// bits are needed, see [`Power::product`]).
const REGISTERS: [usize; 3] = [5, 8, 10];
/// Bits of the largest modulus.
const BITS_MAX: usize = 4096;

/// A number as `K` registers of limbs below 2^52.
type Limbs<const K: usize> = [__m512i; K];

fn available() -> bool {
    std::arch::is_x86_feature_detected!("avx512ifma")
        && std::arch::is_x86_feature_detected!("avx512f")
}

/// A modulus `n`, ready for [`Power::compute`].
#[derive(Clone, Debug)]
pub(super) struct Power {
    /// `n` in limbs of 52 bits, a multiple of [`LANES`] of them.
    n: Vec<u64>,
    /// `R² mod n`, in the same form, where `R = 2^(52·steps)`.
    r2: Vec<u64>,
    /// `-n⁻¹ mod 2^52`.
    n0: u64,
    /// The limbs that take part: the steps of a product.
    steps: usize,
}

impl Power {
    /// `None` for a modulus that is too long or a CPU without the
    /// instructions.
    pub(super) fn new(modulus: &Modulus) -> Option<Self> {
        let bits = bigint::bit_len(modulus.value());
        if bits > BITS_MAX || !available() {
            return None;
        }
        let steps = (bits + 2).div_ceil(BITS);
        let registers = REGISTERS.into_iter().find(|k| k * LANES >= steps)?;
        // R² is a few squares away from 2^t·R for a small t, which takes
        // one doubling for each bit.
        let (mut t, mut squares) = (BITS * steps, 0);
        while t.is_multiple_of(2) && t > BITS {
            t /= 2;
            squares += 1;
        }
        let limbs = registers * LANES;
        let start = modulus.power_of_two(BITS * steps + t);
        let mut power = Self {
            n: split(modulus.value(), limbs),
            r2: split(&start, limbs),
            n0: modulus.n0() & MASK,
            steps,
        };
        // SAFETY: `available()` returned true above, so the CPU supports
        // every target feature that `square_times` enables.
        #[allow(unsafe_code)]
        let r2 = unsafe {
            match registers {
                5 => power.square_times::<5>(squares),
                8 => power.square_times::<8>(squares),
                _ => power.square_times::<10>(squares),
            }
        };
        power.r2 = r2;
        Some(power)
    }

    /// `base^exponent mod n` for a plain `base < n` and an odd exponent of
    /// at least 3.
    pub(super) fn compute(&self, base: &[u64], exponent: u64, modulus: &Modulus) -> Vec<u64> {
        assert!(exponent >= 3 && exponent & 1 == 1 && available());
        let base = split(base, self.n.len());
        // SAFETY: `available()` returned true just above, so the CPU
        // supports every target feature that `power` enables.
        #[allow(unsafe_code)]
        let power = unsafe {
            match self.n.len() / LANES {
                5 => self.power::<5>(&base, exponent),
                8 => self.power::<8>(&base, exponent),
                _ => self.power::<10>(&base, exponent),
            }
        };
        // Below 2n (see `product`), which can take one bit more than n has
        // limbs for.
        let limbs = modulus.limbs();
        let mut out = join(&power, limbs + 1);
        let above = out.pop() != Some(0);
        if above || bigint::compare(&out, modulus.value()) != Ordering::Less {
            bigint::sub_assign(&mut out, modulus.value());
        }
        out
    }

    /// `r2` squared so many times.
    #[target_feature(enable = "avx512f,avx512ifma")]
    fn square_times<const K: usize>(&self, count: usize) -> Vec<u64> {
        let n = load::<K>(&self.n);
        let mut a = load::<K>(&self.r2);
        for _ in 0..count {
            a = self.product(&a, &a, &n);
        }
        store(&a)
    }

    #[target_feature(enable = "avx512f,avx512ifma")]
    fn power<const K: usize>(&self, base: &[u64], exponent: u64) -> Vec<u64> {
        let n = load::<K>(&self.n);
        let plain = load::<K>(base);
        // base·R
        let base = self.product(&plain, &load(&self.r2), &n);
        let mut power = base;
        for index in (1..exponent.ilog2()).rev() {
            power = self.product(&power, &power, &n);
            if exponent >> index & 1 == 1 {
                power = self.product(&power, &base, &n);
            }
        }
        power = self.product(&power, &power, &n);
        // The last factor is the plain base, which takes the factor R off.
        store(&self.product(&power, &plain, &n))
    }

    /// `a·b/R` modulo n, below 2n.
    ///
    /// With `a, b < 2n` the sum `a·b + m·n` for an `m < R` is less than
    /// `4n² + R·n`, and `R` is at least `4n`.
    #[inline]
    #[target_feature(enable = "avx512f,avx512ifma")]
    fn product<const K: usize>(&self, a: &Limbs<K>, b: &Limbs<K>, n: &Limbs<K>) -> Limbs<K> {
        let (a_low, n_low) = (lowest(a[0]), self.n[0]);
        let b: [[u64; LANES]; K] = b.map(|limbs| to_array(limbs));
        let mut sums = [_mm512_setzero_si512(); K];
        // The sum in the lowest lane of `sums`, which has stale bits there.
        let mut low = 0u64;
        for &limb in &b.as_flattened()[..self.steps] {
            let sum = u128::from(low) + u128::from(a_low) * u128::from(limb);
            // The multiple of n that clears the lowest limb.
            let multiple = (sum as u64).wrapping_mul(self.n0) & MASK;
            let sum = sum + u128::from(n_low) * u128::from(multiple);
            let (x, m) = (
                _mm512_set1_epi64(limb as i64),
                _mm512_set1_epi64(multiple as i64),
            );
            for index in 0..K {
                sums[index] = _mm512_madd52lo_epu64(sums[index], a[index], x);
                sums[index] = _mm512_madd52lo_epu64(sums[index], n[index], m);
            }
            // One limb down.
            for index in 0..K - 1 {
                sums[index] = _mm512_alignr_epi64::<1>(sums[index + 1], sums[index]);
            }
            sums[K - 1] = _mm512_alignr_epi64::<1>(_mm512_setzero_si512(), sums[K - 1]);
            // `sum` has both halves of the lowest products.
            low = (sum >> BITS) as u64 + lowest(sums[0]);
            for index in 0..K {
                sums[index] = _mm512_madd52hi_epu64(sums[index], a[index], x);
                sums[index] = _mm512_madd52hi_epu64(sums[index], n[index], m);
            }
        }
        sums[0] = _mm512_mask_set1_epi64(sums[0], 1, low as i64);
        carry(sums)
    }
}

/// The same number in limbs below 2^52.
#[inline]
#[target_feature(enable = "avx512f,avx512ifma")]
fn carry<const K: usize>(sums: Limbs<K>) -> Limbs<K> {
    let mask = _mm512_set1_epi64(MASK as i64);
    // Each limb passes its upper bits on to the next one, which leaves it
    // at most one bit too large ...
    let mut out = [_mm512_setzero_si512(); K];
    let mut previous = _mm512_setzero_si512();
    let (mut above, mut full) = (0u128, 0u128);
    for index in 0..K {
        let carries = _mm512_srli_epi64::<52>(sums[index]);
        let moved = _mm512_alignr_epi64::<7>(carries, previous);
        previous = carries;
        out[index] = _mm512_add_epi64(_mm512_and_si512(sums[index], mask), moved);
        above |= u128::from(_mm512_cmpgt_epu64_mask(out[index], mask)) << (LANES * index);
        full |= u128::from(_mm512_cmpeq_epu64_mask(out[index], mask)) << (LANES * index);
    }
    // ... and a carry out of one also passes through the limbs above that
    // are all ones, as the addition of the two masks shows.
    let into = ((above << 1) + full) ^ full;
    for (index, limbs) in out.iter_mut().enumerate() {
        // Plus one is minus the mask, modulo 2^52.
        let lanes = (into >> (LANES * index)) as u8;
        *limbs = _mm512_mask_sub_epi64(*limbs, lanes, *limbs, mask);
        *limbs = _mm512_and_si512(*limbs, mask);
    }
    out
}

/// The lowest limb.
#[inline]
#[target_feature(enable = "avx512f")]
fn lowest(a: __m512i) -> u64 {
    _mm_cvtsi128_si64(_mm512_castsi512_si128(a)) as u64
}

#[target_feature(enable = "avx512f")]
fn load<const K: usize>(limbs: &[u64]) -> Limbs<K> {
    let (chunks, rest) = limbs.as_chunks::<LANES>();
    assert!(chunks.len() == K && rest.is_empty());
    std::array::from_fn(|index| {
        let chunk = &chunks[index];
        // SAFETY: `chunk` is a live reference to 64 bytes, all that
        // `_mm512_loadu_si512` reads, and it needs no alignment.
        #[allow(unsafe_code)]
        unsafe {
            _mm512_loadu_si512(chunk.as_ptr().cast())
        }
    })
}

#[inline]
#[target_feature(enable = "avx512f")]
fn to_array(a: __m512i) -> [u64; LANES] {
    let mut out = [0; LANES];
    // SAFETY: `out` is a live, exclusive reference to 64 bytes, all that
    // `_mm512_storeu_si512` writes, and it needs no alignment.
    #[allow(unsafe_code)]
    unsafe {
        _mm512_storeu_si512(out.as_mut_ptr().cast(), a);
    }
    out
}

#[target_feature(enable = "avx512f")]
fn store<const K: usize>(a: &Limbs<K>) -> Vec<u64> {
    let mut out = Vec::with_capacity(K * LANES);
    for &limbs in a {
        out.extend_from_slice(&to_array(limbs));
    }
    out
}

/// Limbs of 64 bits as `count` limbs of 52.
fn split(number: &[u64], count: usize) -> Vec<u64> {
    let word = |index: usize| number.get(index).copied().unwrap_or(0);
    let limb = |index: usize| {
        let (at, shift) = (BITS * index / 64, BITS * index % 64);
        let pair = u128::from(word(at)) | u128::from(word(at + 1)) << 64;
        (pair >> shift) as u64 & MASK
    };
    (0..count).map(limb).collect()
}

/// Limbs of 52 bits as `count` limbs of 64, which hold the number.
fn join(limbs: &[u64], count: usize) -> Vec<u64> {
    let mut out = vec![0; count];
    for (index, &limb) in limbs.iter().enumerate() {
        let (at, shift) = (BITS * index / 64, BITS * index % 64);
        let pair = u128::from(limb) << shift;
        for (slot, bits) in out
            .iter_mut()
            .skip(at)
            .zip([pair as u64, (pair >> 64) as u64])
        {
            *slot |= bits;
        }
    }
    out
}
