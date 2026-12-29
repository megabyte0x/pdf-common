//! A reader for ASN.1 in DER, with the two BER liberties that signed PDFs
//! are seen to take: indefinite lengths and octet strings in pieces.
//!
//! The reader never copies: a [`Value`] borrows from the input, and
//! [`Value::raw`] gives back the exact bytes that were read, which is what
//! a signature was made over.

use crate::SignError;

/// Deepest nesting of constructed values that is followed.
pub const DEPTH_MAX: usize = 32;

/// The four classes of a tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// Types of ASN.1 itself.
    Universal,
    /// Application-wide types.
    Application,
    /// Types whose meaning depends on where they stand.
    Context,
    /// Private types.
    Private,
}

/// Universal tag numbers used by X.509 and CMS.
pub mod tag {
    #![allow(missing_docs)]
    pub const BOOLEAN: u32 = 1;
    pub const INTEGER: u32 = 2;
    pub const BIT_STRING: u32 = 3;
    pub const OCTET_STRING: u32 = 4;
    pub const NULL: u32 = 5;
    pub const OID: u32 = 6;
    pub const ENUMERATED: u32 = 10;
    pub const UTF8_STRING: u32 = 12;
    pub const SEQUENCE: u32 = 16;
    pub const SET: u32 = 17;
    pub const NUMERIC_STRING: u32 = 18;
    pub const PRINTABLE_STRING: u32 = 19;
    pub const T61_STRING: u32 = 20;
    pub const IA5_STRING: u32 = 22;
    pub const UTC_TIME: u32 = 23;
    pub const GENERALIZED_TIME: u32 = 24;
    pub const VISIBLE_STRING: u32 = 26;
    pub const UNIVERSAL_STRING: u32 = 28;
    pub const BMP_STRING: u32 = 30;
}

/// One value: its tag, its content and the bytes it was read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Value<'a> {
    /// Class of the tag.
    pub class: Class,
    /// Whether the content is itself a series of values.
    pub constructed: bool,
    /// Number of the tag.
    pub number: u32,
    /// The content, without tag and length. For an indefinite length it
    /// excludes the end marker.
    pub content: &'a [u8],
    /// Tag, length and content as they stand in the input.
    pub raw: &'a [u8],
    /// Whether the length was indefinite (BER).
    pub indefinite: bool,
}

/// Reads values one after another from a slice.
#[derive(Debug, Clone)]
pub struct Reader<'a> {
    rest: &'a [u8],
    depth: usize,
}

impl<'a> Reader<'a> {
    /// A reader over `bytes`.
    #[must_use]
    pub fn new(bytes: &'a [u8]) -> Self {
        Self {
            rest: bytes,
            depth: 0,
        }
    }

