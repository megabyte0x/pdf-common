//! Whole-buffer AVX2 kernels for x86-64: UTF-16 and single-byte encodings
//! to UTF-8, and UTF-8 to windows-1252.
//!
//! Each kernel converts a prefix of its input and returns where it stopped:
//! at the end of the last whole block, or before the first input it leaves
//! to the portable code (an unpaired surrogate, an unmapped byte, an
//! unmappable character). The portable code then carries on from there, so
//! the output is the same as the portable code's alone.

use core::arch::x86_64::{
    __m128i, __m256i, _mm_and_si128, _mm_cmpeq_epi8, _mm_loadu_si128, _mm_max_epu8,
    _mm_movemask_epi8, _mm_set1_epi8, _mm_shuffle_epi8, _mm_storeu_si128, _mm256_and_si256,
    _mm256_andnot_si256, _mm256_blendv_epi8, _mm256_castsi256_ps, _mm256_castsi256_si128,
    _mm256_cmpeq_epi8, _mm256_cmpeq_epi16, _mm256_cmpgt_epi16, _mm256_cmpgt_epi32,
    _mm256_cvtepu8_epi16, _mm256_cvtepu16_epi32, _mm256_extracti128_si256, _mm256_loadu_si256,
    _mm256_max_epu8, _mm256_movemask_epi8, _mm256_movemask_ps, _mm256_or_si256, _mm256_packs_epi16,
    _mm256_packus_epi16, _mm256_permute4x64_epi64, _mm256_set_m128i, _mm256_set1_epi8,
    _mm256_set1_epi16, _mm256_set1_epi32, _mm256_setr_epi8, _mm256_setzero_si256,
    _mm256_shuffle_epi8, _mm256_slli_epi16, _mm256_slli_epi32, _mm256_srli_epi16,
    _mm256_srli_epi32, _mm256_storeu_si256, _mm256_testz_si256,
};
#[cfg(pdfc_avx512)]
use core::arch::x86_64::{__m512i, _mm512_storeu_si512};
use std::mem::MaybeUninit;

use crate::encoding::Kind;
use crate::single_byte::SingleByteIndex;

/// UTF-16 code units in one 256-bit vector.
const UNITS: usize = 16;
/// Input bytes of one block of UTF-16 code units.
const UTF16_BLOCK_BYTES: usize = 2 * UNITS;
/// Input bytes of one block of a single-byte encoding (widened to units).
const SINGLE_BLOCK_BYTES: usize = UNITS;
/// Spare output room kept before each vector store.
const SPARE_BYTES_MIN: usize = 64;

const _: () = {
    assert!(size_of::<__m256i>() == UTF16_BLOCK_BYTES);
    assert!(SPARE_BYTES_MIN >= size_of::<__m256i>());
    assert!(SPARE_BYTES_MIN.is_power_of_two());
};

/// For each mask of eight units below U+0800 that need two bytes, the
/// order of the bytes to keep from units written as `[first, second]`:
/// ASCII units keep only their first byte.
static PACK_TWO: [[u8; 16]; 256] = {
    let mut table = [[0x80; 16]; 256];
    let mut mask = 0;
    while mask < 256 {
        let mut n = 0;
        let mut lane = 0;
        while lane < 8 {
            table[mask][n] = (lane * 2) as u8;
            n += 1;
            if mask & (1 << lane) != 0 {
                table[mask][n] = (lane * 2 + 1) as u8;
                n += 1;
            }
            lane += 1;
        }
        mask += 1;
    }
    table
};

/// For four units written as 32-bit `[first, second, third, 0]`, indexed by
/// the mask of units that need two or more bytes (low nibble) and the mask
/// of those that need three (high nibble), the order of the bytes to keep.
static PACK_THREE: [[u8; 16]; 256] = {
    let mut table = [[0x80; 16]; 256];
    let mut index = 0;
    while index < 256 {
        let mut n = 0;
        let mut lane = 0;
        while lane < 4 {
            let bytes = if index & (0x10 << lane) != 0 {
                3
            } else if index & (1 << lane) != 0 {
                2
            } else {
                1
            };
            let mut byte = 0;
            while byte < bytes {
                table[index][n] = (lane * 4 + byte) as u8;
                n += 1;
                byte += 1;
            }
            lane += 1;
        }
        index += 1;
    }
    table
};

