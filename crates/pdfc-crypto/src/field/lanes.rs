//! Four field elements at a time, with the AVX-512 instructions that
//! multiply 52-bit integers (IFMA).
//!
//! `VPMADD52LUQ` and `VPMADD52HUQ` add the low and the high 52 bits of a
//! 104-bit product to a 64-bit sum, so numbers are split into limbs of 52
//! bits and a sum has room for thousands of products. Limb `i` of four
//! numbers is one vector, and `N` vectors hold four numbers of `N` limbs.
//!
//! Limbs are *tight* when they are below 2^52, as the factors of a product
//! must be, and *loose* when they are any sum, also a negative one, that
//! fits a signed 64-bit number with a few bits to spare.
//!
//! Products are in Montgomery form with `R = 2^(52·N)`. Both primes here
//! are -1 modulo 2^52 and further up, and `p + 1` is a sum of a few powers
//! of two. So the multiple of `p` that clears a limb is the limb itself,
//! and adding it takes shifts in place of products.

use core::arch::x86_64::{
    __m256i, _mm256_add_epi64, _mm256_and_si256, _mm256_loadu_si256, _mm256_madd52hi_epu64,
    _mm256_madd52lo_epu64, _mm256_set1_epi64x, _mm256_setzero_si256, _mm256_slli_epi64,
    _mm256_srai_epi64, _mm256_srli_epi64, _mm256_storeu_si256, _mm256_sub_epi64,
};

use super::{LIMBS_MAX, Number};

/// Four numbers of `N` limbs.
pub(crate) type Lanes<const N: usize> = [__m256i; N];

/// Bits of a limb.
const BITS: usize = 52;
const MASK: i64 = (1 << BITS) - 1;

/// Whether the CPU has the instructions this module and its users need.
#[inline]
pub(crate) fn available() -> bool {
    std::arch::is_x86_feature_detected!("avx512ifma")
        && std::arch::is_x86_feature_detected!("avx512vl")
        && std::arch::is_x86_feature_detected!("avx512f")
        && std::arch::is_x86_feature_detected!("avx2")
}

/// `numbers[lane]` in each lane, tight.
#[inline]
#[target_feature(enable = "avx512f,avx512vl,avx512ifma,avx2")]
pub(crate) fn from_numbers<const N: usize>(numbers: [&Number; 4]) -> Lanes<N> {
    std::array::from_fn(|index| {
        let (word, shift) = (BITS * index / 64, BITS * index % 64);
        load(&numbers.map(|number| {
            let mut bits = number[word] >> shift;
            if shift > 64 - BITS && word + 1 < LIMBS_MAX {
                bits |= number[word + 1] << (64 - shift);
            }
            bits & MASK as u64
        }))
    })
}

/// The number in each lane of tight limbs.
#[target_feature(enable = "avx512f,avx512vl,avx512ifma,avx2")]
pub(crate) fn to_numbers<const N: usize>(a: &Lanes<N>) -> [Number; 4] {
    let mut out = [[0; LIMBS_MAX]; 4];
    for (index, &limbs) in a.iter().enumerate() {
        let (word, shift) = (BITS * index / 64, BITS * index % 64);
        for (number, limb) in out.iter_mut().zip(store(limbs)) {
            debug_assert!(limb <= MASK as u64);
            number[word] |= limb << shift;
            if shift > 64 - BITS && word + 1 < LIMBS_MAX {
                number[word + 1] |= limb >> (64 - shift);
            }
        }
    }
    out
}

#[inline]
#[target_feature(enable = "avx512f,avx512vl,avx512ifma,avx2")]
fn load(values: &[u64; 4]) -> __m256i {
    // SAFETY: `values` is a live reference to 32 bytes, all that
    // `_mm256_loadu_si256` reads, and it needs no alignment.
    #[allow(unsafe_code)]
    unsafe {
        _mm256_loadu_si256(values.as_ptr().cast())
    }
}

#[inline]
#[target_feature(enable = "avx512f,avx512vl,avx512ifma,avx2")]
fn store(vector: __m256i) -> [u64; 4] {
    let mut out = [0; 4];
    // SAFETY: `out` is a live, exclusive reference to 32 bytes, all that
    // `_mm256_storeu_si256` writes, and it needs no alignment.
    #[allow(unsafe_code)]
    unsafe {
        _mm256_storeu_si256(out.as_mut_ptr().cast(), vector);
    }
    out
}

