//! Marker-segment parsing (T.81 Annex B): tables, frame and scan headers,
//! restart intervals, DNL, and the metadata segments of JFIF (T.871),
//! EXIF (APP1), ICC (APP2) and Adobe (APP14).

use super::frame::{Frame, Scan};
use super::huffman::HuffmanTable;
use super::idct::ZIGZAG_TRANSPOSED;
use super::metadata::MetadataCollector;
use super::types::{Coding, Limits};
use crate::segments::Segments;
use crate::tables::{HuffmanSpec, STD_AC_CHROMA, STD_AC_LUMA, STD_DC_CHROMA, STD_DC_LUMA};
use crate::{DecodeError, ParseError};

const EOI: u8 = 0xD9;
const SOS: u8 = 0xDA;
const DQT: u8 = 0xDB;
const DNL: u8 = 0xDC;
const DRI: u8 = 0xDD;
const DHT: u8 = 0xC4;

/// Quantization and Huffman tables and the restart interval in effect.
#[derive(Clone)]
pub(crate) struct Tables {
    /// Quantization tables in the transposed block order of
    /// [`ZIGZAG_TRANSPOSED`].
    pub(crate) quant: [[u16; 64]; 4],
    pub(crate) quant_defined: [bool; 4],
    pub(crate) dc: [HuffmanTable; 4],
    pub(crate) ac: [HuffmanTable; 4],
    pub(crate) restart_interval: u16,
}

impl Tables {
    fn new() -> Box<Self> {
        Box::new(Self {
            quant: [[0; 64]; 4],
            quant_defined: [false; 4],
            dc: [(); 4].map(|()| HuffmanTable::empty()),
            ac: [(); 4].map(|()| HuffmanTable::empty()),
            restart_interval: 0,
        })
    }

    /// Fills undefined Huffman tables that `scan` uses with the typical
    /// tables of Annex K.3, as motion-JPEG files expect.
    pub(crate) fn default_missing_huffman(&mut self, scan: &Scan) -> Result<(), DecodeError> {
        for c in &scan.components {
            if !self.dc[c.dc_table].defined {
                let spec = if c.dc_table == 0 {
                    &STD_DC_LUMA
                } else {
                    &STD_DC_CHROMA
                };
                self.dc[c.dc_table] = table_from_spec(spec)?;
            }
            if !self.ac[c.ac_table].defined {
                let spec = if c.ac_table == 0 {
                    &STD_AC_LUMA
                } else {
                    &STD_AC_CHROMA
                };
                self.ac[c.ac_table] = table_from_spec(spec)?;
            }
        }
        Ok(())
    }
}

fn table_from_spec(spec: &HuffmanSpec) -> Result<HuffmanTable, DecodeError> {
    HuffmanTable::new(&spec.bits, spec.symbols())
}

/// What the marker walk stopped at.
pub(crate) enum Event {
    /// A scan header; entropy-coded data starts at `Scan::data_start`.
    Scan(Scan),
    /// EOI.
    End,
}

/// Walks the marker segments of one JPEG file.
pub(crate) struct Parser<'a> {
    pub(crate) data: &'a [u8],
    segments: Segments<'a>,
    pub(crate) tables: Box<Tables>,
    pub(crate) frame: Option<Frame>,
    pub(crate) metadata: MetadataCollector<'a>,
    /// Restart interval at the first scan, for the metadata.
    pub(crate) first_restart_interval: Option<u16>,
    pub(crate) scans_seen: u32,
    limits: Limits,
}

fn map_parse_error(error: &ParseError) -> DecodeError {
    match error {
        ParseError::NotJpeg => DecodeError::NotJpeg,
        ParseError::InvalidSegmentLength { .. } => DecodeError::Malformed("marker segment length"),
        _ => DecodeError::Truncated,
    }
}

impl<'a> Parser<'a> {
    pub(crate) fn new(data: &'a [u8], limits: &Limits) -> Result<Self, DecodeError> {
        let segments = Segments::new(data).map_err(|e| map_parse_error(&e))?;
        Ok(Self {
            data,
            segments,
            tables: Tables::new(),
            frame: None,
            metadata: MetadataCollector::default(),
            first_restart_interval: None,
            scans_seen: 0,
            limits: *limits,
        })
    }

    /// Moves the walk to `position` (after a scan's entropy-coded data).
    pub(crate) fn seek(&mut self, position: usize) {
        self.segments.seek(position);
    }

    /// Reads segments up to the next scan header or EOI; data that ends
    /// before EOI is [`DecodeError::Truncated`].
    pub(crate) fn next_event(&mut self) -> Result<Event, DecodeError> {
        let calls_max = self.segments.calls_max();
        for _ in 0..calls_max {
            let Some(segment) = self
                .segments
                .next_segment()
                .map_err(|e| map_parse_error(&e))?
            else {
                return Err(DecodeError::Truncated);
            };
            match segment.marker {
                EOI => return Ok(Event::End),
                SOS => {
                    return self
                        .scan(segment.payload, segment.payload_offset)
                        .map(Event::Scan);
                }
                _ => self.segment(segment.marker, segment.payload)?,
            }
        }
        Ok(Event::End)
    }

