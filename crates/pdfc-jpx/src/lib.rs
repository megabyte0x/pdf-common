//! JPEG 2000 Part 1 decoding (ITU-T T.800) for JP2 files and raw codestreams.
//!
//! [`decode_image`] is for viewers. It reads any Part 1 image: tiles, tile
//! parts, offsets and subsampling, up to 38 bits per sample, every
//! progression order and code-block style, regions of interest, packed packet
//! headers, both wavelets and component transforms, palettes and channel
//! definitions. It can halve the image without decoding the detail, use
//! several threads, and shows what it can of damaged data.
//! [`read_header`] tells what is in a file, for choosing how far to reduce.
//!
//! ```
//! # fn show(file: &[u8]) -> Result<(), pdfc_jpx::Error> {
//! let header = pdfc_jpx::read_header(file)?;
//! let options = pdfc_jpx::Options {
//!     reduce: header.reduce_for(1000, 1400),
//!     threads: 4,
//!     ..Default::default()
//! };
//! let image = pdfc_jpx::decode_image(file, &options)?;
//! assert!(image.width >= header.width.min(1000));
//! # Ok(())
//! # }
//! ```
//!
//! [`decode`] is strict, on one thread and with an exact memory budget from
//! [`inspect`]. It takes unsigned 8-bit gray and full-resolution RGB, optional
//! inverse component transform, reversible 5/3 or irreversible 9/7, and up to
//! seven decompositions. Requires a single zero-origin tile, tile part and
//! layer, LRCP order, default precincts and standard MQ blocks without style
//! flags. Quantization must be standard lossless or scalar expounded
//! (up to 17 nominal planes and 15 coded planes per block).
//! Input is capped at 32 MiB, dimensions at 16384, pixels at 2^24 and blocks
//! per component packet at 2^18.
mod block;
mod blocks;
mod boxes;
mod codestream;
mod finish;
mod header;
mod image;
mod mq;
mod packet;
mod parallel;
mod passes;
mod reconstruct;
mod synthesis;
mod tile;
mod wavelet;
use Error::{Limit, Malformed, Unsupported};
use header::take;

pub use boxes::ColorSpec;
pub use image::{
    Channel, ComponentHeader, Image, ImageHeader, Opacity, Options, Samples, decode_image,
    read_header,
};

/// Failure while reading or reconstructing a codestream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Inconsistent or truncated data.
    Malformed,
    /// Feature outside this decoder's profile.
    Unsupported,
    /// Input, storage or work limit exceeded.
    Limit,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Malformed => "malformed JPEG 2000 image",
            Unsupported => "unsupported JPEG 2000 profile",
            Limit => "JPEG 2000 resource limit",
        })
    }
}
impl std::error::Error for Error {}
/// Validated image header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Info {
    /// Columns.
    pub width: u32,
    /// Rows.
    pub height: u32,
    /// One grayscale component or three interleaved RGB components.
    pub components: u8,
    /// Eight unsigned bits.
    pub bits_per_component: u8,
    /// Cumulative heap bytes for output and temporary buffers.
    pub work_bytes: usize,
}
/// Read the wrapper and codestream headers without decoding packets.
///
/// # Errors
/// Returns an error for invalid headers, unsupported features or excessive sizes.
pub fn inspect(data: &[u8]) -> Result<Info, Error> {
    Ok(header::parse(data)?.info)
}

struct Bits<'a, 'b> {
    s: &'a mut &'b [u8],
    byte: u8,
    left: u8,
}
impl Bits<'_, '_> {
    fn read(&mut self, n: usize) -> Result<usize, Error> {
        let mut v = 0;
        for _ in 0..n {
            if self.left == 0 {
                self.left = if self.byte == 255 { 7 } else { 8 };
                self.byte = take(self.s, 1)?[0];
                if self.left == 7 && self.byte >= 128 {
                    return Err(Malformed);
                }
            }
            self.left -= 1;
            v = v * 2 + usize::from((self.byte >> self.left) & 1);
        }
        Ok(v)
    }
    fn passes(&mut self) -> Result<usize, Error> {
        let mut count = 1;
        for n in [1, 1, 2, 5, 7] {
            let extra = self.read(n)?;
            count += extra;
            if extra != (1 << n) - 1 {
                break;
            }
        }
        if count > 64 {
            return Err(Limit);
        }
        Ok(count)
    }
    fn finish(mut self) -> Result<(), Error> {
        if self.byte == 255 && self.left == 0 && self.read(7)? != 0 {
            return Err(Malformed);
        }
        if self.byte & ((1 << self.left) - 1) != 0 {
            return Err(Malformed);
        }
        Ok(())
    }
    fn zeroes(&mut self, mut zero: usize, max: usize) -> Result<usize, Error> {
        while self.read(1)? == 0 {
            zero += 1;
            if zero >= max {
                return Err(Malformed);
            }
        }
        if zero >= max {
            return Err(Malformed);
        }
        Ok(zero)
    }
    fn descriptor(&mut self, planes: usize) -> Result<(usize, usize), Error> {
        let passes = self.passes()?;
        if planes == 0 || passes > 3 * planes - 2 {
            return Err(Malformed);
        }

        let mut length_bits = 3 + passes.ilog2() as usize;
        while self.read(1)? != 0 {
            length_bits += 1;
            if length_bits > 26 {
                return Err(Limit);
            }
        }
        Ok((passes, self.read(length_bits)?))
    }
}
fn buffer<T: Clone + Default>(len: usize) -> Result<Vec<T>, Error> {
    let mut v = Vec::new();
    v.try_reserve_exact(len).map_err(|_| Limit)?;
    v.resize(len, T::default());
    Ok(v)
}
/// Decode tightly packed top-to-bottom grayscale or RGB rows using at most
/// `max_bytes` heap bytes. Raw three-component streams are interpreted as RGB
/// after any signaled component transform.
///
/// # Errors
/// Returns an error for unsupported, malformed or over-budget images.
pub fn decode(data: &[u8], max_bytes: usize) -> Result<Vec<u8>, Error> {
    let header = header::parse(data)?;
    if header.info.work_bytes > max_bytes {
        return Err(Limit);
    }
    if header.reversible {
        reconstruct::<i32>(header)
    } else {
        reconstruct::<f32>(header)
    }
}

