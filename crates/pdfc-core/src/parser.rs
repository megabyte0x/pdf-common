//! Hand-written recursive-descent parser for PDF objects
//! (ISO 32000-1 §7.3, §7.3.10).
//!
//! Arrays and dictionaries recurse once per nesting level, and the depth is
//! capped at [`DEFAULT_MAX_NESTING`]. Callers may lower this limit. An explicit-stack version was measured and
//! was slower on the load benchmarks, so the recursion stays.

use std::borrow::Cow;

use crate::dictionary::Dictionary;
use crate::error::{Error, Result};
use crate::filters::hex_value;
use crate::key::Key;
use crate::lexer::{find, has_keyword, is_regular, is_whitespace, read_unsigned, skip_whitespace};
use crate::object::{Object, ObjectId, StringFormat};
use crate::stream::Stream;

/// Default limit on array/dictionary nesting.
pub const DEFAULT_MAX_NESTING: usize = 256;

/// Resolves the `/Length` value of a stream (direct or indirect) to a byte count.
pub(crate) type LengthResolver<'r> = dyn FnMut(&Object<'_>) -> Option<usize> + 'r;

/// Where the values of open arrays and dictionaries wait until the end of
/// the container is found. A finished container then gets an allocation of
/// exactly its length, and one scratch serves any number of objects.
#[derive(Default)]
pub(crate) struct Scratch<'o> {
    items: Vec<Object<'o>>,
    pairs: Vec<(Key, Object<'o>)>,
}

/// A cursor over a byte buffer that yields PDF objects.
pub(crate) struct Parser<'a> {
    data: &'a [u8],
    pos: usize,
    depth_max: usize,
    pub(crate) objects_left: u32,
}

impl<'a> Parser<'a> {
    /// Starts parsing `data` at byte `pos`.
    pub(crate) const fn new(data: &'a [u8], pos: usize, depth_max: usize) -> Self {
        Self {
            data,
            pos,
            depth_max: if depth_max < DEFAULT_MAX_NESTING {
                depth_max
            } else {
                DEFAULT_MAX_NESTING
            },
            objects_left: u32::MAX,
        }
    }

    /// Bytes left after the cursor; every loop below consumes at least one
    /// per pass, so this bounds its passes.
    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    /// The current byte offset.
    pub(crate) const fn position(&self) -> usize {
        self.pos
    }

    fn error(&self, reason: &'static str) -> Error {
        Error::Parse {
            offset: self.pos,
            reason,
        }
    }

    fn skip_whitespace(&mut self) {
        self.pos = skip_whitespace(self.data, self.pos);
    }

    fn peek(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    /// Consumes `keyword` (after white space) if it is next.
    pub(crate) fn eat_keyword(&mut self, keyword: &[u8]) -> bool {
        self.skip_whitespace();
        if has_keyword(self.data, self.pos, keyword) {
            self.pos += keyword.len();
            true
        } else {
            false
        }
    }

    /// Reads `N G obj` and returns the object id.
    pub(crate) fn object_header(&mut self) -> Result<ObjectId> {
        self.skip_whitespace();
        let (number, after_number) =
            read_unsigned(self.data, self.pos).ok_or_else(|| self.error("object number"))?;
        self.pos = skip_whitespace(self.data, after_number);
        let (generation, after_generation) =
            read_unsigned(self.data, self.pos).ok_or_else(|| self.error("generation number"))?;
        self.pos = after_generation;
        if !self.eat_keyword(b"obj") {
            return Err(self.error("expected 'obj'"));
        }
        let number = u32::try_from(number).map_err(|_| self.error("object number too large"))?;
        let generation =
            u16::try_from(generation).map_err(|_| self.error("generation number too large"))?;
        Ok((number, generation))
    }

    /// Parses a complete indirect object (`N G obj ... endobj`), including
    /// stream data. `resolve_length` turns the stream's `/Length` value into
    /// a byte count; when it returns `None` or the count is wrong the data
    /// ends at the next `endstream` keyword.
    pub(crate) fn indirect_object(
        &mut self,
        resolve_length: &mut LengthResolver<'_>,
    ) -> Result<(ObjectId, Object<'a>)> {
        let id = self.object_header()?;
        Ok((id, self.indirect_body(resolve_length)?))
    }

    /// Parses the remainder after a validated object header.
    pub(crate) fn indirect_body(
        &mut self,
        resolve_length: &mut LengthResolver<'_>,
    ) -> Result<Object<'a>> {
        self.indirect_body_with(resolve_length, &mut Scratch::default())
    }