    fn segment(&mut self, marker: u8, payload: &'a [u8]) -> Result<(), DecodeError> {
        match marker {
            DQT => self.quantization_tables(payload),
            DHT => self.huffman_tables(payload),
            DRI => {
                let bytes = payload
                    .get(..2)
                    .ok_or(DecodeError::Malformed("short DRI"))?;
                self.tables.restart_interval = u16::from_be_bytes([bytes[0], bytes[1]]);
                Ok(())
            }
            // C4 (DHT) is matched above; C8 (JPG) and CC (DAC) are not frames.
            0xC0..=0xCF if !matches!(marker, 0xC8 | 0xCC) => self.frame_header(marker, payload),
            0xE0..=0xEF => {
                self.metadata.application(marker, payload, &self.limits);
                Ok(())
            }
            // DNL is read by `dnl_height`; COM, a stray SOI, RSTn, TEM and
            // the reserved markers carry nothing needed here.
            _ => Ok(()),
        }
    }

    fn frame_header(&mut self, marker: u8, payload: &[u8]) -> Result<(), DecodeError> {
        if self.frame.is_some() {
            return Err(DecodeError::Unsupported(
                "more than one frame (hierarchical mode)",
            ));
        }
        let frame = Frame::parse(marker, payload)?;
        let pixels = frame.width as u64 * frame.height as u64;
        if pixels > self.limits.max_pixels {
            return Err(DecodeError::LimitExceeded("pixel count"));
        }
        self.frame = Some(frame);
        Ok(())
    }

    fn scan(&mut self, payload: &[u8], payload_offset: usize) -> Result<Scan, DecodeError> {
        let frame = self
            .frame
            .as_ref()
            .ok_or(DecodeError::Malformed("scan before the frame header"))?;
        self.scans_seen += 1;
        if self.scans_seen > self.limits.max_scans {
            return Err(DecodeError::LimitExceeded("scan count"));
        }
        let scan = Scan::parse(payload, frame, payload_offset + payload.len())?;
        self.first_restart_interval
            .get_or_insert(self.tables.restart_interval);
        self.tables.default_missing_huffman(&scan)?;
        Ok(scan)
    }

    fn quantization_tables(&mut self, mut payload: &[u8]) -> Result<(), DecodeError> {
        // Each pass consumes at least 65 bytes.
        while let Some((&info, rest)) = payload.split_first() {
            let (precision, index) = (info >> 4, usize::from(info & 15));
            let size = match precision {
                0 => 64,
                1 => 128,
                _ => return Err(DecodeError::Malformed("quantization table precision")),
            };
            let values = rest
                .get(..size)
                .ok_or(DecodeError::Malformed("short DQT"))?;
            let table = self
                .tables
                .quant
                .get_mut(index)
                .ok_or(DecodeError::Malformed("quantization table index"))?;
            for (k, &position) in ZIGZAG_TRANSPOSED.iter().enumerate() {
                table[usize::from(position)] = if size == 64 {
                    u16::from(values[k])
                } else {
                    u16::from_be_bytes([values[2 * k], values[2 * k + 1]])
                };
            }
            self.tables.quant_defined[index] = true;
            payload = &rest[size..];
        }
        Ok(())
    }

    fn huffman_tables(&mut self, mut payload: &[u8]) -> Result<(), DecodeError> {
        // Each pass consumes at least 17 bytes.
        while let Some((&info, rest)) = payload.split_first() {
            let (class, index) = (info >> 4, usize::from(info & 15));
            let counts = rest.get(..16).ok_or(DecodeError::Malformed("short DHT"))?;
            let mut bits = [0u8; 16];
            bits.copy_from_slice(counts);
            let total: usize = bits.iter().map(|&b| usize::from(b)).sum();
            let values = rest
                .get(16..16 + total)
                .ok_or(DecodeError::Malformed("short DHT"))?;
            let table = HuffmanTable::new(&bits, values)?;
            let slot = match class {
                0 => self.tables.dc.get_mut(index),
                1 => self.tables.ac.get_mut(index),
                _ => None,
            };
            *slot.ok_or(DecodeError::Malformed("Huffman table class or index"))? = table;
            payload = &rest[16 + total..];
        }
        Ok(())
    }

    /// Height from the DNL marker following the first scan, for frames
    /// whose header leaves it 0 (B.2.5).
    /// Rejects frames this decoder cannot decode (their metadata can still
    /// be read).
    pub(crate) fn ensure_supported(frame: &Frame) -> Result<(), DecodeError> {
        if frame.coding == Coding::Other {
            return Err(DecodeError::Unsupported("lossless or hierarchical coding"));
        }
        if frame.arithmetic {
            return Err(DecodeError::Unsupported("arithmetic coding"));
        }
        if frame.precision != 8 {
            return Err(DecodeError::Unsupported(
                "sample precision other than 8 bits",
            ));
        }
        Ok(())
    }

    pub(crate) fn dnl_height(&self, scan_start: usize) -> Result<usize, DecodeError> {
        let mut from = scan_start;
        // Each pass moves past one marker.
        while let Some((at, marker)) = super::bits::next_marker(self.data, from) {
            if marker == DNL {
                let bytes = self
                    .data
                    .get(at + 4..at + 6)
                    .ok_or(DecodeError::Truncated)?;
                let height = usize::from(u16::from_be_bytes([bytes[0], bytes[1]]));
                if height == 0 {
                    return Err(DecodeError::Malformed("DNL height of zero"));
                }
                return Ok(height);
            }
            if !matches!(marker, 0xD0..=0xD7) {
                break;
            }
            from = at + 2;
        }
        Err(DecodeError::Malformed(
            "frame height is zero and no DNL marker follows",
        ))
    }
}
