//! Whole-buffer UTF-16 to UTF-8 with AVX-512: the same conversion as
//! [`super::transcode_x86`] makes, 32 code units at a time.
//!
//! Each unit gets a lane with room for its longest form. One instruction
//! places the groups of six bits, a second cuts them out and puts the marks of
//! lead and continuation bytes around them, and a last one moves together the
//! bytes that count.

use core::arch::x86_64::{
    __m512i, _mm512_and_si512, _mm512_cmpeq_epi16_mask, _mm512_loadu_si512, _mm512_mask_mov_epi16,
    _mm512_mask_mov_epi32, _mm512_mask_or_epi32, _mm512_maskz_compress_epi8,
    _mm512_multishift_epi64_epi8, _mm512_or_si512, _mm512_permutexvar_epi8, _mm512_set1_epi16,
    _mm512_set1_epi32, _mm512_set1_epi64, _mm512_setzero_si512, _mm512_slli_epi16,
    _mm512_srli_epi16, _mm512_ternarylogic_epi32, _mm512_test_epi16_mask, _pdep_u64,
};

use super::transcode_x86::{Out, utf16_scalar};

/// Code units converted at a time.
const UNITS: usize = 32;
/// Input bytes of one block.
const BLOCK_BYTES: usize = 2 * UNITS;
/// `(a & b) | c` as a truth table.
const AND_OR: i32 = 0xEA;

const _: () = assert!(size_of::<__m512i>() == BLOCK_BYTES);

/// Places of bytes in a block, or in two.
type Places = [u8; BLOCK_BYTES];

/// Where 64 bytes are that two blocks hold by turns: first those of one, then
/// those of the other.
static BY_TURNS: Places = {
    let mut places = [0; BLOCK_BYTES];
    let mut unit = 0;
    while unit < UNITS {
        places[unit] = 2 * unit as u8;
        places[unit + UNITS] = 2 * unit as u8 + 1;
        unit += 1;
    }
    places
};

/// Where the bytes of 32 units are in a block, low byte first.
const fn native(big_endian: bool) -> Places {
    let mut places = [0; BLOCK_BYTES];
    let mut byte = 0;
    while byte < BLOCK_BYTES {
        places[byte] = byte as u8 ^ big_endian as u8;
        byte += 1;
    }
    places
}

/// Where the bytes of the 16 units from `first` are in a block, each in a lane
/// of 32 bits, low byte first. The upper half of a lane repeats them.
const fn lanes(first: usize, big_endian: bool) -> Places {
    let mut places = [0; BLOCK_BYTES];
    let mut byte = 0;
    while byte < BLOCK_BYTES {
        let unit = first + byte / 4;
        places[byte] = (2 * unit + byte % 2) as u8 ^ big_endian as u8;
        byte += 1;
    }
    places
}

/// The tables for one byte order.
struct Order {
    native: Places,
    lanes: [Places; 2],
}

const fn order(big_endian: bool) -> Order {
    Order {
        native: native(big_endian),
        lanes: [lanes(0, big_endian), lanes(UNITS / 2, big_endian)],
    }
}

static BIG: Order = order(true);
static LITTLE: Order = order(false);

/// Whether the CPU has the instructions this module uses.
#[inline]
fn available() -> bool {
    std::is_x86_feature_detected!("avx512f")
        && std::is_x86_feature_detected!("avx512bw")
        && std::is_x86_feature_detected!("avx512vbmi")
        && std::is_x86_feature_detected!("avx512vbmi2")
        && std::is_x86_feature_detected!("bmi2")
        && std::is_x86_feature_detected!("popcnt")
}

#[inline]
#[target_feature(enable = "avx512f")]
fn load(bytes: &[u8; BLOCK_BYTES]) -> __m512i {
    // SAFETY: `bytes` refers to 64 readable bytes, the width of the load,
    // which has no alignment requirement.
    #[allow(unsafe_code)]
    unsafe {
        _mm512_loadu_si512(bytes.as_ptr().cast())
    }
}

/// Converts a prefix of `src` and returns its length: nothing if the CPU lacks
/// the instructions or `src` is shorter than a block.
pub(super) fn prefix<const BE: bool>(src: &[u8], out: &mut Out) -> usize {
    if src.len() < BLOCK_BYTES || !available() {
        return 0;
    }
    // SAFETY: `available` has just found every feature that `utf16` enables.
    #[allow(unsafe_code)]
    unsafe {
        utf16::<BE>(src, out)
    }
}