/// For each mask of eight UTF-8 bytes that are lead bytes, the order of
/// the other bytes, for the low half of a 16-byte vector (`KEEP[0]`) or
/// its high half (`KEEP[1]`).
static KEEP: [[[u8; 16]; 256]; 2] = {
    let mut table = [[[0x80; 16]; 256]; 2];
    let mut half = 0;
    while half < 2 {
        let mut mask = 0;
        while mask < 256 {
            let mut n = 0;
            let mut lane = 0;
            while lane < 8 {
                if mask & (1 << lane) == 0 {
                    table[half][mask][n] = (half * 8 + lane) as u8;
                    n += 1;
                }
                lane += 1;
            }
            mask += 1;
        }
        half += 1;
    }
    table
};

/// Loads 16 bytes.
#[inline]
#[allow(unsafe_code)]
fn load128(bytes: &[u8; 16]) -> __m128i {
    // SAFETY: `bytes` refers to 16 readable bytes, the width of the load,
    // which has no alignment requirement. SSE2 is part of x86-64.
    unsafe { _mm_loadu_si128(bytes.as_ptr().cast()) }
}

/// Loads 32 bytes.
#[target_feature(enable = "avx2")]
#[inline]
#[allow(unsafe_code)]
fn load256(bytes: &[u8; 32]) -> __m256i {
    // SAFETY: `bytes` refers to 32 readable bytes, the width of the load,
    // which has no alignment requirement.
    unsafe { _mm256_loadu_si256(bytes.as_ptr().cast()) }
}

/// UTF-8 output written by whole vectors into the spare capacity of a
/// vector of bytes, keeping only the bytes that count.
pub(super) struct Out {
    bytes: Vec<u8>,
}

impl Out {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            bytes: Vec::with_capacity(capacity),
        }
    }

    /// Spare room for a store of [`SPARE_BYTES_MIN`] bytes.
    #[inline]
    fn spare(&mut self) -> &mut [MaybeUninit<u8>; SPARE_BYTES_MIN] {
        if self.bytes.capacity() - self.bytes.len() < SPARE_BYTES_MIN {
            self.bytes.reserve(SPARE_BYTES_MIN);
        }
        match self.bytes.spare_capacity_mut().first_chunk_mut() {
            Some(spare) => spare,
            // `reserve` either succeeded or aborted.
            None => unreachable!("reserve left too little spare capacity"),
        }
    }

    /// How far into a cache line of 64 bytes the output ends.
    #[cfg(pdfc_avx512)]
    #[inline]
    pub(super) fn end_in_line(&self) -> usize {
        (self.bytes.as_ptr() as usize + self.bytes.len()) % SPARE_BYTES_MIN
    }

    /// Marks `len` more bytes, just stored into the spare room, as part of
    /// the output.
    #[inline]
    #[allow(unsafe_code)]
    fn commit(&mut self, len: usize) {
        debug_assert!(len <= SPARE_BYTES_MIN);
        debug_assert!(self.bytes.capacity() - self.bytes.len() >= len);
        // SAFETY: the caller has just initialised `len <= SPARE_BYTES_MIN`
        // bytes of spare capacity through `spare`, which made room for
        // `SPARE_BYTES_MIN` bytes.
        unsafe { self.bytes.set_len(self.bytes.len() + len) }
    }

    /// Appends the first `len` bytes of `v`.
    #[target_feature(enable = "avx2")]
    #[inline]
    #[allow(unsafe_code)]
    fn put128(&mut self, v: __m128i, len: usize) {
        debug_assert!(len <= 16);
        let spare = self.spare();
        // SAFETY: `spare` is 64 writable bytes, and the store writes 16 with
        // no alignment requirement.
        unsafe { _mm_storeu_si128(spare.as_mut_ptr().cast(), v) };
        self.commit(len);
    }

    /// Appends the first `len` bytes of `v`.
    #[target_feature(enable = "avx2")]
    #[inline]
    #[allow(unsafe_code)]
    fn put256(&mut self, v: __m256i, len: usize) {
        debug_assert!(len <= 32);
        let spare = self.spare();
        // SAFETY: `spare` is 64 writable bytes, and the store writes 32 with
        // no alignment requirement.
        unsafe { _mm256_storeu_si256(spare.as_mut_ptr().cast(), v) };
        self.commit(len);
    }

    /// Appends the first `len` bytes of `v`.
    #[cfg(pdfc_avx512)]
    #[clippy::msrv = "1.89"]
    #[target_feature(enable = "avx512f")]
    #[inline]
    #[allow(unsafe_code)]
    pub(super) fn put512(&mut self, v: __m512i, len: usize) {
        debug_assert!(len <= 64);
        let spare = self.spare();
        // SAFETY: `spare` is 64 writable bytes, all that the store writes, with
        // no alignment requirement.
        unsafe { _mm512_storeu_si512(spare.as_mut_ptr().cast(), v) };
        self.commit(len);
    }

    fn push_char(&mut self, c: char) {
        self.bytes
            .extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
    }

    #[allow(unsafe_code)]
    fn into_string(self) -> String {
        debug_assert!(core::str::from_utf8(&self.bytes).is_ok());
        // SAFETY: every byte written is part of a whole UTF-8 sequence:
        // ASCII, the two- and three-byte forms built from units below U+0800
        // and from non-surrogate units, or `char::encode_utf8`.
        unsafe { String::from_utf8_unchecked(self.bytes) }
    }
}

