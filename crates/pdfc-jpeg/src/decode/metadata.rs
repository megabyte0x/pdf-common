//! Application segments: JFIF density (T.871 APP0), EXIF orientation
//! (APP1, a TIFF 6.0 structure), ICC profile chunks (APP2, ICC.1 Annex B.4)
//! and the Adobe colour transform flag (APP14). Damaged metadata is ignored,
//! never an error.

use super::frame::Frame;
use super::types::{ColorSpace, Density, DensityUnit, Limits, Metadata};

/// Most ICC chunks a profile may be split into (the sequence number is a byte).
const ICC_CHUNKS_MAX: usize = 255;
/// Most IFD0 entries examined when looking for the orientation tag.
const IFD_ENTRIES_MAX: usize = 512;
const ORIENTATION_TAG: u16 = 0x0112;

/// Metadata gathered while walking the header segments.
#[derive(Default)]
pub(crate) struct MetadataCollector<'a> {
    pub(crate) jfif: bool,
    density: Option<Density>,
    pub(crate) adobe_transform: Option<u8>,
    exif: Option<&'a [u8]>,
    /// ICC chunks as (sequence number, chunk count, payload).
    icc: Vec<(u8, u8, &'a [u8])>,
    icc_bytes: usize,
}

impl<'a> MetadataCollector<'a> {
    /// Records an `APPn` segment.
    pub(crate) fn application(&mut self, marker: u8, payload: &'a [u8], limits: &Limits) {
        match marker {
            0xE0 => self.jfif(payload),
            0xE1 => {
                if let Some(tiff) = payload.strip_prefix(b"Exif\0\0")
                    && self.exif.is_none()
                    && tiff.len() <= limits.max_metadata_bytes
                {
                    self.exif = Some(tiff);
                }
            }
            0xE2 => self.icc_chunk(payload, limits),
            0xEE if payload.len() >= 12 && payload.starts_with(b"Adobe") => {
                self.adobe_transform = Some(payload[11]);
            }
            _ => {}
        }
    }

    fn jfif(&mut self, payload: &[u8]) {
        if payload.len() < 12 || !payload.starts_with(b"JFIF\0") || self.jfif {
            return;
        }
        self.jfif = true;
        let unit = match payload[7] {
            1 => DensityUnit::PerInch,
            2 => DensityUnit::PerCentimeter,
            _ => DensityUnit::AspectRatio,
        };
        self.density = Some(Density {
            unit,
            x: u16::from_be_bytes([payload[8], payload[9]]),
            y: u16::from_be_bytes([payload[10], payload[11]]),
        });
    }

    fn icc_chunk(&mut self, payload: &'a [u8], limits: &Limits) {
        let Some(rest) = payload.strip_prefix(b"ICC_PROFILE\0") else {
            return;
        };
        let [sequence, count, chunk @ ..] = rest else {
            return;
        };
        let total = self.icc_bytes.saturating_add(chunk.len());
        if total > limits.max_metadata_bytes || self.icc.len() >= ICC_CHUNKS_MAX {
            return;
        }
        self.icc_bytes = total;
        self.icc.push((*sequence, *count, chunk));
    }

    /// The ICC profile, if its chunks are numbered 1..=n without gaps.
    fn icc_profile(&self) -> Option<Vec<u8>> {
        let count = self.icc.first()?.1;
        if usize::from(count) != self.icc.len() || self.icc.iter().any(|c| c.1 != count) {
            return None;
        }
        let mut profile = Vec::new();
        profile.try_reserve_exact(self.icc_bytes).ok()?;
        for sequence in 1..=count {
            let chunk = self.icc.iter().find(|c| c.0 == sequence)?;
            profile.extend_from_slice(chunk.2);
        }
        Some(profile)
    }

    /// Builds the public metadata for `frame`.
    pub(crate) fn finish(&self, frame: &Frame, restart_interval: u16) -> Metadata {
        Metadata {
            width: frame.width as u16,
            height: frame.height as u16,
            components: frame.components.len() as u8,
            precision: frame.precision,
            color_space: self.color_space(frame),
            coding: frame.coding,
            arithmetic: frame.arithmetic,
            sampling: frame
                .components
                .iter()
                .map(|c| (c.h as u8, c.v as u8))
                .collect(),
            restart_interval,
            orientation: self.exif.and_then(exif_orientation),
            icc_profile: self.icc_profile(),
            exif: self.exif.map(<[u8]>::to_vec),
            density: self.density,
            adobe_transform: self.adobe_transform,
        }
    }

