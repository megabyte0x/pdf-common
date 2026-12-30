//! `CMaps`: from the bytes of a string to character codes and CIDs, and from
//! CIDs or codes to Unicode (ISO 32000-2, 9.7.5; Technotes 5014 and 5411).
use super::read::uint_at;
use crate::lex::{Lexer, Tok, is_regular, is_space};
use std::collections::BinaryHeap;
use std::sync::{Arc, OnceLock};

/// Decoded bytes read of an embedded `CMap`.
pub(super) const CMAP_BYTES_MAX: usize = 16 << 20;
/// Ranges kept of an embedded `CMap`.
const RANGES_MAX: usize = 1 << 20;
/// Members of the bundled archive.
const MEMBERS_MAX: usize = 96;
/// Decompressed bytes of a bundled member.
const MEMBER_BYTES_MAX: usize = 4 << 20;
/// Ranges of codes without a CID that are kept.
const BLANKS_MAX: usize = 256;
/// Codespace ranges of three and four bytes tried one by one.
const CODESPACES_TRIED_MAX: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Range {
    low: u32,
    high: u32,
    value: u32,
}

/// Disjoint ranges of codes in order, with the value of their first code.
#[derive(Clone, Debug, Default)]
pub(super) struct Ranges(Vec<Range>);

impl Ranges {
    /// Orders ranges; where they overlap the last one given counts.
    fn new(mut v: Vec<Range>) -> Self {
        if !v.windows(2).all(|w| w[0].high < w[1].low) {
            v = flatten(&v);
        }
        Self(v)
    }
    pub(super) fn get(&self, code: u32) -> Option<u32> {
        let i = self.0.partition_point(|r| r.high < code);
        let r = self.0.get(i).filter(|r| r.low <= code)?;
        Some(r.value.wrapping_add(code - r.low))
    }
    pub(super) const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Sweeps the codes from low to high, always following the last range given.
fn flatten(v: &[Range]) -> Vec<Range> {
    let mut order: Vec<usize> = (0..v.len()).filter(|&i| v[i].low <= v[i].high).collect();
    order.sort_by_key(|&i| v[i].low);
    let mut out: Vec<Range> = Vec::with_capacity(order.len());
    let mut active = BinaryHeap::new();
    let mut next = 0;
    let mut at = 0u64;
    loop {
        // Only ranges that reach the current code stay on top.
        while active
            .peek()
            .is_some_and(|&i: &usize| u64::from(v[i].high) < at)
        {
            active.pop();
        }
        if active.is_empty() {
            let Some(&i) = order.get(next) else { break };
            at = at.max(u64::from(v[i].low));
        }
        while let Some(&i) = order.get(next)
            && u64::from(v[i].low) <= at
        {
            if u64::from(v[i].high) >= at {
                active.push(i);
            }
            next += 1;
        }
        let Some(&top) = active.peek() else { continue };
        let r = v[top];
        let mut high = r.high;
        // It ends where a later one that counts more starts.
        for &i in &order[next..] {
            if v[i].low > high {
                break;
            }
            if i > top {
                high = v[i].low - 1;
                break;
            }
            // One that counts less is seen again only if it reaches further.
            active.push(i);
            next += 1;
        }
        let low = at as u32;
        out.push(Range {
            low,
            high,
            value: r.value.wrapping_add(low - r.low),
        });
        at = u64::from(high) + 1;
    }
    out
}

/// A character code read from a string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Code {
    pub(super) value: u32,
    pub(super) len: u8,
    pub(super) cid: u32,
}

/// Splits strings into codes and gives their CIDs.
#[derive(Clone, Debug, Default)]
pub(super) struct CMap {
    pub(super) vertical: bool,
    /// Two-byte codes that are CIDs themselves.
    pub(super) identity: bool,
    one: [u64; 4],
    two: Option<Box<[u64; 1024]>>,
    /// Codespace ranges of three and four bytes: length, low and high.
    long: Vec<(u8, u32, u32)>,
    ranges: [Ranges; 4],
    /// What codes without a CID show: their length and range, and one CID for
    /// all of them.
    blanks: Vec<(u8, Range)>,
    base: Option<Arc<Self>>,
    /// The length all codes have, or 0.
    fixed: u8,
}

