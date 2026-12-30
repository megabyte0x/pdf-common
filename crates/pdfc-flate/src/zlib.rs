//! zlib container (RFC 1950): two-byte header, raw DEFLATE data, Adler-32.

use crate::{Adler32, Buffers, InflateError, InflateOptions, deflate, inflate};

/// Compression method 8 (DEFLATE) with a 32 KiB window.
const CMF: u8 = 0x78;
/// Length of the zlib header: CMF and FLG.
const HEADER_BYTES: usize = 2;
/// Length of the Adler-32 trailer.
const TRAILER_BYTES: usize = 4;
/// FLG bit that announces a preset dictionary.
const FLG_PRESET_DICTIONARY: u8 = 0x20;

// The header this crate writes is one its own reader accepts: method 8 and a
// window of at most 32 KiB.
const _: () = assert!(CMF & 0x0f == 8 && CMF >> 4 <= 7);

/// Wraps the raw DEFLATE encoding of `data` in a zlib stream.
pub(crate) fn compress(data: &[u8], level: u8) -> Vec<u8> {
    let level = level.min(9);
    // FLEVEL is informational: 0 fastest, 1 fast, 2 default, 3 maximum.
    let flevel: u8 = match level {
        0 | 1 => 0,
        2..=5 => 1,
        6 => 2,
        _ => 3,
    };
    let flg_base = flevel << 6;
    let check = 31 - ((u16::from(CMF) << 8 | u16::from(flg_base)) % 31) as u8;
    let flg = flg_base | (check % 31);
    // The pair of these checks is in `check_header`, which every stream
    // written here must pass.
    assert_eq!((u16::from(CMF) << 8 | u16::from(flg)) % 31, 0);
    assert_eq!(flg & FLG_PRESET_DICTIONARY, 0);

    let mut out = Vec::with_capacity(HEADER_BYTES + TRAILER_BYTES);
    out.push(CMF);
    out.push(flg);
    let mut out = deflate::compress(data, level, out);
    assert!(out.len() > HEADER_BYTES);
    out.reserve_exact(TRAILER_BYTES);
    let mut adler = Adler32::new();
    adler.update(data);
    out.extend_from_slice(&adler.finalize().to_be_bytes());
    out
}

/// Validates the zlib header and returns the offset of the DEFLATE data.
fn check_header(data: &[u8]) -> Result<usize, InflateError> {
    let (Some(&cmf), Some(&flg)) = (data.first(), data.get(1)) else {
        return Err(InflateError::UnexpectedEof);
    };
    if cmf & 0x0f != 8 || cmf >> 4 > 7 || (u16::from(cmf) << 8 | u16::from(flg)) % 31 != 0 {
        return Err(InflateError::InvalidHeader);
    }
    if flg & FLG_PRESET_DICTIONARY != 0 {
        return Err(InflateError::PresetDictionary);
    }
    Ok(HEADER_BYTES)
}

/// Decompresses a zlib stream according to `options`.
pub(crate) fn decompress(
    data: &[u8],
    options: &InflateOptions,
    progress: Option<inflate::Progress<'_>>,
) -> Result<Vec<u8>, InflateError> {
    let start = match check_header(data) {
        Ok(start) => start,
        Err(InflateError::UnexpectedEof) if options.allow_truncated => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let body = &data[start..];
    let decoded = inflate::decode(body, options.max_output, options.verify_checksum, progress);
    assert!(decoded.data.len() <= options.max_output);
    trailer(body, options, decoded.status, decoded.adler)?;
    Ok(decoded.data)
}

/// Like [`decompress`], handing the output over in parts.
pub(crate) fn decompress_parts(
    data: &[u8],
    options: &InflateOptions,
    parts: inflate::Parts<'_>,
) -> Result<(), InflateError> {
    let start = match check_header(data) {
        Ok(start) => start,
        Err(InflateError::UnexpectedEof) if options.allow_truncated => return Ok(()),
        Err(error) => return Err(error),
    };
    let body = &data[start..];
    let (status, adler) =
        inflate::decode_parts(body, options.max_output, options.verify_checksum, parts);
    trailer(body, options, status, adler)
}

/// Like [`decompress_parts`] with buffers, on several threads. The checksum
/// is not looked at.
pub(crate) fn decompress_split(
    data: &[u8],
    options: &InflateOptions,
    threads: usize,
    buffers: &mut dyn Buffers,
) -> Result<(), InflateError> {
    if options.verify_checksum {
        return decompress_parts(data, options, inflate::Parts::Given(buffers));
    }
    let start = match check_header(data) {
        Ok(start) => start,
        Err(InflateError::UnexpectedEof) if options.allow_truncated => return Ok(()),
        Err(error) => return Err(error),
    };
    let body = &data[start..];
    let status = inflate::decode_split(body, options.max_output, threads, buffers);
    trailer(body, options, status, None)
}

/// Checks how decoding `body` ended and, if asked to, the checksum after it.
fn trailer(
    body: &[u8],
    options: &InflateOptions,
    status: Result<usize, InflateError>,
    adler: Option<u32>,
) -> Result<(), InflateError> {
    let end = match status {
        Ok(end) => end,
        Err(InflateError::UnexpectedEof) if options.allow_truncated => return Ok(()),
        Err(error) => return Err(error),
    };
    assert!(end <= body.len());
    if !options.verify_checksum {
        return Ok(());
    }
    // A checksum was requested, so the decoder computed one.
    assert!(adler.is_some());
    let Some(trailer) = body.get(end..end + TRAILER_BYTES) else {
        return if options.allow_truncated {
            Ok(())
        } else {
            Err(InflateError::UnexpectedEof)
        };
    };
    let expected = u32::from_be_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]);
    if adler == Some(expected) {
        Ok(())
    } else {
        Err(InflateError::ChecksumMismatch)
    }
}
