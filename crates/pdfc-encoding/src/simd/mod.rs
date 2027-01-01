//! UTF-8 validation with AVX2 or NEON, after the "lookup" algorithm of J. Keiser
//! and D. Lemire, *Validating UTF-8 In Less Than One Instruction Per Byte*
//! (Software: Practice and Experience 51(5), 2021).
//!
//! Every error in UTF-8 shows in a pair of adjacent bytes, except a missing
//! or extra third or fourth byte. For each byte the kernel looks up three
//! 16-entry tables, by the high and low nibble of the previous byte and the
//! high nibble of the byte itself, and ANDs them: each bit of the result is
//! one class of error, written as a condition on those three nibbles.
//! [`CLASS_TOO_SHORT`] and the other constants below list the classes; the
//! tables are built from them at compile time.
//!
//! Bit 7 instead marks "a continuation byte after a continuation byte",
//! which is right exactly when the byte two back is a three- or four-byte
//! lead or the byte three back is a four-byte lead. That is computed with
//! two saturating subtractions and compared with bit 7.
//!
//! The portable validator restarts at a character boundary before the
//! first failing lane (NEON, AVX2, AVX-512) or partial tail.

#[cfg(target_arch = "x86_64")]
mod utf8_avx2;
// `build.rs` sets `pdfc_avx512` only on compilers (1.89+) that have the
// AVX-512 intrinsics.
#[cfg(all(target_arch = "x86_64", pdfc_avx512))]
#[clippy::msrv = "1.89"]
pub(crate) mod short_avx512;
#[cfg(all(target_arch = "x86_64", pdfc_avx512))]
#[clippy::msrv = "1.89"]
mod utf16_avx512;
#[cfg(all(target_arch = "x86_64", pdfc_avx512))]
#[clippy::msrv = "1.89"]
mod utf8_avx512;
#[cfg(target_arch = "x86_64")]
mod utf8_x86;
#[cfg(target_arch = "x86_64")]
pub(crate) use utf8_x86::{decode, valid_up_to};
#[cfg(target_arch = "x86_64")]
pub(crate) mod transcode_x86;
#[cfg(target_arch = "aarch64")]
mod utf8_neon;
#[cfg(target_arch = "aarch64")]
pub(crate) use utf8_neon::{decode, valid_up_to};

const STEP_BYTES: usize = 64;
/// Most continuation bytes a scalar can have.
const CONTINUATION_BYTES_MAX: usize = 3;
/// Longest UTF-8 encoding of a scalar.
const SCALAR_BYTES_MAX: usize = 4;

/// A two-byte condition: the allowed high nibbles of the first byte, low
/// nibbles of the first byte and high nibbles of the second byte, each as a
/// 16-bit set.
struct Class {
    bit: u8,
    first_high: u16,
    first_low: u16,
    second_high: u16,
}

const fn nibbles(from: u8, to: u8) -> u16 {
    let mut set = 0u16;
    let mut n = from;
    while n <= to {
        set |= 1 << n;
        n += 1;
    }
    set
}

const ALL: u16 = 0xFFFF;
const ASCII: u16 = nibbles(0x0, 0x7);
const CONTINUATION: u16 = nibbles(0x8, 0xB);
const LEAD: u16 = nibbles(0xC, 0xF);