fn set_bits(bits: &mut [u64], low: u32, high: u32) {
    for c in low..=high {
        if let Some(w) = bits.get_mut(c as usize / 64) {
            *w |= 1 << (c % 64);
        }
    }
}
fn has_bit(bits: &[u64], c: u32) -> bool {
    bits.get(c as usize / 64)
        .is_some_and(|w| w >> (c % 64) & 1 != 0)
}

/// Whether every byte of a code is within the bytes of the range's ends.
fn in_codespace(code: u32, low: u32, high: u32) -> bool {
    [0, 8, 16, 24].iter().all(|s| {
        let b = |v: u32| v >> s & 255;
        (b(low)..=b(high)).contains(&b(code))
    })
}

impl CMap {
    pub(super) fn identity(vertical: bool) -> Self {
        Self {
            vertical,
            identity: true,
            ..Self::default()
        }
    }

    fn add_codespace(&mut self, len: u8, low: u32, high: u32) {
        match len {
            1 => set_bits(&mut self.one, low, high.min(255)),
            2 => {
                let bits = self.two.get_or_insert_with(|| Box::new([0; 1024]));
                for first in low >> 8..=(high >> 8).min(255) {
                    set_bits(
                        &mut bits[..],
                        first << 8 | (low & 255),
                        first << 8 | (high & 255),
                    );
                }
            }
            _ => self.long.push((len, low, high)),
        }
    }

    /// Prepares the codespace once all its ranges are known.
    fn finish(&mut self) {
        if self.long.len() > CODESPACES_TRIED_MAX {
            // So many ranges are searched by their low end.
            self.long.sort_unstable();
        }
        let mut lens = [self.one != [0; 4], self.two.is_some(), false, false];
        for &(len, ..) in &self.long {
            lens[usize::from(len) - 1] = true;
        }
        self.fixed = match lens.iter().filter(|&&l| l).count() {
            1 => lens.iter().position(|&l| l).map_or(0, |p| p as u8 + 1),
            _ => 0,
        };
        // Without a codespace: as long as the codes that have a CID.
        if !lens.contains(&true) {
            let longest = self.ranges.iter().rposition(|r| !r.is_empty());
            self.fixed = longest.map_or(2, |p| p as u8 + 1);
        }
    }

    fn has_code(&self, code: u32, len: u8) -> bool {
        match len {
            1 => has_bit(&self.one, code),
            2 => self.two.as_ref().is_some_and(|b| has_bit(&b[..], code)),
            _ if self.long.len() > CODESPACES_TRIED_MAX => {
                let i = self
                    .long
                    .partition_point(|&(l, a, _)| (l, a) <= (len, code));
                i.checked_sub(1).is_some_and(|i| {
                    self.long[i].0 == len && in_codespace(code, self.long[i].1, self.long[i].2)
                })
            }
            _ => self
                .long
                .iter()
                .any(|&(l, a, b)| l == len && in_codespace(code, a, b)),
        }
    }

    pub(super) fn cid(&self, code: u32, len: u8) -> u32 {
        let mut map = self;
        // The chain of bases was built from its end: it has one.
        loop {
            if map.identity {
                return code;
            }
            let ranges = map.ranges.get(usize::from(len).wrapping_sub(1));
            if let Some(cid) = ranges.and_then(|r| r.get(code)) {
                return cid;
            }
            match &map.base {
                Some(base) => map = base,
                None => return self.blank(code, len),
            }
        }
    }

    /// The CID for a code that has none of its own.
    #[cold]
    fn blank(&self, code: u32, len: u8) -> u32 {
        let mut map = Some(self);
        while let Some(m) = map {
            let mut last = m.blanks.iter().rev();
            if let Some((_, r)) = last.find(|(l, r)| *l == len && (r.low..=r.high).contains(&code))
            {
                return r.value;
            }
            map = m.base.as_deref();
        }
        0
    }

