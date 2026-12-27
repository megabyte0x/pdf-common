//! Frame and scan headers (T.81 B.2.2, B.2.3) and the block geometry
//! derived from them (A.1.1, A.2).

use super::types::Coding;
use crate::DecodeError;

/// Components a frame may have here (T.81 allows 255; files use 1–4).
pub(crate) const COMPONENTS_MAX: usize = 4;
/// Blocks one MCU of an interleaved scan may hold (B.2.3).
const MCU_BLOCKS_MAX: usize = 10;

/// One frame component and its derived geometry.
#[derive(Clone, Debug)]
pub(crate) struct Component {
    pub(crate) id: u8,
    /// Sampling factors (1..=4); forced to 1 in a one-component frame.
    pub(crate) h: usize,
    pub(crate) v: usize,
    pub(crate) quant_index: usize,
    /// Size in samples (A.1.1): `ceil(width * h / h_max)`.
    pub(crate) width: usize,
    pub(crate) height: usize,
    /// Blocks covering the MCU grid: `mcus_x * h` by `mcus_y * v`.
    pub(crate) blocks_w: usize,
    pub(crate) blocks_h: usize,
}

impl Component {
    /// Blocks a non-interleaved scan of this component codes (A.2.2).
    pub(crate) fn scan_blocks(&self) -> (usize, usize) {
        (self.width.div_ceil(8), self.height.div_ceil(8))
    }
}

/// A parsed frame header.
#[derive(Clone, Debug)]
pub(crate) struct Frame {
    pub(crate) coding: Coding,
    pub(crate) arithmetic: bool,
    pub(crate) precision: u8,
    pub(crate) width: usize,
    /// 0 until a DNL marker defines it.
    pub(crate) height: usize,
    pub(crate) components: Vec<Component>,
    pub(crate) h_max: usize,
    pub(crate) v_max: usize,
    pub(crate) mcus_x: usize,
    pub(crate) mcus_y: usize,
}

impl Frame {
    /// Parses an `SOFn` payload; `marker` is `n`'s marker code.
    pub(crate) fn parse(marker: u8, payload: &[u8]) -> Result<Self, DecodeError> {
        let header = payload
            .get(..6)
            .ok_or(DecodeError::Malformed("short frame header"))?;
        let count = usize::from(header[5]);
        if payload.len() < 6 + 3 * count {
            return Err(DecodeError::Malformed("short frame header"));
        }
        if count == 0 || count == 2 || count > COMPONENTS_MAX {
            return Err(DecodeError::Unsupported(
                "component count other than 1, 3 or 4",
            ));
        }
        let mut components = Vec::with_capacity(count);
        for spec in payload[6..6 + 3 * count].as_chunks::<3>().0 {
            let (h, v) = (usize::from(spec[1] >> 4), usize::from(spec[1] & 15));
            if !(1..=4).contains(&h) || !(1..=4).contains(&v) || spec[2] > 3 {
                return Err(DecodeError::Malformed("frame component specification"));
            }
            if components.iter().any(|c: &Component| c.id == spec[0]) {
                return Err(DecodeError::Malformed("duplicate component identifier"));
            }
            let (h, v) = if count == 1 { (1, 1) } else { (h, v) };
            components.push(Component {
                id: spec[0],
                h,
                v,
                quant_index: usize::from(spec[2]),
                width: 0,
                height: 0,
                blocks_w: 0,
                blocks_h: 0,
            });
        }
        let (coding, arithmetic) = coding_of(marker);
        let mut frame = Self {
            coding,
            arithmetic,
            precision: header[0],
            width: usize::from(u16::from_be_bytes([header[3], header[4]])),
            height: usize::from(u16::from_be_bytes([header[1], header[2]])),
            h_max: components.iter().map(|c| c.h).max().unwrap_or(1),
            v_max: components.iter().map(|c| c.v).max().unwrap_or(1),
            components,
            mcus_x: 0,
            mcus_y: 0,
        };
        if frame.width == 0 {
            return Err(DecodeError::Malformed("zero frame width"));
        }
        frame.set_height(frame.height);
        Ok(frame)
    }

    /// Sets the height (from the header or a DNL marker) and derives the
    /// geometry.
    pub(crate) fn set_height(&mut self, height: usize) {
        assert!(self.width > 0 && self.h_max >= 1 && self.v_max >= 1);
        self.height = height;
        self.mcus_x = self.width.div_ceil(8 * self.h_max);
        self.mcus_y = height.div_ceil(8 * self.v_max);
        for c in &mut self.components {
            c.width = (self.width * c.h).div_ceil(self.h_max);
            c.height = (height * c.v).div_ceil(self.v_max);
            c.blocks_w = self.mcus_x * c.h;
            c.blocks_h = self.mcus_y * c.v;
            assert!(c.blocks_w * 8 >= c.width && c.blocks_h * 8 >= c.height);
        }
    }

    /// Total number of blocks over all components.
    pub(crate) fn block_count(&self) -> u64 {
        self.components
            .iter()
            .map(|c| c.blocks_w as u64 * c.blocks_h as u64)
            .sum()
    }
}

/// The coding process and entropy coder named by an `SOFn` marker.
fn coding_of(marker: u8) -> (Coding, bool) {
    match marker {
        0xC0 => (Coding::Baseline, false),
        0xC1 => (Coding::Extended, false),
        0xC2 => (Coding::Progressive, false),
        0xC9 => (Coding::Extended, true),
        0xCA => (Coding::Progressive, true),
        0xCB | 0xCD..=0xCF => (Coding::Other, true),
        _ => (Coding::Other, false),
    }
}

