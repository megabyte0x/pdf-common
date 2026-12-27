//! SHA-512 with an AVX-512 message schedule for four blocks at once and
//! BMI2 rounds.
//!
//! x86 has no SHA-512 instructions on the CPUs this targets, so the rounds
//! (FIPS 180-4 §6.4.2 step 3) run on general-purpose registers, where
//! BMI2's `RORX` rotates without first copying its input. The message
//! schedule (step 1) does not depend on the rounds, so it is computed
//! beforehand in vector registers: each 512-bit register holds the same
//! two words of four consecutive blocks, one block per 128-bit lane, so
//! one pass of `VPRORQ` rotations and `VPTERNLOGQ` three-way XORs
//! schedules four blocks. `W[t] + K[t]` goes to a small stack array that
//! the rounds read. Fewer than four remaining blocks are scheduled one at
//! a time with 128-bit operations.

use core::arch::x86_64::{
    __m128i, __m512i, _mm_add_epi64, _mm_alignr_epi8, _mm_ror_epi64, _mm_set_epi64x,
    _mm_setzero_si128, _mm_shuffle_epi8, _mm_srli_epi64, _mm_ternarylogic_epi64, _mm512_add_epi64,
    _mm512_alignr_epi8, _mm512_broadcast_i32x4, _mm512_castsi128_si512, _mm512_castsi512_si128,
    _mm512_extracti32x4_epi32, _mm512_inserti32x4, _mm512_ror_epi64, _mm512_setzero_si512,
    _mm512_shuffle_epi8, _mm512_srli_epi64, _mm512_ternarylogic_epi64,
};

use crate::util::wipe;
use crate::x86::{load128, store128};

use super::sha512::K;

/// Whether the CPU has the instructions this module uses.
#[inline]
pub(super) fn available() -> bool {
    std::arch::is_x86_feature_detected!("avx512f")
        && std::arch::is_x86_feature_detected!("avx512bw")
        && std::arch::is_x86_feature_detected!("avx512vl")
        && std::arch::is_x86_feature_detected!("avx2")
        && std::arch::is_x86_feature_detected!("bmi1")
        && std::arch::is_x86_feature_detected!("bmi2")
}

/// Runs the compression function over `blocks`. Returns `false`, without
/// touching `state`, if the CPU lacks the instructions.
pub(super) fn compress_blocks(state: &mut [u64; 8], blocks: &[[u8; 128]]) -> bool {
    if !available() {
        return false;
    }
    // SAFETY: `available()` returned true just above, so the CPU supports
    // every target feature `compress_avx512` enables.
    #[allow(unsafe_code)]
    unsafe {
        compress_avx512(state, blocks);
    }
    true
}

/// `W[t] + K[t]` for the 80 rounds of one block, two words per entry, as
/// little-endian bytes.
type Schedule = [[u8; 16]; 40];

/// The round constants in the same layout.
const K_PAIRS: Schedule = {
    let mut out = [[0u8; 16]; 40];
    let mut t = 0;
    while t < 80 {
        let bytes = K[t].to_le_bytes();
        let mut j = 0;
        while j < 8 {
            out[t / 2][(t % 2) * 8 + j] = bytes[j];
            j += 1;
        }
        t += 1;
    }
    out
};

// Two schedule words per 16-byte entry cover all 80 rounds.
const _: () = assert!(2 * K_PAIRS.len() == K.len());

/// Truth table of `x ^ y ^ z` for `VPTERNLOGQ`.
const XOR3: i32 = 0x96;

/// The schedule step for two words in each 128-bit lane, with the vector
/// operations of one width: `W[t], W[t+1]` from `p0 = W[t-16..t-14]`,
/// `p1 = W[t-14..t-12]`, `p4 = W[t-8..t-6]`, `p5 = W[t-6..t-4]` and
/// `p7 = W[t-2..t]`.
macro_rules! schedule_step {
    ($add:ident, $alignr:ident, $ror:ident, $srli:ident, $tern:ident, $p0:expr, $p1:expr, $p4:expr, $p5:expr, $p7:expr) => {{
        // W[t-15..t-13] and W[t-7..t-5] straddle two registers.
        let w15 = $alignr::<8>($p1, $p0);
        let w7 = $alignr::<8>($p5, $p4);
        // σ0 and σ1 (FIPS 180-4 (4.12), (4.13)).
        let s0 = $tern::<XOR3>($ror::<1>(w15), $ror::<8>(w15), $srli::<7>(w15));
        let s1 = $tern::<XOR3>($ror::<19>($p7), $ror::<61>($p7), $srli::<6>($p7));
        $add($add($p0, s0), $add(w7, s1))
    }};
}