    /// The first code of `text`, which is not empty.
    pub(super) fn next(&self, text: &[u8]) -> Code {
        if !self.identity {
            let mut code = 0;
            for (i, &b) in text.iter().take(4).enumerate() {
                code = code << 8 | u32::from(b);
                let len = i as u8 + 1;
                if self.has_code(code, len) {
                    let cid = self.cid(code, len);
                    let value = code;
                    return Code { value, len, cid };
                }
            }
        }
        // Not a code of the codespace.
        let len = match self.fixed {
            _ if self.identity => 2,
            0 => 1,
            n => usize::from(n),
        }
        .min(text.len());
        let code = text[..len].iter().fold(0, |v, &b| v << 8 | u32::from(b));
        Code {
            value: code,
            len: len as u8,
            cid: self.cid(code, len as u8),
        }
    }

    /// Reads an embedded `CMap`. `base` finds the one that `usecmap` names.
    pub(super) fn parse(
        data: &[u8],
        base: Option<Arc<Self>>,
        named: impl Fn(&[u8]) -> Option<Arc<Self>>,
    ) -> Self {
        let mut map = Self {
            base,
            ..Self::default()
        };
        let mut ranges: [Vec<Range>; 4] = Default::default();
        let mut total = 0;
        let mut scan = Scan { d: data, at: 0 };
        let mut before = Item::Other;
        let mut last_name: &[u8] = b"";
        while let Some(item) = scan.next() {
            match item {
                Item::Word(b"usecmap") if map.base.is_none() => map.base = named(last_name),
                Item::Word(b"begincodespacerange") => {
                    while let Some(Item::Hex(low, len)) = scan.next()
                        && let Some(Item::Hex(high, _)) = scan.next()
                    {
                        if (1..=4).contains(&len) && total < RANGES_MAX {
                            total += 1;
                            map.add_codespace(len, low, high);
                        }
                    }
                }
                Item::Word(word @ (b"beginnotdefrange" | b"beginnotdefchar")) => {
                    while let Some(Item::Hex(low, len)) = scan.next() {
                        let high = if word == b"beginnotdefchar" {
                            low
                        } else if let Some(Item::Hex(high, _)) = scan.next() {
                            high
                        } else {
                            break;
                        };
                        let Some(value) = scan.next().and_then(Item::cid) else {
                            break;
                        };
                        if map.blanks.len() < BLANKS_MAX {
                            map.blanks.push((len, Range { low, high, value }));
                        }
                    }
                }
                Item::Word(b"begincidrange" | b"beginbfrange") => {
                    while let Some(Item::Hex(low, len)) = scan.next()
                        && let Some(Item::Hex(high, _)) = scan.next()
                        && let Some(value) = scan.next().and_then(Item::cid)
                    {
                        if (1..=4).contains(&len) && total < RANGES_MAX {
                            total += 1;
                            ranges[usize::from(len) - 1].push(Range { low, high, value });
                        }
                    }
                }
                Item::Word(b"begincidchar" | b"beginbfchar") => {
                    while let Some(Item::Hex(low, len)) = scan.next()
                        && let Some(value) = scan.next().and_then(Item::cid)
                    {
                        if (1..=4).contains(&len) && total < RANGES_MAX {
                            total += 1;
                            let high = low;
                            ranges[usize::from(len) - 1].push(Range { low, high, value });
                        }
                    }
                }
                Item::Int(v) if last_name == b"WMode" && matches!(before, Item::Name(_)) => {
                    map.vertical = v == 1;
                }
                Item::Name(n) => last_name = n,
                _ => {}
            }
            before = item;
        }
        map.ranges = ranges.map(Ranges::new);
        if let Some(base) = map.base.clone() {
            map.inherit(&base);
        }
        map.finish();
        map
    }

    /// Adds the codespace of the `CMap` this one is based on.
    fn inherit(&mut self, base: &Self) {
        if base.identity {
            self.add_codespace(2, 0, 0xffff);
            return;
        }
        for (a, b) in self.one.iter_mut().zip(base.one) {
            *a |= b;
        }
        if let Some(two) = &base.two {
            let own = self.two.get_or_insert_with(|| Box::new([0; 1024]));
            for (a, b) in own.iter_mut().zip(two.iter()) {
                *a |= b;
            }
        }
        self.long.extend_from_slice(&base.long);
    }

