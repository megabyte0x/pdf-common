//! The JP2 file wrapper (T.800, Annex I), read tolerantly.
//!
//! Only the codestream is required. A damaged box is dropped, and damaged
//! framing leads to a search for the codestream itself.
use crate::{
    Error::{self, Malformed},
    codestream::{be, be8, be16, be32},
};

/// Boxes looked at in one file, superbox contents included.
const MAX_BOXES: usize = 4096;
const MAX_PALETTE_ENTRIES: usize = 1024;
/// Start of codestream followed by the size marker.
const STREAM_START: [u8; 4] = [0xff, 0x4f, 0xff, 0x51];

/// Colour space of the decoded channels.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ColorSpec {
    /// The file does not say, as in a raw codestream.
    #[default]
    Unspecified,
    /// An enumerated space: 16 is sRGB, 17 is gray, 18 is sYCC, 12 is CMYK
    /// and 14 is `CIELab`.
    Enumerated(u32),
    /// An ICC profile, not validated.
    Icc(Vec<u8>),
}

#[derive(Clone, Debug)]
pub(crate) struct Palette {
    /// Bits and signedness of each column.
    pub(crate) columns: Vec<(u8, bool)>,
    /// Entries, one row after another.
    pub(crate) values: Vec<u16>,
}

/// Where one channel comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChannelMap {
    pub(crate) component: u16,
    /// Palette column, or the component itself.
    pub(crate) column: Option<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChannelDefinition {
    pub(crate) channel: u16,
    pub(crate) kind: u16,
    pub(crate) association: u16,
}

pub(crate) struct Wrapper<'a> {
    pub(crate) color: ColorSpec,
    pub(crate) palette: Option<Palette>,
    pub(crate) mapping: Vec<ChannelMap>,
    pub(crate) definitions: Vec<ChannelDefinition>,
    pub(crate) stream: &'a [u8],
}

/// Take the box at the front: its type and contents. Contents that claim to
/// be longer than the file end with it.
fn next_box<'a>(s: &mut &'a [u8]) -> Result<([u8; 4], &'a [u8]), Error> {
    let length = be32(s)?;
    let name = be(s, 4)?;
    let name = [name[0], name[1], name[2], name[3]];
    let n = match length {
        0 => s.len(),
        1 => {
            let high = be32(s)?;
            let low = be32(s)?;
            let length = u64::from(high) << 32 | u64::from(low);
            usize::try_from(length.checked_sub(16).ok_or(Malformed)?).unwrap_or(usize::MAX)
        }
        _ => length.checked_sub(8).ok_or(Malformed)? as usize,
    };
    let n = n.min(s.len());
    Ok((name, be(s, n)?))
}

fn color(mut s: &[u8]) -> Option<ColorSpec> {
    let method = be8(&mut s).ok()?;
    be(&mut s, 2).ok()?; // Precedence and approximation.
    match method {
        1 => be32(&mut s).ok().map(ColorSpec::Enumerated),
        2 | 3 => Some(ColorSpec::Icc(s.to_vec())),
        _ => None,
    }
}

fn palette(mut s: &[u8]) -> Result<Palette, Error> {
    let entries = usize::from(be16(&mut s)?);
    let columns = usize::from(be8(&mut s)?);
    if entries == 0 || entries > MAX_PALETTE_ENTRIES || columns == 0 {
        return Err(Malformed);
    }
    let mut columns: Vec<_> = be(&mut s, columns)?
        .iter()
        .map(|&b| ((b & 0x7f) + 1, b & 0x80 != 0))
        .collect();
    let row: usize = columns
        .iter()
        .map(|&(bits, _)| usize::from(bits.div_ceil(8)))
        .sum();
    // Reading stops at the end of the box, so the count alone allocates nothing.
    let mut values = Vec::with_capacity(columns.len() * entries.min(s.len() / row));
    'rows: for _ in 0..entries {
        for &(bits, _) in &columns {
            let Ok(bytes) = be(&mut s, bits.div_ceil(8).into()) else {
                break 'rows;
            };
            let value = bytes.iter().fold(0_u64, |v, &b| v << 8 | u64::from(b));
            values.push((value >> bits.saturating_sub(16)) as u16);
        }
    }
    let row_length = columns.len();
    values.truncate(values.len() / row_length * row_length);
    if values.is_empty() {
        return Err(Malformed);
    }
    // Some files declare the depth of the indices instead. Entries that do
    // not fit take up whole bytes.
    for (i, (bits, _)) in columns.iter_mut().enumerate() {
        let largest = values[i..].iter().step_by(row_length).max();
        let needed = largest.map_or(0, |v| u16::BITS - v.leading_zeros()) as u8;
        if needed > *bits {
            *bits = needed.next_multiple_of(8);
        }
    }
    Ok(Palette { columns, values })
}

/// Read the wrapper, or treat the data as a raw codestream.
pub(crate) fn parse(data: &[u8]) -> Result<Wrapper<'_>, Error> {
    let mut wrapper = Wrapper {
        color: ColorSpec::Unspecified,
        palette: None,
        mapping: Vec::new(),
        definitions: Vec::new(),
        stream: data,
    };
    if data.starts_with(&STREAM_START[..2]) {
        return Ok(wrapper);
    }
    let mut stream = None;
    let mut s = data;
    let mut after_header = None;
    for _ in 0..MAX_BOXES {
        if s.is_empty() {
            let Some(rest) = after_header.take() else {
                break;
            };
            s = rest;
            continue;
        }
        let Ok((name, body)) = next_box(&mut s) else {
            let Some(rest) = after_header.take() else {
                break;
            };
            s = rest;
            continue;
        };
        match &name {
            // Look inside the first header box, then go on after it. Boxes
            // nested any deeper are not looked at.
            b"jp2h" if after_header.is_none() => {
                after_header = Some(s);
                s = body;
            }
            b"colr" if wrapper.color == ColorSpec::Unspecified => {
                wrapper.color = color(body).unwrap_or_default();
            }
            b"pclr" if wrapper.palette.is_none() => wrapper.palette = palette(body).ok(),
            b"cmap" if wrapper.mapping.is_empty() => {
                let entries = body.as_chunks::<4>().0.iter();
                wrapper.mapping = entries
                    .map(|&[c0, c1, kind, column]| ChannelMap {
                        component: u16::from_be_bytes([c0, c1]),
                        column: (kind == 1).then_some(column),
                    })
                    .collect();
            }
            b"cdef" if wrapper.definitions.is_empty() => {
                let entries = body.get(2..).unwrap_or_default().as_chunks::<6>().0.iter();
                wrapper.definitions = entries
                    .map(|&[c0, c1, k0, k1, a0, a1]| ChannelDefinition {
                        channel: u16::from_be_bytes([c0, c1]),
                        kind: u16::from_be_bytes([k0, k1]),
                        association: u16::from_be_bytes([a0, a1]),
                    })
                    .collect();
            }
            b"jp2c" => {
                stream = Some(body);
                break;
            }
            _ => {}
        }
    }
    wrapper.stream = match stream {
        Some(stream) if stream.starts_with(&STREAM_START) => stream,
        _ => {
            let at = data.windows(4).position(|w| w == STREAM_START);
            &data[at.ok_or(Malformed)?..]
        }
    };
    Ok(wrapper)
}