/// Writes 16 code units, all below U+0080, as 16 bytes.
#[target_feature(enable = "avx2")]
#[inline]
fn put_ascii_units(out: &mut Out, units: __m256i) {
    let packed =
        _mm256_permute4x64_epi64::<0b1000>(_mm256_packus_epi16(units, _mm256_setzero_si256()));
    out.put128(_mm256_castsi256_si128(packed), UNITS);
}

/// Writes 32 code units, all below U+0080, as 32 bytes.
#[target_feature(enable = "avx2")]
#[inline]
fn put_ascii_units_twice(out: &mut Out, low: __m256i, high: __m256i) {
    let packed = _mm256_permute4x64_epi64::<0b1101_1000>(_mm256_packus_epi16(low, high));
    out.put256(packed, 2 * UNITS);
}

/// Writes 16 code units, all below U+0800, as UTF-8.
#[target_feature(enable = "avx2")]
#[inline]
fn put_two_byte_units(out: &mut Out, units: __m256i) {
    let wide = _mm256_cmpgt_epi16(units, _mm256_set1_epi16(0x7F));
    let lead = _mm256_or_si256(_mm256_srli_epi16::<6>(units), _mm256_set1_epi16(0xC0));
    let tail = _mm256_or_si256(
        _mm256_and_si256(units, _mm256_set1_epi16(0x3F)),
        _mm256_set1_epi16(0x80),
    );
    let pairs = _mm256_or_si256(lead, _mm256_slli_epi16::<8>(tail));
    let written = _mm256_blendv_epi8(units, pairs, wide);
    // Bits 0-7 for the low eight units, bits 16-23 for the high eight.
    let mask = _mm256_movemask_epi8(_mm256_packs_epi16(wide, _mm256_setzero_si256())) as u32;
    let low = (mask & 0xFF) as usize;
    let high = ((mask >> 16) & 0xFF) as usize;
    let order = _mm256_set_m128i(load128(&PACK_TWO[high]), load128(&PACK_TWO[low]));
    let packed = _mm256_shuffle_epi8(written, order);
    out.put128(
        _mm256_castsi256_si128(packed),
        8 + low.count_ones() as usize,
    );
    out.put128(
        _mm256_extracti128_si256::<1>(packed),
        8 + high.count_ones() as usize,
    );
}