/// Byte shuffle that reverses each 64-bit lane (the words are big-endian).
#[inline]
#[target_feature(enable = "avx512f,avx512vl,avx2")]
fn bswap_mask() -> __m128i {
    _mm_set_epi64x(0x0809_0a0b_0c0d_0e0f, 0x0001_0203_0405_0607)
}

/// Fills `out` with the schedule of one block.
#[target_feature(enable = "avx512f,avx512vl,avx2")]
fn schedule_one(block: &[u8; 128], out: &mut Schedule) {
    let bswap = bswap_mask();
    let mut w = [_mm_setzero_si128(); 8];
    for (i, chunk) in block.as_chunks::<16>().0.iter().enumerate() {
        w[i] = _mm_shuffle_epi8(load128(chunk), bswap);
        store128(&mut out[i], _mm_add_epi64(w[i], load128(&K_PAIRS[i])));
    }
    for base in [8, 16, 24, 32] {
        for i in 0..8 {
            w[i] = schedule_step!(
                _mm_add_epi64,
                _mm_alignr_epi8,
                _mm_ror_epi64,
                _mm_srli_epi64,
                _mm_ternarylogic_epi64,
                w[i],
                w[(i + 1) % 8],
                w[(i + 4) % 8],
                w[(i + 5) % 8],
                w[(i + 7) % 8]
            );
            store128(
                &mut out[base + i],
                _mm_add_epi64(w[i], load128(&K_PAIRS[base + i])),
            );
        }
    }
}

/// `W[t] + K[t]` from a schedule.
#[inline]
fn wk(schedule: &Schedule, t: usize) -> u64 {
    debug_assert!(t < K.len());
    u64::from_le_bytes(schedule[t / 2].as_chunks::<8>().0[t % 2])
}

/// Sixteen rounds from `t`.
macro_rules! sixteen_rounds {
    ($a:ident, $b:ident, $c:ident, $d:ident, $e:ident, $f:ident, $g:ident, $h:ident, $bc:ident, $s:expr, $t:expr) => {
        let t = $t;
        round!($a, $b, $c, $d, $e, $f, $g, $h, wk($s, t), $bc);
        round!($h, $a, $b, $c, $d, $e, $f, $g, wk($s, t + 1), $bc);
        round!($g, $h, $a, $b, $c, $d, $e, $f, wk($s, t + 2), $bc);
        round!($f, $g, $h, $a, $b, $c, $d, $e, wk($s, t + 3), $bc);
        round!($e, $f, $g, $h, $a, $b, $c, $d, wk($s, t + 4), $bc);
        round!($d, $e, $f, $g, $h, $a, $b, $c, wk($s, t + 5), $bc);
        round!($c, $d, $e, $f, $g, $h, $a, $b, wk($s, t + 6), $bc);
        round!($b, $c, $d, $e, $f, $g, $h, $a, wk($s, t + 7), $bc);
        round!($a, $b, $c, $d, $e, $f, $g, $h, wk($s, t + 8), $bc);
        round!($h, $a, $b, $c, $d, $e, $f, $g, wk($s, t + 9), $bc);
        round!($g, $h, $a, $b, $c, $d, $e, $f, wk($s, t + 10), $bc);
        round!($f, $g, $h, $a, $b, $c, $d, $e, wk($s, t + 11), $bc);
        round!($e, $f, $g, $h, $a, $b, $c, $d, wk($s, t + 12), $bc);
        round!($d, $e, $f, $g, $h, $a, $b, $c, wk($s, t + 13), $bc);
        round!($c, $d, $e, $f, $g, $h, $a, $b, wk($s, t + 14), $bc);
        round!($b, $c, $d, $e, $f, $g, $h, $a, wk($s, t + 15), $bc);
    };
}

