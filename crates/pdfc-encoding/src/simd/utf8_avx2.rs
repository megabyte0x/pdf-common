use core::arch::x86_64::{
    __m256i, _mm256_alignr_epi8, _mm256_and_si256, _mm256_cmpeq_epi8, _mm256_loadu_si256,
    _mm256_movemask_epi8, _mm256_or_si256, _mm256_permute2x128_si256, _mm256_set1_epi8,
    _mm256_setr_epi8, _mm256_setzero_si256, _mm256_shuffle_epi8, _mm256_srli_epi16,
    _mm256_subs_epu8, _mm256_testz_si256, _mm256_xor_si256,
};

use super::{FIRST_HIGH, FIRST_LOW, SECOND_HIGH, STEP_BYTES};

/// Loads 32 bytes.
#[target_feature(enable = "avx2")]
#[inline]
#[allow(unsafe_code)]
fn load(bytes: &[u8; 32]) -> __m256i {
    // SAFETY: `bytes` refers to 32 initialised, readable bytes, exactly the
    // width of the load, and `_mm256_loadu_si256` has no alignment
    // requirement.
    unsafe { _mm256_loadu_si256(bytes.as_ptr().cast()) }
}

/// Broadcasts a 16-entry table to both 128-bit lanes.
#[target_feature(enable = "avx2")]
#[inline]
fn lookup_table(t: [i8; 16]) -> __m256i {
    _mm256_setr_epi8(
        t[0], t[1], t[2], t[3], t[4], t[5], t[6], t[7], t[8], t[9], t[10], t[11], t[12], t[13],
        t[14], t[15], t[0], t[1], t[2], t[3], t[4], t[5], t[6], t[7], t[8], t[9], t[10], t[11],
        t[12], t[13], t[14], t[15],
    )
}

/// The tables and constants of one validation run.
#[derive(Clone, Copy)]
struct Tables {
    first_high: __m256i,
    first_low: __m256i,
    second_high: __m256i,
    low_nibble: __m256i,
}

/// Error bits for the 32 bytes of `input`, whose 32 predecessors are
/// `previous`.
#[target_feature(enable = "avx2")]
#[inline]
fn block_errors(t: Tables, input: __m256i, previous: __m256i) -> __m256i {
    // Bytes shifted in from the previous block: `prev_k` holds, at each
    // position, the byte `k` places before it.
    let carried = _mm256_permute2x128_si256::<0x21>(previous, input);
    let prev1 = _mm256_alignr_epi8::<15>(input, carried);
    let prev2 = _mm256_alignr_epi8::<14>(input, carried);
    let prev3 = _mm256_alignr_epi8::<13>(input, carried);
    let first_high = _mm256_and_si256(_mm256_srli_epi16::<4>(prev1), t.low_nibble);
    let first_low = _mm256_and_si256(prev1, t.low_nibble);
    let second_high = _mm256_and_si256(_mm256_srli_epi16::<4>(input), t.low_nibble);
    let special = _mm256_and_si256(
        _mm256_and_si256(
            _mm256_shuffle_epi8(t.first_high, first_high),
            _mm256_shuffle_epi8(t.first_low, first_low),
        ),
        _mm256_shuffle_epi8(t.second_high, second_high),
    );
    // Bit 7 set where a third or fourth byte is required.
    let required = _mm256_or_si256(
        _mm256_subs_epu8(prev2, _mm256_set1_epi8(0x60)),
        _mm256_subs_epu8(prev3, _mm256_set1_epi8(0x70)),
    );
    let required = _mm256_and_si256(required, _mm256_set1_epi8(i8::MIN));
    _mm256_xor_si256(special, required)
}

/// Bytes skipped at once while the input stays ASCII.
const ASCII_BLOCK_BYTES: usize = 4 * STEP_BYTES;

/// Whether all 256 bytes of `block` are ASCII.
#[target_feature(enable = "avx2")]
#[inline]
fn is_ascii_block(block: &[u8; ASCII_BLOCK_BYTES]) -> bool {
    let (quarters, _) = block.as_chunks::<32>();
    let mut any = _mm256_setzero_si256();
    for quarter in quarters {
        any = _mm256_or_si256(any, load(quarter));
    }
    _mm256_movemask_epi8(any) == 0
}

