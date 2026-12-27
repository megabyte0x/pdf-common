//! UTF-8 validation and decoding on x86-64: picks the AVX-512 or AVX2 kernel
//! at run time, and uses the portable validator for what the kernels leave.

use std::borrow::Cow;

#[cfg(pdfc_avx512)]
use super::utf8_avx512;
use super::{STEP_BYTES, boundary_at_or_before, step_utf8_scalar, utf8_avx2};
use crate::sink::REPLACEMENT_UTF8;
use crate::utf8::valid_up_to_portable;

/// A vector kernel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Level {
    /// 64-byte vectors (AVX-512 F, BW and VBMI).
    #[cfg(pdfc_avx512)]
    Avx512,
    /// 32-byte vectors.
    Avx2,
}

impl Level {
    /// Every kernel, widest first.
    pub(crate) const ALL: &[Level] = &[
        #[cfg(pdfc_avx512)]
        Level::Avx512,
        Level::Avx2,
    ];

    /// Whether this CPU can run the kernel.
    #[inline]
    pub(crate) fn is_supported(self) -> bool {
        match self {
            #[cfg(pdfc_avx512)]
            Level::Avx512 => {
                std::is_x86_feature_detected!("avx512f")
                    && std::is_x86_feature_detected!("avx512bw")
                    && std::is_x86_feature_detected!("avx512vbmi")
            }
            Level::Avx2 => std::is_x86_feature_detected!("avx2"),
        }
    }

    /// The widest kernel this CPU can run.
    #[inline]
    pub(crate) fn detect() -> Option<Level> {
        Level::ALL
            .iter()
            .copied()
            .find(|level| level.is_supported())
    }
}

/// Validates `bytes` and returns the length of its longest well-formed
/// prefix, or `None` when no kernel can run or the input is short.
#[inline]
pub(crate) fn valid_up_to(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < STEP_BYTES {
        return None;
    }
    Some(valid_up_to_with(Level::detect()?, bytes))
}

/// [`valid_up_to`] with a given kernel; the portable validator when the CPU
/// cannot run it.
pub(crate) fn valid_up_to_with(level: Level, bytes: &[u8]) -> usize {
    let scanned = match level {
        // SAFETY: `scan` needs AVX-512 F, BW and VBMI, detected in the guard.
        #[cfg(pdfc_avx512)]
        #[allow(unsafe_code)]
        Level::Avx512 if level.is_supported() => unsafe { utf8_avx512::scan(bytes) },
        // SAFETY: `scan` needs AVX2, detected in the guard.
        #[allow(unsafe_code)]
        Level::Avx2 if level.is_supported() => unsafe { utf8_avx2::scan(bytes) },
        _ => Ok(0),
    };
    let restart = match scanned {
        Ok(checked) => {
            debug_assert!(checked <= bytes.len());
            if checked == bytes.len() && bytes.last().is_none_or(u8::is_ascii) {
                return checked;
            }
            boundary_at_or_before(bytes, checked)
        }
        Err(fail) => {
            debug_assert!(fail < bytes.len());
            boundary_at_or_before(bytes, fail)
        }
    };
    // The portable validator stops at the first error, which is at most a
    // few bytes past `restart` after `Err`.
    restart + valid_up_to_portable(&bytes[restart..])
}

/// The Standard's UTF-8 decode without BOM: borrows well-formed input, and
/// otherwise replaces each maximal subpart of an ill-formed sequence with
/// U+FFFD.
#[inline]
pub(crate) fn decode(bytes: &[u8]) -> (Cow<'_, str>, bool) {
    let valid = crate::utf8::utf8_valid_up_to(bytes);
    debug_assert_eq!(valid, valid_up_to_portable(bytes));
    if valid == bytes.len() {
        // SAFETY: `utf8_valid_up_to` found all of `bytes` well formed.
        #[allow(unsafe_code)]
        let text = unsafe { core::str::from_utf8_unchecked(bytes) };
        return (Cow::Borrowed(text), false);
    }
    (Cow::Owned(decode_lossy(bytes, valid)), true)
}

