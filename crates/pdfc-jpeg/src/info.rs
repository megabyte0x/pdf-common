//! Frame-header inspection, as needed to embed a JPEG as a PDF `/DCTDecode`
//! image without decoding it.

use crate::ParseError;
use crate::segments::Segments;

/// Basic properties of a JPEG image, read from its frame header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JpegInfo {
    /// Image width in pixels.
    pub width: u16,
    /// Image height in pixels.
    pub height: u16,
    /// Number of colour components (1 = grey, 3 = YCbCr/RGB, 4 = CMYK/YCCK).
    pub components: u8,
    /// Sample precision in bits (8 for nearly all files, 12 for some).
    pub bits_per_component: u8,
    /// Whether the frame is progressive (SOF2, SOF6, SOF10 or SOF14).
    pub progressive: bool,
    /// The colour transform flag of an Adobe APP14 segment, if present
    /// (0 = none/CMYK, 1 = YCbCr, 2 = YCCK). PDF writers use it to decide
    /// whether a 4-component image needs a `/Decode` inversion.
    pub adobe_transform: Option<u8>,
}

/// True for the `SOFn` markers (C0–CF except DHT C4, JPG C8 and DAC CC).
fn is_sof(marker: u8) -> bool {
    matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC)
}

const APP14: u8 = 0xEE;
const SOS: u8 = 0xDA;
const EOI: u8 = 0xD9;

/// Extracts the transform flag from an APP14 payload if it is Adobe's.
fn adobe_transform(payload: &[u8]) -> Option<u8> {
    if payload.len() >= 12 && payload.starts_with(b"Adobe") {
        payload.get(11).copied()
    } else {
        None
    }
}

/// See [`crate::read_info`].
pub(crate) fn read_info(jpeg: &[u8]) -> Result<JpegInfo, ParseError> {
    let mut segments = Segments::new(jpeg)?;
    let mut adobe = None;
    let mut info: Option<JpegInfo> = None;

    let calls_max = segments.calls_max();
    let mut calls = 0;
    loop {
        calls += 1;
        assert!(calls <= calls_max);
        let seg = match segments.next_segment() {
            Ok(Some(seg)) => seg,
            // After the frame header, damage further on does not matter.
            Ok(None) | Err(_) if info.is_some() => break,
            Ok(None) => return Err(ParseError::NoFrameHeader),
            Err(e) => return Err(e),
        };
        match seg.marker {
            APP14 => {
                if let Some(t) = adobe_transform(seg.payload) {
                    adobe = Some(t);
                }
            }
            marker if is_sof(marker) && info.is_none() => {
                info = Some(parse_sof(marker, seg.payload)?);
            }
            SOS | EOI => break,
            _ => {}
        }
    }

    let mut info = info.ok_or(ParseError::NoFrameHeader)?;
    info.adobe_transform = adobe;
    Ok(info)
}

/// Parses a frame header payload (B.2.2).
fn parse_sof(marker: u8, payload: &[u8]) -> Result<JpegInfo, ParseError> {
    assert!(is_sof(marker));
    let header = payload.get(..6).ok_or(ParseError::InvalidFrameHeader)?;
    let precision = header[0];
    let height = u16::from_be_bytes([header[1], header[2]]);
    let width = u16::from_be_bytes([header[3], header[4]]);
    let components = header[5];
    let needed = 6 + 3 * usize::from(components);
    if precision == 0
        || precision > 16
        || width == 0
        || height == 0
        || !(1..=4).contains(&components)
        || payload.len() < needed
    {
        return Err(ParseError::InvalidFrameHeader);
    }
    Ok(JpegInfo {
        width,
        height,
        components,
        bits_per_component: precision,
        progressive: matches!(marker, 0xC2 | 0xC6 | 0xCA | 0xCE),
        adobe_transform: None,
    })
}