/// Converts UTF-16 to UTF-8 and returns the input bytes consumed: all but an
/// incomplete block, or up to an unpaired surrogate.
#[target_feature(enable = "avx512f,avx512bw,avx512vbmi,avx512vbmi2,bmi2,popcnt")]
fn utf16<const BE: bool>(src: &[u8], out: &mut Out) -> usize {
    let order = if BE { &BIG } else { &LITTLE };
    // Constants in the byte order of the input, so that it can be tested as it
    // is.
    let constant =
        |value: u16| _mm512_set1_epi16(if BE { value.swap_bytes() } else { value } as i16);
    let non_ascii = constant(0xFF80);
    let above_two = constant(0xF800);
    let surrogate = constant(0xD800);
    let by_turns = load(&BY_TURNS);
    let native = load(&order.native);
    let lanes = [load(&order.lanes[0]), load(&order.lanes[1])];
    let mut pos = 0;
    // Each pass consumes at least one code unit, or returns.
    for _ in 0..src.len() {
        let Some(block) = src[pos..].first_chunk::<BLOCK_BYTES>() else {
            break;
        };
        let units = load(block);
        let wide = _mm512_test_epi16_mask(units, non_ascii);
        if wide == 0 {
            // ASCII leaves half of each unit empty, and another block of it
            // goes there.
            let more = match src[pos + BLOCK_BYTES..].first_chunk() {
                Some(next) => load(next),
                None => non_ascii,
            };
            let ascii = _mm512_test_epi16_mask(more, non_ascii) == 0;
            let more = if ascii { more } else { _mm512_setzero_si512() };
            let both = if BE {
                _mm512_or_si512(_mm512_srli_epi16::<8>(units), more)
            } else {
                _mm512_or_si512(units, _mm512_slli_epi16::<8>(more))
            };
            let count = if ascii {
                // A long run of stores that each cross a cache line takes a
                // third longer, so the first one stops at the next line.
                2 * UNITS - out.end_in_line()
            } else {
                UNITS
            };
            out.put512(_mm512_permutexvar_epi8(by_turns, both), count);
            pos += 2 * count;
            continue;
        }
        let three = _mm512_test_epi16_mask(units, above_two);
        if three == 0 {
            put_two_byte_units(out, _mm512_permutexvar_epi8(native, units), wide);
            pos += BLOCK_BYTES;
            continue;
        }
        if _mm512_cmpeq_epi16_mask(_mm512_and_si512(units, above_two), surrogate) != 0 {
            match utf16_scalar::<BE>(src, pos, out) {
                Some(next) => {
                    debug_assert!(next > pos);
                    pos = next;
                    continue;
                }
                None => return pos,
            }
        }
        for (half, lanes) in lanes.into_iter().enumerate() {
            let shift = half * UNITS / 2;
            put_lanes(
                out,
                _mm512_permutexvar_epi8(lanes, units),
                (wide >> shift) as u16,
                (three >> shift) as u16,
            );
        }
        pos += BLOCK_BYTES;
    }
    pos
}

/// Writes 32 code units below U+0800 as UTF-8; those in `wide` are not ASCII.
#[inline]
#[target_feature(enable = "avx512f,avx512bw,avx512vbmi,avx512vbmi2,bmi2,popcnt")]
fn put_two_byte_units(out: &mut Out, units: __m512i, wide: u32) {
    // Bits 6.. and 0.. of each unit, in its first byte and its second.
    let groups = _mm512_set1_epi64(0x3036_2026_1016_0006);
    let groups = _mm512_multishift_epi64_epi8(groups, units);
    let pairs = _mm512_ternarylogic_epi32::<AND_OR>(
        groups,
        _mm512_set1_epi16(0x3F1F),
        _mm512_set1_epi16(0x80C0_u16 as i16),
    );
    // ASCII stays as it is, in the second byte.
    let pairs = _mm512_mask_mov_epi16(pairs, !wide, groups);
    let used = 0xAAAA_AAAA_AAAA_AAAA | _pdep_u64(u64::from(wide), 0x5555_5555_5555_5555);
    out.put512(
        _mm512_maskz_compress_epi8(used, pairs),
        UNITS + wide.count_ones() as usize,
    );
}

/// Writes 16 code units, none a surrogate, as UTF-8. Each is in the low half of
/// a lane; those in `wide` are not ASCII, those in `three` are at least U+0800.
#[inline]
#[target_feature(enable = "avx512f,avx512bw,avx512vbmi,avx512vbmi2,bmi2,popcnt")]
fn put_lanes(out: &mut Out, units: __m512i, wide: u16, three: u16) {
    // Bits 12.., 6.. and 0.. of each unit, in the first three bytes.
    let groups = _mm512_set1_epi64(0x2020_262C_0000_060C);
    let groups = _mm512_multishift_epi64_epi8(groups, units);
    let bytes = _mm512_ternarylogic_epi32::<AND_OR>(
        groups,
        _mm512_set1_epi32(0x003F_3F0F),
        _mm512_set1_epi32(0x0080_80E0),
    );
    // Two bytes begin with the middle one, as a lead. ASCII stays as it is, in
    // the last one.
    let bytes = _mm512_mask_or_epi32(bytes, !three, bytes, _mm512_set1_epi32(0x4000));
    let bytes = _mm512_mask_mov_epi32(bytes, !wide, groups);
    let used = 0x4444_4444_4444_4444
        | _pdep_u64(u64::from(wide), 0x2222_2222_2222_2222)
        | _pdep_u64(u64::from(three), 0x1111_1111_1111_1111);
    out.put512(
        _mm512_maskz_compress_epi8(used, bytes),
        UNITS / 2 + (wide.count_ones() + three.count_ones()) as usize,
    );
}
