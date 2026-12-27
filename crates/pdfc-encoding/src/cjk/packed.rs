//! Direct pair classification for whole-buffer decoding.
use super::{gb18030, japanese};

type Pairs = [[u8; 4]; 1 << 15];
static GBK: Pairs = pairs(false);
static SHIFT_JIS: Pairs = pairs(true);

/// The lead high bit is implicit. A zero length returns control to
/// the streaming decoder at the first unconsumed byte.
#[allow(
    clippy::large_stack_arrays,
    reason = "Only evaluated in static initializers"
)]
const fn pairs(japanese: bool) -> Pairs {
    let mut table = [[0; 4]; 1 << 15];
    let mut i = 0;
    while i < table.len() {
        let lead = (i >> 8) as u8 | 128;
        let trail = i as u8;
        let unit = if japanese {
            japanese::shift_jis_pair(lead, trail)
        } else {
            gb18030::two_byte_code_point(lead, trail)
        };
        if let Some(unit) = unit
            && let Some(c) = char::from_u32(unit as u32)
        {
            let mut bytes = [0; 4];
            let len = c.encode_utf8(&mut bytes).len();
            bytes[3] = len as u8;
            table[i] = bytes;
        }
        i += 1;
    }
    table
}

pub(crate) fn decode_prefix(src: &[u8], japanese: bool) -> (String, usize) {
    let table = if japanese { &SHIFT_JIS } else { &GBK };
    let mut pos = 0;
    let mut out = Vec::with_capacity(src.len() + src.len() / 2);
    while let Some(block) = src[pos..].first_chunk::<8>() {
        if block[0] < 128 {
            let high = u64::from_le_bytes(*block) & 0x8080_8080_8080_8080;
            let n = high.trailing_zeros() as usize / 8;
            let start = out.len();
            out.extend_from_slice(block);
            out.truncate(start + n);
            pos += n;
            continue;
        }
        let pair = u16::from_be_bytes([block[0], block[1]]);
        let packed = table[(pair & 0x7fff) as usize];
        if packed[3] == 0 {
            break;
        }
        let start = out.len();
        out.extend_from_slice(&packed);
        out.truncate(start + packed[3] as usize);
        pos += 2;
    }
    debug_assert!(core::str::from_utf8(&out).is_ok());
    // SAFETY: Runs end before the first high bit. Each nonempty table
    // entry retains exactly the bytes written by char::encode_utf8.
    #[allow(unsafe_code)]
    let text = unsafe { String::from_utf8_unchecked(out) };
    (text, pos)
}