/// Writes eight code units given as 32-bit lanes, none a surrogate, as
/// UTF-8.
#[target_feature(enable = "avx2")]
#[inline]
fn put_three_byte_lanes(out: &mut Out, units: __m256i) {
    let two = _mm256_cmpgt_epi32(units, _mm256_set1_epi32(0x7F));
    let three = _mm256_cmpgt_epi32(units, _mm256_set1_epi32(0x7FF));
    let low6 = _mm256_set1_epi32(0x3F);
    let continuation = _mm256_set1_epi32(0x80);
    let tail = _mm256_or_si256(_mm256_and_si256(units, low6), continuation);
    let middle = _mm256_or_si256(
        _mm256_and_si256(_mm256_srli_epi32::<6>(units), low6),
        continuation,
    );
    let lead2 = _mm256_or_si256(_mm256_srli_epi32::<6>(units), _mm256_set1_epi32(0xC0));
    let lead3 = _mm256_or_si256(_mm256_srli_epi32::<12>(units), _mm256_set1_epi32(0xE0));
    let form2 = _mm256_or_si256(lead2, _mm256_slli_epi32::<8>(tail));
    let form3 = _mm256_or_si256(
        _mm256_or_si256(lead3, _mm256_slli_epi32::<8>(middle)),
        _mm256_slli_epi32::<16>(tail),
    );
    let written = _mm256_blendv_epi8(_mm256_blendv_epi8(units, form2, two), form3, three);
    let two_mask = _mm256_movemask_ps(_mm256_castsi256_ps(two)) as usize;
    let three_mask = _mm256_movemask_ps(_mm256_castsi256_ps(three)) as usize;
    let low = (two_mask & 0xF) | ((three_mask & 0xF) << 4);
    let high = (two_mask >> 4) | ((three_mask >> 4) << 4);
    let order = _mm256_set_m128i(load128(&PACK_THREE[high]), load128(&PACK_THREE[low]));
    let packed = _mm256_shuffle_epi8(written, order);
    out.put128(_mm256_castsi256_si128(packed), packed_len(low));
    out.put128(_mm256_extracti128_si256::<1>(packed), packed_len(high));
}

/// Bytes kept by a [`PACK_THREE`] entry.
#[inline]
fn packed_len(index: usize) -> usize {
    debug_assert!(index < 256);
    4 + (index & 0xF).count_ones() as usize + (index >> 4).count_ones() as usize
}

/// Writes 16 code units, none a surrogate, as UTF-8.
#[target_feature(enable = "avx2")]
#[inline]
fn put_bmp_units(out: &mut Out, units: __m256i) {
    put_three_byte_lanes(out, _mm256_cvtepu16_epi32(_mm256_castsi256_si128(units)));
    put_three_byte_lanes(
        out,
        _mm256_cvtepu16_epi32(_mm256_extracti128_si256::<1>(units)),
    );
}

/// Writes 16 code units, none a surrogate, as UTF-8, by the cheapest path.
#[target_feature(enable = "avx2")]
#[inline]
fn put_units(out: &mut Out, units: __m256i) {
    if _mm256_testz_si256(units, _mm256_set1_epi16(0xFF80_u16 as i16)) != 0 {
        put_ascii_units(out, units);
    } else if _mm256_testz_si256(units, _mm256_set1_epi16(0xF800_u16 as i16)) != 0 {
        put_two_byte_units(out, units);
    } else {
        put_bmp_units(out, units);
    }
}

/// The 16 code units of a block, in native order.
#[target_feature(enable = "avx2")]
#[inline]
fn utf16_units<const BE: bool>(block: &[u8; UTF16_BLOCK_BYTES]) -> __m256i {
    let raw = load256(block);
    if BE {
        let swap = _mm256_setr_epi8(
            1, 0, 3, 2, 5, 4, 7, 6, 9, 8, 11, 10, 13, 12, 15, 14, 1, 0, 3, 2, 5, 4, 7, 6, 9, 8, 11,
            10, 13, 12, 15, 14,
        );
        _mm256_shuffle_epi8(raw, swap)
    } else {
        raw
    }
}