/// A lead byte followed by a byte that is not a continuation byte.
const CLASS_TOO_SHORT: Class = Class {
    bit: 1 << 0,
    first_high: LEAD,
    first_low: ALL,
    second_high: ASCII | LEAD,
};
/// An ASCII byte followed by a continuation byte.
const CLASS_TOO_LONG: Class = Class {
    bit: 1 << 1,
    first_high: ASCII,
    first_low: ALL,
    second_high: CONTINUATION,
};
/// C0 or C1 (an overlong two-byte form) followed by a continuation byte.
const CLASS_OVERLONG_2: Class = Class {
    bit: 1 << 2,
    first_high: 1 << 0xC,
    first_low: nibbles(0, 1),
    second_high: CONTINUATION,
};
/// E0 followed by 80..9F (an overlong three-byte form).
const CLASS_OVERLONG_3: Class = Class {
    bit: 1 << 3,
    first_high: 1 << 0xE,
    first_low: 1 << 0,
    second_high: nibbles(0x8, 0x9),
};
/// ED followed by A0..BF (a surrogate).
const CLASS_SURROGATE: Class = Class {
    bit: 1 << 4,
    first_high: 1 << 0xE,
    first_low: 1 << 0xD,
    second_high: nibbles(0xA, 0xB),
};
/// F0 followed by 80..8F (an overlong four-byte form), or F5..FF followed
/// by 80..8F (above U+10FFFF or not a lead at all).
const CLASS_F_THEN_8: Class = Class {
    bit: 1 << 5,
    first_high: 1 << 0xF,
    first_low: 1 << 0 | nibbles(0x5, 0xF),
    second_high: 1 << 0x8,
};
/// F4..FF followed by 90..BF (above U+10FFFF or not a lead at all).
const CLASS_TOO_LARGE: Class = Class {
    bit: 1 << 6,
    first_high: 1 << 0xF,
    first_low: nibbles(0x4, 0xF),
    second_high: nibbles(0x9, 0xB),
};
/// A continuation byte followed by a continuation byte (bit 7, compared
/// with the lead two or three bytes back).
const CLASS_TWO_CONTINUATIONS: Class = Class {
    bit: 1 << 7,
    first_high: CONTINUATION,
    first_low: ALL,
    second_high: CONTINUATION,
};

const CLASSES: [Class; 8] = [
    CLASS_TOO_SHORT,
    CLASS_TOO_LONG,
    CLASS_OVERLONG_2,
    CLASS_OVERLONG_3,
    CLASS_SURROGATE,
    CLASS_F_THEN_8,
    CLASS_TOO_LARGE,
    CLASS_TWO_CONTINUATIONS,
];

/// Which part of a [`Class`] a table is built from.
#[derive(Clone, Copy)]
enum Part {
    FirstHigh,
    FirstLow,
    SecondHigh,
}

const fn table(part: Part) -> [i8; 16] {
    let mut out = [0i8; 16];
    let mut nibble = 0;
    while nibble < 16 {
        let mut bits = 0u8;
        let mut index = 0;
        while index < CLASSES.len() {
            let class = &CLASSES[index];
            let set = match part {
                Part::FirstHigh => class.first_high,
                Part::FirstLow => class.first_low,
                Part::SecondHigh => class.second_high,
            };
            if set & (1 << nibble) != 0 {
                bits |= class.bit;
            }
            index += 1;
        }
        out[nibble] = bits as i8;
        nibble += 1;
    }
    out
}

const FIRST_HIGH: [i8; 16] = table(Part::FirstHigh);
const FIRST_LOW: [i8; 16] = table(Part::FirstLow);
const SECOND_HIGH: [i8; 16] = table(Part::SecondHigh);

const _: () = {
    // Each class has its own bit.
    let mut seen = 0u8;
    let mut index = 0;
    while index < CLASSES.len() {
        assert!(CLASSES[index].bit.is_power_of_two() && seen & CLASSES[index].bit == 0);
        seen |= CLASSES[index].bit;
        index += 1;
    }
    #[cfg(target_arch = "x86_64")]
    assert!(STEP_BYTES == 2 * size_of::<std::arch::x86_64::__m256i>());
    #[cfg(target_arch = "aarch64")]
    assert!(STEP_BYTES == 4 * size_of::<std::arch::aarch64::uint8x16_t>());
};

/// A position at or before `pos` where a character starts and before which
/// the input is known to be well formed, given that `bytes[..pos]` passed
/// the vector checks (which do not see a sequence cut by `pos`).
fn boundary_at_or_before(bytes: &[u8], pos: usize) -> usize {
    let mut back = 1;
    while back <= 3 && back <= pos {
        let byte = bytes[pos - back];
        if byte < 0x80 {
            return pos;
        }
        if byte >= 0xC0 {
            return pos - back;
        }
        back += 1;
    }
    pos
}