    /// As [`Parser::indirect_body`], with a scratch the caller keeps.
    pub(crate) fn indirect_body_with(
        &mut self,
        resolve_length: &mut LengthResolver<'_>,
        scratch: &mut Scratch<'a>,
    ) -> Result<Object<'a>> {
        let object = self.object_with(scratch)?;
        let object = match object {
            Object::Dictionary(dict) if self.eat_keyword(b"stream") => {
                let content = self.stream_data(&dict, resolve_length)?;
                Object::Stream(Stream { dict, content })
            }
            other => other,
        };
        // A missing `endobj` is tolerated, as by most readers.
        self.eat_keyword(b"endobj");
        Ok(object)
    }

    fn stream_data(
        &mut self,
        dict: &Dictionary<'_>,
        resolve_length: &mut LengthResolver<'_>,
    ) -> Result<Cow<'a, [u8]>> {
        // The keyword is followed by CRLF or LF (a lone CR is tolerated).
        match self.data.get(self.pos..self.pos + 2) {
            Some(b"\r\n") => self.pos += 2,
            _ if matches!(self.peek(), Some(b'\n' | b'\r')) => self.pos += 1,
            _ => {}
        }
        let start = self.pos;
        let declared = dict.get(b"Length").ok().and_then(resolve_length);
        let declared_end = declared
            .and_then(|length| start.checked_add(length))
            .filter(|&end| end <= self.data.len());
        if let Some(end) = declared_end {
            let after = skip_whitespace_only(self.data, end);
            if has_keyword(self.data, after, b"endstream") {
                self.pos = after + b"endstream".len();
                return Ok(Cow::Borrowed(&self.data[start..end]));
            }
        }
        // Missing or wrong /Length: the data ends before `endstream`.
        let keyword = find(self.data, b"endstream", start);
        if let Some(end) = declared_end {
            // A damaged `endstream` keyword: when the next `endstream` lies
            // beyond the end of this object (an `endobj` comes first), the
            // declared length is the better guess.
            let endobj = find(self.data, b"endobj", end);
            let keyword_is_foreign = match (keyword, endobj) {
                (Some(keyword), Some(endobj)) => endobj < keyword,
                (None, _) => true,
                (Some(_), None) => false,
            };
            if keyword_is_foreign {
                self.pos = end;
                return Ok(Cow::Borrowed(&self.data[start..end]));
            }
        }
        let keyword = keyword.ok_or_else(|| self.error("stream without 'endstream'"))?;
        let mut end = keyword;
        if end > start && self.data.get(end - 1) == Some(&b'\n') {
            end -= 1;
        }
        if end > start && self.data.get(end - 1) == Some(&b'\r') {
            end -= 1;
        }
        self.pos = keyword + b"endstream".len();
        Ok(Cow::Borrowed(&self.data[start..end]))
    }

    /// Parses one direct object (references `N G R` included). A direct
    /// object never contains a stream, so it borrows nothing from the input
    /// and can be given any lifetime.
    pub(crate) fn object<'o>(&mut self) -> Result<Object<'o>> {
        self.object_with(&mut Scratch::default())
    }

    /// As [`Parser::object`], with a scratch the caller keeps.
    pub(crate) fn object_with<'o>(&mut self, scratch: &mut Scratch<'o>) -> Result<Object<'o>> {
        // A failed parse leaves the values of its open containers behind.
        scratch.items.clear();
        scratch.pairs.clear();
        self.object_at_depth(0, scratch)
    }

    fn object_at_depth<'o>(
        &mut self,
        depth: usize,
        scratch: &mut Scratch<'o>,
    ) -> Result<Object<'o>> {
        self.objects_left = self
            .objects_left
            .checked_sub(1)
            .ok_or(Error::Limit("operand objects"))?;
        self.skip_whitespace();
        let Some(byte) = self.peek() else {
            return Err(self.error("unexpected end of data"));
        };
        match byte {
            b'/' => {
                self.pos += 1;
                Ok(Object::Name(self.name_body()))
            }
            b'(' => {
                self.pos += 1;
                self.literal_string()
            }
            b'<' => {
                if self.data.get(self.pos + 1) == Some(&b'<') {
                    self.pos += 2;
                    self.dictionary(depth, scratch).map(Object::Dictionary)
                } else {
                    self.pos += 1;
                    self.hex_string()
                }
            }
            b'[' => {
                self.pos += 1;
                self.array(depth, scratch)
            }
            b'0'..=b'9' | b'+' | b'-' | b'.' => self.number_or_reference(),
            _ => {
                if self.eat_keyword(b"true") {
                    Ok(Object::Boolean(true))
                } else if self.eat_keyword(b"false") {
                    Ok(Object::Boolean(false))
                } else if self.eat_keyword(b"null") {
                    Ok(Object::Null)
                } else {
                    Err(self.error("unexpected token"))
                }
            }
        }
    }

    fn enter(&self, depth: usize) -> Result<usize> {
        debug_assert!(depth <= self.depth_max);
        if depth >= self.depth_max {
            Err(Error::Limit("object nesting depth"))
        } else {
            Ok(depth + 1)
        }
    }

    fn array<'o>(&mut self, depth: usize, scratch: &mut Scratch<'o>) -> Result<Object<'o>> {
        let depth = self.enter(depth)?;
        let start = scratch.items.len();
        for _ in 0..=self.remaining() {
            self.skip_whitespace();
            match self.peek() {
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Object::Array(scratch.items.drain(start..).collect()));
                }
                None => return Err(self.error("unterminated array")),
                Some(_) => {
                    let item = self.object_at_depth(depth, scratch)?;
                    scratch.items.push(item);
                }
            }
        }
        unreachable!("every element consumes at least one byte");
    }

    fn dictionary<'o>(
        &mut self,
        depth: usize,
        scratch: &mut Scratch<'o>,
    ) -> Result<Dictionary<'o>> {
        let depth = self.enter(depth)?;
        let start = scratch.pairs.len();
        for _ in 0..=self.remaining() {
            self.skip_whitespace();
            match self.peek() {
                Some(b'>') => {
                    if self.data.get(self.pos + 1) == Some(&b'>') {
                        self.pos += 2;
                        return Ok(Dictionary::from_pairs(&mut scratch.pairs, start));
                    }
                    return Err(self.error("expected '>>'"));
                }
                Some(b'/') => {
                    self.pos += 1;
                    let key = self.key();
                    self.skip_whitespace();
                    // `/Key >>` (a key without value) is tolerated and dropped.
                    if self.data.get(self.pos..self.pos + 2) == Some(b">>") {
                        continue;
                    }
                    let value = self.object_at_depth(depth, scratch)?;
                    scratch.pairs.push((key, value));
                }
                None => return Err(self.error("unterminated dictionary")),
                Some(_) => return Err(self.error("dictionary key must be a name")),
            }
        }
        unreachable!("every entry consumes at least one byte");
    }

    /// The bytes of the name at the cursor (after its `/`), which are the
    /// name itself when it has no `#` escapes; the cursor then moves past
    /// it. `Err` holds the length of a name with escapes.
    fn plain_name(&mut self) -> std::result::Result<&'a [u8], usize> {
        let start = self.pos;
        let rest = &self.data[start.min(self.data.len())..];
        // One pass finds the end of the name and whether it has escapes.
        let mut length = 0;
        let mut escaped = false;
        for &byte in rest {
            if !is_regular(byte) {
                break;
            }
            escaped |= byte == b'#';
            length += 1;
        }
        debug_assert!(length <= rest.len());
        if escaped {
            return Err(length);
        }
        self.pos = start + length;
        Ok(&rest[..length])
    }

    fn key(&mut self) -> Key {
        match self.plain_name() {
            Ok(name) => Key::new(name),
            Err(length) => self.escaped_name(length).into(),
        }
    }

    fn name_body(&mut self) -> Vec<u8> {
        match self.plain_name() {
            Ok(name) => name.to_vec(),
            Err(length) => self.escaped_name(length),
        }
    }

    /// Reads a name with `#` escapes that takes `length` bytes.
    fn escaped_name(&mut self, length: usize) -> Vec<u8> {
        debug_assert!(length > 0);
        let mut name = Vec::with_capacity(length);
        while let Some(byte) = self.peek() {
            if !is_regular(byte) {
                break;
            }
            self.pos += 1;
            if byte == b'#'
                && let (Some(high), Some(low)) = (
                    self.data.get(self.pos).and_then(|&b| hex_value(b)),
                    self.data.get(self.pos + 1).and_then(|&b| hex_value(b)),
                )
            {
                name.push((high << 4) | low);
                self.pos += 2;
                continue;
            }
            name.push(byte);
        }
        name
    }

    fn literal_string<'o>(&mut self) -> Result<Object<'o>> {
        let mut out = Vec::new();
        let mut nesting = 0_usize;
        for _ in 0..=self.remaining() {
            let Some(byte) = self.peek() else {
                return Err(self.error("unterminated string"));
            };
            self.pos += 1;
            match byte {
                b'(' => {
                    nesting += 1;
                    out.push(byte);
                }
                b')' => {
                    if nesting == 0 {
                        return Ok(Object::String(out, StringFormat::Literal));
                    }
                    nesting -= 1;
                    out.push(byte);
                }
                b'\\' => self.escape(&mut out),
                b'\r' => {
                    // An unescaped end-of-line is read as a single LF.
                    if self.peek() == Some(b'\n') {
                        self.pos += 1;
                    }
                    out.push(b'\n');
                }
                _ => out.push(byte),
            }
        }
        unreachable!("every pass consumes one byte");
    }

    fn escape(&mut self, out: &mut Vec<u8>) {
        let Some(byte) = self.peek() else {
            return;
        };
        self.pos += 1;
        match byte {
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'b' => out.push(0x08),
            b'f' => out.push(0x0C),
            b'0'..=b'7' => {
                let mut value = u32::from(byte - b'0');
                for _ in 0..2 {
                    match self.peek() {
                        Some(digit @ b'0'..=b'7') => {
                            value = value * 8 + u32::from(digit - b'0');
                            self.pos += 1;
                        }
                        _ => break,
                    }
                }
                out.push((value & 0xFF) as u8);
            }
            // Line continuation: backslash + EOL produces nothing.
            b'\r' => {
                if self.peek() == Some(b'\n') {
                    self.pos += 1;
                }
            }
            b'\n' => {}
            // `\(`, `\)`, `\\` and unknown escapes yield the character itself.
            other => out.push(other),
        }
    }

    fn hex_string<'o>(&mut self) -> Result<Object<'o>> {
        let mut out = Vec::new();
        let mut high: Option<u8> = None;
        let mut closed = false;
        for _ in 0..=self.remaining() {
            let Some(byte) = self.peek() else {
                return Err(self.error("unterminated hex string"));
            };
            self.pos += 1;
            if byte == b'>' {
                closed = true;
                break;
            }
            if is_whitespace(byte) {
                continue;
            }
            let nibble = hex_value(byte).ok_or_else(|| self.error("invalid hex string digit"))?;
            match high.take() {
                Some(high_nibble) => out.push((high_nibble << 4) | nibble),
                None => high = Some(nibble),
            }
        }
        assert!(closed);
        if let Some(high_nibble) = high {
            out.push(high_nibble << 4);
        }
        Ok(Object::String(out, StringFormat::Hexadecimal))
    }

    fn number_or_reference<'o>(&mut self) -> Result<Object<'o>> {
        let start = self.pos;
        let first = self.number()?;
        let Object::Integer(number) = first else {
            return Ok(first);
        };
        if self.data.get(start).is_some_and(|b| !b.is_ascii_digit()) {
            return Ok(first);
        }
        // Look ahead for `G R`.
        let checkpoint = self.pos;
        let after_ws = skip_whitespace(self.data, self.pos);
        if after_ws > checkpoint
            && let Some((generation, after_generation)) = read_unsigned(self.data, after_ws)
        {
            // Lenient like common readers: `3 0R` and `3 0 R4 0 R` both read
            // as references; only a letter after `R` makes it another token.
            let at_r = skip_whitespace(self.data, after_generation);
            if self.data.get(at_r) == Some(&b'R')
                && !self.data.get(at_r + 1).is_some_and(u8::is_ascii_alphabetic)
                && let (Ok(number), Ok(generation)) =
                    (u32::try_from(number), u16::try_from(generation))
            {
                self.pos = at_r + 1;
                return Ok(Object::Reference((number, generation)));
            }
        }
        self.pos = checkpoint;
        Ok(first)
    }

    fn number<'o>(&mut self) -> Result<Object<'o>> {
        let start = self.pos;
        let mut end = start;
        let mut seen_dot = false;
        let mut seen_digit = false;
        while let Some(&byte) = self.data.get(end) {
            match byte {
                b'0'..=b'9' => seen_digit = true,
                b'.' if !seen_dot => seen_dot = true,
                b'+' | b'-' if end == start => {}
                _ => break,
            }
            end += 1;
        }
        debug_assert!(end >= start);
        if !seen_digit {
            // A lone sign or dot reads as zero, as in common readers.
            self.pos = end.max(start + 1);
            return Ok(Object::Integer(0));
        }
        let text = &self.data[start..end];
        self.pos = end;
        // Skip over trailing junk such as a second '.' or sign, which some
        // writers emit; the number keeps the valid prefix.
        while let Some(&byte) = self.data.get(self.pos) {
            if matches!(byte, b'0'..=b'9' | b'.' | b'-' | b'+') {
                self.pos += 1;
            } else {
                break;
            }
        }
        if !seen_dot && let Some(value) = parse_integer(text) {
            return Ok(Object::Integer(value));
        }
        if let Some(value) = parse_short_real(text) {
            return Ok(Object::Real(value));
        }
        // Integers too large for i64 degrade to reals, as the spec permits.
        let text = std::str::from_utf8(text).map_err(|_| self.error("invalid number"))?;
        let normalized = text.strip_prefix('+').unwrap_or(text);
        normalized
            .parse::<f64>()
            .map(Object::Real)
            .map_err(|_| self.error("invalid number"))
    }
}