/// Converts UTF-16 to UTF-8 and returns the input bytes consumed.
#[target_feature(enable = "avx2")]
fn utf16<const BE: bool>(src: &[u8], out: &mut Out) -> usize {
    let non_ascii = _mm256_set1_epi16(0xFF80_u16 as i16);
    let surrogate_bits = _mm256_set1_epi16(0xF800_u16 as i16);
    let surrogate = _mm256_set1_epi16(0xD800_u16 as i16);
    let mut pos = 0;
    // Each pass consumes at least one code unit, or returns.
    for _ in 0..src.len() {
        let Some(block) = src[pos..].first_chunk::<UTF16_BLOCK_BYTES>() else {
            break;
        };
        let units = utf16_units::<BE>(block);
        if _mm256_testz_si256(units, non_ascii) != 0 {
            if let Some(next) = src[pos + UTF16_BLOCK_BYTES..].first_chunk() {
                let more = utf16_units::<BE>(next);
                if _mm256_testz_si256(more, non_ascii) != 0 {
                    put_ascii_units_twice(out, units, more);
                    pos += 2 * UTF16_BLOCK_BYTES;
                    continue;
                }
            }
            put_ascii_units(out, units);
        } else if _mm256_testz_si256(units, surrogate_bits) != 0 {
            put_two_byte_units(out, units);
        } else {
            let surrogates = _mm256_cmpeq_epi16(_mm256_and_si256(units, surrogate_bits), surrogate);
            if _mm256_testz_si256(surrogates, surrogates) == 0 {
                match utf16_scalar::<BE>(src, pos, out) {
                    Some(next) => {
                        debug_assert!(next > pos);
                        pos = next;
                        continue;
                    }
                    None => return pos,
                }
            }
            put_bmp_units(out, units);
        }
        pos += UTF16_BLOCK_BYTES;
    }
    pos
}

/// Converts the 16 code units at `pos` one at a time (with the low
/// surrogate of a pair that straddles the block). Returns the position
/// after them, or `None` at once if the first unit is an unpaired
/// surrogate; stops early before a later one.
pub(super) fn utf16_scalar<const BE: bool>(
    src: &[u8],
    start: usize,
    out: &mut Out,
) -> Option<usize> {
    let unit_at = |pos: usize| -> Option<u16> {
        let pair = src.get(pos..pos + 2)?;
        let bytes = [pair[0], pair[1]];
        Some(if BE {
            u16::from_be_bytes(bytes)
        } else {
            u16::from_le_bytes(bytes)
        })
    };
    let end = start + UTF16_BLOCK_BYTES;
    let mut pos = start;
    for _ in 0..UNITS {
        if pos >= end {
            break;
        }
        let Some(unit) = unit_at(pos) else {
            break;
        };
        if let Some(c) = char::from_u32(u32::from(unit)) {
            out.push_char(c);
            pos += 2;
            continue;
        }
        let low = unit_at(pos + 2).filter(|low| (0xDC00..0xE000).contains(low));
        let (true, Some(low)) = ((0xD800..0xDC00).contains(&unit), low) else {
            break;
        };
        let scalar = 0x10000 + ((u32::from(unit) - 0xD800) << 10) + (u32::from(low) - 0xDC00);
        match char::from_u32(scalar) {
            Some(c) => out.push_char(c),
            None => break,
        }
        pos += 4;
    }
    (pos > start).then_some(pos)
}

/// The lowest byte from which every byte up to 0xFF maps to the same code
/// point in `index` (0x100 when 0xFF does not).
fn identity_from(index: &SingleByteIndex) -> u16 {
    let mut from = 0x100u16;
    for _ in 0..0x80 {
        let byte = from - 1;
        if index.decode[usize::from(byte - 0x80)] != byte {
            break;
        }
        from = byte;
    }
    debug_assert!((0x80..=0x100).contains(&from));
    from
}

/// Loads 16 code units.
#[target_feature(enable = "avx2")]
#[inline]
#[allow(unsafe_code)]
fn load_units(units: &[u16; UNITS]) -> __m256i {
    // SAFETY: `units` refers to 32 readable bytes, the width of the load,
    // which has no alignment requirement. x86-64 is little-endian, so each
    // unit lands in its 16-bit lane.
    unsafe { _mm256_loadu_si256(units.as_ptr().cast()) }
}