/// Decodes one UTF-8 scalar from the start of `s`: returns `Ok(scalar_len)`
/// (`1..=4`) when well formed, or `Err(maximal_subpart_len)` (`1..=3`) on error.
#[inline(always)]
pub(crate) fn step_utf8_scalar(s: &[u8]) -> Result<usize, usize> {
    debug_assert_ne!(s, []);
    let b0 = s[0];
    let res = match b0 {
        0x00..=0x7f => Ok(1),
        0xc2..=0xdf => {
            if s.len() < 2 || (s[1] & 0xc0) != 0x80 {
                Err(1)
            } else {
                Ok(2)
            }
        }
        0xe0..=0xef => {
            let (lo, hi) = match b0 {
                0xe0 => (0xa0, 0xbf),
                0xed => (0x80, 0x9f),
                _ => (0x80, 0xbf),
            };
            if s.len() < 2 || s[1] < lo || s[1] > hi {
                Err(1)
            } else if s.len() < 3 || (s[2] & 0xc0) != 0x80 {
                Err(2)
            } else {
                Ok(3)
            }
        }
        0xf0..=0xf4 => {
            let (lo, hi) = match b0 {
                0xf0 => (0x90, 0xbf),
                0xf4 => (0x80, 0x8f),
                _ => (0x80, 0xbf),
            };
            if s.len() < 2 || s[1] < lo || s[1] > hi {
                Err(1)
            } else if s.len() < 3 || (s[2] & 0xc0) != 0x80 {
                Err(2)
            } else if s.len() < 4 || (s[3] & 0xc0) != 0x80 {
                Err(3)
            } else {
                Ok(4)
            }
        }
        _ => Err(1),
    };
    match res {
        Ok(n) => {
            debug_assert!((1..=SCALAR_BYTES_MAX).contains(&n));
            debug_assert!(n <= s.len());
        }
        Err(skip) => {
            debug_assert!((1..=CONTINUATION_BYTES_MAX).contains(&skip));
            debug_assert!(skip <= s.len());
        }
    }
    res
}

