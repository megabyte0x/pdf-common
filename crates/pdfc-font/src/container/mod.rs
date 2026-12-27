//! Font containers: bare sfnt (TrueType / OpenType), TrueType collections,
//! WOFF and WOFF2. WOFF and WOFF2 are decoded into an ordinary sfnt in
//! memory; bare fonts are read in place.

pub(crate) mod sfnt;
pub(crate) mod woff;
pub(crate) mod woff2;

use std::borrow::Cow;

use crate::error::{FontError, Result};
use crate::limits::Limits;
use crate::reader::u32_at;

/// The sfnt bytes of one font and where its table directory starts.
pub(crate) struct Loaded<'a> {
    /// The sfnt (or collection) bytes; owned when decoded from WOFF/WOFF2.
    pub(crate) data: Cow<'a, [u8]>,
    /// Offset of the chosen font's table directory within `data`.
    pub(crate) directory_offset: usize,
}

/// The container format of a font file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Container {
    /// A single TrueType or OpenType font.
    Sfnt,
    /// A TrueType / OpenType collection (`ttcf`).
    Collection,
    /// WOFF 1.0.
    Woff,
    /// WOFF 2.0.
    Woff2,
}

/// Identifies the container format from the first four bytes.
pub(crate) fn detect(data: &[u8]) -> Result<Container> {
    let magic = u32_at(data, 0).map_err(|_| FontError::UnknownFormat)?;
    if sfnt::is_sfnt_version(magic) {
        Ok(Container::Sfnt)
    } else if magic == sfnt::TAG_TTC {
        Ok(Container::Collection)
    } else if magic == woff::SIGNATURE {
        Ok(Container::Woff)
    } else if magic == woff2::SIGNATURE {
        Ok(Container::Woff2)
    } else {
        Err(FontError::UnknownFormat)
    }
}

/// Number of fonts in a file of any supported container.
pub(crate) fn font_count(data: &[u8], limits: &Limits) -> Result<usize> {
    match detect(data)? {
        Container::Sfnt | Container::Woff => Ok(1),
        Container::Collection => sfnt::collection_offsets(data, limits).map(|o| o.len()),
        Container::Woff2 => woff2::font_count(data, limits),
    }
}

/// Locates (and if needed decodes) font number `index` of `data`.
pub(crate) fn load<'a>(data: &'a [u8], index: usize, limits: &Limits) -> Result<Loaded<'a>> {
    if data.len() > limits.max_input_bytes {
        return Err(FontError::LimitExceeded("input size"));
    }
    match detect(data)? {
        Container::Sfnt => {
            if index != 0 {
                return Err(FontError::Invalid("font index out of range"));
            }
            Ok(Loaded {
                data: Cow::Borrowed(data),
                directory_offset: 0,
            })
        }
        Container::Collection => {
            let offsets = sfnt::collection_offsets(data, limits)?;
            let offset = *offsets
                .get(index)
                .ok_or(FontError::Invalid("font index out of range"))?;
            Ok(Loaded {
                data: Cow::Borrowed(data),
                directory_offset: offset,
            })
        }
        Container::Woff => {
            if index != 0 {
                return Err(FontError::Invalid("font index out of range"));
            }
            Ok(Loaded {
                data: Cow::Owned(woff::decode(data, limits)?),
                directory_offset: 0,
            })
        }
        Container::Woff2 => Ok(Loaded {
            data: Cow::Owned(woff2::decode(data, index, limits)?),
            directory_offset: 0,
        }),
    }
}