/// Converts a single-byte encoding to UTF-8 and returns the bytes consumed.
#[target_feature(enable = "avx2")]
fn single_byte(src: &[u8], index: &SingleByteIndex, out: &mut Out) -> usize {
    let identity_from = identity_from(index);
    // A byte needs the index when it is >= 0x80 and <= `limit`.
    let limit = _mm_set1_epi8((identity_from - 1) as u8 as i8);
    let mut pos = 0;
    // Each pass consumes at least one byte, or returns.
    for _ in 0..src.len() {
        if let Some(wide) = src[pos..].first_chunk::<32>() {
            let bytes = load256(wide);
            if _mm256_movemask_epi8(bytes) == 0 {
                out.put256(bytes, 32);
                pos += 32;
                continue;
            }
        }
        let Some(block) = src[pos..].first_chunk::<SINGLE_BLOCK_BYTES>() else {
            break;
        };
        let bytes = load128(block);
        let at_most = _mm_cmpeq_epi8(_mm_max_epu8(bytes, limit), limit);
        if _mm_movemask_epi8(_mm_and_si128(at_most, bytes)) == 0 {
            put_units(out, _mm256_cvtepu8_epi16(bytes));
        } else {
            let mut units = [0u16; UNITS];
            for (unit, &byte) in units.iter_mut().zip(block) {
                *unit = if byte < 0x80 {
                    u16::from(byte)
                } else {
                    index.decode[usize::from(byte - 0x80)]
                };
            }
            // An unmapped byte (code point 0 above ASCII): the portable
            // decoder takes over at the block.
            if units
                .iter()
                .zip(block)
                .any(|(&unit, &byte)| unit == 0 && byte >= 0x80)
            {
                return pos;
            }
            put_units(out, load_units(&units));
        }
        pos += SINGLE_BLOCK_BYTES;
    }
    pos
}

/// Encodes UTF-8 `text` as windows-1252 (through `index`) and returns the
/// bytes of `text` consumed, which end on a character boundary.
#[target_feature(enable = "avx2")]
fn latin(text: &str, index: &SingleByteIndex, out: &mut Out) -> usize {
    let bytes = text.as_bytes();
    let lead_min = _mm256_set1_epi8(0xC0_u8 as i8);
    let latin_lead = _mm256_set1_epi8(0xC3_u8 as i8);
    let bit6 = _mm256_set1_epi8(0x40);
    let mut pos = 0;
    // Each pass consumes at least one byte, or breaks.
    for _ in 0..bytes.len() {
        let Some(block) = bytes[pos..].first_chunk::<32>() else {
            break;
        };
        let v = load256(block);
        let non_ascii = _mm256_movemask_epi8(v) as u32;
        if non_ascii == 0 {
            out.put256(v, 32);
            pos += 32;
            continue;
        }
        let leads = _mm256_cmpeq_epi8(_mm256_max_epu8(v, lead_min), v);
        let other_leads = _mm256_andnot_si256(_mm256_cmpeq_epi8(v, latin_lead), leads);
        if _mm256_testz_si256(other_leads, other_leads) == 0 {
            // A character outside U+0000..U+00FF (or U+0080..U+00BF): copy
            // the ASCII before it, then map it alone.
            let ascii = non_ascii.trailing_zeros() as usize;
            out.bytes.extend_from_slice(&block[..ascii]);
            pos += ascii;
            let Some(c) = text[pos..].chars().next() else {
                break;
            };
            let Some(byte) = index.byte(u32::from(c)) else {
                break;
            };
            out.bytes.push(byte);
            pos += c.len_utf8();
            continue;
        }
        // Only C3 leads: C3 xx is U+00C0..U+00FF, byte xx | 0x40. Drop the
        // leads and set bit 6 of the bytes after them.
        let mapped = _mm256_or_si256(v, _mm256_and_si256(_mm256_srli_epi16::<1>(v), bit6));
        let mask = _mm256_movemask_epi8(leads) as u32;
        let low = _mm256_castsi256_si128(mapped);
        let high = _mm256_extracti128_si256::<1>(mapped);
        for (quarter, lane) in [low, low, high, high].into_iter().enumerate() {
            let leads8 = ((mask >> (8 * quarter)) & 0xFF) as usize;
            let order = load128(&KEEP[quarter % 2][leads8]);
            out.put128(
                _mm_shuffle_epi8(lane, order),
                8 - leads8.count_ones() as usize,
            );
        }
        // A lead in the last byte is dropped here and its character is
        // mapped with the next block.
        pos += 32 - (mask >> 31) as usize;
    }
    pos
}

