//! Constant tables from ITU-T T.81: zig-zag order (Figure A.6), the example
//! quantization tables (Annex K.1) and the typical Huffman tables (Annex K.3).

/// Natural (row-major) index of each coefficient in zig-zag order.
pub(crate) const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

const _: () = assert!(zigzag_is_permutation());

/// Whether every natural index appears exactly once in `ZIGZAG`.
const fn zigzag_is_permutation() -> bool {
    let mut seen = [false; 64];
    let mut k = 0;
    while k < 64 {
        let index = ZIGZAG[k] as usize;
        if index >= 64 || seen[index] {
            return false;
        }
        seen[index] = true;
        k += 1;
    }
    true
}

/// Annex K, Table K.1: luminance quantization table, natural order.
pub(crate) const LUMA_QUANT: [u8; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, //
    12, 12, 14, 19, 26, 58, 60, 55, //
    14, 13, 16, 24, 40, 57, 69, 56, //
    14, 17, 22, 29, 51, 87, 80, 62, //
    18, 22, 37, 56, 68, 109, 103, 77, //
    24, 35, 55, 64, 81, 104, 113, 92, //
    49, 64, 78, 87, 103, 121, 120, 101, //
    72, 92, 95, 98, 112, 100, 103, 99,
];

/// Annex K, Table K.2: chrominance quantization table, natural order.
pub(crate) const CHROMA_QUANT: [u8; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99, //
    18, 21, 26, 66, 99, 99, 99, 99, //
    24, 26, 56, 99, 99, 99, 99, 99, //
    47, 66, 99, 99, 99, 99, 99, 99, //
    99, 99, 99, 99, 99, 99, 99, 99, //
    99, 99, 99, 99, 99, 99, 99, 99, //
    99, 99, 99, 99, 99, 99, 99, 99, //
    99, 99, 99, 99, 99, 99, 99, 99,
];

/// A Huffman table specification as carried in a DHT segment: the number of
/// codes of each length 1..=16 and the symbols in order of increasing length.
#[derive(Clone, Debug)]
pub(crate) struct HuffmanSpec {
    /// `bits[i]` is the number of codes of length `i + 1`.
    pub(crate) bits: [u8; 16],
    /// Symbols, ordered by code length; only the first `len` are meaningful.
    pub(crate) vals: [u8; 256],
    /// Number of symbols in `vals`.
    pub(crate) len: usize,
}

impl HuffmanSpec {
    /// The symbols carried by this table.
    pub(crate) fn symbols(&self) -> &[u8] {
        &self.vals[..self.len]
    }
}

/// True for symbols that are legal in a baseline AC table: EOB, ZRL and
/// (run, size) pairs with size 1..=10.
const fn is_ac_symbol(v: usize) -> bool {
    let size = v & 0x0F;
    v == 0x00 || v == 0xF0 || (size >= 1 && size <= 10)
}

/// Builds a DC table whose symbols are the categories 0..=11.
const fn dc_spec(bits: [u8; 16]) -> HuffmanSpec {
    let mut vals = [0u8; 256];
    let mut i = 0;
    while i < 12 {
        vals[i] = i as u8;
        i += 1;
    }
    HuffmanSpec {
        bits,
        vals,
        len: 12,
    }
}

/// Builds an AC table from its explicitly ordered short-code symbols; all
/// remaining legal AC symbols follow in ascending order, which is exactly how
/// the 16-bit code group of Tables K.5 and K.6 is laid out.
const fn ac_spec(bits: [u8; 16], prefix: &[u8]) -> HuffmanSpec {
    let mut vals = [0u8; 256];
    let mut len = 0;
    while len < prefix.len() {
        vals[len] = prefix[len];
        len += 1;
    }
    let mut v = 0;
    while v < 256 {
        if is_ac_symbol(v) {
            let mut seen = false;
            let mut j = 0;
            while j < prefix.len() {
                if prefix[j] as usize == v {
                    seen = true;
                }
                j += 1;
            }
            if !seen {
                vals[len] = v as u8;
                len += 1;
            }
        }
        v += 1;
    }
    HuffmanSpec { bits, vals, len }
}

/// Whether `spec` lists exactly as many symbols as its code counts add up
/// to.
const fn spec_is_consistent(spec: &HuffmanSpec) -> bool {
    let mut total = 0;
    let mut i = 0;
    while i < 16 {
        total += spec.bits[i] as usize;
        i += 1;
    }
    total == spec.len
}

const _: () = assert!(spec_is_consistent(&STD_DC_LUMA));
const _: () = assert!(spec_is_consistent(&STD_DC_CHROMA));
const _: () = assert!(spec_is_consistent(&STD_AC_LUMA));
const _: () = assert!(spec_is_consistent(&STD_AC_CHROMA));
// Baseline AC tables carry EOB, ZRL and 16 runs of sizes 1 to 10.
const _: () = assert!(STD_AC_LUMA.len == 2 + 16 * 10);
const _: () = assert!(STD_AC_CHROMA.len == 2 + 16 * 10);

/// Table K.3: luminance DC differences.
pub(crate) const STD_DC_LUMA: HuffmanSpec =
    dc_spec([0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0]);

/// Table K.4: chrominance DC differences.
pub(crate) const STD_DC_CHROMA: HuffmanSpec =
    dc_spec([0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0]);

/// Table K.5: luminance AC coefficients.
pub(crate) const STD_AC_LUMA: HuffmanSpec = ac_spec(
    [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7D],
    &[
        0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61,
        0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xA1, 0x08, 0x23, 0x42, 0xB1, 0xC1, 0x15, 0x52,
        0xD1, 0xF0, 0x24, 0x33, 0x62, 0x72, 0x82,
    ],
);

/// Table K.6: chrominance AC coefficients.
pub(crate) const STD_AC_CHROMA: HuffmanSpec = ac_spec(
    [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 0x77],
    &[
        0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61,
        0x71, 0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xA1, 0xB1, 0xC1, 0x09, 0x23, 0x33,
        0x52, 0xF0, 0x15, 0x62, 0x72, 0xD1, 0x0A, 0x16, 0x24, 0x34, 0xE1, 0x25, 0xF1,
    ],
);
