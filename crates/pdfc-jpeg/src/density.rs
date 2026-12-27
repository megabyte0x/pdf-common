//! Rewriting the JFIF APP0 pixel density of an existing JPEG.

use crate::ParseError;
use crate::markers;
use crate::segments::Segments;

/// Offset of the units byte inside a JFIF APP0 payload
/// (`"JFIF\0"`, 2 version bytes, units, Xdensity, Ydensity, …).
const UNITS_OFFSET: usize = 7;
const JFIF_MIN_PAYLOAD: usize = 12;

/// See [`crate::set_density`].
pub(crate) fn set_density(jpeg: &[u8], dpi: u16) -> Result<Vec<u8>, ParseError> {
    if dpi == 0 {
        return Err(ParseError::InvalidDensity);
    }
    let mut segments = Segments::new(jpeg)?;
    let mut jfif_at = None;
    let calls_max = segments.calls_max();
    let mut calls = 0;
    loop {
        calls += 1;
        assert!(calls <= calls_max);
        let Some(seg) = segments.next_segment()? else {
            break;
        };
        match seg.marker {
            markers::APP0 => {
                if seg.payload.len() >= JFIF_MIN_PAYLOAD && seg.payload.starts_with(b"JFIF\0") {
                    jfif_at = Some(seg.payload_offset);
                    break;
                }
            }
            // Header segments end at the first frame or scan.
            0xC0..=0xCF | 0xDA | markers::EOI => break,
            _ => {}
        }
    }

    let dpi_bytes = dpi.to_be_bytes();
    if let Some(start) = jfif_at {
        let mut out = jpeg.to_vec();
        let [high, low] = dpi_bytes;
        let fields = [1, high, low, high, low];
        let at = start + UNITS_OFFSET;
        if let Some(dst) = out.get_mut(at..at + fields.len()) {
            dst.copy_from_slice(&fields);
            return Ok(out);
        }
        return Err(ParseError::Truncated);
    }

    let mut out = Vec::with_capacity(jpeg.len() + markers::JFIF_APP0_SIZE);
    out.extend_from_slice(&jpeg[..2]);
    markers::jfif_app0(&mut out, Some(dpi));
    out.extend_from_slice(&jpeg[2..]);
    assert_eq!(out.len(), jpeg.len() + markers::JFIF_APP0_SIZE);
    Ok(out)
}