/// Finds `(valid_prefix_len, invalid_maximal_subpart_len)` starting from a
/// scalar boundary `restart` near a known error in `rest`.
#[cfg(target_arch = "aarch64")]
#[inline(always)]
pub(crate) fn resolve_local_error(rest: &[u8], restart: usize) -> (usize, usize) {
    debug_assert!(restart <= rest.len());
    let mut pos = restart;
    let max_scalars = rest.len() - restart;
    for _ in 0..max_scalars {
        if pos >= rest.len() {
            break;
        }
        match step_utf8_scalar(&rest[pos..]) {
            Ok(n) => pos += n,
            Err(skip) => return (pos, skip),
        }
    }
    (rest.len(), 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utf8::valid_up_to_portable;

    fn check(bytes: &[u8]) {
        #[cfg(target_arch = "x86_64")]
        for &level in utf8_x86::Level::ALL {
            if level.is_supported() {
                assert_eq!(
                    utf8_x86::valid_up_to_with(level, bytes),
                    valid_up_to_portable(bytes),
                    "{level:?} {:x?}",
                    &bytes[..bytes.len().min(80)]
                );
            }
        }
        if let Some(got) = valid_up_to(bytes) {
            assert_eq!(
                got,
                valid_up_to_portable(bytes),
                "{:x?}",
                &bytes[..bytes.len().min(80)]
            );
        }
    }

    #[test]
    fn byte_pairs_across_step_boundary_match_portable() {
        let mut input = [b'x'; 2 * STEP_BYTES];
        for pair in 0..=u16::MAX {
            input[STEP_BYTES - 1..=STEP_BYTES].copy_from_slice(&pair.to_be_bytes());
            check(&input);
        }
    }

    #[test]
    fn byte_pairs_across_block_boundaries_match_portable() {
        // A first step, two four-step blocks and a step tail, as the
        // AVX-512 kernel walks them: a step boundary inside a block, the
        // boundary between blocks and the one before the tail.
        let mut input = [b'x'; 10 * STEP_BYTES];
        for at in [2 * STEP_BYTES, 5 * STEP_BYTES, 9 * STEP_BYTES] {
            for pair in 0..=u16::MAX {
                input[at - 1..=at].copy_from_slice(&pair.to_be_bytes());
                check(&input);
            }
            input.fill(b'x');
        }
    }

    #[test]
    fn decode_and_prefix_agree_at_vector_and_tail_boundaries() {
        for offset in 0..STEP_BYTES {
            let mut input = vec![b'a'; STEP_BYTES + offset];
            input.extend_from_slice("é€😀".as_bytes());
            let end = input.len();
            input.resize(end + STEP_BYTES, b'z');
            for len in (end - 9..=end).chain([input.len()]) {
                let bytes = &input[..len];
                check(bytes);
                let (text, errors) = crate::UTF_8.decode_without_bom_handling(bytes);
                assert_eq!(text, String::from_utf8_lossy(bytes));
                assert_eq!(errors, core::str::from_utf8(bytes).is_err());
                assert_eq!(matches!(text, std::borrow::Cow::Borrowed(_)), !errors);
            }
        }
    }

    #[test]
    fn tables_match_the_classes() {
        // E0 9F: overlong three-byte form; ED A0: surrogate; F4 90: too large.
        assert_ne!(FIRST_HIGH[0xE] & FIRST_LOW[0x0] & SECOND_HIGH[0x9], 0);
        assert_ne!(FIRST_HIGH[0xE] & FIRST_LOW[0xD] & SECOND_HIGH[0xA], 0);
        assert_ne!(FIRST_HIGH[0xF] & FIRST_LOW[0x4] & SECOND_HIGH[0x9], 0);
        // Valid pairs give nothing but bit 7.
        for pair in [
            [0xC2u8, 0x80],
            [0xE0, 0xA0],
            [0xED, 0x9F],
            [0xF0, 0x90],
            [0xF4, 0x8F],
            [0x41, 0x42],
        ] {
            let bits = FIRST_HIGH[usize::from(pair[0] >> 4)]
                & FIRST_LOW[usize::from(pair[0] & 15)]
                & SECOND_HIGH[usize::from(pair[1] >> 4)];
            assert_eq!(bits, 0, "{pair:x?}");
        }
    }

    #[test]
    fn every_error_in_every_position_matches_portable() {
        let text = "a\u{E9}\u{20AC}\u{1F600}b\u{7FF}\u{FFFF}\u{10000}\u{10FFFF}".repeat(20);
        let base = text.as_bytes();
        check(base);
        let replacements = [
            0x80u8, 0xBF, 0xC0, 0xC1, 0xC2, 0xE0, 0xED, 0xEF, 0xF0, 0xF4, 0xF5, 0xFF, 0x41,
        ];
        for at in 0..base.len().min(200) {
            for &byte in &replacements {
                let mut bytes = base.to_vec();
                bytes[at] = byte;
                check(&bytes);
                bytes.truncate(at + 1);
                bytes.resize(at + 1 + (at % 70), b'x');
                check(&bytes);
            }
            check(&base[..at]);
            check(&base[at..]);
        }
    }

    #[test]
    fn random_bytes_match_portable() {
        let mut state = 0x1234_5678_9ABC_DEF0u64;
        for round in 0..3000 {
            let len = 64 + round % 300;
            let mut bytes = Vec::with_capacity(len);
            for _ in 0..len {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                // Mostly valid-looking bytes, sometimes anything.
                let byte = state as u8;
                bytes.push(if round % 3 == 0 { byte } else { byte & 0x7F });
            }
            let at = (state >> 20) as usize % len;
            bytes[at] = (state >> 40) as u8 | 0x80;
            check(&bytes);
        }
    }
}

#[cfg(all(
    target_arch = "aarch64",
    target_endian = "little",
    target_feature = "neon"
))]
pub(crate) mod transcode;