    /// The colour space, by the usual rules: JFIF or Adobe transform 1
    /// means YCbCr, Adobe transform 0 means RGB (or CMYK), Adobe transform
    /// 2 means YCCK, and component identifiers `R`, `G`, `B` mean RGB.
    pub(crate) fn color_space(&self, frame: &Frame) -> ColorSpace {
        let ids: Vec<u8> = frame.components.iter().map(|c| c.id).collect();
        match (ids.len(), self.adobe_transform) {
            (1, _) => ColorSpace::Gray,
            (4, Some(2)) => ColorSpace::Ycck,
            (4, _) => ColorSpace::Cmyk,
            _ if ids == [1, 2, 3] => ColorSpace::YCbCr,
            _ if ids == *b"RGB" => ColorSpace::Rgb,
            _ if self.jfif => ColorSpace::YCbCr,
            (_, Some(0)) => ColorSpace::Rgb,
            _ => ColorSpace::YCbCr,
        }
    }
}

/// The orientation (1..=8) from IFD0 of a TIFF-structured EXIF block.
fn exif_orientation(tiff: &[u8]) -> Option<u8> {
    let little = match tiff.get(..4)? {
        [b'I', b'I', 42, 0] => true,
        [b'M', b'M', 0, 42] => false,
        _ => return None,
    };
    let u16_at = |at: usize| -> Option<u16> {
        let b = tiff.get(at..at + 2)?;
        Some(if little {
            u16::from_le_bytes([b[0], b[1]])
        } else {
            u16::from_be_bytes([b[0], b[1]])
        })
    };
    let ifd = {
        let b = tiff.get(4..8)?;
        let raw = [b[0], b[1], b[2], b[3]];
        usize::try_from(if little {
            u32::from_le_bytes(raw)
        } else {
            u32::from_be_bytes(raw)
        })
        .ok()?
    };
    let entries = usize::from(u16_at(ifd)?).min(IFD_ENTRIES_MAX);
    for i in 0..entries {
        let entry = ifd.checked_add(2 + 12 * i)?;
        if u16_at(entry)? == ORIENTATION_TAG {
            // SHORT type, one value, stored in the first two value bytes.
            let value = u16_at(entry + 8)?;
            return u8::try_from(value).ok().filter(|v| (1..=8).contains(v));
        }
    }
    None
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn tiff_with_orientation(little: bool, value: u16) -> Vec<u8> {
        let mut t = Vec::new();
        let u16b = |v: u16| {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        let u32b = |v: u32| {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        t.extend_from_slice(if little { b"II" } else { b"MM" });
        t.extend_from_slice(&u16b(42));
        t.extend_from_slice(&u32b(8));
        t.extend_from_slice(&u16b(2));
        for (tag, v) in [(0x010F_u16, 0_u16), (ORIENTATION_TAG, value)] {
            t.extend_from_slice(&u16b(tag));
            t.extend_from_slice(&u16b(3));
            t.extend_from_slice(&u32b(1));
            t.extend_from_slice(&u16b(v));
            t.extend_from_slice(&[0, 0]);
        }
        t
    }

    #[test]
    fn reads_exif_orientation_in_both_byte_orders() {
        assert_eq!(exif_orientation(&tiff_with_orientation(true, 6)), Some(6));
        assert_eq!(exif_orientation(&tiff_with_orientation(false, 8)), Some(8));
        assert_eq!(exif_orientation(&tiff_with_orientation(false, 9)), None);
        let full = tiff_with_orientation(true, 3);
        for cut in 0..full.len() - 2 {
            assert_eq!(exif_orientation(&full[..cut]), None);
        }
    }

    #[test]
    fn assembles_icc_chunks_in_order() {
        let limits = Limits::default();
        let mut m = MetadataCollector::default();
        m.application(0xE2, b"ICC_PROFILE\0\x02\x02world", &limits);
        m.application(0xE2, b"ICC_PROFILE\0\x01\x02hello ", &limits);
        assert_eq!(m.icc_profile().as_deref(), Some(&b"hello world"[..]));
        let mut gap = MetadataCollector::default();
        gap.application(0xE2, b"ICC_PROFILE\0\x01\x02hello", &limits);
        assert_eq!(gap.icc_profile(), None);
    }
}
