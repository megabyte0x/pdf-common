use super::{Error, Glyph, Size, Work, buffer, dimension};

pub(super) struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}
impl<'a> Bits<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
    pub(super) fn take(&mut self, n: u8) -> Result<u32, Error> {
        let mut value = 0;
        for _ in 0..n {
            let b = self.data.get(self.pos / 8).ok_or(Error::Malformed)?;
            value = value * 2 + u32::from((b >> (7 - self.pos % 8)) & 1);
            self.pos += 1;
        }
        Ok(value)
    }
    fn align(&mut self) {
        self.pos = self.pos.next_multiple_of(8);
    }
    pub(super) fn finish(&self) -> Result<(), Error> {
        if self.pos.div_ceil(8) == self.data.len() {
            Ok(())
        } else {
            Err(Error::Malformed)
        }
    }
    pub(super) fn unsigned(&mut self) -> Result<usize, Error> {
        let mut prefix = 0;
        while prefix < 3 && self.take(1)? != 0 {
            prefix += 1;
        }
        let (base, n) = [(0usize, 4), (16, 8), (272, 16), (65808, 32)][prefix];
        base.checked_add(self.take(n)? as usize).ok_or(Error::Limit)
    }
    fn delta(&mut self, height: bool, signed: bool) -> Result<Option<i32>, Error> {
        let mut prefix = 0;
        while prefix < 5 && self.take(1)? != 0 {
            prefix += 1;
        }
        if prefix == 5 && !height && (self.take(1)? == 0) == signed {
            return Ok(None);
        }
        if prefix == 5 && signed && self.take(1)? != 0 {
            let base = i64::from(height) - 256;
            let n = if self.take(1)? == 0 {
                base + i64::from(self.take(8)?)
            } else {
                base - 1 - i64::from(self.take(32)?)
            };
            return Ok(Some(i32::try_from(n).map_err(|_| Error::Limit)?));
        }
        let (base, n) = [(0, 0), (1, 0), (2, 0), (3, 3), (11, 6), (75, 32)][prefix];
        let value = i64::from(self.take(n)?) + base + i64::from(height);
        Ok(Some(i32::try_from(value).map_err(|_| Error::Limit)?))
    }
    pub(super) fn glyphs(
        &mut self,
        flags: u16,
        ids: &mut Vec<usize>,
        end: usize,
        glyphs: &mut Vec<Glyph>,
        work: &mut Work,
    ) -> Result<(), Error> {
        let mut height = 0;
        while ids.len() < end {
            height = dimension(
                height,
                self.delta(true, flags & 4 != 0)?.ok_or(Error::Malformed)?,
            )?;
            let start = glyphs.len();
            let mut width = 0;
            let mut total = 0;
            while let Some(dw) = self.delta(false, flags & 16 != 0)? {
                if ids.len() == end {
                    return Err(Error::Malformed);
                }
                width = dimension(width, dw)?;
                total = dimension(total, width as i32)?;
                let size = Size { width, height };
                ids.try_reserve(1).map_err(|_| Error::Limit)?;
                glyphs.try_reserve(1).map_err(|_| Error::Limit)?;
                ids.push(glyphs.len());
                glyphs.push(Glyph {
                    size,
                    pixels: Vec::new(),
                });
            }
            if total == 0 {
                return Err(Error::Malformed);
            }
            let size = Size {
                width: total,
                height,
            };
            if (total * height) as usize > super::super::MAX_PIXELS {
                return Err(Error::Limit);
            }
            work.bitmap(size)?;
            let length = self.unsigned()?;
            self.align();
            let len = if length == 0 { size.bytes() } else { length };
            let bytes = self.data[self.pos / 8..]
                .get(..len)
                .ok_or(Error::Malformed)?;
            self.pos += len * 8;
            let decoded;
            let source = if length == 0 {
                bytes
            } else {
                let (pixels, bits) = pdfc_ccitt::decode_mmr(bytes, total, height, size.bytes())?;
                super::super::check_tail(bytes, bits)?;
                decoded = pixels;
                &decoded
            };
            let mut left = 0;
            for glyph in &mut glyphs[start..] {
                work.bitmap(glyph.size)?;
                glyph.pixels = buffer(glyph.size.bytes())?;
                for y in 0..height as usize {
                    for x in 0..glyph.size.width as usize {
                        let col = left + x;
                        let sample = (source[y * size.stride() + col / 8] >> (7 - col % 8)) & 1;
                        glyph.pixels[y * glyph.size.stride() + x / 8] |= sample << (7 - x % 8);
                    }
                }
                left += glyph.size.width as usize;
            }
        }
        Ok(())
    }
    pub(super) fn value(&mut self, table: &[(u8, i32, u8)]) -> Result<Option<i32>, Error> {
        let mut code = 0;
        let mut len = 0;
        for &(bits, base, extra) in table {
            while len < bits {
                code = code * 2 + self.take(1)?;
                len += 1;
            }
            if code == 0 {
                if extra == 255 {
                    return Ok(None);
                }
                let n = i64::from(self.take(extra)?);
                let v = i64::from(base) + if extra == 32 && base < 0 { -n } else { n };
                return Ok(Some(i32::try_from(v).map_err(|_| Error::Limit)?));
            }
            code -= 1;
        }
        Err(Error::Malformed)
    }
}