/// One round with the working variables named in their current roles.
///
/// `Maj(a, b, c)` is computed as `b ^ ((a ^ b) & (b ^ c))`; `a ^ b` of this
/// round is `b ^ c` of the next, so it is carried in `$bc`.
macro_rules! round {
    ($a:ident, $b:ident, $c:ident, $d:ident, $e:ident, $f:ident, $g:ident, $h:ident, $kw:expr, $bc:ident) => {
        let s1 = $e.rotate_right(14) ^ $e.rotate_right(18) ^ $e.rotate_right(41);
        let ch = $g ^ ($e & ($f ^ $g));
        let t1 = $h.wrapping_add($kw).wrapping_add(ch).wrapping_add(s1);
        let s0 = $a.rotate_right(28) ^ $a.rotate_right(34) ^ $a.rotate_right(39);
        let ab = $a ^ $b;
        let maj = $b ^ (ab & $bc);
        $bc = ab;
        $d = $d.wrapping_add(t1);
        $h = t1.wrapping_add(s0).wrapping_add(maj);
    };
}

/// The 80 rounds of one block on `state`, given its schedule.
#[inline]
#[target_feature(enable = "bmi1,bmi2")]
fn rounds(state: &mut [u64; 8], schedule: &Schedule) {
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    let mut bc = b ^ c;
    for t in (0..80).step_by(16) {
        sixteen_rounds!(a, b, c, d, e, f, g, h, bc, schedule, t);
    }
    for (word, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
        *word = word.wrapping_add(value);
    }
}

/// Fills `out` with the schedules of four blocks at once, one block per
/// 128-bit lane.
#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx2")]
fn schedule_four(blocks: &[[u8; 128]; 4], out: &mut [Schedule; 4]) {
    let bswap = _mm512_broadcast_i32x4(bswap_mask());
    let mut put = |i: usize, v: __m512i| {
        let k = load128(&K_PAIRS[i]);
        store128(&mut out[0][i], _mm_add_epi64(_mm512_castsi512_si128(v), k));
        store128(
            &mut out[1][i],
            _mm_add_epi64(_mm512_extracti32x4_epi32::<1>(v), k),
        );
        store128(
            &mut out[2][i],
            _mm_add_epi64(_mm512_extracti32x4_epi32::<2>(v), k),
        );
        store128(
            &mut out[3][i],
            _mm_add_epi64(_mm512_extracti32x4_epi32::<3>(v), k),
        );
    };
    let mut w = [_mm512_setzero_si512(); 8];
    for (i, slot) in w.iter_mut().enumerate() {
        let lane = |b: usize| load128(&blocks[b].as_chunks::<16>().0[i]);
        let v = _mm512_inserti32x4::<1>(_mm512_castsi128_si512(lane(0)), lane(1));
        let v = _mm512_inserti32x4::<2>(v, lane(2));
        let v = _mm512_inserti32x4::<3>(v, lane(3));
        *slot = _mm512_shuffle_epi8(v, bswap);
        put(i, *slot);
    }
    for base in [8, 16, 24, 32] {
        for i in 0..8 {
            w[i] = schedule_step!(
                _mm512_add_epi64,
                _mm512_alignr_epi8,
                _mm512_ror_epi64,
                _mm512_srli_epi64,
                _mm512_ternarylogic_epi64,
                w[i],
                w[(i + 1) % 8],
                w[(i + 4) % 8],
                w[(i + 5) % 8],
                w[(i + 7) % 8]
            );
            put(base + i, w[i]);
        }
    }
}

/// The compression function over `blocks`.
#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx2,bmi1,bmi2")]
fn compress_avx512(state: &mut [u64; 8], blocks: &[[u8; 128]]) {
    let mut schedules = [[[0u8; 16]; 40]; 4];
    let (quads, rest) = blocks.as_chunks::<4>();
    for quad in quads {
        schedule_four(quad, &mut schedules);
        for schedule in &schedules {
            rounds(state, schedule);
        }
    }
    for block in rest {
        schedule_one(block, &mut schedules[0]);
        rounds(state, &schedules[0]);
    }
    for schedule in &mut schedules {
        wipe(schedule);
    }
}