    /// Whether everything has been read.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rest.is_empty()
    }

    /// The bytes not read yet.
    #[must_use]
    pub fn rest(&self) -> &'a [u8] {
        self.rest
    }

    /// The next value without consuming it; `None` at the end or when it
    /// cannot be read.
    #[must_use]
    pub fn peek(&self) -> Option<Value<'a>> {
        self.clone().next().ok()
    }

    /// Reads the next value.
    ///
    /// # Errors
    /// [`SignError::Der`] when the input ends early or is not valid.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Result<Value<'a>, SignError> {
        let input = self.rest;
        let (&first, mut rest) = input.split_first().ok_or(SignError::Der)?;
        let class = match first >> 6 {
            0 => Class::Universal,
            1 => Class::Application,
            2 => Class::Context,
            _ => Class::Private,
        };
        let constructed = first & 0x20 != 0;
        let mut number = u32::from(first & 0x1f);
        if number == 0x1f {
            // A long tag number, seven bits to a byte.
            number = 0;
            loop {
                let (&byte, after) = rest.split_first().ok_or(SignError::Der)?;
                rest = after;
                if number > u32::MAX >> 7 {
                    return Err(SignError::Der);
                }
                number = (number << 7) | u32::from(byte & 0x7f);
                if byte & 0x80 == 0 {
                    break;
                }
            }
        }
        let (&length_byte, rest) = rest.split_first().ok_or(SignError::Der)?;
        let (content, after, indefinite) = if length_byte == 0x80 {
            if !constructed || self.depth >= DEPTH_MAX {
                return Err(SignError::Der);
            }
            let content_len = indefinite_content_len(rest, self.depth + 1)?;
            let content = rest.get(..content_len).ok_or(SignError::Der)?;
            let after = rest.get(content_len + 2..).ok_or(SignError::Der)?;
            (content, after, true)
        } else {
            let (length, rest) = if length_byte < 0x80 {
                (usize::from(length_byte), rest)
            } else {
                let count = usize::from(length_byte & 0x7f);
                if count > size_of::<usize>() {
                    return Err(SignError::Der);
                }
                let bytes = rest.get(..count).ok_or(SignError::Der)?;
                let length = bytes
                    .iter()
                    .fold(0usize, |length, &byte| (length << 8) | usize::from(byte));
                (length, &rest[count..])
            };
            if length > rest.len() {
                return Err(SignError::Der);
            }
            let (content, after) = rest.split_at(length);
            (content, after, false)
        };
        let consumed = input.len() - after.len();
        self.rest = after;
        Ok(Value {
            class,
            constructed,
            number,
            content,
            raw: &input[..consumed],
            indefinite,
        })
    }

    /// Reads the next value and requires a universal tag.
    ///
    /// # Errors
    /// [`SignError::Der`] when the next value has another tag.
    pub fn expect(&mut self, number: u32) -> Result<Value<'a>, SignError> {
        let value = self.next()?;
        if value.class == Class::Universal && value.number == number {
            Ok(value)
        } else {
            Err(SignError::Der)
        }
    }

    /// Reads a `SEQUENCE` and gives a reader over its content.
    ///
    /// # Errors
    /// [`SignError::Der`] when the next value is not a sequence.
    pub fn sequence(&mut self) -> Result<Reader<'a>, SignError> {
        let depth = self.depth;
        self.expect(tag::SEQUENCE)?.nested(depth)
    }

    /// Reads a `SET` and gives a reader over its content.
    ///
    /// # Errors
    /// [`SignError::Der`] when the next value is not a set.
    pub fn set(&mut self) -> Result<Reader<'a>, SignError> {
        let depth = self.depth;
        self.expect(tag::SET)?.nested(depth)
    }

    /// Reads the next value if it carries the context tag `[number]`.
    pub fn optional_context(&mut self, number: u32) -> Option<Value<'a>> {
        let value = self.peek()?;
        if value.class == Class::Context && value.number == number {
            self.next().ok()
        } else {
            None
        }
    }

    /// Reads the next value if it carries the universal tag `number`.
    pub fn optional(&mut self, number: u32) -> Option<Value<'a>> {
        let value = self.peek()?;
        if value.class == Class::Universal && value.number == number {
            self.next().ok()
        } else {
            None
        }
    }

    /// A reader over the content of `value`, one level deeper than this
    /// one.
    ///
    /// # Errors
    /// [`SignError::Der`] past [`DEPTH_MAX`] levels or for a value that is
    /// not constructed.
    pub fn enter(&self, value: &Value<'a>) -> Result<Reader<'a>, SignError> {
        value.nested(self.depth)
    }
}