/// Converts a prefix of `src` from UTF-16BE, UTF-16LE or a single-byte
/// encoding to UTF-8. Returns the text and the input bytes consumed, or
/// `None` without AVX2 or for another kind.
pub(crate) fn prefix(kind: Kind, src: &[u8]) -> Option<(String, usize)> {
    if !std::is_x86_feature_detected!("avx2") {
        return None;
    }
    let mut out = Out::with_capacity(src.len() + src.len() / 2);
    // What the wider kernel takes, if the CPU has one.
    let done = match kind {
        #[cfg(pdfc_avx512)]
        Kind::Utf16Be => super::utf16_avx512::prefix::<true>(src, &mut out),
        #[cfg(pdfc_avx512)]
        Kind::Utf16Le => super::utf16_avx512::prefix::<false>(src, &mut out),
        _ => 0,
    };
    let rest = &src[done..];
    // SAFETY: the kernels need AVX2, detected above.
    #[allow(unsafe_code)]
    let pos = unsafe {
        match kind {
            Kind::Utf16Be => done + utf16::<true>(rest, &mut out),
            Kind::Utf16Le => done + utf16::<false>(rest, &mut out),
            Kind::SingleByte(index) => single_byte(src, index, &mut out),
            _ => return None,
        }
    };
    debug_assert!(pos <= src.len());
    Some((out.into_string(), pos))
}

/// Encodes a prefix of `text` as windows-1252 into `bytes`, given its
/// index. Returns the bytes of `text` consumed (on a character boundary),
/// or `None` without AVX2.
pub(crate) fn encode_latin(
    text: &str,
    bytes: &mut Vec<u8>,
    index: &SingleByteIndex,
) -> Option<usize> {
    if !std::is_x86_feature_detected!("avx2") {
        return None;
    }
    let mut out = Out {
        bytes: core::mem::take(bytes),
    };
    // SAFETY: `latin` needs AVX2, detected above.
    #[allow(unsafe_code)]
    let pos = unsafe { latin(text, index, &mut out) };
    *bytes = out.bytes;
    debug_assert!(text.is_char_boundary(pos));
    Some(pos)
}

#[cfg(test)]
mod tests {
    use crate::decoder::{BomHandling, Decoder};
    use crate::encoder::Encoder;
    use crate::encoding::{Encoding, Kind, UTF_16BE, UTF_16LE, WINDOWS_1252};

    /// The portable decoder alone.
    fn portable(encoding: &'static Encoding, bytes: &[u8]) -> (String, bool) {
        let mut text = String::new();
        let errors =
            Decoder::new(encoding, BomHandling::None).decode_to_string(bytes, &mut text, true);
        (text, errors)
    }

    fn check_decode(encoding: &'static Encoding, bytes: &[u8]) {
        if bytes.len() >= 16
            && let Some((text, pos)) = super::prefix(encoding.kind, bytes)
        {
            assert!(pos <= bytes.len());
            let (expected, _) = portable(encoding, &bytes[..pos]);
            assert_eq!(text, expected, "{} prefix of {pos}", encoding.name());
        }
        assert_eq!(
            encoding.decode_without_bom_handling(bytes),
            (
                portable(encoding, bytes).0.into(),
                portable(encoding, bytes).1
            ),
            "{} {:x?}",
            encoding.name(),
            &bytes[..bytes.len().min(64)]
        );
    }

    /// The AVX2 kernel alone, which the AVX-512 one hides on a CPU with both.
    fn check_avx2(bytes: &[u8]) {
        if !std::is_x86_feature_detected!("avx2") {
            return;
        }
        for (encoding, big_endian) in [(UTF_16BE, true), (UTF_16LE, false)] {
            let mut out = super::Out::with_capacity(0);
            // SAFETY: the kernels need AVX2, detected above.
            #[allow(unsafe_code)]
            let pos = unsafe {
                if big_endian {
                    super::utf16::<true>(bytes, &mut out)
                } else {
                    super::utf16::<false>(bytes, &mut out)
                }
            };
            assert_eq!(out.into_string(), portable(encoding, &bytes[..pos]).0);
        }
    }