    /// One of the `CMaps` that ISO 32000 lists.
    pub(super) fn predefined(name: &[u8]) -> Option<Arc<Self>> {
        static LOADED: [OnceLock<Option<Arc<CMap>>>; MEMBERS_MAX] =
            [const { OnceLock::new() }; MEMBERS_MAX];
        if name == b"Identity-H" || name == b"Identity-V" {
            return Some(Arc::new(Self::identity(name.ends_with(b"V"))));
        }
        let (i, data) = member(name)?;
        LOADED[i]
            .get_or_init(|| Self::unpack(&data).map(Arc::new))
            .clone()
    }

    fn unpack(d: &[u8]) -> Option<Self> {
        let mut map = Self {
            vertical: *d.first()? != 0,
            ..Self::default()
        };
        let size = usize::from(*d.get(1)?);
        let base = d.get(2..2 + size)?;
        let mut at = 2 + size;
        let spaces = usize::from(*d.get(at)?);
        at += 1;
        for _ in 0..spaces {
            let word = |k: usize| d.get(k..k + 4)?.try_into().ok().map(u32::from_le_bytes);
            map.add_codespace(*d.get(at)?, word(at + 1)?, word(at + 5)?);
            at += 9;
        }
        for r in &mut map.ranges {
            *r = columns(d, &mut at)?;
        }
        if size > 0 {
            map.base = Some(Self::predefined(base)?);
        }
        map.finish();
        Some(map)
    }
}

/// The character collections whose CIDs have known Unicode values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Collection {
    Gb1,
    Cns1,
    Japan1,
    Korea1,
}

impl Collection {
    pub(super) fn from_ordering(ordering: &[u8]) -> Option<Self> {
        Some(match ordering {
            b"GB1" => Self::Gb1,
            b"CNS1" => Self::Cns1,
            b"Japan1" | b"Japan2" => Self::Japan1,
            b"Korea1" => Self::Korea1,
            _ => return None,
        })
    }

    /// The Unicode character of a CID.
    pub(super) fn unicode(self, cid: u32) -> Option<u32> {
        static LOADED: [OnceLock<Option<Ranges>>; 4] = [const { OnceLock::new() }; 4];
        let name: &[u8] = match self {
            Self::Gb1 => b"Adobe-GB1-UCS2",
            Self::Cns1 => b"Adobe-CNS1-UCS2",
            Self::Japan1 => b"Adobe-Japan1-UCS2",
            Self::Korea1 => b"Adobe-Korea1-UCS2",
        };
        LOADED[self as usize]
            .get_or_init(|| columns(&member(name)?.1, &mut 0))
            .as_ref()?
            .get(cid)
    }
}

/// The bundled archive; `tools/gen_cmaps.py` describes its format.
static ARCHIVE: &[u8] = include_bytes!("../../data/cmaps/cmaps.bin");

/// Finds and inflates a member of the archive.
fn member(name: &[u8]) -> Option<(usize, Vec<u8>)> {
    let d = ARCHIVE.strip_prefix(b"PVCM")?;
    let word = |at: usize| d.get(at..at + 4)?.try_into().ok().map(u32::from_le_bytes);
    let count = usize::from(u16::from_le_bytes([*d.first()?, *d.get(1)?])).min(MEMBERS_MAX);
    let (mut at, mut found) = (2, None);
    for i in 0..count {
        let size = usize::from(*d.get(at)?);
        if d.get(at + 1..at + 1 + size)? == name {
            found = Some((
                i,
                word(at + 1 + size)? as usize,
                word(at + 5 + size)? as usize,
            ));
        }
        at += 9 + size;
    }
    let (i, offset, len) = found?;
    let data = inflate(d.get(at + offset..at + offset + len)?, MEMBER_BYTES_MAX)?;
    Some((i, data))
}

/// Inflates data of our own.
pub(super) fn inflate(d: &[u8], max_output: usize) -> Option<Vec<u8>> {
    let options = pdfc_flate::InflateOptions {
        max_output,
        verify_checksum: false,
        allow_truncated: false,
    };
    pdfc_flate::zlib_decompress_with(d, &options).ok()
}

fn varint(d: &[u8], at: &mut usize) -> Option<u32> {
    let mut v = 0;
    for shift in [0, 7, 14, 21, 28] {
        let b = *d.get(*at)?;
        *at += 1;
        v |= u32::from(b & 127) << shift;
        if b < 128 {
            return Some(v);
        }
    }
    None
}