// Canonical codes are grouped by length, with ties in Annex B order.
pub(super) const DT: &[(u8, i32, u8)] = &[
    (1, 1, 0),
    (2, 2, 1),
    (4, 4, 0),
    (4, 5, 1),
    (5, 7, 1),
    (5, 9, 2),
    (6, 13, 2),
    (7, 17, 2),
    (7, 21, 3),
    (7, 29, 4),
    (7, 45, 5),
    (7, 77, 6),
    (7, 141, 32),
];
pub(super) const FS: &[(u8, i32, u8)] = &[
    (2, 0, 7),
    (3, 128, 7),
    (3, 256, 8),
    (4, -1024, 9),
    (4, -512, 8),
    (4, -256, 7),
    (4, -32, 5),
    (4, 512, 9),
    (4, 1024, 10),
    (5, -2048, 10),
    (5, -128, 6),
    (5, -64, 5),
    (6, -2049, 32),
    (6, 2048, 32),
];
pub(super) const DS: &[(u8, i32, u8)] = &[
    (2, 0, 1),
    (2, 0, 255),
    (3, 4, 4),
    (4, -1, 0),
    (4, 22, 4),
    (4, 38, 5),
    (5, 2, 0),
    (5, 70, 6),
    (5, 134, 7),
    (6, 3, 0),
    (6, 20, 1),
    (6, 262, 7),
    (6, 646, 10),
    (7, -2, 0),
    (7, 390, 8),
    (8, -15, 3),
    (8, -5, 1),
    (9, -7, 1),
    (9, -3, 0),
    (9, -16, 32),
    (9, 1670, 32),
];

pub(super) struct Codes {
    counts: [u32; 33],
    ids: Vec<usize>,
}
impl Codes {
    fn build(lengths: &[u8]) -> Result<Self, Error> {
        let mut counts = [0; 33];
        let mut ids = Vec::new();
        ids.try_reserve_exact(lengths.len())
            .map_err(|_| Error::Limit)?;
        let mut free = 1u64;
        for bits in 1..=32 {
            free *= 2;
            for (id, &len) in lengths.iter().enumerate() {
                if len == bits {
                    free = free.checked_sub(1).ok_or(Error::Malformed)?;
                    counts[bits as usize] += 1;
                    ids.push(id);
                }
            }
        }
        Ok(Self { counts, ids })
    }
    pub(super) fn read(&self, bits: &mut Bits<'_>) -> Result<usize, Error> {
        let mut code = 0u32;
        let mut start = 0;
        for &count in &self.counts[1..] {
            code = code * 2 + bits.take(1)?;
            if code < count {
                return Ok(self.ids[start + code as usize]);
            }
            code -= count;
            start += count as usize;
        }
        Err(Error::Malformed)
    }
    pub(super) fn symbols(bits: &mut Bits<'_>, n: usize, work: &mut Work) -> Result<Self, Error> {
        work.charge(35 * size_of::<usize>() + n * (1 + size_of::<usize>()))?;
        let mut lengths = [0; 35];
        for v in &mut lengths {
            *v = bits.take(4)? as u8;
        }
        let runs = Self::build(&lengths)?;
        let mut lengths = buffer(n)?;
        let mut pos = 0;
        while pos < n {
            let (len, count) = match runs.read(bits)? {
                32 if pos > 0 => (lengths[pos - 1], bits.take(2)? + 3),
                32 => return Err(Error::Malformed),
                33 => (0, bits.take(3)? + 3),
                34 => (0, bits.take(7)? + 11),
                value => (value as u8, 1),
            };
            let end = pos + count as usize;
            lengths.get_mut(pos..end).ok_or(Error::Malformed)?.fill(len);
            pos = end;
        }
        bits.align();
        Self::build(&lengths)
    }
}
