//! Helpers shared by the integration tests: seeded inputs and a small
//! RIFF writer for building animations by hand.
#![allow(dead_code)]

/// Deterministic xorshift generator.
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub(crate) fn below(&mut self, n: u64) -> u64 {
        self.next_u64() % n
    }
}

/// A smooth RGBA image with some texture and an alpha ramp.
pub(crate) fn smooth_rgba(width: usize, height: usize, with_alpha: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(width * height * 4);
    let mut rng = Rng::new((width * 31 + height) as u64);
    for y in 0..height {
        for x in 0..width {
            let noise = (rng.below(9)) as u8;
            out.push(((x * 255) / width.max(1)) as u8 / 2 + 40 + noise);
            out.push(((y * 255) / height.max(1)) as u8 / 2 + 60);
            out.push(((x + y) * 200 / (width + height)) as u8 + 20);
            out.push(if with_alpha {
                ((x * 7 + y * 3) % 256) as u8
            } else {
                255
            });
        }
    }
    out
}

/// Random RGBA pixels drawn from `colours` distinct values (0 = any).
pub(crate) fn random_rgba(width: usize, height: usize, colours: usize, seed: u64) -> Vec<u8> {
    let mut rng = Rng::new(seed);
    let palette: Vec<[u8; 4]> = (0..colours.max(1))
        .map(|_| {
            let v = rng.next_u64();
            [v as u8, (v >> 8) as u8, (v >> 16) as u8, (v >> 24) as u8]
        })
        .collect();
    let mut out = Vec::with_capacity(width * height * 4);
    for _ in 0..width * height {
        if colours == 0 {
            let v = rng.next_u64();
            out.extend_from_slice(&[v as u8, (v >> 8) as u8, (v >> 16) as u8, (v >> 24) as u8]);
        } else {
            out.extend_from_slice(&palette[rng.below(colours as u64) as usize]);
        }
    }
    out
}

/// Drops the alpha byte of every pixel.
pub(crate) fn to_rgb(rgba: &[u8]) -> Vec<u8> {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect()
}

/// PSNR over the colour channels of two RGBA buffers.
pub(crate) fn psnr_rgb(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    let mut sum = 0u64;
    let mut n = 0u64;
    for (pa, pb) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0.iter()) {
        for c in 0..3 {
            let d = i64::from(pa[c]) - i64::from(pb[c]);
            sum += (d * d) as u64;
            n += 1;
        }
    }
    if sum == 0 {
        return 99.0;
    }
    10.0 * (255.0f64 * 255.0 * n as f64 / sum as f64).log10()
}

/// Appends one RIFF chunk with its padding byte.
pub(crate) fn chunk(out: &mut Vec<u8>, fourcc: [u8; 4], payload: &[u8]) {
    out.extend_from_slice(&fourcc);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        out.push(0);
    }
}

/// Wraps chunks into a `RIFF....WEBP` file.
pub(crate) fn riff(chunks: &[u8]) -> Vec<u8> {
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&(chunks.len() as u32 + 4).to_le_bytes());
    out.extend_from_slice(b"WEBP");
    out.extend_from_slice(chunks);
    out
}

/// The chunks of a simple (single chunk) file written by our encoder.
pub(crate) fn body(file: &[u8]) -> &[u8] {
    &file[12..]
}

fn u24(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes()[..3]);
}

/// A `VP8X` payload.
pub(crate) fn vp8x(flags: u8, width: u32, height: u32) -> Vec<u8> {
    let mut p = vec![flags, 0, 0, 0];
    u24(&mut p, width - 1);
    u24(&mut p, height - 1);
    p
}

/// One `ANMF` frame: offset (even), size, duration, blending and
/// disposal, wrapping `frame_chunks` (e.g. a `VP8L` chunk).
pub(crate) struct Frame<'a> {
    pub(crate) x: u32,
    pub(crate) y: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) duration_ms: u32,
    pub(crate) blend: bool,
    pub(crate) dispose: bool,
    pub(crate) chunks: &'a [u8],
}

/// Builds an animated file from frames.
pub(crate) fn animation(
    width: u32,
    height: u32,
    background_bgra: [u8; 4],
    frames: &[Frame<'_>],
) -> Vec<u8> {
    let mut chunks = Vec::new();
    chunk(&mut chunks, *b"VP8X", &vp8x(0x02 | 0x10, width, height));
    let mut anim = background_bgra.to_vec();
    anim.extend_from_slice(&0u16.to_le_bytes());
    chunk(&mut chunks, *b"ANIM", &anim);
    for f in frames {
        let mut p = Vec::new();
        u24(&mut p, f.x / 2);
        u24(&mut p, f.y / 2);
        u24(&mut p, f.width - 1);
        u24(&mut p, f.height - 1);
        u24(&mut p, f.duration_ms);
        p.push(u8::from(!f.blend) << 1 | u8::from(f.dispose));
        p.extend_from_slice(f.chunks);
        chunk(&mut chunks, *b"ANMF", &p);
    }
    riff(&chunks)
}