impl<'a> Value<'a> {
    fn nested(&self, depth: usize) -> Result<Reader<'a>, SignError> {
        if !self.constructed || depth >= DEPTH_MAX {
            return Err(SignError::Der);
        }
        Ok(Reader {
            rest: self.content,
            depth: depth + 1,
        })
    }

    /// A reader over the content of a constructed value, counting from the
    /// top level.
    ///
    /// # Errors
    /// [`SignError::Der`] for a value that is not constructed.
    pub fn reader(&self) -> Result<Reader<'a>, SignError> {
        self.nested(0)
    }

    /// Whether this is the universal type `number`.
    #[must_use]
    pub fn is(&self, number: u32) -> bool {
        self.class == Class::Universal && self.number == number
    }

    /// The content of an `INTEGER` as big-endian bytes without leading
    /// zeros (a zero is one zero byte).
    ///
    /// # Errors
    /// [`SignError::Der`] for another type, an empty or a negative number.
    pub fn unsigned(&self) -> Result<&'a [u8], SignError> {
        if !self.is(tag::INTEGER) || self.constructed {
            return Err(SignError::Der);
        }
        let (&first, _) = self.content.split_first().ok_or(SignError::Der)?;
        if first & 0x80 != 0 {
            return Err(SignError::Der);
        }
        let zeros = self
            .content
            .iter()
            .take(self.content.len() - 1)
            .take_while(|&&byte| byte == 0)
            .count();
        Ok(&self.content[zeros..])
    }

    /// A small non-negative `INTEGER` or `ENUMERATED`.
    ///
    /// # Errors
    /// [`SignError::Der`] for another type or a number beyond 63 bits.
    pub fn small(&self) -> Result<u64, SignError> {
        if !(self.is(tag::INTEGER) || self.is(tag::ENUMERATED)) || self.constructed {
            return Err(SignError::Der);
        }
        let (&first, _) = self.content.split_first().ok_or(SignError::Der)?;
        if first & 0x80 != 0 || self.content.len() > 8 {
            return Err(SignError::Der);
        }
        Ok(self
            .content
            .iter()
            .fold(0u64, |value, &byte| (value << 8) | u64::from(byte)))
    }

    /// The content of an `OBJECT IDENTIFIER`, still encoded.
    ///
    /// # Errors
    /// [`SignError::Der`] for another type.
    pub fn oid(&self) -> Result<&'a [u8], SignError> {
        if self.is(tag::OID) && !self.constructed && !self.content.is_empty() {
            Ok(self.content)
        } else {
            Err(SignError::Der)
        }
    }

    /// A `BOOLEAN`.
    ///
    /// # Errors
    /// [`SignError::Der`] for another type or length.
    pub fn boolean(&self) -> Result<bool, SignError> {
        match (self.is(tag::BOOLEAN) && !self.constructed, self.content) {
            (true, [byte]) => Ok(*byte != 0),
            _ => Err(SignError::Der),
        }
    }

    /// The bytes of a `BIT STRING` that ends on a byte boundary.
    ///
    /// # Errors
    /// [`SignError::Der`] for another type or unused bits.
    pub fn bit_string(&self) -> Result<&'a [u8], SignError> {
        if !self.is(tag::BIT_STRING) || self.constructed {
            return Err(SignError::Der);
        }
        match self.content.split_first() {
            Some((0, bytes)) => Ok(bytes),
            _ => Err(SignError::Der),
        }
    }

    /// The bits of a `BIT STRING` as flags: bit 0 is the first bit of the
    /// first byte. Bits beyond 32 are dropped.
    ///
    /// # Errors
    /// [`SignError::Der`] for another type.
    pub fn bit_flags(&self) -> Result<u32, SignError> {
        if !self.is(tag::BIT_STRING) || self.constructed {
            return Err(SignError::Der);
        }
        let (_, bytes) = self.content.split_first().ok_or(SignError::Der)?;
        let mut flags = 0u32;
        for (index, &byte) in bytes.iter().take(4).enumerate() {
            for bit in 0..8 {
                if byte & (0x80 >> bit) != 0 {
                    flags |= 1 << (index * 8 + bit);
                }
            }
        }
        Ok(flags)
    }

    /// The bytes of an `OCTET STRING`, also when BER gives it in pieces.
    ///
    /// # Errors
    /// [`SignError::Der`] for another type or pieces nested too deep.
    pub fn octet_string(&self) -> Result<std::borrow::Cow<'a, [u8]>, SignError> {
        if !self.is(tag::OCTET_STRING) {
            return Err(SignError::Der);
        }
        self.octets()
    }

    /// The bytes of a primitive value, or of the pieces of a constructed
    /// string joined, whatever the tag: for implicitly tagged strings.
    ///
    /// # Errors
    /// [`SignError::Der`] for pieces nested too deep.
    pub fn octets(&self) -> Result<std::borrow::Cow<'a, [u8]>, SignError> {
        if !self.constructed {
            return Ok(std::borrow::Cow::Borrowed(self.content));
        }
        let mut joined = Vec::new();
        collect_octets(self.content, 1, &mut joined)?;
        Ok(std::borrow::Cow::Owned(joined))
    }

    /// The text of any of the string types.
    ///
    /// # Errors
    /// [`SignError::Der`] for another type or text that cannot be decoded.
    pub fn text(&self) -> Result<String, SignError> {
        if self.class != Class::Universal || self.constructed {
            return Err(SignError::Der);
        }
        match self.number {
            tag::UTF8_STRING
            | tag::PRINTABLE_STRING
            | tag::IA5_STRING
            | tag::NUMERIC_STRING
            | tag::VISIBLE_STRING => std::str::from_utf8(self.content)
                .map(str::to_owned)
                .map_err(|_| SignError::Der),
            // T.61 is read as Latin-1, as every implementation does.
            tag::T61_STRING => Ok(self.content.iter().map(|&byte| char::from(byte)).collect()),
            tag::BMP_STRING => {
                let (pairs, rest) = self.content.as_chunks::<2>();
                if !rest.is_empty() {
                    return Err(SignError::Der);
                }
                char::decode_utf16(pairs.iter().map(|pair| u16::from_be_bytes(*pair)))
                    .collect::<Result<String, _>>()
                    .map_err(|_| SignError::Der)
            }
            tag::UNIVERSAL_STRING => {
                let (quads, rest) = self.content.as_chunks::<4>();
                if !rest.is_empty() {
                    return Err(SignError::Der);
                }
                quads
                    .iter()
                    .map(|quad| char::from_u32(u32::from_be_bytes(*quad)).ok_or(SignError::Der))
                    .collect()
            }
            _ => Err(SignError::Der),
        }
    }

    /// A `UTCTime` or `GeneralizedTime` in seconds since 1970 (UTC).
    ///
    /// # Errors
    /// [`SignError::Der`] for another type or a time that is not in the
    /// form `YYMMDDHHMMSSZ` or `YYYYMMDDHHMMSS[.f]Z`.
    pub fn time(&self) -> Result<i64, SignError> {
        if self.class != Class::Universal || self.constructed {
            return Err(SignError::Der);
        }
        let text = self.content;
        let (year, rest) = match self.number {
            tag::UTC_TIME => {
                let year = digits(text.get(..2))?;
                // RFC 5280: two-digit years 50 to 99 are 19xx.
                (
                    if year >= 50 { 1900 + year } else { 2000 + year },
                    &text[2..],
                )
            }
            tag::GENERALIZED_TIME => (digits(text.get(..4))?, &text[4..]),
            _ => return Err(SignError::Der),
        };
        let month = digits(rest.get(..2))?;
        let day = digits(rest.get(2..4))?;
        let hour = digits(rest.get(4..6))?;
        let minute = digits(rest.get(6..8))?;
        let mut rest = rest.get(8..).ok_or(SignError::Der)?;
        // Seconds are required by DER; some old signers leave them out.
        let second = if rest.first().is_some_and(u8::is_ascii_digit) {
            let second = digits(rest.get(..2))?;
            rest = &rest[2..];
            second
        } else {
            0
        };
        if let Some((b'.' | b',', fraction)) = rest.split_first() {
            let count = fraction
                .iter()
                .take_while(|byte| byte.is_ascii_digit())
                .count();
            rest = &fraction[count..];
        }
        if rest != b"Z" {
            return Err(SignError::Der);
        }
        if !(1..=12).contains(&month)
            || !(1..=31).contains(&day)
            || hour > 23
            || minute > 59
            || second > 60
        {
            return Err(SignError::Der);
        }
        Ok(days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second)
    }
}

