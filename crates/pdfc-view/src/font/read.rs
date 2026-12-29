//! Bounds-checked big-endian reads and shared slices of font files.
use std::ops::Range;
use std::sync::Arc;

pub(super) fn u8_at(d: &[u8], at: usize) -> Option<u8> {
    d.get(at).copied()
}
pub(super) fn u16_at(d: &[u8], at: usize) -> Option<u16> {
    let b = d.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes([b[0], b[1]]))
}
pub(super) fn i16_at(d: &[u8], at: usize) -> Option<i16> {
    u16_at(d, at).map(|v| v as i16)
}
pub(super) fn u32_at(d: &[u8], at: usize) -> Option<u32> {
    let b = d.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}
/// A big-endian integer of 1 to 4 bytes.
pub(super) fn uint_at(d: &[u8], at: usize, size: usize) -> Option<u32> {
    let b = d.get(at..at.checked_add(size)?)?;
    Some(b.iter().fold(0, |v, &x| v << 8 | u32::from(x)))
}

/// Part of a font file that several owners share.
#[derive(Clone)]
pub(super) struct Blob {
    data: Arc<Vec<u8>>,
    range: Range<usize>,
}

impl Blob {
    pub(super) fn new(data: Arc<Vec<u8>>) -> Self {
        let range = 0..data.len();
        Self { data, range }
    }
    pub(super) fn bytes(&self) -> &[u8] {
        self.data.get(self.range.clone()).unwrap_or(&[])
    }
    /// A part of this part, cut at its end.
    pub(super) fn slice(&self, start: usize, len: usize) -> Self {
        let size = self.range.len();
        let start = start.min(size);
        let end = start.saturating_add(len).min(size);
        Self {
            data: self.data.clone(),
            range: self.range.start + start..self.range.start + end,
        }
    }
    pub(super) fn is_empty(&self) -> bool {
        self.range.is_empty()
    }
}

impl std::fmt::Debug for Blob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Blob({} bytes)", self.range.len())
    }
}
