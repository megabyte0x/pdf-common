//! The little DER (X.690) that encryption needs: reading and writing
//! elements with definite lengths.

pub(super) const INTEGER: u8 = 0x02;
pub(super) const OCTET_STRING: u8 = 0x04;
pub(super) const NULL: u8 = 0x05;
pub(super) const OID: u8 = 0x06;
pub(super) const SEQUENCE: u8 = 0x30;
pub(super) const SET: u8 = 0x31;

/// One element: tag, length, contents.
pub(super) fn element(tag: u8, contents: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(contents.len() + 4);
    out.push(tag);
    let length = contents.len();
    if length < 0x80 {
        out.push(length as u8);
    } else if length <= 0xFF {
        out.extend_from_slice(&[0x81, length as u8]);
    } else {
        // Recipient lists can be long; nothing here nears 16 MB.
        debug_assert!(length <= 0xFF_FFFF);
        if length > 0xFFFF {
            out.extend_from_slice(&[0x83, (length >> 16) as u8]);
        } else {
            out.push(0x82);
        }
        out.extend_from_slice(&[(length >> 8) as u8, length as u8]);
    }
    out.extend_from_slice(contents);
    out
}

pub(super) fn join(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

/// A reader over the elements of one constructed value. Definite lengths
/// only, as DER has.
pub(super) struct Reader<'a>(pub(super) &'a [u8]);

impl<'a> Reader<'a> {
    /// The next element as (tag, contents, whole encoding).
    pub(super) fn next(&mut self) -> Option<(u8, &'a [u8], &'a [u8])> {
        let data = self.0;
        let (&tag, &first) = (data.first()?, data.get(1)?);
        // Tag numbers above 30 use more bytes and do not occur here.
        if tag & 0x1F == 0x1F {
            return None;
        }
        let (length, header) = if first < 0x80 {
            (usize::from(first), 2)
        } else {
            let count = usize::from(first & 0x7F);
            if count == 0 || count > 3 {
                return None;
            }
            let bytes = data.get(2..2 + count)?;
            let length = bytes
                .iter()
                .fold(0usize, |sum, &byte| (sum << 8) | usize::from(byte));
            (length, 2 + count)
        };
        let end = header.checked_add(length)?;
        let whole = data.get(..end)?;
        self.0 = &data[end..];
        Some((tag, &whole[header..], whole))
    }

    /// The next element, which must have this tag.
    pub(super) fn expect(&mut self, tag: u8) -> Option<&'a [u8]> {
        match self.next()? {
            (found, contents, _) if found == tag => Some(contents),
            _ => None,
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn peek_tag(&self) -> Option<u8> {
        self.0.first().copied()
    }
}

/// The object identifier at the start of an `AlgorithmIdentifier`'s
/// contents; parameters, if any, are not looked at.
pub(super) fn algorithm(contents: &[u8]) -> Option<&[u8]> {
    Reader(contents).expect(OID)
}
