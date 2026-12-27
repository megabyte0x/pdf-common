//! The `.traineddata` container: a table of component offsets followed by
//! the components themselves.
//!
//! Layout (all little-endian): a 32-bit entry count `n`, then `n` signed
//! 64-bit offsets from the start of the file, one per component type; `-1`
//! marks an absent component. A component runs from its offset to the next
//! present offset, or to the end of the file.

use super::reader::Reader;
use crate::OcrError;

/// Most component slots a container may declare.
const ENTRIES_MAX: u32 = 64;

/// Component slots used by LSTM recognition.
pub(crate) const COMPONENT_LSTM: usize = 17;
/// The unicharset that goes with the LSTM model.
pub(crate) const COMPONENT_LSTM_UNICHARSET: usize = 21;
/// The recoder that maps characters to network output codes.
pub(crate) const COMPONENT_LSTM_RECODER: usize = 22;
/// A free-form version string.
pub(crate) const COMPONENT_VERSION: usize = 23;

/// The components of a container, as byte ranges of the file.
#[derive(Debug)]
pub(crate) struct Container<'a> {
    components: Vec<Option<&'a [u8]>>,
}

impl<'a> Container<'a> {
    /// Splits `data` into its components, checking every offset.
    pub(crate) fn parse(data: &'a [u8]) -> Result<Self, OcrError> {
        let mut reader = Reader::new(data);
        let raw_count = reader.i32("container entry count")?;
        if raw_count <= 0 {
            return Err(if raw_count.swap_bytes() > 0 {
                OcrError::Unsupported("big-endian container")
            } else {
                OcrError::Invalid("container entry count")
            });
        }
        let count = raw_count as u32;
        OcrError::check_limit(
            "container entry count",
            u64::from(count),
            u64::from(ENTRIES_MAX),
        )?;
        let mut offsets = Vec::with_capacity(count as usize);
        for _ in 0..count {
            offsets.push(reader.i64("container offset table")?);
        }
        let header_bytes = 4 + 8 * count as usize;
        let components = component_ranges(data, &offsets, header_bytes)?;
        Ok(Self { components })
    }

    /// The bytes of component `index`, if present and non-empty.
    pub(crate) fn component(&self, index: usize) -> Option<&'a [u8]> {
        self.components
            .get(index)
            .copied()
            .flatten()
            .filter(|c| !c.is_empty())
    }
}

/// Turns the offset table into byte ranges.
fn component_ranges<'a>(
    data: &'a [u8],
    offsets: &[i64],
    header_bytes: usize,
) -> Result<Vec<Option<&'a [u8]>>, OcrError> {
    let file_bytes = data.len() as u64;
    let mut out = Vec::with_capacity(offsets.len());
    for (index, &offset) in offsets.iter().enumerate() {
        if offset < 0 {
            if offset != -1 {
                return Err(OcrError::Invalid("negative container offset"));
            }
            out.push(None);
            continue;
        }
        let start = offset as u64;
        if start < header_bytes as u64 || start > file_bytes {
            return Err(OcrError::Invalid("container offset outside the file"));
        }
        let end = offsets[index + 1..]
            .iter()
            .find(|&&o| o >= 0)
            .map_or(file_bytes, |&o| o as u64);
        if end < start || end > file_bytes {
            return Err(OcrError::Invalid("container offsets out of order"));
        }
        out.push(Some(&data[start as usize..end as usize]));
    }
    Ok(out)
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::panic
)]
mod tests {
    use super::*;

    fn build(parts: &[Option<&[u8]>]) -> Vec<u8> {
        let mut out = (parts.len() as i32).to_le_bytes().to_vec();
        let mut offset = 4 + 8 * parts.len() as i64;
        for part in parts {
            match part {
                Some(p) => {
                    out.extend_from_slice(&offset.to_le_bytes());
                    offset += p.len() as i64;
                }
                None => out.extend_from_slice(&(-1i64).to_le_bytes()),
            }
        }
        for part in parts.iter().flatten() {
            out.extend_from_slice(part);
        }
        out
    }

    #[test]
    fn splits_components() {
        let file = build(&[Some(b"abc"), None, Some(b"de")]);
        let c = Container::parse(&file).expect("valid");
        assert_eq!(c.component(0), Some(&b"abc"[..]));
        assert_eq!(c.component(1), None);
        assert_eq!(c.component(2), Some(&b"de"[..]));
        assert_eq!(c.component(9), None);
    }

    #[test]
    fn rejects_bad_tables() {
        assert!(Container::parse(&[]).is_err());
        assert!(Container::parse(&0i32.to_le_bytes()).is_err());
        assert!(Container::parse(&1000i32.to_le_bytes()).is_err());
        let mut file = build(&[Some(b"abc")]);
        file[4] = 200;
        assert!(Container::parse(&file).is_err());
        let mut file = build(&[Some(b"abc"), Some(b"d")]);
        file[12..20].copy_from_slice(&5i64.to_le_bytes());
        assert!(Container::parse(&file).is_err());
    }
}
