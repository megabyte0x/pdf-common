//! Short strings with AVX-512: PDF text strings of UTF-8 or UTF-16 after
//! their byte order mark, most of them no longer than one vector.

use core::arch::x86_64::{
    __m512i, _mm256_maskz_loadu_epi16, _mm256_setr_epi8, _mm256_shuffle_epi8, _mm512_and_si512,
    _mm512_cmpeq_epi8_mask, _mm512_cmpeq_epi32_mask, _mm512_cmpge_epu32_mask,
    _mm512_cvtepu16_epi32, _mm512_mask_blend_epi32, _mm512_mask_storeu_epi8,
    _mm512_maskz_compress_epi8, _mm512_maskz_loadu_epi8, _mm512_or_si512, _mm512_set1_epi8,
    _mm512_set1_epi32, _mm512_setzero_si512, _mm512_slli_epi32, _mm512_srli_epi32,
    _mm512_storeu_si512, _mm512_ternarylogic_epi32, _mm512_test_epi8_mask,
};

use super::STEP_BYTES;
use super::utf8_avx512::{error_mask, tables};

/// Code units converted at a time.
const LANES: usize = 16;
/// Code units that go through the buffer on the stack at a time.
const BLOCK_UNITS: usize = 4 * LANES;
/// Most bytes of a code unit in UTF-8.
const UNIT_BYTES_MAX: usize = 3;
/// The character that opens and closes a language marker.
const ESCAPE: u8 = 0x1B;
/// `a | b | c` as a truth table.
const OR3: i32 = 0xFE;

/// Whether the CPU has the instructions this module uses.
#[inline]
fn available() -> bool {
    std::is_x86_feature_detected!("avx512f")
        && std::is_x86_feature_detected!("avx512bw")
        && std::is_x86_feature_detected!("avx512vl")
        && std::is_x86_feature_detected!("avx512vbmi")
        && std::is_x86_feature_detected!("avx512vbmi2")
}