/// The `COLUMNS = 2·N` sums of a product of tight factors, loose: column
/// `k` has weight 2^(52·k).
#[inline]
#[target_feature(enable = "avx512f,avx512vl,avx512ifma,avx2")]
fn product<const N: usize, const COLUMNS: usize>(a: &Lanes<N>, b: &Lanes<N>) -> Lanes<COLUMNS> {
    const { assert!(COLUMNS == 2 * N) };
    // Two sums for each column, so that one waits less for the other.
    let mut low = [_mm256_setzero_si256(); COLUMNS];
    let mut high = [_mm256_setzero_si256(); COLUMNS];
    for (row, &x) in a.iter().enumerate() {
        for (column, &y) in b.iter().enumerate() {
            let at = row + column;
            low[at] = _mm256_madd52lo_epu64(low[at], x, y);
            high[at + 1] = _mm256_madd52hi_epu64(high[at + 1], x, y);
        }
    }
    std::array::from_fn(|at| _mm256_add_epi64(low[at], high[at]))
}

/// [`product`] of a number with itself.
#[inline]
#[target_feature(enable = "avx512f,avx512vl,avx512ifma,avx2")]
fn square<const N: usize, const COLUMNS: usize>(a: &Lanes<N>) -> Lanes<COLUMNS> {
    const { assert!(COLUMNS == 2 * N) };
    let mut low = [_mm256_setzero_si256(); COLUMNS];
    let mut high = [_mm256_setzero_si256(); COLUMNS];
    for (row, &x) in a.iter().enumerate() {
        for (column, &y) in a.iter().enumerate().skip(row + 1) {
            let at = row + column;
            low[at] = _mm256_madd52lo_epu64(low[at], x, y);
            high[at + 1] = _mm256_madd52hi_epu64(high[at + 1], x, y);
        }
    }
    // Twice the products of different limbs, and the squares.
    let mut out = std::array::from_fn(|at| {
        let sum = _mm256_add_epi64(low[at], high[at]);
        _mm256_add_epi64(sum, sum)
    });
    for (row, &x) in a.iter().enumerate() {
        out[2 * row] = _mm256_madd52lo_epu64(out[2 * row], x, x);
        out[2 * row + 1] = _mm256_madd52hi_epu64(out[2 * row + 1], x, x);
    }
    out
}

/// Carries through loose limbs, which makes them tight if the number is
/// not negative and below 2^(52·N).
#[inline]
#[target_feature(enable = "avx512f,avx512vl,avx512ifma,avx2")]
fn tighten<const N: usize>(mut a: Lanes<N>) -> Lanes<N> {
    let mask = _mm256_set1_epi64x(MASK);
    for index in 1..N {
        let carry = _mm256_srai_epi64::<52>(a[index - 1]);
        a[index] = _mm256_add_epi64(a[index], carry);
        a[index - 1] = _mm256_and_si256(a[index - 1], mask);
    }
    a
}

/// Lanes of `f(limb)` for each limb.
macro_rules! limbs {
    ($f:expr) => {
        std::array::from_fn($f)
    };
}
pub(crate) use limbs;

/// The field of P-256, `p = 2^256 - 2^224 + 2^192 + 2^96 - 1`, in five
/// limbs: `R = 2^260`.
pub(crate) mod p256 {
    use super::{
        _mm256_add_epi64, _mm256_and_si256, _mm256_madd52hi_epu64, _mm256_madd52lo_epu64,
        _mm256_set1_epi64x, _mm256_slli_epi64, _mm256_srai_epi64, _mm256_srli_epi64,
        _mm256_sub_epi64, Lanes, MASK, product, tighten,
    };

    pub(crate) type Element = Lanes<5>;

    /// Products of tight factors below 2^257.1, loose and below 2^256.4.
    #[inline]
    #[target_feature(enable = "avx512f,avx512vl,avx512ifma,avx2")]
    pub(crate) fn mul(a: &Element, b: &Element) -> Element {
        reduce(product(a, b))
    }

    #[inline]
    #[target_feature(enable = "avx512f,avx512vl,avx512ifma,avx2")]
    fn reduce(mut c: Lanes<10>) -> Element {
        let mask = _mm256_set1_epi64x(MASK);
        // 2^256 - 2^224 over 2^208.
        let top = _mm256_set1_epi64x((1 << 48) - (1 << 16));
        for index in 0..5 {
            // p = 2^96 + 2^192 + (2^256 - 2^224) - 1, times m: the -1
            // clears the limb, and 96 = 52 + 44, 192 = 3·52 + 36.
            let m = _mm256_and_si256(c[index], mask);
            let carry = _mm256_srli_epi64::<52>(c[index]);
            c[index + 1] = _mm256_add_epi64(
                _mm256_add_epi64(c[index + 1], carry),
                _mm256_srli_epi64::<12>(_mm256_slli_epi64::<56>(m)),
            );
            c[index + 2] = _mm256_add_epi64(c[index + 2], _mm256_srli_epi64::<8>(m));
            c[index + 3] = _mm256_add_epi64(
                c[index + 3],
                _mm256_srli_epi64::<12>(_mm256_slli_epi64::<48>(m)),
            );
            c[index + 4] = _mm256_add_epi64(c[index + 4], _mm256_srli_epi64::<16>(m));
            c[index + 4] = _mm256_madd52lo_epu64(c[index + 4], m, top);
            c[index + 5] = _mm256_madd52hi_epu64(c[index + 5], m, top);
        }
        limbs!(|index| c[index + 5])
    }

