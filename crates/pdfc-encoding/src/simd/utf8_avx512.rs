//! The UTF-8 validation kernel of [`super`] on 64-byte AVX-512 vectors: one
//! step is one vector, and four steps (a block) share one branch.

use core::arch::x86_64::{
    __m512i, _mm_loadu_si128, _mm512_broadcast_i32x4, _mm512_loadu_si512,
    _mm512_maskz_permutexvar_epi8, _mm512_movepi8_mask, _mm512_permutex2var_epi8,
    _mm512_permutexvar_epi8, _mm512_set1_epi8, _mm512_setzero_si512, _mm512_srli_epi16,
    _mm512_sub_epi8, _mm512_subs_epu8, _mm512_ternarylogic_epi32, _mm512_test_epi8_mask,
};

use super::{FIRST_HIGH, FIRST_LOW, SECOND_HIGH, STEP_BYTES};

/// Steps checked together before one branch on the accumulated errors.
const BLOCK_STEPS: usize = 4;
const BLOCK_BYTES: usize = BLOCK_STEPS * STEP_BYTES;

/// 0, 1, ..., 63.
const IOTA: [u8; STEP_BYTES] = {
    let mut iota = [0u8; STEP_BYTES];
    let mut index = 0;
    while index < STEP_BYTES {
        iota[index] = index as u8;
        index += 1;
    }
    iota
};

/// `_mm512_ternarylogic_epi32` truth tables, with inputs A = 0xF0,
/// B = 0xCC and C = 0xAA.
const AND3: i32 = 0x80;
const A_OR_B_AND_C: i32 = 0xA8;
const A_OR_B_XOR_C: i32 = 0xF6;

const _: () = {
    assert!(STEP_BYTES == size_of::<__m512i>());
    assert!(BLOCK_BYTES == 256);
    assert!((0xF0 & 0xCC & 0xAA) == AND3);
    assert!(((0xF0 | 0xCC) & 0xAA) == A_OR_B_AND_C);
    assert!((0xF0 | (0xCC ^ 0xAA)) == A_OR_B_XOR_C);
};

/// Loads 64 bytes.
#[target_feature(enable = "avx512f,avx512bw,avx512vbmi")]
#[inline]
#[allow(unsafe_code)]
fn load(bytes: &[u8; STEP_BYTES]) -> __m512i {
    // SAFETY: `bytes` refers to 64 initialised, readable bytes, exactly the
    // width of the load, and `_mm512_loadu_si512` has no alignment
    // requirement.
    unsafe { _mm512_loadu_si512(bytes.as_ptr().cast()) }
}

/// Broadcasts a 16-entry table to all four 128-bit lanes, so that
/// `_mm512_permutexvar_epi8` looks it up by the low four bits of an index
/// and ignores bits 4 and 5.
#[target_feature(enable = "avx512f,avx512bw,avx512vbmi")]
#[inline]
#[allow(unsafe_code)]
fn lookup_table(table: &[i8; 16]) -> __m512i {
    // SAFETY: `table` refers to 16 readable bytes, the width of the load,
    // which has no alignment requirement.
    _mm512_broadcast_i32x4(unsafe { _mm_loadu_si128(table.as_ptr().cast()) })
}

/// The tables and constants of one validation run.
#[derive(Clone, Copy)]
pub(super) struct Tables {
    first_high: __m512i,
    first_low: __m512i,
    second_high: __m512i,
    /// Indices of the byte 1, 2 and 3 places back in `previous:input`.
    back: [__m512i; 3],
    min_three: __m512i,
    min_four: __m512i,
    bit7: __m512i,
}