/// Reads a block of ranges stored by columns.
fn columns(d: &[u8], at: &mut usize) -> Option<Ranges> {
    let count = varint(d, at)? as usize;
    if count > d.len() {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let low = varint(d, at)?;
        out.push(Range {
            low,
            high: 0,
            value: 0,
        });
    }
    let mut end = 0u32;
    for r in &mut out {
        r.low = r.low.checked_add(end)?;
        r.high = r.low.checked_add(varint(d, at)?)?;
        end = r.high.wrapping_add(1);
    }
    let mut expected = 0u32;
    for r in &mut out {
        let v = varint(d, at)?;
        r.value = expected.wrapping_add(v >> 1 ^ (v & 1).wrapping_neg());
        expected = r.value.wrapping_add(r.high - r.low + 1);
    }
    Some(Ranges(out))
}

/// What matters of a `CMap` file.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Item<'a> {
    /// The last four bytes of a hexadecimal string, and its length.
    Hex(u32, u8),
    Int(i64),
    Name(&'a [u8]),
    Word(&'a [u8]),
    Open,
    Close,
    Other,
}

impl Item<'_> {
    /// A CID: a number, though some writers use a string.
    fn cid(self) -> Option<u32> {
        match self {
            Item::Int(v) => Some(v.clamp(0, i64::from(u32::MAX)) as u32),
            Item::Hex(v, _) => Some(v),
            _ => None,
        }
    }
}

struct Scan<'a> {
    d: &'a [u8],
    at: usize,
}

impl<'a> Scan<'a> {
    fn next(&mut self) -> Option<Item<'a>> {
        loop {
            let b = *self.d.get(self.at)?;
            if is_space(b) {
                self.at += 1;
            } else if b == b'%' {
                while self
                    .d
                    .get(self.at)
                    .is_some_and(|&b| b != b'\n' && b != b'\r')
                {
                    self.at += 1;
                }
            } else {
                break;
            }
        }
        let start = self.at;
        let b = self.d[start];
        self.at += 1;
        Some(match b {
            b'<' if self.d.get(self.at) == Some(&b'<') => {
                self.at += 1;
                Item::Other
            }
            b'<' => {
                let (mut v, mut digits) = (0u32, 0u32);
                while let Some(&b) = self.d.get(self.at) {
                    self.at += 1;
                    if b == b'>' {
                        break;
                    }
                    if let Some(h) = char::from(b).to_digit(16) {
                        v = v << 4 | h;
                        digits = digits.saturating_add(1);
                    }
                }
                if digits % 2 == 1 && digits < 8 {
                    v <<= 4;
                }
                Item::Hex(v, digits.div_ceil(2).min(255) as u8)
            }
            b'[' => Item::Open,
            b']' => Item::Close,
            b'(' => {
                // Strings are only for people: let the PDF reader skip them.
                let mut lex = Lexer::new(self.d, start);
                lex.token();
                self.at = lex.pos.max(self.at);
                Item::Other
            }
            b'0'..=b'9' | b'+' | b'-' | b'.' => {
                let mut lex = Lexer::new(self.d, start);
                let t = lex.token();
                self.at = lex.pos.max(self.at);
                match t {
                    Tok::Int(v) => Item::Int(v),
                    Tok::Real(v) => Item::Int(v as i64),
                    _ => Item::Other,
                }
            }
            _ if b == b'/' || is_regular(b) => {
                while self.d.get(self.at).is_some_and(|&b| is_regular(b)) {
                    self.at += 1;
                }
                if b == b'/' {
                    Item::Name(&self.d[start + 1..self.at])
                } else {
                    Item::Word(&self.d[start..self.at])
                }
            }
            _ => Item::Other,
        })
    }

    /// The first UTF-16 character of a hexadecimal string that starts here.
    fn utf16(&mut self) -> Option<(Item<'a>, u32)> {
        let from = self.at;
        let item = self.next()?;
        let mut first = 0;
        if let Item::Hex(v, len) = item {
            first = if len <= 2 { v } else { 0 };
            if len > 2 {
                let open = crate::doc::find(self.d, b"<", from)?;
                let digits = self.d[open + 1..self.at]
                    .iter()
                    .filter_map(|&b| char::from(b).to_digit(16));
                let mut bytes = [0u8; 4];
                for (i, h) in digits.take(8).enumerate() {
                    bytes[i / 2] |= (h as u8) << (4 - i % 2 * 4);
                }
                let v = uint_at(&bytes, 0, 4)?;
                let (a, b) = (v >> 16, v & 0xffff);
                first = if (0xd800..0xdc00).contains(&a) && (0xdc00..0xe000).contains(&b) {
                    0x1_0000 + ((a - 0xd800) << 10) + (b - 0xdc00)
                } else {
                    a
                };
            }
        }
        Some((item, first))
    }
}

