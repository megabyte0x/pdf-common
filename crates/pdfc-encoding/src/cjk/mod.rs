//! The Standard's legacy multi-byte encodings: gb18030 and GBK, Big5,
//! EUC-JP, ISO-2022-JP, `Shift_JIS` and EUC-KR.
//!
//! Every decoder implements the Standard's handler algorithm as a
//! [`Handler`](crate::driver::Handler) (used for state carried between
//! calls and for error recovery) plus a fast path for well-formed
//! sequences that produces exactly the same output.

mod big5;
mod euc_kr;
mod gb18030;
mod japanese;
mod packed;
pub(crate) use packed::decode_prefix;

pub(crate) use big5::{Big5Decoder, big5_encode};
pub(crate) use euc_kr::{EucKrDecoder, euc_kr_encode};
pub(crate) use gb18030::{Gb18030Decoder, gb18030_encode};
pub(crate) use japanese::{
    EucJpDecoder, Iso2022JpDecoder, Iso2022JpEncoder, ShiftJisDecoder, euc_jp_encode,
    shift_jis_encode,
};

/// The code point an index gives `pointer`, if any (0 marks a hole).
#[inline(always)]
const fn index_code_point(table: &[u16], pointer: usize) -> Option<u16> {
    if pointer < table.len() && table[pointer] != 0 {
        Some(table[pointer])
    } else {
        None
    }
}

/// The pointer the encoder uses for a BMP `code_point`, looked up in
/// `by_code_point` (pointers ordered by the code point they map to).
#[inline]
fn index_pointer(decode: &[u16], by_code_point: &[u16], code_point: u32) -> Option<usize> {
    if code_point > 0xFFFF {
        return None;
    }
    let found = by_code_point
        .binary_search_by_key(&code_point, |&pointer| {
            u32::from(decode[usize::from(pointer)])
        })
        .ok()?;
    Some(usize::from(by_code_point[found]))
}

#[cfg(test)]
mod tests {
    use crate::tables::cjk as t;

    /// The encoder tables must list, in code point order, pointers that the
    /// decoder tables map back to those code points.
    #[test]
    fn reverse_tables_are_sorted_and_consistent() {
        let pairs: [(&[u16], &[u16]); 3] = [
            (&t::JIS0208_DECODE, &t::JIS0208_BY_CODE_POINT),
            (&t::EUC_KR_DECODE, &t::EUC_KR_BY_CODE_POINT),
            (&t::GB18030_DECODE, &t::GB18030_BY_CODE_POINT),
        ];
        for (decode, by_code_point) in pairs {
            let code_points: Vec<u16> = by_code_point
                .iter()
                .map(|&p| decode[usize::from(p)])
                .collect();
            assert!(code_points.windows(2).all(|w| w[0] < w[1]));
            assert!(code_points.iter().all(|&cp| cp != 0));
        }
    }
}