/// Where the scan of a 64-byte step left off.
struct Carry {
    /// The 32 bytes before the next step.
    previous: __m256i,
    /// Whether `previous` is all ASCII, so a following ASCII step needs no
    /// check.
    previous_is_ascii: bool,
}

/// Checks one 64-byte step. `Err(offset)`: the first byte of the step
/// where an error shows.
#[target_feature(enable = "avx2")]
#[inline]
fn check_step(t: Tables, step: &[u8; STEP_BYTES], carry: &mut Carry) -> Result<(), usize> {
    let (halves, _) = step.as_chunks::<32>();
    let low = load(&halves[0]);
    let high = load(&halves[1]);
    let is_ascii = _mm256_movemask_epi8(_mm256_or_si256(low, high)) == 0;
    if is_ascii && carry.previous_is_ascii {
        // Nothing to check, and `previous` stays an ASCII block.
        return Ok(());
    }
    let low_errors = block_errors(t, low, carry.previous);
    // In an ASCII step only a sequence cut at its start can be wrong.
    let high_errors = if is_ascii {
        _mm256_setzero_si256()
    } else {
        block_errors(t, high, low)
    };
    let errors = _mm256_or_si256(low_errors, high_errors);
    if _mm256_testz_si256(errors, errors) == 0 {
        let zero = _mm256_setzero_si256();
        let clean_low = _mm256_movemask_epi8(_mm256_cmpeq_epi8(low_errors, zero)) as u32;
        let clean_high = _mm256_movemask_epi8(_mm256_cmpeq_epi8(high_errors, zero)) as u32;
        let flagged = !(u64::from(clean_low) | (u64::from(clean_high) << 32));
        debug_assert_ne!(flagged, 0);
        return Err(flagged.trailing_zeros() as usize);
    }
    carry.previous = high;
    carry.previous_is_ascii = is_ascii;
    Ok(())
}

/// Scans the whole 64-byte steps of `bytes`. `Ok(checked)`: the first
/// `checked` bytes passed, except that a sequence may run past `checked`.
/// `Err(fail)`: `fail` is the first byte where an error shows.
#[target_feature(enable = "avx2")]
pub(super) fn scan(bytes: &[u8]) -> Result<usize, usize> {
    let t = Tables {
        first_high: lookup_table(FIRST_HIGH),
        first_low: lookup_table(FIRST_LOW),
        second_high: lookup_table(SECOND_HIGH),
        low_nibble: _mm256_set1_epi8(0x0F),
    };
    let mut carry = Carry {
        previous: _mm256_setzero_si256(),
        previous_is_ascii: true,
    };
    let mut checked = 0;
    // The first step, then the rest from the first 32-byte aligned address
    // after the start (which may re-check part of the first step), because
    // loads that straddle two cache lines are slower.
    if let Some(step) = bytes.first_chunk::<STEP_BYTES>() {
        check_step(t, step, &mut carry)?;
        checked = STEP_BYTES;
        if let offset @ 1..32 = bytes.as_ptr().align_offset(32) {
            // The 32 bytes before `offset`: zeros (ASCII) for the positions
            // before the input, then the first `offset` bytes.
            let mut head = [0u8; 32];
            head[32 - offset..].copy_from_slice(&bytes[..offset]);
            carry.previous = load(&head);
            carry.previous_is_ascii = _mm256_movemask_epi8(carry.previous) == 0;
            checked = offset;
        }
    }
    let (blocks, _) = bytes[checked..].as_chunks::<ASCII_BLOCK_BYTES>();
    for block in blocks {
        if carry.previous_is_ascii && is_ascii_block(block) {
            checked += ASCII_BLOCK_BYTES;
            continue;
        }
        for step in block.as_chunks::<STEP_BYTES>().0 {
            if let Err(offset) = check_step(t, step, &mut carry) {
                return Err(checked + offset);
            }
            checked += STEP_BYTES;
        }
    }
    for step in bytes[checked..].as_chunks::<STEP_BYTES>().0 {
        if let Err(offset) = check_step(t, step, &mut carry) {
            return Err(checked + offset);
        }
        checked += STEP_BYTES;
    }
    Ok(checked)
}