/// One component of a scan.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ScanComponent {
    /// Index into [`Frame::components`].
    pub(crate) index: usize,
    pub(crate) dc_table: usize,
    pub(crate) ac_table: usize,
}

/// A parsed scan header.
#[derive(Clone, Debug)]
pub(crate) struct Scan {
    pub(crate) components: Vec<ScanComponent>,
    /// Spectral selection start and end (zig-zag indices).
    pub(crate) ss: usize,
    pub(crate) se: usize,
    /// Successive approximation high and low bit positions.
    pub(crate) ah: u32,
    pub(crate) al: u32,
    /// Offset of the first entropy-coded byte.
    pub(crate) data_start: usize,
}

impl Scan {
    /// Parses an SOS payload against `frame`.
    pub(crate) fn parse(
        payload: &[u8],
        frame: &Frame,
        data_start: usize,
    ) -> Result<Self, DecodeError> {
        let count = usize::from(
            *payload
                .first()
                .ok_or(DecodeError::Malformed("empty scan header"))?,
        );
        if count == 0 || count > COMPONENTS_MAX || payload.len() < 4 + 2 * count {
            return Err(DecodeError::Malformed("scan header"));
        }
        let mut components: Vec<ScanComponent> = Vec::with_capacity(count);
        for spec in payload[1..=2 * count].as_chunks::<2>().0 {
            let index = frame
                .components
                .iter()
                .position(|c| c.id == spec[0])
                .ok_or(DecodeError::Malformed("scan names an unknown component"))?;
            if components.iter().any(|c| c.index == index) {
                return Err(DecodeError::Malformed("scan names a component twice"));
            }
            let (dc_table, ac_table) = (usize::from(spec[1] >> 4), usize::from(spec[1] & 15));
            if dc_table > 3 || ac_table > 3 {
                return Err(DecodeError::Malformed("scan Huffman table selector"));
            }
            components.push(ScanComponent {
                index,
                dc_table,
                ac_table,
            });
        }
        let tail = &payload[1 + 2 * count..4 + 2 * count];
        let scan = Self {
            components,
            ss: usize::from(tail[0]),
            se: usize::from(tail[1]),
            ah: u32::from(tail[2] >> 4),
            al: u32::from(tail[2] & 15),
            data_start,
        };
        scan.validate(frame)?;
        Ok(scan)
    }

    fn validate(&self, frame: &Frame) -> Result<(), DecodeError> {
        let blocks: usize = self
            .components
            .iter()
            .map(|c| frame.components[c.index].h * frame.components[c.index].v)
            .sum();
        if self.components.len() > 1 && blocks > MCU_BLOCKS_MAX {
            return Err(DecodeError::Malformed("too many blocks per MCU"));
        }
        if frame.coding != Coding::Progressive {
            return Ok(());
        }
        let spectral_ok = self.ss <= self.se
            && self.se <= 63
            && (self.ss > 0 || self.se == 0)
            && (self.ss == 0 || self.components.len() == 1);
        if !spectral_ok || self.al > 13 || self.ah > 13 {
            return Err(DecodeError::Malformed("progressive scan parameters"));
        }
        Ok(())
    }

    /// Whether this scan interleaves several components.
    pub(crate) fn interleaved(&self) -> bool {
        self.components.len() > 1
    }

    /// Units (MCUs, or blocks for a non-interleaved scan) across and down.
    pub(crate) fn units(&self, frame: &Frame) -> (usize, usize) {
        if self.interleaved() {
            (frame.mcus_x, frame.mcus_y)
        } else {
            frame.components[self.components[0].index].scan_blocks()
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn sof(components: &[(u8, u8, u8)]) -> Vec<u8> {
        let mut p = vec![8, 0, 17, 0, 33, components.len() as u8];
        for &(id, hv, tq) in components {
            p.extend_from_slice(&[id, hv, tq]);
        }
        p
    }

    #[test]
    fn geometry_of_a_420_frame() {
        let frame = Frame::parse(0xC0, &sof(&[(1, 0x22, 0), (2, 0x11, 1), (3, 0x11, 1)])).unwrap();
        assert_eq!((frame.mcus_x, frame.mcus_y), (3, 2));
        let (y, cb) = (&frame.components[0], &frame.components[1]);
        assert_eq!((y.width, y.height, y.blocks_w, y.blocks_h), (33, 17, 6, 4));
        assert_eq!(
            (cb.width, cb.height, cb.blocks_w, cb.blocks_h),
            (17, 9, 3, 2)
        );
        assert_eq!(cb.scan_blocks(), (3, 2));
        assert_eq!(y.scan_blocks(), (5, 3));
    }

    #[test]
    fn rejects_bad_frames() {
        let gray = Frame::parse(0xC0, &sof(&[(1, 0x22, 0)])).unwrap();
        assert_eq!((gray.components[0].h, gray.mcus_x), (1, 5)); // forced to 1x1
        assert!(Frame::parse(0xC0, &sof(&[(1, 0x51, 0)])).is_err());
        assert!(Frame::parse(0xC0, &sof(&[(1, 0x51, 0), (2, 0x11, 0), (3, 0x11, 0)])).is_err());
        assert!(Frame::parse(0xC0, &sof(&[(1, 0x11, 0), (1, 0x11, 0), (3, 0x11, 0)])).is_err());
        assert!(Frame::parse(0xC0, &sof(&[(1, 0x11, 0), (2, 0x11, 0)])).is_err());
        assert!(Frame::parse(0xC0, &[8, 0, 1]).is_err());
    }
}
