//! The PNG signature and the chunk layer: length, type, data, CRC-32.

use crate::DecodeError;

/// The eight bytes every PNG file starts with.
pub(crate) const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

/// Largest chunk data length the specification allows.
pub(crate) const CHUNK_DATA_MAX_BYTES: usize = (1 << 31) - 1;

/// Bytes around a chunk's data: length, type and CRC.
pub(crate) const CHUNK_OVERHEAD_BYTES: usize = 12;

pub(crate) const IHDR: [u8; 4] = *b"IHDR";
pub(crate) const PLTE: [u8; 4] = *b"PLTE";
pub(crate) const IDAT: [u8; 4] = *b"IDAT";
pub(crate) const IEND: [u8; 4] = *b"IEND";
pub(crate) const TRNS: [u8; 4] = *b"tRNS";
pub(crate) const GAMA: [u8; 4] = *b"gAMA";
pub(crate) const CHRM: [u8; 4] = *b"cHRM";
pub(crate) const SRGB: [u8; 4] = *b"sRGB";
pub(crate) const ICCP: [u8; 4] = *b"iCCP";
pub(crate) const PHYS: [u8; 4] = *b"pHYs";
pub(crate) const TEXT: [u8; 4] = *b"tEXt";
pub(crate) const ZTXT: [u8; 4] = *b"zTXt";
pub(crate) const ITXT: [u8; 4] = *b"iTXt";
pub(crate) const ACTL: [u8; 4] = *b"acTL";
pub(crate) const FCTL: [u8; 4] = *b"fcTL";
pub(crate) const FDAT: [u8; 4] = *b"fdAT";

/// Whether a chunk type is critical (first letter upper case).
pub(crate) const fn is_critical(kind: [u8; 4]) -> bool {
    kind[0] & 0x20 == 0
}

const _: () = assert!(is_critical(IDAT) && is_critical(PLTE) && !is_critical(TEXT));
const _: () = assert!(!is_critical(FDAT) && !is_critical(ACTL) && !is_critical(FCTL));

/// One chunk, borrowed from the input.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Chunk<'a> {
    pub(crate) kind: [u8; 4],
    pub(crate) data: &'a [u8],
    /// Whether the CRC matched (always `true` when CRCs are not checked).
    pub(crate) crc_ok: bool,
}

impl Chunk<'_> {
    /// The CRC error for this chunk, if its CRC is bad.
    pub(crate) const fn require_crc(&self) -> Result<(), DecodeError> {
        if self.crc_ok {
            Ok(())
        } else {
            Err(DecodeError::CrcMismatch { chunk: self.kind })
        }
    }
}

/// Walks the chunks of a PNG file after its signature.
#[derive(Debug)]
pub(crate) struct ChunkReader<'a> {
    input: &'a [u8],
    position: usize,
    check_crc: bool,
}

impl<'a> ChunkReader<'a> {
    /// Checks the signature and positions the reader on the first chunk.
    pub(crate) fn new(input: &'a [u8], check_crc: bool) -> Result<Self, DecodeError> {
        if input.len() < SIGNATURE.len() {
            return Err(if SIGNATURE.starts_with(input) {
                DecodeError::UnexpectedEof
            } else {
                DecodeError::NotPng
            });
        }
        if input[..SIGNATURE.len()] != SIGNATURE {
            return Err(DecodeError::NotPng);
        }
        Ok(Self {
            input,
            position: SIGNATURE.len(),
            check_crc,
        })
    }

    /// The next chunk, `None` at the end of the input, or an error if the
    /// input ends inside a chunk or the chunk is malformed. Critical chunks
    /// with a bad CRC are errors; ancillary ones come back with `crc_ok`
    /// false so the caller can decide.
    pub(crate) fn next_chunk(&mut self) -> Result<Option<Chunk<'a>>, DecodeError> {
        let rest = &self.input[self.position..];
        if rest.is_empty() {
            return Ok(None);
        }
        let Some(head) = rest.get(..8) else {
            return Err(DecodeError::UnexpectedEof);
        };
        let length_bytes = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        if length_bytes > CHUNK_DATA_MAX_BYTES {
            return Err(DecodeError::ChunkTooLong);
        }
        let kind = [head[4], head[5], head[6], head[7]];
        let total_bytes = length_bytes + CHUNK_OVERHEAD_BYTES;
        let Some(whole) = rest.get(..total_bytes) else {
            return Err(DecodeError::UnexpectedEof);
        };
        let data = &whole[8..8 + length_bytes];
        let stored = &whole[8 + length_bytes..];
        let crc_ok = !self.check_crc || {
            let expected = u32::from_be_bytes([stored[0], stored[1], stored[2], stored[3]]);
            pdfc_flate::crc32(&whole[4..8 + length_bytes]) == expected
        };
        self.position += total_bytes;
        debug_assert!(self.position <= self.input.len());
        let chunk = Chunk { kind, data, crc_ok };
        if is_critical(kind) {
            chunk.require_crc()?;
        }
        Ok(Some(chunk))
    }
}

/// Appends one chunk (length, type, data, CRC) to `out`.
///
/// # Panics
///
/// If `data` is longer than the specification's chunk limit; callers
/// split or reject larger data first.
pub(crate) fn write_chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
    assert!(data.len() <= CHUNK_DATA_MAX_BYTES);
    out.reserve(data.len() + CHUNK_OVERHEAD_BYTES);
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let crc_start = out.len();
    out.extend_from_slice(&kind);
    out.extend_from_slice(data);
    let crc = pdfc_flate::crc32(&out[crc_start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// Reads a big-endian `u32` at `offset` of `data`, if it is there.
pub(crate) fn be_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Reads a big-endian `u16` at `offset` of `data`, if it is there.
pub(crate) fn be_u16(data: &[u8], offset: usize) -> Option<u16> {
    let bytes = data.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_be_bytes([bytes[0], bytes[1]]))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn written_chunks_read_back() {
        let mut file = SIGNATURE.to_vec();
        write_chunk(&mut file, TEXT, b"key\0value");
        write_chunk(&mut file, IEND, b"");
        let mut reader = ChunkReader::new(&file, true).expect("signature");
        let text = reader.next_chunk().expect("ok").expect("chunk");
        assert_eq!(
            (text.kind, text.data, text.crc_ok),
            (TEXT, &b"key\0value"[..], true)
        );
        let end = reader.next_chunk().expect("ok").expect("chunk");
        assert_eq!(end.kind, IEND);
        assert!(reader.next_chunk().expect("ok").is_none());
    }

    #[test]
    fn damaged_chunks_are_reported() {
        let mut file = SIGNATURE.to_vec();
        write_chunk(&mut file, IEND, b"");
        let last = file.len() - 1;
        file[last] ^= 1;
        let mut reader = ChunkReader::new(&file, true).expect("signature");
        assert_eq!(
            reader.next_chunk().unwrap_err(),
            DecodeError::CrcMismatch { chunk: IEND }
        );
        let mut lenient = ChunkReader::new(&file, false).expect("signature");
        assert!(lenient.next_chunk().expect("ok").is_some());
        let mut short = ChunkReader::new(&file[..file.len() - 2], true).expect("signature");
        assert_eq!(short.next_chunk().unwrap_err(), DecodeError::UnexpectedEof);
        assert_eq!(
            ChunkReader::new(b"\x89PN", true).unwrap_err(),
            DecodeError::UnexpectedEof
        );
        assert_eq!(
            ChunkReader::new(b"GIF89a..", true).unwrap_err(),
            DecodeError::NotPng
        );
    }
}
