//! Whole-buffer kernels for little-endian `AArch64` with baseline NEON.
use crate::encoding::Kind;
use crate::single_byte::SingleByteIndex;
use crate::tables::single_byte::WINDOWS_1252_DECODE;
use core::arch::aarch64::{
    uint8x16_t, uint8x16x2_t, uint16x8_t, vaddv_u8, vand_u8, vandq_u8, vandq_u16, vbicq_u8,
    vbslq_u16, vceqq_u8, vceqq_u16, vcgeq_u8, vcgeq_u16, vcombine_u8, vcreate_u64, vdup_n_u8,
    vdupq_n_u8, vdupq_n_u16, vextq_u8, vget_high_u8, vget_low_u8, vld1q_u8, vmaxvq_u8, vmaxvq_u16,
    vmovl_high_u8, vmovl_u8, vmovn_high_u16, vmovn_u16, vorr_u8, vorrq_u8, vorrq_u16, vqtbl1q_u8,
    vqtbl2q_u8, vreinterpret_u8_u64, vreinterpretq_u8_u16, vreinterpretq_u16_u8, vrev16q_u8,
    vshlq_n_u16, vshrn_n_u16, vshrq_n_u8, vshrq_n_u16, vst1q_u8, vsubq_u16,
};

const LANES: usize = 8;
const _: () = assert!(size_of::<uint16x8_t>() == LANES * 2);

/// Each pair holds a possible lead followed by a mandatory final byte.
static PACK: [[u8; 16]; 256] = {
    let mut table = [[255; 16]; 256];
    let mut mask = 0;
    while mask < 256 {
        let mut n = 0;
        let mut lane = 0;
        while lane < LANES {
            if mask & (1 << lane) != 0 {
                table[mask][n] = (lane * 2) as u8;
                n += 1;
            }
            table[mask][n] = (lane * 2 + 1) as u8;
            n += 1;
            lane += 1;
        }
        mask += 1;
    }
    table
};

#[inline]
#[target_feature(enable = "neon")]
fn load(bytes: &[u8; 16]) -> uint8x16_t {
    // SAFETY: One full vector is readable, with no alignment requirement.
    #[allow(unsafe_code)]
    unsafe {
        vld1q_u8(bytes.as_ptr())
    }
}

#[inline]
#[target_feature(enable = "neon")]
fn append(out: &mut Vec<u8>, bytes: uint8x16_t, len: usize) {
    debug_assert!(len <= 16);
    let mut block = [0; 16];
    // SAFETY: The local array holds exactly one vector.
    #[allow(unsafe_code)]
    unsafe {
        vst1q_u8(block.as_mut_ptr(), bytes);
    }
    let start = out.len();
    out.extend_from_slice(&block);
    out.truncate(start + len);
}

#[inline]
#[target_feature(enable = "neon")]
fn pack_short(out: &mut Vec<u8>, units: uint16x8_t) {
    let wide = vcgeq_u16(units, vdupq_n_u16(128));
    let weights = vreinterpret_u8_u64(vcreate_u64(0x8040_2010_0804_0201));
    let mask = vaddv_u8(vand_u8(vmovn_u16(wide), weights));
    let leads = vorrq_u16(vshrq_n_u16::<6>(units), vdupq_n_u16(0xc0));
    let tails = vbslq_u16(
        wide,
        vorrq_u16(vandq_u16(units, vdupq_n_u16(63)), vdupq_n_u16(128)),
        units,
    );
    let pairs = vorrq_u16(leads, vshlq_n_u16::<8>(tails));
    let packed = vqtbl1q_u8(vreinterpretq_u8_u16(pairs), load(&PACK[mask as usize]));
    append(out, packed, LANES + mask.count_ones() as usize);
}

/// Indices into eight leads, eight middle bytes and eight final bytes.
/// ASCII lanes need only the final byte.
static PACK_LONG: [[[u8; 16]; 2]; 256] = {
    let mut table = [[[255; 16]; 2]; 256];
    let mut mask = 0;
    while mask < 256 {
        let mut n = 0;
        let mut lane = 0;
        while lane < LANES {
            if mask & (1 << lane) != 0 {
                table[mask][n / 16][n % 16] = lane as u8;
                n += 1;
                table[mask][n / 16][n % 16] = lane as u8 + 8;
                n += 1;
            }
            table[mask][n / 16][n % 16] = lane as u8 + 16;
            n += 1;
            lane += 1;
        }
        mask += 1;
    }
    table
};