/// Decodes `bytes`, whose first error is at `valid`, replacing errors.
#[inline(never)]
fn decode_lossy(bytes: &[u8], mut valid: usize) -> String {
    debug_assert!(valid < bytes.len());
    let extra = (bytes.len() / 8).saturating_add(128);
    let mut buf = Vec::with_capacity(bytes.len().saturating_add(extra));
    let mut rest = bytes;
    // Each pass consumes at least one byte.
    for _ in 0..=bytes.len() {
        debug_assert!(valid < rest.len());
        let step = step_utf8_scalar(&rest[valid..]);
        debug_assert!(step.is_err(), "valid_up_to stopped at a well-formed scalar");
        let skip = step.err().unwrap_or(1);
        buf.extend_from_slice(&rest[..valid]);
        buf.extend_from_slice(&REPLACEMENT_UTF8);
        rest = &rest[valid + skip..];
        if rest.is_empty() {
            break;
        }
        valid = crate::utf8::utf8_valid_up_to(rest);
        if valid == rest.len() {
            buf.extend_from_slice(rest);
            break;
        }
    }
    debug_assert!(core::str::from_utf8(&buf).is_ok());
    // SAFETY: `buf` holds well-formed prefixes found by `utf8_valid_up_to`
    // and the UTF-8 encoding of U+FFFD, so it is well formed.
    #[allow(unsafe_code)]
    unsafe {
        String::from_utf8_unchecked(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels() -> impl Iterator<Item = Level> {
        Level::ALL
            .iter()
            .copied()
            .filter(|level| level.is_supported())
    }

    /// The kernel's own scan.
    fn scan(level: Level, bytes: &[u8]) -> Result<usize, usize> {
        assert!(level.is_supported());
        match level {
            // SAFETY: `scan` needs AVX-512 F, BW and VBMI, checked above.
            #[cfg(pdfc_avx512)]
            #[allow(unsafe_code)]
            Level::Avx512 => unsafe { utf8_avx512::scan(bytes) },
            // SAFETY: `scan` needs AVX2, checked above.
            #[allow(unsafe_code)]
            Level::Avx2 => unsafe { utf8_avx2::scan(bytes) },
        }
    }

    fn check(bytes: &[u8]) {
        let expected = valid_up_to_portable(bytes);
        for level in levels() {
            assert_eq!(
                valid_up_to_with(level, bytes),
                expected,
                "{level:?} {:x?}",
                &bytes[..bytes.len().min(80)]
            );
        }
    }

    #[test]
    fn every_kernel_matches_portable_around_blocks() {
        let text = "a\u{E9}\u{20AC}\u{1F600}b\u{7FF}\u{FFFF}\u{10000}\u{10FFFF}".repeat(40);
        let base = text.as_bytes();
        let replacements = [0x80u8, 0xBF, 0xC0, 0xC2, 0xE0, 0xED, 0xF0, 0xF4, 0xF5, 0xFF];
        // Errors at every offset of the first two blocks and the step tail.
        for at in 0..base.len().min(700) {
            for &byte in &replacements {
                let mut bytes = base.to_vec();
                bytes[at] = byte;
                check(&bytes);
            }
            check(&base[at..]);
        }
        // ASCII blocks around a sequence cut at a block start.
        let mut ascii = vec![b'x'; 1024];
        for cut in [63usize, 64, 319, 320, 575, 576] {
            for lead in [0xC3u8, 0xE2, 0xF0] {
                ascii.fill(b'x');
                ascii[cut] = lead;
                check(&ascii);
                ascii[cut + 1] = 0x82;
                check(&ascii);
            }
        }
    }

    #[test]
    fn every_alignment_matches_portable() {
        // The kernels re-align after the first step: errors around that
        // point, for every address modulo 64.
        let text = "a\u{E9}\u{20AC}\u{1F600}".repeat(40);
        let base = text.as_bytes();
        let mut store = vec![0u8; base.len() + STEP_BYTES];
        for shift in 0..STEP_BYTES {
            let buf = &mut store[shift..shift + base.len()];
            buf.copy_from_slice(base);
            check(buf);
            // No false alarm where the kernels re-align, which would cost
            // a portable re-check.
            for level in levels() {
                let scanned = scan(level, buf);
                assert!(
                    scanned.is_ok_and(|checked| checked + STEP_BYTES > buf.len()),
                    "{level:?} shift {shift}: {scanned:?}"
                );
            }
            for at in 0..2 * STEP_BYTES + 2 {
                for byte in [0x80u8, 0xC3, 0xE2, 0xF0, 0x41] {
                    let saved = buf[at];
                    buf[at] = byte;
                    check(buf);
                    buf[at] = saved;
                }
            }
        }
    }

    #[test]
    fn lossy_decode_matches_std_lossy() {
        let text = "Grüße \u{65E5}\u{672C} \u{1F600} plain ascii text ".repeat(30);
        let base = text.as_bytes();
        for stride in [1usize, 2, 3, 7, 61, 64, 65, 300] {
            let mut damaged = base.to_vec();
            for byte in damaged.iter_mut().step_by(stride) {
                *byte = 0x80;
            }
            for bytes in [damaged.as_slice(), &damaged[..damaged.len() - 2]] {
                let (text, errors) = decode(bytes);
                assert_eq!(text, String::from_utf8_lossy(bytes), "stride {stride}");
                assert_eq!(errors, core::str::from_utf8(bytes).is_err());
            }
        }
    }
}
