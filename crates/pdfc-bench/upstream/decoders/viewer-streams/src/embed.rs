//! Turns a JBIG2 file into the embedded stream a PDF holds; as in
//! `../jbig2-streams`.

pub struct Embedded {
    pub page: Vec<u8>,
    pub globals: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

fn be32(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(at..at + 4)?.try_into().ok()?))
}

/// Parses one segment header at `at`. Returns (header bytes, type, page,
/// data length).
fn header(d: &[u8], at: usize) -> Option<(usize, u8, u32, u32)> {
    let number = be32(d, at)?;
    let flags = *d.get(at + 4)?;
    let mut pos = at + 5;
    let first = *d.get(pos)?;
    let count = if first >> 5 == 7 {
        let n = be32(d, pos)? & 0x1fff_ffff;
        pos += 4 + (n as usize + 8) / 8;
        n
    } else {
        pos += 1;
        u32::from(first >> 5)
    };
    let id_size = if number <= 256 {
        1
    } else if number <= 65536 {
        2
    } else {
        4
    };
    pos += count as usize * id_size;
    let page = if flags & 0x40 != 0 {
        let p = be32(d, pos)?;
        pos += 4;
        p
    } else {
        let p = u32::from(*d.get(pos)?);
        pos += 1;
        p
    };
    let length = be32(d, pos)?;
    pos += 4;
    Some((pos - at, flags & 0x3f, page, length))
}

/// Splits a JBIG2 file into the embedded stream of page 1 and its globals.
pub fn embed(d: &[u8]) -> Option<Embedded> {
    if !d.starts_with(b"\x97JB2\r\n\x1a\n") {
        return None;
    }
    let flags = *d.get(8)?;
    let sequential = flags & 1 != 0;
    let mut pos = if flags & 2 == 0 { 13 } else { 9 };
    // (header range, type, page, length)
    let mut segments = Vec::new();
    if sequential {
        while pos < d.len() {
            let (size, kind, page, length) = header(d, pos)?;
            if length == u32::MAX {
                return None; // unknown length: not handled here
            }
            let end = pos + size + length as usize;
            segments.push((d.get(pos..end)?.to_vec(), kind, page));
            pos = end;
            if kind == 51 {
                break;
            }
        }
    } else {
        let mut headers = Vec::new();
        loop {
            let (size, kind, page, length) = header(d, pos)?;
            headers.push((pos, size, kind, page, length));
            pos += size;
            if kind == 51 {
                break;
            }
        }
        for (start, size, kind, page, length) in headers {
            let mut seg = d.get(start..start + size)?.to_vec();
            seg.extend(d.get(pos..pos + length as usize)?);
            pos += length as usize;
            segments.push((seg, kind, page));
        }
    }
    let mut page = Vec::new();
    let mut globals = Vec::new();
    let (mut width, mut height) = (0, 0);
    for (seg, kind, number) in &segments {
        match (*kind, *number) {
            (51, _) => {}
            (_, 0) => globals.extend(seg),
            (48, 1) => {
                let body = seg.len() - 19;
                width = be32(seg, body)?;
                height = be32(seg, body + 4)?;
                page.extend(seg);
            }
            (_, 1) => page.extend(seg),
            _ => {}
        }
    }
    (width > 0 && height > 0 && height != u32::MAX).then(|| Embedded {
        page,
        globals,
        width,
        height,
    })
}

/// hayro-jbig2's bitmap as PDF rows, as in pdfc-bench's engines benchmark.
pub fn pdf_rows(bitmap: &hayro_jbig2::PageBitmap) -> Vec<u8> {
    let width = bitmap.width();
    let row_bytes = width.div_ceil(8) as usize;
    let rem = width % 8;
    let tail = if rem == 0 { 0xff } else { 0xffu8 << (8 - rem) };
    let mut out = Vec::with_capacity(row_bytes * bitmap.height() as usize);
    for row in bitmap.rows() {
        let start = out.len();
        for &word in row {
            let take = (start + row_bytes - out.len()).min(4);
            out.extend_from_slice(&(!word).to_be_bytes()[..take]);
        }
        if rem != 0 {
            *out.last_mut().unwrap() &= tail;
        }
    }
    out
}
