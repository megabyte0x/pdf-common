//! Character code spaces, Unicode strings and CID assignments.
use crate::cmaps::EncodingTable;
use crate::table::{Span, Table, Texts};
use pdfc_content::{data, invalid};
use pdfc_core::{
    Error, Object, Result, Stream,
    content::{ContentLimits, parse_program},
};

type Code = (u8, u32);

pub(super) enum Codes {
    Embedded(Map),
    Predefined(&'static EncodingTable),
}

impl Codes {
    pub(super) fn min_code_len(&self) -> Option<u8> {
        match self {
            Self::Embedded(map) => map.min_code_len(),
            Self::Predefined(table) => Some(table.min_len),
        }
    }

    pub(super) fn next(&self, bytes: &[u8], default: u8) -> Result<Code> {
        match self {
            Self::Embedded(map) => map.next(bytes, default),
            Self::Predefined(table) => table.next(bytes).ok_or(invalid("outside CMap code space")),
        }
    }

    pub(super) fn cid(&self, key: Code) -> Option<u16> {
        match self {
            Self::Embedded(map) => map.cid.get(key),
            Self::Predefined(table) => table.cid(key.0, key.1),
        }
    }
}
#[derive(Default)]
pub(super) struct Map {
    spaces: Vec<(Code, u32)>,
    unicode: Table<Code, Span>,
    texts: Texts,
    cid: Table<Code, u16>,
}
fn code(bytes: &[u8]) -> Result<Code> {
    if !(1..=4).contains(&bytes.len()) {
        return Err(invalid("CMap code width"));
    }
    Ok((
        bytes.len() as u8,
        bytes.iter().fold(0, |v, &b| v << 8 | u32::from(b)),
    ))
}
fn utf16(bytes: &[u8], offset: u32, texts: &mut Texts) -> Result<Span> {
    if bytes.is_empty() || bytes.len() > 128 || !bytes.len().is_multiple_of(2) {
        return Err(invalid("CMap UTF-16"));
    }
    let mut words = [0u16; 64];
    for (word, pair) in words.iter_mut().zip(bytes.as_chunks::<2>().0) {
        *word = u16::from_be_bytes([pair[0], pair[1]]);
    }
    let end = bytes.len() / 2;
    let last = &mut words[end - 1];
    *last = last
        .checked_add(u16::try_from(offset).map_err(|_| invalid("Unicode range"))?)
        .ok_or(invalid("Unicode range"))?;
    let add = |out: &mut String| {
        for decoded in char::decode_utf16(words[..end].iter().copied()) {
            let Ok(c) = decoded else {
                return false;
            };
            out.push(c);
        }
        true
    };
    texts.add(add).ok_or(invalid("invalid Unicode"))
}
impl Map {
    /// The Unicode text of a character code.
    pub(super) fn text(&self, key: Code) -> Option<&str> {
        Some(self.texts.get(self.unicode.get(key)?))
    }
    /// Every mapped code and its text, by ascending code.
    pub(super) fn mappings(&self) -> impl Iterator<Item = (Code, &str)> {
        let rows = self.unicode.rows().iter();
        rows.map(|&(key, span)| (key, self.texts.get(span)))
    }
    pub(super) fn min_code_len(&self) -> Option<u8> {
        self.spaces.iter().map(|&(start, _)| start.0).min()
    }
    pub(super) fn next(&self, bytes: &[u8], default: u8) -> Result<Code> {
        if self.spaces.is_empty() {
            return code(bytes.get(..default as usize).ok_or(invalid("short code"))?);
        }
        for &(start, end) in &self.spaces {
            if let Some(prefix) = bytes.get(..start.0 as usize) {
                let key = code(prefix)?;
                if (start.1..=end).contains(&key.1) {
                    return Ok(key);
                }
            }
        }
        Err(invalid("outside CMap code space"))
    }
    pub(super) fn read(stream: &Stream<'_>, entries: &mut u32) -> Result<Self> {
        if stream.dict.has(b"UseCMap") {
            return Err(invalid("unsupported inherited CMap"));
        }
        let mut map = Self::default();
        let limits = ContentLimits {
            max_operations: 8192,
            max_operands: 65536,
            max_nesting: 8,
        };
        if stream.content.len() > 2 << 20 {
            return Err(Error::Limit("encoded CMap"));
        }
        let mut operands = 200_000;
        for op in parse_program(&data(stream, 1 << 20)?, &limits, &mut operands)? {
            let kind = op.operator.as_slice();
            let stride = match kind {
                b"endcodespacerange" | b"endbfchar" | b"endcidchar" => 2,
                b"endbfrange" | b"endcidrange" => 3,
                b"usecmap" | b"endnotdefrange" | b"endnotdefchar" => {
                    return Err(invalid("unsupported CMap operator"));
                }
                b"def"
                    if op.operands.first().and_then(|o| o.as_name().ok()) == Some(b"WMode")
                        && op.operands.get(1).and_then(|o| o.as_i64().ok()) != Some(0) =>
                {
                    return Err(invalid("vertical CMap"));
                }
                _ => continue,
            };
            if op.operands.len() % stride != 0 {
                return Err(invalid("CMap arity"));
            }
            for row in op.operands.chunks_exact(stride) {
                map.row(kind, row, entries)?;
            }
        }
        map.unicode.finish();
        map.cid.finish();
        Ok(map)
    }
    fn row(&mut self, kind: &[u8], row: &[Object<'_>], entries: &mut u32) -> Result<()> {
        let start = code(row[0].as_str()?)?;
        let end = if row.len() == 3 || kind == b"endcodespacerange" {
            code(row[1].as_str()?)?
        } else {
            start
        };
        if start.0 != end.0 || start > end {
            return Err(invalid("CMap range"));
        }
        if kind == b"endcodespacerange" {
            if self.spaces.len() >= 64 {
                return Err(Error::Limit("code spaces"));
            }
            for &(other, limit) in &self.spaces {
                let bits = 8 * (start.0.saturating_sub(other.0));
                let shift = 8 * (other.0.saturating_sub(start.0));
                if start.1 >> bits <= limit >> shift && other.1 >> shift <= end.1 >> bits {
                    return Err(invalid("ambiguous code space"));
                }
            }
            self.spaces.push((start, end.1));
            return Ok(());
        }
        let count = (end.1 - start.1)
            .checked_add(1)
            .ok_or(Error::Limit("CMap range"))?;
        *entries = entries
            .checked_sub(count)
            .ok_or(Error::Limit("font entries"))?;
        let dest = &row[row.len() - 1];
        if let Object::Array(items) = dest
            && items.len() != count as usize
        {
            return Err(invalid("bfrange cardinality"));
        }
        for i in 0..count {
            let key = (start.0, start.1 + i);
            if kind.starts_with(b"endcid") {
                let cid = dest
                    .as_i64()?
                    .checked_add(i64::from(i))
                    .and_then(|n| u16::try_from(n).ok())
                    .ok_or(invalid("CID"))?;
                self.cid.push(key, cid);
            } else {
                let value = match dest {
                    Object::Array(a) => utf16(
                        a.get(i as usize)
                            .ok_or(invalid("short bfrange"))?
                            .as_str()?,
                        0,
                        &mut self.texts,
                    )?,
                    _ => utf16(dest.as_str()?, i, &mut self.texts)?,
                };
                self.unicode.push(key, value);
            }
        }
        Ok(())
    }
}
