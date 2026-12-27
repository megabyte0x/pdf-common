//! A forgiving walker over JPEG marker segments (T.81 B.1.1.2–B.1.1.4).
//!
//! It skips stray bytes between segments, collapses fill bytes (`FF FF …`),
//! ignores stuffed `FF 00` pairs and bounds-checks every declared length.

use crate::ParseError;

/// One marker and, for markers that carry one, its payload.
pub(crate) struct Segment<'a> {
    pub(crate) marker: u8,
    /// Offset of the first payload byte (just after the length field).
    pub(crate) payload_offset: usize,
    pub(crate) payload: &'a [u8],
}

/// True for markers that stand alone without a length field.
fn is_standalone(marker: u8) -> bool {
    matches!(marker, 0x01 | 0xD0..=0xD9)
}

/// Iterates over the segments after the SOI marker.
pub(crate) struct Segments<'a> {
    data: &'a [u8],
    /// Where the search for the next marker starts.
    position: usize,
}

impl<'a> Segments<'a> {
    /// Checks the SOI marker and positions the walker after it.
    pub(crate) fn new(data: &'a [u8]) -> Result<Self, ParseError> {
        if data.len() < 2 || data[0] != 0xFF || data[1] != 0xD8 {
            return Err(ParseError::NotJpeg);
        }
        Ok(Self { data, position: 2 })
    }

    /// An upper bound on the calls to [`Segments::next_segment`] before it
    /// returns `Ok(None)` or an error: every segment it returns takes at
    /// least two bytes, a marker.
    pub(crate) fn calls_max(&self) -> usize {
        self.data.len() / 2 + 1
    }

    /// Continues the walk from `position` (for example after the
    /// entropy-coded data of a scan).
    pub(crate) fn seek(&mut self, position: usize) {
        assert!(position <= self.data.len());
        self.position = position;
    }

    /// Returns the next segment, `Ok(None)` at end of data.
    pub(crate) fn next_segment(&mut self) -> Result<Option<Segment<'a>>, ParseError> {
        let data = self.data;
        // Every pass that does not return skips at least two bytes, so the
        // loop ends by the end of `data`.
        while self.position < data.len() {
            let position_before = self.position;
            // Find a marker prefix.
            let Some(relative) = data[self.position..].iter().position(|&b| b == 0xFF) else {
                break;
            };
            let mut prefix = self.position + relative;
            // Skip fill bytes.
            while data.get(prefix + 1) == Some(&0xFF) {
                prefix += 1;
            }
            let Some(&marker) = data.get(prefix + 1) else {
                break;
            };
            if marker == 0x00 {
                // Stuffed byte inside entropy-coded data: not a marker.
                self.position = prefix + 2;
                assert!(self.position >= position_before + 2);
                continue;
            }
            let segment = self.segment_at(prefix, marker)?;
            assert!(self.position >= position_before + 2 && self.position <= data.len());
            return Ok(Some(segment));
        }
        self.position = data.len();
        Ok(None)
    }

    /// The segment whose `FF` prefix is at `prefix` and whose marker is
    /// `marker`; moves the walker past it.
    fn segment_at(&mut self, prefix: usize, marker: u8) -> Result<Segment<'a>, ParseError> {
        let data = self.data;
        assert!(prefix + 1 < data.len() && data[prefix] == 0xFF && data[prefix + 1] == marker);
        if is_standalone(marker) {
            self.position = prefix + 2;
            return Ok(Segment {
                marker,
                payload_offset: prefix + 2,
                payload: &[],
            });
        }
        let length_bytes = data
            .get(prefix + 2..prefix + 4)
            .ok_or(ParseError::Truncated)?;
        let length = usize::from(u16::from_be_bytes([length_bytes[0], length_bytes[1]]));
        if length < 2 {
            return Err(ParseError::InvalidSegmentLength { offset: prefix });
        }
        let start = prefix + 4;
        let end = prefix + 2 + length;
        let payload = data.get(start..end).ok_or(ParseError::Truncated)?;
        self.position = end;
        Ok(Segment {
            marker,
            payload_offset: start,
            payload,
        })
    }
}