/// The text of `bytes`, and whether it has a U+001B. `None` unless they are
/// well-formed UTF-8 shorter than a vector and the CPU has the instructions.
#[inline]
pub(crate) fn decode_utf8(bytes: &[u8]) -> Option<(String, bool)> {
    if bytes.len() >= STEP_BYTES || !available() {
        return None;
    }
    // SAFETY: `available()` returned true just above, so the CPU supports
    // every target feature that `decode_utf8_avx512` enables.
    #[allow(unsafe_code)]
    unsafe {
        decode_utf8_avx512(bytes)
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vbmi,avx512vbmi2")]
fn decode_utf8_avx512(bytes: &[u8]) -> Option<(String, bool)> {
    let len = bytes.len();
    assert!(len < STEP_BYTES);
    let mask = (1u64 << len) - 1;
    // SAFETY: the mask limits the load to the bytes of the live slice
    // `bytes`; the instruction needs no alignment.
    #[allow(unsafe_code)]
    let input = unsafe { _mm512_maskz_loadu_epi8(mask, bytes.as_ptr().cast()) };
    // At least one zero follows, so a sequence that is cut off at the end
    // is an error there.
    if error_mask(&tables(), input, _mm512_setzero_si512()) != 0 {
        return None;
    }
    let escapes = _mm512_cmpeq_epi8_mask(input, _mm512_set1_epi8(ESCAPE as i8));
    let mut out: Vec<u8> = Vec::with_capacity(len);
    // SAFETY: the mask limits the store to `len` bytes, for which `out` has
    // room, and they are all written before its length says so. They are
    // the bytes checked just above, which are well-formed UTF-8.
    #[allow(unsafe_code)]
    let text = unsafe {
        _mm512_mask_storeu_epi8(out.as_mut_ptr().cast(), mask, input);
        out.set_len(len);
        String::from_utf8_unchecked(out)
    };
    Some((text, escapes != 0))
}

/// The text of UTF-16 code units of two bytes each, and whether it has a
/// U+001B. `None` when there is a surrogate or the CPU lacks the
/// instructions.
#[inline]
pub(crate) fn decode_utf16(units: &[[u8; 2]], big_endian: bool) -> Option<(String, bool)> {
    if !available() {
        return None;
    }
    // SAFETY: `available()` returned true just above, so the CPU supports
    // every target feature that `decode_utf16_avx512` enables.
    #[allow(unsafe_code)]
    unsafe {
        decode_utf16_avx512(units, big_endian)
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vbmi,avx512vbmi2")]
fn decode_utf16_avx512(units: &[[u8; 2]], big_endian: bool) -> Option<(String, bool)> {
    let mut out = Vec::new();
    let mut has_escape = false;
    for block in units.chunks(BLOCK_UNITS) {
        let mut buffer = [0u8; BLOCK_UNITS * UNIT_BYTES_MAX + STEP_BYTES];
        let mut len = 0;
        for lanes in block.chunks(LANES) {
            let code_points = load_units(lanes, big_endian);
            let all = (1u32 << lanes.len()) - 1;
            let splat = |value: i32| _mm512_set1_epi32(value);
            let plane = _mm512_and_si512(code_points, splat(0xF800));
            if _mm512_cmpeq_epi32_mask(plane, splat(0xD800)) != 0 {
                return None;
            }
            has_escape |= _mm512_cmpeq_epi32_mask(code_points, splat(i32::from(ESCAPE))) != 0;
            let utf8 = to_utf8(code_points);
            // The lowest byte of each character, and all that are not zero.
            let used = _mm512_test_epi8_mask(utf8, utf8) | lowest_bytes(all);
            let Some(slot) = buffer[len..].first_chunk_mut::<STEP_BYTES>() else {
                unreachable!("the buffer has room for a vector after every unit");
            };
            // SAFETY: `slot` is a live, exclusive reference to 64 bytes, all
            // that the store writes, and it needs no alignment.
            #[allow(unsafe_code)]
            unsafe {
                _mm512_storeu_si512(
                    slot.as_mut_ptr().cast(),
                    _mm512_maskz_compress_epi8(used, utf8),
                );
            }
            len += used.count_ones() as usize;
        }
        out.extend_from_slice(&buffer[..len]);
    }
    // SAFETY: `to_utf8` gives the UTF-8 form of every code unit that is not
    // a surrogate, and a surrogate has ended this above.
    #[allow(unsafe_code)]
    let text = unsafe { String::from_utf8_unchecked(out) };
    Some((text, has_escape))
}

/// Bit `4·i` for each bit `i` of the sixteen in `lanes`.
#[inline]
fn lowest_bytes(lanes: u32) -> u64 {
    // `lanes` has its lowest bits set, so this does not have to spread them.
    0x1111_1111_1111_1111 & ((1u128 << (4 * lanes.count_ones())) - 1) as u64
}

/// Up to sixteen code units, one to a lane, and zeros.
#[inline]
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
fn load_units(units: &[[u8; 2]], big_endian: bool) -> __m512i {
    assert!(units.len() <= LANES);
    let mask = ((1u32 << units.len()) - 1) as u16;
    // SAFETY: the mask limits the load to the code units of the live slice
    // `units`; the instruction needs no alignment.
    #[allow(unsafe_code)]
    let loaded = unsafe { _mm256_maskz_loadu_epi16(mask, units.as_ptr().cast()) };
    _mm512_cvtepu16_epi32(if big_endian {
        let swap = _mm256_setr_epi8(
            1, 0, 3, 2, 5, 4, 7, 6, 9, 8, 11, 10, 13, 12, 15, 14, 1, 0, 3, 2, 5, 4, 7, 6, 9, 8, 11,
            10, 13, 12, 15, 14,
        );
        _mm256_shuffle_epi8(loaded, swap)
    } else {
        loaded
    })
}

/// Each code point below 0x10000 in UTF-8, first byte lowest, and zeros.
#[inline]
#[target_feature(enable = "avx512f")]
fn to_utf8(c: __m512i) -> __m512i {
    let splat = |value: i32| _mm512_set1_epi32(value);
    let last = _mm512_and_si512(c, splat(0x3F));
    let above = _mm512_srli_epi32::<6>(c);
    let two = _mm512_ternarylogic_epi32::<OR3>(above, _mm512_slli_epi32::<8>(last), splat(0x80C0));
    let middle = _mm512_slli_epi32::<8>(_mm512_and_si512(above, splat(0x3F)));
    let three = _mm512_ternarylogic_epi32::<OR3>(
        _mm512_srli_epi32::<12>(c),
        middle,
        _mm512_or_si512(_mm512_slli_epi32::<16>(last), splat(0x80_80E0)),
    );
    let short = _mm512_mask_blend_epi32(_mm512_cmpge_epu32_mask(c, splat(0x80)), c, two);
    _mm512_mask_blend_epi32(_mm512_cmpge_epu32_mask(c, splat(0x800)), short, three)
}