    fn xorshift(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }

    #[test]
    fn utf16_matches_portable() {
        // Units from each class: ASCII, two-byte, three-byte, surrogates.
        let pool: [u16; 15] = [
            0x41, 0x7F, 0x80, 0xE9, 0x7FF, 0x800, 0x65E5, 0xFFFF, 0xD83D, 0xDE00, 0xDBFF, 0xDC00,
            0xD7FF, 0xDFFF, 0xE000,
        ];
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        for round in 0..4000 {
            let len = 8 + round % 120;
            // Mostly one class per run, so that every block path is taken.
            let classes = 1 + (round / 7) % pool.len();
            let mut units: Vec<u16> = (0..len)
                .map(|_| pool[(xorshift(&mut state) % classes as u64) as usize])
                .collect();
            if round % 5 == 0 {
                // A valid pair somewhere.
                let at = (xorshift(&mut state) % len as u64) as usize;
                units[at] = 0xD83D;
                if at + 1 < len {
                    units[at + 1] = 0xDE00;
                }
            }
            for (encoding, be) in [(UTF_16BE, true), (UTF_16LE, false)] {
                let mut bytes: Vec<u8> = units
                    .iter()
                    .flat_map(|&u| if be { u.to_be_bytes() } else { u.to_le_bytes() })
                    .collect();
                check_decode(encoding, &bytes);
                check_avx2(&bytes);
                bytes.pop();
                check_decode(encoding, &bytes);
            }
        }
    }

    #[test]
    fn single_byte_matches_portable_for_every_encoding() {
        let mut state = 0x1234_5678_9ABC_DEF1u64;
        for &encoding in Encoding::all() {
            if !matches!(encoding.kind, Kind::SingleByte(_)) {
                continue;
            }
            for round in 0..300 {
                let len = 16 + round % 90;
                let bytes: Vec<u8> = (0..len)
                    .map(|_| {
                        let byte = xorshift(&mut state) as u8;
                        // Long ASCII runs now and then.
                        if round % 3 == 0 { byte & 0x7F } else { byte }
                    })
                    .collect();
                check_decode(encoding, &bytes);
            }
            let every: Vec<u8> = (0..=255).collect();
            check_decode(encoding, &every);
        }
    }

    fn check_encode(text: &str) {
        let mut expected = Vec::new();
        let unmappable = Encoder::new(WINDOWS_1252).encode_from_str(text, &mut expected, true);
        let (bytes, encoding, got_unmappable) = WINDOWS_1252.encode(text);
        assert_eq!(encoding, WINDOWS_1252);
        assert_eq!(
            (bytes.as_ref(), got_unmappable),
            (&expected[..], unmappable),
            "{text:?}"
        );
        let Kind::SingleByte(index) = WINDOWS_1252.kind else {
            unreachable!("windows-1252 is a single-byte encoding")
        };
        let mut out = Vec::new();
        if let Some(pos) = super::encode_latin(text, &mut out, index) {
            let mut prefix = Vec::new();
            Encoder::new(WINDOWS_1252).encode_from_str(&text[..pos], &mut prefix, true);
            assert_eq!(out, prefix, "{text:?} prefix of {pos}");
        }
    }

    #[test]
    fn windows_1252_encode_matches_portable() {
        let pool = [
            'a', ' ', 'é', 'ß', 'ÿ', 'À', '\u{A0}', '§', '€', '\u{81}', '☃', '😀',
        ];
        let mut state = 0x0F0F_1234_5555_AAAAu64;
        for round in 0..3000 {
            let len = 4 + round % 80;
            let classes = 1 + (round / 5) % pool.len();
            let text: String = (0..len)
                .map(|_| pool[(xorshift(&mut state) % classes as u64) as usize])
                .collect();
            check_encode(&text);
        }
        // A C3 lead in the last byte of a block.
        for pad in 0..40 {
            check_encode(&("x".repeat(pad) + "éééééééééééééééééééé"));
        }
    }
}