fn digits(text: Option<&[u8]>) -> Result<i64, SignError> {
    let text = text.ok_or(SignError::Der)?;
    text.iter().try_fold(0i64, |value, &byte| {
        byte.is_ascii_digit()
            .then(|| value * 10 + i64::from(byte - b'0'))
            .ok_or(SignError::Der)
    })
}

/// Days from 1970-01-01 to a date of the Gregorian calendar (Howard
/// Hinnant's `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Length of the content of an indefinite-length value: everything up to
/// its end marker (two zero bytes at this level).
fn indefinite_content_len(input: &[u8], depth: usize) -> Result<usize, SignError> {
    let mut reader = Reader { rest: input, depth };
    loop {
        if let [0, 0, ..] = reader.rest {
            return Ok(input.len() - reader.rest.len());
        }
        reader.next()?;
    }
}

fn collect_octets(content: &[u8], depth: usize, out: &mut Vec<u8>) -> Result<(), SignError> {
    if depth > DEPTH_MAX {
        return Err(SignError::Der);
    }
    let mut reader = Reader {
        rest: content,
        depth,
    };
    while !reader.is_empty() {
        let piece = reader.next()?;
        if !piece.is(tag::OCTET_STRING) {
            return Err(SignError::Der);
        }
        if piece.constructed {
            collect_octets(piece.content, depth + 1, out)?;
        } else {
            out.extend_from_slice(piece.content);
        }
    }
    Ok(())
}

