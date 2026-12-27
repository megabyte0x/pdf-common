use super::{Error, Size, Work, arithmetic::Decoder, buffer, byte, symbols::Glyph};

type Offset = (i64, i64);

pub(super) struct Refinement {
    current: [Offset; 4],
    reference: [Offset; 9],
    count: usize,
    pub(super) states: Vec<u8>,
}

fn pair(data: &mut &[u8]) -> Result<Offset, Error> {
    Ok((i64::from(byte(data)? as i8), i64::from(byte(data)? as i8)))
}

fn context(pixels: &[u8], size: Size, x: i64, y: i64, offsets: &[Offset]) -> usize {
    let mut ctx = 0;
    for (i, &(dx, dy)) in offsets.iter().enumerate() {
        let col = x + dx;
        let row = y + dy;
        if (0..i64::from(size.width)).contains(&col) && (0..i64::from(size.height)).contains(&row) {
            let col = col as usize;
            let bit = pixels[row as usize * size.stride() + col / 8] >> (7 - col % 8);
            ctx |= usize::from(bit & 1) << i;
        }
    }
    ctx
}

impl Refinement {
    pub(super) fn read(data: &mut &[u8], small: bool, work: &mut Work) -> Result<Self, Error> {
        let mut current = [(-1, 0), (1, -1), (0, -1), (-1, -1)];
        let mut reference = [
            (1, 1),
            (0, 1),
            (-1, 1),
            (1, 0),
            (0, 0),
            (-1, 0),
            (1, -1),
            (0, -1),
            (-1, -1),
        ];
        let count = if small {
            reference[2..6].copy_from_slice(&[(1, 0), (0, 0), (-1, 0), (0, -1)]);
            6
        } else {
            let (x, y) = pair(data)?;
            if y > 0 || (y == 0 && x >= 0) {
                return Err(Error::Malformed);
            }
            current[3] = (x, y);
            reference[8] = pair(data)?;
            9
        };
        work.charge(1 << (count + 4))?;
        Ok(Self {
            current,
            reference,
            count,
            states: buffer(1 << (count + 4))?,
        })
    }

    pub(super) fn model(&self) -> (bool, [Offset; 4], [Offset; 9]) {
        (self.count == 6, self.current, self.reference)
    }

    pub(super) fn bitmap(
        &mut self,
        d: &mut Decoder<'_>,
        size: Size,
        base: &Glyph,
        (dx, dy): Offset,
    ) -> Result<Vec<u8>, Error> {
        let mut pixels = buffer(size.bytes())?;
        for y in 0..i64::from(size.height) {
            for x in 0..i64::from(size.width) {
                let a = context(&pixels, size, x, y, &self.current);
                let b = context(
                    &base.pixels,
                    base.size,
                    x - dx,
                    y - dy,
                    &self.reference[..self.count],
                );
                pixels[y as usize * size.stride() + x as usize / 8] |=
                    d.bit(&mut self.states[a | (b << 4)]) << (7 - x % 8);
            }
        }
        Ok(pixels)
    }
}