    /// The same numbers modulo p in tight limbs, above 0 and below
    /// 2^257.1, from loose ones between -2^262 and 2^262.
    #[inline]
    #[target_feature(enable = "avx512f,avx512vl,avx512ifma,avx2")]
    pub(crate) fn tight(mut a: Element) -> Element {
        // All but one multiple of 2^256 (the top limb starts at bit 208)
        // is taken off as a multiple of p, which is smaller by
        // 2^224 - 2^192 - 2^96 + 1. What is left is above 2^256 less a
        // few times 2^224.
        let top = _mm256_add_epi64(a[4], _mm256_srai_epi64::<52>(a[3]));
        let multiple = _mm256_sub_epi64(_mm256_srai_epi64::<48>(top), _mm256_set1_epi64x(1));
        a[0] = _mm256_add_epi64(a[0], multiple);
        a[1] = _mm256_sub_epi64(a[1], _mm256_slli_epi64::<44>(multiple));
        a[3] = _mm256_sub_epi64(a[3], _mm256_slli_epi64::<36>(multiple));
        a[4] = _mm256_sub_epi64(a[4], _mm256_slli_epi64::<48>(multiple));
        a[4] = _mm256_add_epi64(a[4], _mm256_slli_epi64::<16>(multiple));
        tighten(a)
    }
}

/// The field of Ed448, `p = 2^448 - 2^224 - 1`, in nine limbs:
/// `R = 2^468`.
pub(crate) mod p448 {
    use super::{
        _mm256_add_epi64, _mm256_and_si256, _mm256_set1_epi64x, _mm256_slli_epi64,
        _mm256_srai_epi64, _mm256_srli_epi64, _mm256_sub_epi64, Lanes, MASK, product, tighten,
    };

    pub(crate) type Element = Lanes<9>;

    /// Products of tight factors below 2^456, loose and below 2^448.1.
    #[inline]
    #[target_feature(enable = "avx512f,avx512vl,avx512ifma,avx2")]
    pub(crate) fn mul(a: &Element, b: &Element) -> Element {
        reduce(product(a, b))
    }

    /// `a·a` like [`mul`].
    #[inline]
    #[target_feature(enable = "avx512f,avx512vl,avx512ifma,avx2")]
    pub(crate) fn square(a: &Element) -> Element {
        reduce(super::square(a))
    }

    #[inline]
    #[target_feature(enable = "avx512f,avx512vl,avx512ifma,avx2")]
    fn reduce(mut c: Lanes<18>) -> Element {
        let mask = _mm256_set1_epi64x(MASK);
        for index in 0..9 {
            // p = 2^448 - 2^224 - 1, times m: the -1 clears the limb, and
            // 224 = 4·52 + 16, 448 = 8·52 + 32.
            let m = _mm256_and_si256(c[index], mask);
            let carry = _mm256_srai_epi64::<52>(c[index]);
            c[index + 1] = _mm256_add_epi64(c[index + 1], carry);
            c[index + 4] = _mm256_sub_epi64(
                c[index + 4],
                _mm256_srli_epi64::<12>(_mm256_slli_epi64::<28>(m)),
            );
            c[index + 5] = _mm256_sub_epi64(c[index + 5], _mm256_srli_epi64::<36>(m));
            c[index + 8] = _mm256_add_epi64(
                c[index + 8],
                _mm256_srli_epi64::<12>(_mm256_slli_epi64::<44>(m)),
            );
            c[index + 9] = _mm256_add_epi64(c[index + 9], _mm256_srli_epi64::<20>(m));
        }
        limbs!(|index| c[index + 9])
    }

    /// The same numbers modulo p in tight limbs, above 0 and below 2^454,
    /// from loose ones between -2^451 and 2^453.5. Below 2^453 from ones
    /// below 2^452, such as a product.
    #[inline]
    #[target_feature(enable = "avx512f,avx512vl,avx512ifma,avx2")]
    pub(crate) fn tight(mut a: Element) -> Element {
        // Plus 16p = 2^452 - 2^228 - 2^4, with 452 = 8·52 + 36 and
        // 228 = 4·52 + 20.
        a[0] = _mm256_sub_epi64(a[0], _mm256_set1_epi64x(1 << 4));
        a[4] = _mm256_sub_epi64(a[4], _mm256_set1_epi64x(1 << 20));
        a[8] = _mm256_add_epi64(a[8], _mm256_set1_epi64x(1 << 36));
        tighten(a)
    }
}