#[inline]
#[target_feature(enable = "neon")]
fn pack_three(out: &mut Vec<u8>, units: uint16x8_t) {
    let lead = vorr_u8(vmovn_u16(vshrq_n_u16::<12>(units)), vdup_n_u8(0xe0));
    let middle = vorr_u8(
        vand_u8(vshrn_n_u16::<6>(units), vdup_n_u8(63)),
        vdup_n_u8(128),
    );
    let tail = vorr_u8(vand_u8(vmovn_u16(units), vdup_n_u8(63)), vdup_n_u8(128));
    let wide = vmovn_u16(vcgeq_u16(units, vdupq_n_u16(2048)));
    let weights = vreinterpret_u8_u64(vcreate_u64(0x8040_2010_0804_0201));
    let mask = vaddv_u8(vand_u8(wide, weights));
    let last = core::arch::aarch64::vbsl_u8(wide, tail, vmovn_u16(units));
    let data = uint8x16x2_t(vcombine_u8(lead, middle), vcombine_u8(last, last));
    let controls = &PACK_LONG[mask as usize];
    let len = LANES + 2 * mask.count_ones() as usize;
    append(out, vqtbl2q_u8(data, load(&controls[0])), len.min(16));
    if len > 16 {
        append(out, vqtbl2q_u8(data, load(&controls[1])), len - 16);
    }
}

#[inline]
#[target_feature(enable = "neon")]
fn units<const BE: bool>(block: &[u8; 16]) -> uint16x8_t {
    let raw = load(block);
    vreinterpretq_u16_u8(if BE { vrev16q_u8(raw) } else { raw })
}

#[inline]
#[target_feature(enable = "neon")]
fn ascii_or_three_bytes(units: uint16x8_t) -> bool {
    // Wrapping subtraction maps U+0080..U+07FF to 0..1920.
    // Surrogates share the high five bits of U+D800.
    let two = vcgeq_u16(
        vdupq_n_u16(0x7ff - 0x80),
        vsubq_u16(units, vdupq_n_u16(0x80)),
    );
    let surrogate = vceqq_u16(vshrq_n_u16::<11>(units), vdupq_n_u16(0xd800 >> 11));
    vmaxvq_u16(vorrq_u16(two, surrogate)) == 0
}

#[target_feature(enable = "neon")]
fn utf16<const BE: bool>(src: &[u8], out: &mut Vec<u8>) -> usize {
    let mut pos = 0;
    while let Some(block) = src[pos..].first_chunk::<16>() {
        let a = units::<BE>(block);
        let max = vmaxvq_u16(a);
        if max < 128
            && let Some(next) = src[pos + 16..].first_chunk::<16>()
        {
            let b = units::<BE>(next);
            if vmaxvq_u16(b) < 128 {
                append(out, vmovn_high_u16(vmovn_u16(a), b), 16);
                pos += 32;
                continue;
            }
        }
        if max < 2048 {
            pack_short(out, a);
        } else if ascii_or_three_bytes(a) {
            pack_three(out, a);
        } else {
            // Consume the mixed block once, stopping before a surrogate.
            for pair in block.as_chunks::<2>().0 {
                let unit = if BE {
                    u16::from_be_bytes(*pair)
                } else {
                    u16::from_le_bytes(*pair)
                };
                let Some(c) = char::from_u32(u32::from(unit)) else {
                    return pos;
                };
                out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
                pos += 2;
            }
            continue;
        }
        pos += 16;
    }
    pos
}

#[target_feature(enable = "neon")]
fn latin(src: &[u8], out: &mut Vec<u8>) -> usize {
    let mut pos = 0;
    while let Some(block) = src[pos..].first_chunk::<16>() {
        let bytes = load(block);
        if vmaxvq_u8(bytes) < 128 {
            append(out, bytes, 16);
        } else if vmaxvq_u8(vceqq_u8(vshrq_n_u8::<5>(bytes), vdupq_n_u8(4))) == 0 {
            pack_short(out, vmovl_u8(vget_low_u8(bytes)));
            pack_short(out, vmovl_high_u8(bytes));
        } else {
            for &byte in block {
                if byte < 128 {
                    out.push(byte);
                } else {
                    let c = crate::sink::bmp_char(WINDOWS_1252_DECODE[(byte - 128) as usize]);
                    out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
                }
            }
        }
        pos += 16;
    }
    pos
}

