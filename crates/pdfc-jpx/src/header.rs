use crate::{
    Error::{self, Limit, Malformed, Unsupported},
    Info,
    packet::Layout,
};

pub(super) fn take<'a>(s: &mut &'a [u8], n: usize) -> Result<&'a [u8], Error> {
    let (a, b) = s.split_at_checked(n).ok_or(Malformed)?;
    *s = b;
    Ok(a)
}
fn word(s: &mut &[u8]) -> Result<usize, Error> {
    Ok(u16::from_be_bytes(take(s, 2)?.try_into().map_err(|_| Malformed)?) as usize)
}
fn long(s: &mut &[u8]) -> Result<u32, Error> {
    Ok(u32::from_be_bytes(
        take(s, 4)?.try_into().map_err(|_| Malformed)?,
    ))
}
fn boxed<'a>(s: &mut &'a [u8], name: &[u8]) -> Result<&'a [u8], Error> {
    let len = long(s)? as usize;
    if take(s, 4)? != name || len == 1 {
        return Err(Unsupported);
    }
    let n = if len == 0 {
        s.len()
    } else {
        len.checked_sub(8).ok_or(Malformed)?
    };
    take(s, n)
}
fn wrapper(s: &mut &[u8]) -> Result<(u32, u32, u8), Error> {
    if boxed(s, b"jP  ")? != b"\r\n\x87\n" {
        return Err(Malformed);
    }
    let brand = boxed(s, b"ftyp")?;
    if !brand.starts_with(b"jp2 ")
        || brand.len() < 12
        || brand.len() % 4 != 0
        || !brand[8..].as_chunks::<4>().0.contains(b"jp2 ")
    {
        return Err(Unsupported);
    }
    let mut header = boxed(s, b"jp2h")?;
    let mut image = boxed(&mut header, b"ihdr")?;
    let h = long(&mut image)?;
    let w = long(&mut image)?;
    let Some(&components @ (1 | 3)) = image.get(1) else {
        return Err(Unsupported);
    };
    if image != [0, components, 7, 7, 0, 0]
        || boxed(&mut header, b"colr")? != [1, 0, 0, 0, 0, 0, if components == 1 { 17 } else { 16 }]
        || !header.is_empty()
    {
        return Err(Unsupported);
    }
    let stream = boxed(s, b"jp2c")?;
    if !s.is_empty() {
        return Err(Unsupported);
    }
    *s = stream;
    Ok((w, h, components))
}
fn segment<'a>(s: &mut &'a [u8], marker: usize) -> Result<&'a [u8], Error> {
    if word(s)? != marker {
        return Err(Unsupported);
    }
    let n = word(s)?.checked_sub(2).ok_or(Malformed)?;
    take(s, n)
}
pub(super) struct Header<'a> {
    pub(super) info: Info,
    pub(super) levels: usize,
    pub(super) layout: Layout,
    pub(super) mct: bool,
    pub(super) reversible: bool,
    pub(super) quant: [Quant; 22],
    pub(super) packets: &'a [u8],
}
pub(super) fn parse(mut s: &[u8]) -> Result<Header<'_>, Error> {
    if s.len() > 32 * 1024 * 1024 {
        return Err(Limit);
    }
    let dims = if s.starts_with(&[255, 79]) {
        None
    } else {
        Some(wrapper(&mut s)?)
    };
    if word(&mut s)? != 0xff4f {
        return Err(Malformed);
    }
    let mut siz = segment(&mut s, 0xff51)?;
    if word(&mut siz)? != 0 {
        return Err(Unsupported);
    }
    let width = long(&mut siz)?;
    let height = long(&mut siz)?;
    if width == 0 || height == 0 || dims.is_some_and(|(w, h, _)| (w, h) != (width, height)) {
        return Err(Malformed);
    }
    if width > 16384 || height > 16384 || width * height > 16_777_216 {
        return Err(Limit);
    }
    if take(&mut siz, 8)? != [0; 8]
        || long(&mut siz)? < width
        || long(&mut siz)? < height
        || take(&mut siz, 8)? != [0; 8]
    {
        return Err(Unsupported);
    }
    let components = word(&mut siz)?;
    if !matches!(components, 1 | 3)
        || siz.len() != 3 * components
        || siz.as_chunks::<3>().0.iter().any(|&c| c != [7, 1, 1])
    {
        return Err(Unsupported);
    }
    if dims.is_some_and(|(_, _, n)| n as usize != components) {
        return Err(Malformed);
    }
    let cod = segment(&mut s, 0xff52)?;
    if cod.len() != 10
        || cod[..4] != [0, 0, 0, 1]
        || cod[4] > u8::from(components == 3)
        || cod[5] > 7
        || cod[6] > 8
        || cod[7] > 8
        || cod[6] + cod[7] > 8
        || cod[8] != 0
        || cod[9] > 1
    {
        return Err(Unsupported);
    }
    let levels = cod[5] as usize;
    let reversible = cod[9] == 1;
    let layout = Layout::new(
        width as usize,
        height as usize,
        levels,
        4 << cod[6],
        4 << cod[7],
    );
    let quant = quantization(segment(&mut s, 0xff5c)?, levels, reversible)?;
    if s.starts_with(&[255, 100]) && segment(&mut s, 0xff64)?.len() < 2 {
        return Err(Malformed);
    }
    let total = s.len().checked_sub(2).ok_or(Malformed)?;
    let mut tile = segment(&mut s, 0xff90)?;
    if word(&mut tile)? != 0 {
        return Err(Unsupported);
    }
    let length = long(&mut tile)? as usize;
    if length != 0 && length != total {
        return Err(Malformed);
    }
    if !matches!(tile, [0, 0 | 1]) || word(&mut s)? != 0xff93 {
        return Err(Unsupported);
    }
    let packets = s.strip_suffix(&[255, 217]).ok_or(Malformed)?;
    let work_bytes = layout.work_bytes(components)?;
    Ok(Header {
        info: Info {
            width,
            height,
            components: components as u8,
            bits_per_component: 8,
            work_bytes,
        },
        levels,
        layout,
        reversible,
        mct: cod[4] == 1,
        quant,
        packets,
    })
}

#[derive(Clone, Copy, Default)]
pub(super) struct Quant {
    pub(super) planes: usize,
    pub(super) step: f32,
}

fn quantization(mut data: &[u8], levels: usize, reversible: bool) -> Result<[Quant; 22], Error> {
    let style = take(&mut data, 1)?[0];
    let guard = usize::from(style >> 5);
    let count = 1 + 3 * levels;
    if guard > 6
        || style & 31 != if reversible { 0 } else { 2 }
        || data.len() != count * if reversible { 1 } else { 2 }
    {
        return Err(Unsupported);
    }
    let mut bands = [Quant::default(); 22];
    for (index, q) in bands[..count].iter_mut().enumerate() {
        let exponent = if reversible {
            let v = take(&mut data, 1)?[0];
            let expected = if index == 0 {
                8
            } else if index % 3 == 0 {
                10
            } else {
                9
            };
            if v != expected * 8 {
                return Err(Unsupported);
            }
            expected as usize
        } else {
            let v = word(&mut data)?;
            let e = v >> 11;
            q.step = (1.0 + (v & 2047) as f32 / 2048.0) * 2f32.powi(8 - e as i32);
            e
        };
        q.planes = (exponent + guard).checked_sub(1).ok_or(Malformed)?;
        if q.planes > 17 {
            return Err(Unsupported);
        }
    }
    Ok(bands)
}