/// Reads a decimal of up to 15 digits. Both the digits as a whole number and
/// the power of ten are exact doubles then, so that their quotient is the double
/// nearest to the decimal, as [`str::parse`] gives it.
fn parse_short_real(text: &[u8]) -> Option<f64> {
    const DIGITS_MAX: usize = 15;
    const POWERS: [f64; DIGITS_MAX + 1] = [
        1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15,
    ];
    let (negative, number) = match text.split_first()? {
        (b'-', rest) => (true, rest),
        (b'+', rest) => (false, rest),
        _ => (false, text),
    };
    // A point, too.
    if number.len() > DIGITS_MAX + 1 {
        return None;
    }
    let mut digits = 0u64;
    let mut count = 0;
    let mut whole = None;
    for &byte in number {
        if byte == b'.' {
            whole = Some(count);
        } else {
            debug_assert!(byte.is_ascii_digit());
            digits = digits * 10 + u64::from(byte - b'0');
            count += 1;
        }
    }
    let places = count - whole.unwrap_or(count);
    if count > DIGITS_MAX {
        return None;
    }
    let value = digits as f64 / POWERS[places];
    Some(if negative { -value } else { value })
}

fn parse_integer(text: &[u8]) -> Option<i64> {
    let (negative, digits) = match text.split_first()? {
        (b'-', rest) => (true, rest),
        (b'+', rest) => (false, rest),
        _ => (false, text),
    };
    // Accumulate on the negative side, which reaches one further than the
    // positive side, so that `i64::MIN` reads as an integer too.
    let mut value: i64 = 0;
    for &digit in digits {
        debug_assert!(digit.is_ascii_digit());
        value = value
            .checked_mul(10)?
            .checked_sub(i64::from(digit - b'0'))?;
    }
    if negative {
        Some(value)
    } else {
        value.checked_neg()
    }
}