fn reconstruct<T: wavelet::Sample>(mut header: header::Header<'_>) -> Result<Vec<u8>, Error> {
    let w = header.info.width as usize;
    let h = header.info.height as usize;
    let n = header.info.components as usize;
    let area = w * h;
    let mut image = buffer::<T>(area * n)?;
    let mut scratch = packet::Scratch::new(header.layout)?;
    for r in 0..=header.levels {
        // Every resolution is compact at the start of its rows.
        let scale = 1 << (header.levels - r);
        let size = (w.div_ceil(scale), h.div_ceil(scale));
        for plane in image.chunks_exact_mut(area) {
            if r > 0 {
                wavelet::spread(plane, size, w);
            }
            scratch.packet(header.layout, r, &header.quant, &mut header.packets, plane)?;
            if r > 0 {
                T::lift(plane, size, w);
            }
        }
    }
    if !header.packets.is_empty() {
        return Err(Malformed);
    }
    let mut out = buffer(area * n)?;
    if let (true, Some((y, chroma))) = (header.mct, image.split_at_checked(area)) {
        let (u, v) = chroma.split_at(area);
        for (((pixel, &y), &u), &v) in out.as_chunks_mut::<3>().0.iter_mut().zip(y).zip(u).zip(v) {
            *pixel = T::rgb(y, u, v);
        }
    } else {
        for (c, plane) in image.chunks_exact(area).enumerate() {
            for (pixel, &v) in out.chunks_exact_mut(n).zip(plane) {
                pixel[c] = v.byte();
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptor_accepts_up_to_43_passes_at_maximum_precision() {
        // Inclusion and the zero-plane terminator precede nine one bits.
        // The packet header stuffs a zero after the first eight ones.
        for (extra, expected) in [(5, Ok((42, 1))), (6, Ok((43, 1))), (7, Err(Malformed))] {
            let encoded = [0xff, 0x70, extra << 5, 0x10];
            let mut field = Bits {
                s: &mut &encoded[..],
                byte: 0,
                left: 0,
            };
            assert_eq!(field.read(2), Ok(3));
            assert_eq!(field.descriptor(15), expected);
        }
    }

    #[test]
    fn pass_count_limit() {
        // The extended form adds seven bits to a base count of 37.
        for (extra, expected) in [(27, Ok(64)), (28, Err(Limit))] {
            let encoded = [0x7f, 0xc0 | (extra >> 1), extra << 7];
            let mut field = Bits {
                s: &mut &encoded[1..],
                byte: encoded[0],
                left: 7,
            };
            assert_eq!(field.passes(), expected);
        }
    }

    #[test]
    fn descriptor_length_bits_limit() {
        // With passes=1 (bit "0"), initial length_bits is 3 + ilog2(1) = 3.
        // 23 ones + 0 reaches exact cap length_bits=26 (succeeds);
        // 24 ones + 0 reaches length_bits=27 (Limit).
        // Remember packet-header bit stuffing inserts a 0 bit after every 0xff byte.
        let pack_bits = |bits: &[u8]| -> Vec<u8> {
            let mut out = Vec::new();
            let mut cur = 0u8;
            let mut count = 0u8;
            let mut limit = 8u8;
            for &b in bits {
                cur = (cur << 1) | b;
                count += 1;
                if count == limit {
                    out.push(cur);
                    limit = if cur == 0xff { 7 } else { 8 };
                    cur = 0;
                    count = 0;
                }
            }
            if count > 0 {
                out.push(cur << (limit - count));
            }
            out
        };

        let mut bits_26 = vec![0]; // passes = 1
        bits_26.extend([1; 23]); // length_bits = 3 + 23 = 26
        bits_26.push(0); // terminate unary
        bits_26.extend([0; 25]);
        bits_26.push(1); // length = 1
        let enc_26 = pack_bits(&bits_26);
        let mut field = Bits {
            s: &mut enc_26.as_slice(),
            byte: 0,
            left: 0,
        };
        assert_eq!(field.descriptor(1), Ok((1, 1)));

        let mut bits_27 = vec![0]; // passes = 1
        bits_27.extend([1; 24]); // length_bits = 3 + 24 = 27 > 26
        bits_27.push(0);
        let enc_27 = pack_bits(&bits_27);
        let mut field = Bits {
            s: &mut enc_27.as_slice(),
            byte: 0,
            left: 0,
        };
        assert_eq!(field.descriptor(1), Err(Limit));
    }
}