#[target_feature(enable = "avx512f,avx512bw,avx512vbmi")]
#[inline]
#[allow(unsafe_code)]
fn back_indices(back: u8) -> __m512i {
    debug_assert!((1..=3).contains(&back));
    let mut indices = [0u8; STEP_BYTES];
    for (index, slot) in indices.iter_mut().enumerate() {
        // `STEP_BYTES + index - back`: below 64 picks from `previous`.
        *slot = (STEP_BYTES as u8 + index as u8).wrapping_sub(back);
    }
    // SAFETY: `indices` holds 64 readable bytes, the width of the load.
    unsafe { _mm512_loadu_si512(indices.as_ptr().cast()) }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vbmi")]
#[inline]
pub(super) fn tables() -> Tables {
    Tables {
        first_high: lookup_table(&FIRST_HIGH),
        first_low: lookup_table(&FIRST_LOW),
        second_high: lookup_table(&SECOND_HIGH),
        back: [back_indices(1), back_indices(2), back_indices(3)],
        min_three: _mm512_set1_epi8(0x60),
        min_four: _mm512_set1_epi8(0x70),
        bit7: _mm512_set1_epi8(i8::MIN),
    }
}

/// The two halves of the error bits of 64 bytes: `(special, required)`,
/// whose exclusive or is non-zero exactly at the bytes where an error
/// shows. `previous` holds the 64 bytes before `input`.
#[target_feature(enable = "avx512f,avx512bw,avx512vbmi")]
#[inline]
fn error_parts(t: &Tables, input: __m512i, previous: __m512i) -> (__m512i, __m512i) {
    let prev1 = _mm512_permutex2var_epi8(previous, t.back[0], input);
    let prev2 = _mm512_permutex2var_epi8(previous, t.back[1], input);
    let prev3 = _mm512_permutex2var_epi8(previous, t.back[2], input);
    // The lookups use the low six bits of each index, and the tables repeat
    // every 16 entries, so the bits that `srli_epi16` shifts in from the
    // next byte do not matter.
    let special = _mm512_ternarylogic_epi32::<AND3>(
        _mm512_permutexvar_epi8(_mm512_srli_epi16::<4>(prev1), t.first_high),
        _mm512_permutexvar_epi8(prev1, t.first_low),
        _mm512_permutexvar_epi8(_mm512_srli_epi16::<4>(input), t.second_high),
    );
    // Bit 7 set where a third or fourth byte is required.
    let required = _mm512_ternarylogic_epi32::<A_OR_B_AND_C>(
        _mm512_subs_epu8(prev2, t.min_three),
        _mm512_subs_epu8(prev3, t.min_four),
        t.bit7,
    );
    (special, required)
}

/// Bit `i` set when an error shows at byte `i` of `input`.
#[target_feature(enable = "avx512f,avx512bw,avx512vbmi")]
#[inline]
pub(super) fn error_mask(t: &Tables, input: __m512i, previous: __m512i) -> u64 {
    let (special, required) = error_parts(t, input, previous);
    let zero = _mm512_setzero_si512();
    let errors = _mm512_ternarylogic_epi32::<A_OR_B_XOR_C>(zero, special, required);
    _mm512_test_epi8_mask(errors, errors)
}

/// Scans the whole 64-byte steps of `bytes`. `Ok(checked)`: the first
/// `checked` bytes passed, except that a sequence may run past `checked`.
/// `Err(fail)`: `fail` is the first byte where an error shows.
#[target_feature(enable = "avx512f,avx512bw,avx512vbmi")]
pub(super) fn scan(bytes: &[u8]) -> Result<usize, usize> {
    let t = tables();
    let mut previous = _mm512_setzero_si512();
    // Whether `previous` is all ASCII, so a following ASCII block needs no
    // check.
    let mut previous_is_ascii = true;
    let mut checked = 0;
    // The first step alone, so that an error near the start (as when
    // resuming after an error) costs one step, not a block. The scan then
    // resumes at the first 64-byte aligned address after the start (which
    // may re-check part of the first step), because loads that straddle two
    // cache lines run at about two thirds of the speed.
    if let Some(step) = bytes.first_chunk::<STEP_BYTES>() {
        let input = load(step);
        let flagged = error_mask(&t, input, previous);
        if flagged != 0 {
            return Err(flagged.trailing_zeros() as usize);
        }
        let resume = match bytes.as_ptr().align_offset(STEP_BYTES) {
            offset @ 1..STEP_BYTES => offset,
            _ => STEP_BYTES,
        };
        // `previous` holds the 64 bytes before `resume`: the first `resume`
        // bytes, after zeros (ASCII) for the positions before the input.
        let shift = STEP_BYTES - resume;
        let indices = _mm512_sub_epi8(load(&IOTA), _mm512_set1_epi8(shift as i8));
        previous = _mm512_maskz_permutexvar_epi8(u64::MAX << shift, indices, input);
        previous_is_ascii = _mm512_movepi8_mask(previous) == 0;
        checked = resume;
    }
    let (blocks, _) = bytes[checked..].as_chunks::<BLOCK_BYTES>();
    for block in blocks {
        let (steps, _) = block.as_chunks::<STEP_BYTES>();
        let v = [
            load(&steps[0]),
            load(&steps[1]),
            load(&steps[2]),
            load(&steps[3]),
        ];
        let any = _mm512_ternarylogic_epi32::<A_OR_B_XOR_C>(
            v[0],
            v[1],
            _mm512_ternarylogic_epi32::<A_OR_B_XOR_C>(v[2], v[3], _mm512_setzero_si512()),
        );
        // `A | (B ^ C)` with `C == 0` is `A | B`: `any` is the OR of all
        // four steps.
        let is_ascii = _mm512_movepi8_mask(any) == 0;
        let errors = if is_ascii {
            if previous_is_ascii {
                // Nothing to check, and `previous` stays ASCII.
                checked += BLOCK_BYTES;
                continue;
            }
            // Only a sequence cut at the block start can be wrong.
            let (special, required) = error_parts(&t, v[0], previous);
            _mm512_ternarylogic_epi32::<A_OR_B_XOR_C>(_mm512_setzero_si512(), special, required)
        } else {
            let mut errors = _mm512_setzero_si512();
            let mut before = previous;
            for &input in &v {
                let (special, required) = error_parts(&t, input, before);
                errors = _mm512_ternarylogic_epi32::<A_OR_B_XOR_C>(errors, special, required);
                before = input;
            }
            errors
        };
        if _mm512_test_epi8_mask(errors, errors) != 0 {
            return Err(checked + locate(&t, block, previous));
        }
        previous = v[3];
        previous_is_ascii = is_ascii;
        checked += BLOCK_BYTES;
    }
    for step in bytes[checked..].as_chunks::<STEP_BYTES>().0 {
        let input = load(step);
        let flagged = error_mask(&t, input, previous);
        if flagged != 0 {
            return Err(checked + flagged.trailing_zeros() as usize);
        }
        previous = input;
        checked += STEP_BYTES;
    }
    Ok(checked)
}

/// Offset in a block known to hold an error of the first byte where one
/// shows. The block is loaded again rather than passed in registers, so
/// that the hot loop does not keep a copy of it in memory.
#[target_feature(enable = "avx512f,avx512bw,avx512vbmi")]
#[inline(never)]
fn locate(t: &Tables, block: &[u8; BLOCK_BYTES], previous: __m512i) -> usize {
    let mut before = previous;
    for (index, step) in block.as_chunks::<STEP_BYTES>().0.iter().enumerate() {
        let input = load(step);
        let flagged = error_mask(t, input, before);
        if flagged != 0 {
            return index * STEP_BYTES + flagged.trailing_zeros() as usize;
        }
        before = input;
    }
    // Not reached for a block with errors. The block start is still a safe
    // place for the caller's portable validator to resume.
    0
}