/// Skips only white space (not comments): binary stream data may contain `%`.
fn skip_whitespace_only(data: &[u8], mut pos: usize) -> usize {
    while data.get(pos).is_some_and(|&b| is_whitespace(b)) {
        pos += 1;
    }
    pos
}

#[cfg(test)]
mod tests {
    use super::parse_short_real;

    #[test]
    fn short_reals_read_as_the_standard_library_reads_them() {
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for round in 0..200_000 {
            let len = 1 + round % 17;
            let mut text: String = (0..len)
                .map(|_| char::from(b'0' + (next() % 10) as u8))
                .collect();
            text.insert((next() % (len + 1)) as usize, '.');
            if next().is_multiple_of(3) {
                text.insert(0, '-');
            }
            let expected = text.parse::<f64>().map(f64::to_bits);
            let got = parse_short_real(text.as_bytes()).map(f64::to_bits);
            assert_eq!(got.is_some(), len <= 15, "{text}");
            assert!(got.is_none_or(|got| expected == Ok(got)), "{text}");
        }
        for text in [
            "+.5",
            "-0",
            "-.0",
            "7.",
            "000000000000000",
            "123456789012345",
        ] {
            let expected = text.trim_start_matches('+').parse::<f64>();
            let got = parse_short_real(text.as_bytes());
            assert_eq!(got.map(f64::to_bits), expected.ok().map(f64::to_bits));
        }
    }
}