/// The dotted form of an encoded object identifier, such as
/// `1.2.840.113549.1.1.11`; an empty string when it cannot be decoded.
#[must_use]
pub fn oid_to_string(oid: &[u8]) -> String {
    let mut parts: Vec<u64> = Vec::new();
    let mut value = 0u64;
    for (index, &byte) in oid.iter().enumerate() {
        if value > u64::MAX >> 7 {
            return String::new();
        }
        value = (value << 7) | u64::from(byte & 0x7f);
        if byte & 0x80 == 0 {
            if parts.is_empty() {
                let first = (value / 40).min(2);
                parts.push(first);
                parts.push(value - first * 40);
            } else {
                parts.push(value);
            }
            value = 0;
        } else if index + 1 == oid.len() {
            return String::new();
        }
    }
    parts
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(".")
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn reads_definite_values() {
        let bytes = [0x30, 0x06, 0x02, 0x01, 0x05, 0x04, 0x01, 0xaa, 0x05, 0x00];
        let mut reader = Reader::new(&bytes);
        let mut sequence = reader.sequence().unwrap();
        assert_eq!(sequence.next().unwrap().small().unwrap(), 5);
        assert_eq!(&*sequence.next().unwrap().octet_string().unwrap(), &[0xaa]);
        assert!(sequence.is_empty());
        assert!(reader.next().unwrap().is(tag::NULL));
        assert!(reader.is_empty());
        assert!(reader.next().is_err());
    }

    #[test]
    fn reads_indefinite_lengths_and_pieces() {
        // SEQUENCE (indefinite) { OCTET STRING (constructed, indefinite)
        // { 04 01 01, 04 02 02 03 } }
        let bytes = [
            0x30, 0x80, 0x24, 0x80, 0x04, 0x01, 0x01, 0x04, 0x02, 0x02, 0x03, 0x00, 0x00, 0x00,
            0x00,
        ];
        let mut reader = Reader::new(&bytes);
        let outer = reader.next().unwrap();
        assert!(outer.indefinite);
        assert_eq!(outer.raw.len(), bytes.len());
        let mut inner = outer.reader().unwrap();
        assert_eq!(&*inner.next().unwrap().octet_string().unwrap(), &[1, 2, 3]);
        assert!(inner.is_empty());
    }

    #[test]
    fn rejects_truncated_and_overlong() {
        assert!(Reader::new(&[0x30, 0x05, 0x02, 0x01]).next().is_err());
        assert!(
            Reader::new(&[0x30, 0x89, 1, 1, 1, 1, 1, 1, 1, 1, 1])
                .next()
                .is_err()
        );
        assert!(Reader::new(&[0x04, 0x80, 0x00, 0x00]).next().is_err());
        assert!(Reader::new(&[0x30, 0x80, 0x02, 0x01, 0x01]).next().is_err());
        // Nesting beyond the limit.
        let mut deep = Vec::new();
        for _ in 0..DEPTH_MAX + 2 {
            deep.extend_from_slice(&[0x30, 0x80]);
        }
        deep.extend(std::iter::repeat_n(0, 2 * (DEPTH_MAX + 2)));
        assert!(Reader::new(&deep).next().is_err());
    }

    #[test]
    fn integers() {
        let value = |bytes: &'static [u8]| Reader::new(bytes).next().unwrap();
        assert_eq!(value(&[2, 2, 0, 0x80]).unsigned().unwrap(), &[0x80]);
        assert_eq!(value(&[2, 1, 0]).unsigned().unwrap(), &[0]);
        assert!(value(&[2, 1, 0x80]).unsigned().is_err());
        assert!(value(&[2, 0]).unsigned().is_err());
        assert_eq!(value(&[2, 2, 1, 0]).small().unwrap(), 256);
    }

    #[test]
    fn times() {
        let time = |number: u8, text: &str| {
            let mut bytes = vec![number, text.len() as u8];
            bytes.extend_from_slice(text.as_bytes());
            let leaked: &'static [u8] = bytes.leak();
            Reader::new(leaked).next().unwrap().time()
        };
        assert_eq!(time(23, "700101000000Z").unwrap(), 0);
        assert_eq!(time(23, "000229120000Z").unwrap(), 951_825_600);
        assert_eq!(time(24, "20261229191255Z").unwrap(), 1_798_571_575);
        assert_eq!(time(24, "20261229191255.5Z").unwrap(), 1_798_571_575);
        assert_eq!(time(23, "491231235959Z").unwrap(), 2_524_607_999);
        assert_eq!(time(23, "500101000000Z").unwrap(), -631_152_000);
        assert!(time(23, "7001010000").is_err());
        assert!(time(23, "701301000000Z").is_err());
        assert!(time(24, "20261229191255+0100").is_err());
    }

    #[test]
    fn object_identifiers() {
        assert_eq!(
            oid_to_string(&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b]),
            "1.2.840.113549.1.1.11"
        );
        assert_eq!(oid_to_string(&[0x55, 0x04, 0x03]), "2.5.4.3");
        assert_eq!(oid_to_string(&[0x2b, 0x65, 0x70]), "1.3.101.112");
        assert_eq!(oid_to_string(&[0x86]), "");
    }

    #[test]
    fn strings() {
        let value = |bytes: &'static [u8]| Reader::new(bytes).next().unwrap();
        assert_eq!(value(&[12, 2, 0xc3, 0xa9]).text().unwrap(), "é");
        assert_eq!(value(&[30, 4, 0, 0x41, 0x20, 0xac]).text().unwrap(), "A€");
        assert_eq!(value(&[20, 1, 0xe9]).text().unwrap(), "é");
        assert!(value(&[30, 1, 0]).text().is_err());
    }
}
