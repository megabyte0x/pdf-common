//! Shared helpers for the pdfc-jpeg integration tests: a seeded PRNG,
//! synthetic images and a small, independent marker-segment walker used to
//! inspect encoder output.

#![allow(
    dead_code,
    unreachable_pub,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    missing_docs
)]

pub mod writer;

/// xorshift64* — deterministic test data.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }

    pub fn byte(&mut self) -> u8 {
        self.next_u64() as u8
    }

    pub fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.byte()).collect()
    }
}

/// A smooth RGB gradient with a soft diagonal feature: the kind of content
/// baseline JPEG handles well.
pub fn smooth_rgb(width: usize, height: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(width * height * 3);
    for y in 0..height {
        for x in 0..width {
            let fx = x as f64 / width.max(1) as f64;
            let fy = y as f64 / height.max(1) as f64;
            let wave = f64::midpoint((fx * 6.0).sin() * (fy * 4.0).cos(), 1.0);
            out.push((40.0 + 180.0 * fx) as u8);
            out.push((30.0 + 190.0 * fy) as u8);
            out.push((50.0 + 150.0 * wave) as u8);
        }
    }
    out
}

/// Converts RGB to RGBA with the given alpha pattern.
pub fn with_alpha(rgb: &[u8], rng: &mut Rng) -> Vec<u8> {
    rgb.chunks(3)
        .flat_map(|p| [p[0], p[1], p[2], rng.byte()])
        .collect()
}

/// Luma of RGB (BT.601), for greyscale inputs.
pub fn to_gray(rgb: &[u8]) -> Vec<u8> {
    rgb.chunks(3)
        .map(|p| {
            (0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2])).round()
                as u8
        })
        .collect()
}

/// One marker segment found by [`segments`].
#[derive(Clone, Debug)]
pub struct Seg {
    pub marker: u8,
    /// Offset of the `FF` byte.
    pub offset: usize,
    pub payload: Vec<u8>,
}

/// Header segments from SOI up to and including SOS (payload = SOS
/// header), plus the entropy-coded bytes between SOS and EOI.
pub fn segments(jpeg: &[u8]) -> (Vec<Seg>, Vec<u8>) {
    assert_eq!(&jpeg[..2], [0xFF, 0xD8], "SOI");
    let mut pos = 2;
    let mut out = Vec::new();
    loop {
        assert_eq!(jpeg[pos], 0xFF, "marker at {pos}");
        let marker = jpeg[pos + 1];
        let len = usize::from(u16::from_be_bytes([jpeg[pos + 2], jpeg[pos + 3]]));
        let payload = jpeg[pos + 4..pos + 2 + len].to_vec();
        out.push(Seg {
            marker,
            offset: pos,
            payload,
        });
        pos += 2 + len;
        if marker == 0xDA {
            break;
        }
    }
    assert_eq!(&jpeg[jpeg.len() - 2..], [0xFF, 0xD9], "EOI");
    (out, jpeg[pos..jpeg.len() - 2].to_vec())
}

/// The first segment with `marker`.
pub fn find(segs: &[Seg], marker: u8) -> Option<&Seg> {
    segs.iter().find(|s| s.marker == marker)
}

/// ITU-T T.81 Figure A.6: natural index of each zig-zag position.
pub const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// ITU-T T.81 Annex K, Table K.1 (luminance), natural order.
pub const K1_LUMA: [u8; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56,
    14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113,
    92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];

/// ITU-T T.81 Annex K, Table K.2 (chrominance), natural order.
pub const K2_CHROMA: [u8; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99, 18, 21, 26, 66, 99, 99, 99, 99, 24, 26, 56, 99, 99, 99, 99, 99,
    47, 66, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
];

/// Annex K, Table K.3: luminance DC code lengths (BITS) and values.
pub const K3_DC_LUMA_BITS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
/// Annex K, Table K.4: chrominance DC code lengths.
pub const K4_DC_CHROMA_BITS: [u8; 16] = [0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0];
/// Annex K, Table K.5: luminance AC code lengths.
pub const K5_AC_LUMA_BITS: [u8; 16] = [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7D];
/// Annex K, Table K.6: chrominance AC code lengths.
pub const K6_AC_CHROMA_BITS: [u8; 16] = [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 0x77];