pub(crate) fn prefix(kind: Kind, src: &[u8]) -> (String, usize) {
    let mut out = Vec::with_capacity(src.len() + src.len() / 2);
    // SAFETY: This module is compiled only with baseline NEON.
    #[allow(unsafe_code)]
    let pos = unsafe {
        match kind {
            Kind::Utf16Be => utf16::<true>(src, &mut out),
            Kind::Utf16Le => utf16::<false>(src, &mut out),
            Kind::SingleByte(index)
                if std::ptr::eq(index.decode, &raw const WINDOWS_1252_DECODE) =>
            {
                latin(src, &mut out)
            }
            _ => unreachable!(),
        }
    };
    debug_assert!(core::str::from_utf8(&out).is_ok());
    // SAFETY: Short lanes contain ASCII or U+0080..U+07FF. Three-byte
    // lanes exclude surrogates and values below U+0800. Other scalars
    // use char::encode_utf8. Only complete lanes are retained.
    #[allow(unsafe_code)]
    let text = unsafe { String::from_utf8_unchecked(out) };
    (text, pos)
}

/// Remove two-byte leads and retain the transformed continuation bytes.
static KEEP: [[u8; 16]; 256] = {
    let mut table = [[255; 16]; 256];
    let mut mask = 0;
    while mask < 256 {
        let mut n = 0;
        let mut lane = 0;
        while lane < 8 {
            if mask & (1 << lane) == 0 {
                table[mask][n] = lane as u8;
                n += 1;
            }
            lane += 1;
        }
        mask += 1;
    }
    table
};

pub(crate) fn encode_latin(text: &str, out: &mut Vec<u8>, index: &SingleByteIndex) -> usize {
    // SAFETY: This module is compiled only with baseline NEON.
    #[allow(unsafe_code)]
    unsafe {
        encode_blocks(text, out, index)
    }
}

#[target_feature(enable = "neon")]
fn encode_blocks(text: &str, out: &mut Vec<u8>, index: &SingleByteIndex) -> usize {
    let mut pos = 0;
    while let Some(block) = text.as_bytes()[pos..].first_chunk::<16>() {
        let bytes = load(block);
        if vmaxvq_u8(bytes) < 128 {
            append(out, bytes, 16);
            pos += 16;
            continue;
        }
        let leads = vcgeq_u8(bytes, vdupq_n_u8(192));
        let special = vbicq_u8(leads, vceqq_u8(bytes, vdupq_n_u8(195)));
        if vmaxvq_u8(special) != 0 {
            let ascii = block.iter().take_while(|b| b.is_ascii()).count();
            out.extend_from_slice(&block[..ascii]);
            pos += ascii;
            let Some(c) = text[pos..].chars().next() else {
                unreachable!()
            };
            let Some(byte) = index.byte(c as u32) else {
                break;
            };
            out.push(byte);
            pos += c.len_utf8();
            continue;
        }
        let weights = vreinterpret_u8_u64(vcreate_u64(0x8040_2010_0804_0201));
        let lo = vaddv_u8(vand_u8(vget_low_u8(leads), weights));
        let hi = vaddv_u8(vand_u8(vget_high_u8(leads), weights));
        // UTF-8 C3 xx maps to xx | 0x40. Leave an incomplete lead for
        // the next block so every iteration starts on a scalar boundary.
        let mapped = vorrq_u8(bytes, vshrq_n_u8::<1>(vandq_u8(bytes, vdupq_n_u8(128))));
        let upper = vextq_u8::<8>(mapped, mapped);
        append(
            out,
            vqtbl1q_u8(mapped, load(&KEEP[lo as usize])),
            8 - lo.count_ones() as usize,
        );
        append(
            out,
            vqtbl1q_u8(upper, load(&KEEP[hi as usize])),
            8 - hi.count_ones() as usize,
        );
        pos += 16 - usize::from(hi >> 7);
    }
    pos
}