/// Reads a `ToUnicode` map: the first character of each code.
pub(super) fn to_unicode(data: &[u8]) -> Ranges {
    let mut out = Vec::new();
    let mut scan = Scan { d: data, at: 0 };
    while let Some(item) = scan.next() {
        match item {
            Item::Word(b"beginbfchar") => {
                while let Some(Item::Hex(low, _)) = scan.next()
                    && let Some((Item::Hex(..), value)) = scan.utf16()
                {
                    if out.len() < RANGES_MAX {
                        out.push(Range {
                            low,
                            high: low,
                            value,
                        });
                    }
                }
            }
            Item::Word(b"beginbfrange") => {
                while let Some(Item::Hex(low, _)) = scan.next()
                    && let Some(Item::Hex(high, _)) = scan.next()
                    && let Some((to, value)) = scan.utf16()
                {
                    if out.len() >= RANGES_MAX {
                        break;
                    }
                    if to != Item::Open {
                        out.push(Range { low, high, value });
                        continue;
                    }
                    let mut code = low;
                    while let Some((Item::Hex(..), value)) = scan.utf16() {
                        if code <= high && out.len() < RANGES_MAX {
                            out.push(Range {
                                low: code,
                                high: code,
                                value,
                            });
                        }
                        code = code.saturating_add(1);
                    }
                }
            }
            _ => {}
        }
    }
    Ranges::new(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]
    use super::*;

    fn range(low: u32, high: u32, value: u32) -> Range {
        Range { low, high, value }
    }
    fn read(text: &[u8]) -> CMap {
        CMap::parse(text, None, CMap::predefined)
    }
    fn split(map: &CMap, mut text: &[u8]) -> Vec<(u32, u8, u32)> {
        let mut out = Vec::new();
        while !text.is_empty() {
            let c = map.next(text);
            out.push((c.value, c.len, c.cid));
            text = &text[usize::from(c.len)..];
        }
        out
    }

    #[test]
    fn later_ranges_count_more() {
        let given = [
            range(0, 100, 0),
            range(20, 30, 500),
            range(25, 25, 9),
            range(90, 200, 1000),
            range(9, 3, 0),
        ];
        let r = Ranges::new(given.to_vec());
        for code in 0..=201 {
            let last = given
                .iter()
                .rev()
                .find(|r| (r.low..=r.high).contains(&code));
            assert_eq!(r.get(code), last.map(|r| r.value + code - r.low), "{code}");
        }
        let r = Ranges::new(vec![range(5, u32::MAX, 0), range(0, u32::MAX, 7)]);
        assert_eq!((r.get(0), r.get(u32::MAX)), (Some(7), Some(6)));
    }

    #[test]
    fn codes_of_several_lengths_are_split() {
        let map = read(
            b"/WMode 1 def 3 begincodespacerange <00> <7f> <8000> <80ff> <900000> <9000ff> endcodespacerange \
              1 begincidrange <20> <7e> 32 endcidrange 2 begincidchar <8001> 200 <900002> 300 endcidchar",
        );
        assert!(map.vertical);
        let want = [
            (0x41, 1, 65),
            (0x8001, 2, 200),
            (0x90_0002, 3, 300),
            (0xff, 1, 0),
            (0x42, 1, 66),
        ];
        assert_eq!(split(&map, b"A\x80\x01\x90\0\x02\xffB"), want);
    }

    #[test]
    fn predefined_maps_split_and_map() {
        let map = CMap::predefined(b"90ms-RKSJ-H").expect("map");
        assert_eq!(
            split(&map, b"A\x82\xa0\xb1"),
            [(0x41, 1, 264), (0x82a0, 2, 843), (0xb1, 1, 343)]
        );
        let up = CMap::predefined(b"90ms-RKSJ-V").expect("map");
        assert!(up.vertical && !map.vertical);
        assert_eq!(up.cid(0x82a0, 2), 843);
        assert_ne!(up.cid(0x8141, 2), map.cid(0x8141, 2));
        let wide = CMap::predefined(b"UniJIS-UTF16-H").expect("map");
        assert_eq!(
            split(&wide, &[0x30, 0x42, 0xd8, 0x42, 0xdf, 0xb7]),
            [(0x3042, 2, 843), (0xd842_dfb7, 4, 13706)]
        );
        assert!(CMap::predefined(b"No-Such-Map").is_none());
    }

    #[test]
    fn every_member_of_the_archive_unpacks() {
        let count = usize::from(u16::from_le_bytes([ARCHIVE[4], ARCHIVE[5]]));
        assert!(count <= MEMBERS_MAX);
        let mut at = 6;
        for _ in 0..count {
            let size = usize::from(ARCHIVE[at]);
            let name = &ARCHIVE[at + 1..at + 1 + size];
            at += 9 + size;
            if !name.starts_with(b"Adobe-") {
                assert!(
                    CMap::predefined(name).is_some(),
                    "{}",
                    String::from_utf8_lossy(name)
                );
            }
        }
        for c in [
            Collection::Gb1,
            Collection::Cns1,
            Collection::Japan1,
            Collection::Korea1,
        ] {
            assert_eq!(c.unicode(34), Some(65), "{c:?}");
        }
        assert_eq!(Collection::Japan1.unicode(843), Some(0x3042));
    }

    #[test]
    fn codes_without_a_cid_show_what_the_map_says() {
        let map = read(
            b"1 begincodespacerange <0000> <ffff> endcodespacerange \
              1 begincidchar <0041> 7 endcidchar \
              1 beginnotdefrange <8000> <8fff> 9 endnotdefrange \
              1 beginnotdefchar <8001> 5 endnotdefchar",
        );
        assert_eq!(map.cid(0x41, 2), 7);
        assert_eq!(map.cid(0x8000, 2), 9);
        assert_eq!(map.cid(0x8fff, 2), 9);
        assert_eq!(map.cid(0x8001, 2), 5);
        assert_eq!(map.cid(0x9000, 2), 0);
    }

    #[test]
    fn a_map_adds_to_its_base() {
        let map = read(b"/90ms-RKSJ-H usecmap 1 begincidchar <41> 7 endcidchar");
        assert_eq!(
            split(&map, b"AB\x82\xa0"),
            [(0x41, 1, 7), (0x42, 1, 265), (0x82a0, 2, 843)]
        );
    }

    #[test]
    fn unicode_values_are_read_from_strings_and_arrays() {
        let r = to_unicode(
            b"1 beginbfchar <01> <00660069> endbfchar 2 beginbfrange <02> <04> <0041> <05> <06> [<0061> <d83dde00>] \
              endbfrange 1 beginbfchar <07> <0062> endbfchar 1 beginbfrange <00000010> <ffffffff> <0030> endbfrange",
        );
        let want = [
            None,
            Some(0x66),
            Some(0x41),
            Some(0x42),
            Some(0x43),
            Some(0x61),
            Some(0x1f600),
            Some(0x62),
            None,
        ];
        assert_eq!([0, 1, 2, 3, 4, 5, 6, 7, 8].map(|c| r.get(c)), want);
        assert_eq!(r.get(0x11), Some(0x31));
    }

    #[test]
    fn many_codespace_ranges_are_searched() {
        let mut text = String::from("begincodespacerange ");
        for k in 0..=CODESPACES_TRIED_MAX {
            let c = 0x0100_0000 + 2 * k;
            text.extend([format!("<{c:08x}> <{c:08x}> ")]);
        }
        let map = read((text + "<20> <7e> endcodespacerange").as_bytes());
        assert_eq!(
            split(&map, b"\x01\0\0\x02 "),
            [(0x0100_0002, 4, 0), (32, 1, 0)]
        );
        assert_eq!(map.next(b"\x01\0\0\x03").len, 1);
    }
}
