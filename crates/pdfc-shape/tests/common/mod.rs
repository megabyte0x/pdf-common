//! Minimal metric-only sfnt with empty outlines and one default script.
#![allow(dead_code)]

pub(super) mod gid {
    pub(crate) const SPACE: u16 = 1;
    pub(crate) const A: u16 = 2;
    pub(crate) const V: u16 = 3;
    pub(crate) const F: u16 = 4;
    pub(crate) const FI: u16 = 6;
    pub(crate) const AO: u16 = 7;
}

pub(super) fn words(values: &[u16]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

pub(super) fn layout_table(feature: [u8; 4], kind: u16, body: &[u16]) -> Vec<u8> {
    let mut data = words(&[1, 0, 10, 30, 44, 1]);
    data.extend(b"DFLT");
    data.extend(words(&[8, 4, 0, 0, 0xffff, 1, 0, 1]));
    data.extend(feature);
    data.extend(words(&[8, 0, 1, 0, 1, 4, kind, 0, 1, 8]));
    data.extend(words(body));
    data
}

pub(super) fn sample_truetype() -> Vec<u8> {
    let liga = layout_table(*b"liga", 4, &[1, 18, 1, 8, 1, 4, 6, 2, 5, 1, 1, 4]);
    let pair = layout_table(
        *b"kern",
        2,
        &[1, 18, 4, 0, 1, 12, 1, 3, (-80i16) as u16, 1, 1, 2],
    );
    font(vec![(*b"GSUB", liga), (*b"GPOS", pair)])
}

pub(super) fn font_with(
    chars: &[(char, u16)],
    glyphs: u16,
    mut tables: Vec<([u8; 4], Vec<u8>)>,
) -> Vec<u8> {
    let mut sorted = chars.to_vec();
    sorted.sort_by_key(|&(ch, _)| ch as u32);
    let mut head = words(&[1, 0, 1, 0, 0, 0, 0x5f0f, 0x3cf5, 0, 1000]);
    head.resize(54, 0);
    let mut hhea = words(&[1, 0, 800, (-200i16) as u16, 0, 1300]);
    hhea.resize(34, 0);
    hhea.extend(glyphs.to_be_bytes());
    let mut maxp = words(&[1, 0, glyphs]);
    maxp.resize(32, 0);
    let sub_len = (16 + 12 * sorted.len()) as u32;
    let mut cmap = words(&[0, 1, 3, 10, 0, 12, 12, 0]);
    cmap.extend(sub_len.to_be_bytes());
    cmap.extend(0u32.to_be_bytes());
    cmap.extend((sorted.len() as u32).to_be_bytes());
    for (ch, id) in sorted {
        let cp = ch as u32;
        cmap.extend(cp.to_be_bytes());
        cmap.extend(cp.to_be_bytes());
        cmap.extend(u32::from(id).to_be_bytes());
    }
    let has_hmtx = tables.iter().any(|t| &t.0 == b"hmtx");
    let loca = vec![0u8; 2 * (usize::from(glyphs) + 1)];
    tables.extend([
        (*b"head", head),
        (*b"hhea", hhea),
        (*b"maxp", maxp),
        (*b"cmap", cmap),
        (*b"glyf", vec![0; 4]),
        (*b"loca", loca),
    ]);
    if !has_hmtx {
        let mut hmtx = Vec::with_capacity(4 * usize::from(glyphs));
        for _ in 0..glyphs {
            hmtx.extend(500u16.to_be_bytes());
            hmtx.extend(0u16.to_be_bytes());
        }
        tables.push((*b"hmtx", hmtx));
    }
    tables.sort_by_key(|t| t.0);
    let mut buf = words(&[1, 0, tables.len() as u16, 0, 0, 0]);
    buf.resize(12 + 16 * tables.len(), 0);
    for (index, (tag, data)) in tables.into_iter().enumerate() {
        let offset = buf.len() as u32;
        let start = 12 + 16 * index;
        buf[start..start + 4].copy_from_slice(&tag);
        buf[start + 8..start + 12].copy_from_slice(&offset.to_be_bytes());
        buf[start + 12..start + 16].copy_from_slice(&(data.len() as u32).to_be_bytes());
        buf.extend(data);
        buf.resize(buf.len().next_multiple_of(4), 0);
    }
    buf
}

pub(super) fn font(mut tables: Vec<([u8; 4], Vec<u8>)>) -> Vec<u8> {
    tables.push((
        *b"hmtx",
        words(&[
            500, 0, 250, 0, 600, 0, 600, 0, 300, 0, 280, 0, 560, 0, 1300, 0,
        ]),
    ));
    font_with(
        &[
            (' ', 1),
            ('A', 2),
            ('V', 3),
            ('f', 4),
            ('i', 5),
            ('Å', 7),
            ('ﬁ', 6),
        ],
        8,
        tables,
    )
}
