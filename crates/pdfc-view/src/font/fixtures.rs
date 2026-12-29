//! Small fonts and documents written by the tests.
#![allow(clippy::expect_used, clippy::panic)]
use crate::doc::Document;
use crate::obj::Dict;
use std::fmt::Write as _;
use std::sync::Arc;

/// A document whose page has the font `/F` as object 5. Other objects are
/// given as their number, their dictionary and the data of a stream.
pub(super) fn document(font: &str, others: &[(u32, &str, Option<&[u8]>)]) -> Document {
    let mut out = b"%PDF-1.7\n1 0 obj <</Type/Catalog/Pages 2 0 R>> endobj\n\
        2 0 obj <</Type/Pages/Kids[3 0 R]/Count 1>> endobj\n\
        3 0 obj <</Type/Page/Parent 2 0 R/MediaBox[0 0 9 9]/Resources<</Font<</F 5 0 R>>>>>> endobj\n"
        .to_vec();
    out.extend(format!("5 0 obj <<{font}>> endobj\n").bytes());
    for (n, dict, data) in others {
        if let Some(d) = data {
            out.extend(format!("{n} 0 obj <<{dict}/Length {}>> stream\n", d.len()).bytes());
            out.extend(*d);
            out.extend(b"\nendstream endobj\n");
        } else {
            out.extend(format!("{n} 0 obj <<{dict}>> endobj\n").bytes());
        }
    }
    out.extend(b"trailer <</Root 1 0 R>>\n");
    Document::open(out).expect("document")
}

pub(super) fn font_dict(doc: &Document) -> Arc<Dict> {
    doc.load(5).dict().expect("font").clone()
}

/// A number of a Type 1 or Type 2 charstring.
pub(super) fn number(v: i32) -> Vec<u8> {
    match v {
        -107..=107 => vec![(v + 139) as u8],
        108..=1131 => vec![((v - 108) / 256 + 247) as u8, ((v - 108) % 256) as u8],
        _ => {
            let v = (-v - 108).clamp(0, 1023);
            vec![(v / 256 + 251) as u8, (v % 256) as u8]
        }
    }
}

/// A charstring written as numbers and operators: `12 0 rmoveto`.
pub(super) fn charstring(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for w in text.split_whitespace() {
        if let Ok(v) = w.parse() {
            out.extend(number(v));
            continue;
        }
        let code: &[u8] = match w {
            "hstem" => &[1],
            "vstem" => &[3],
            "vmoveto" => &[4],
            "rlineto" => &[5],
            "hlineto" => &[6],
            "vlineto" => &[7],
            "rrcurveto" => &[8],
            "closepath" => &[9],
            "callsubr" => &[10],
            "return" => &[11],
            "hsbw" => &[13],
            "endchar" => &[14],
            "hstemhm" => &[18],
            "hintmask" => &[19],
            "rmoveto" => &[21],
            "hmoveto" => &[22],
            "vhcurveto" => &[30],
            "hvcurveto" => &[31],
            "seac" => &[12, 6],
            "div" => &[12, 12],
            "callothersubr" => &[12, 16],
            "pop" => &[12, 17],
            "setcurrentpoint" => &[12, 33],
            "flex1" => &[12, 37],
            _ => panic!("operator {w}"),
        };
        out.extend(code);
    }
    out
}

/// The box from (x, 0) to (x + w, h), as a Type 1 or Type 2 path.
pub(super) fn square(x: i32, w: i32, h: i32) -> String {
    format!("{x} hmoveto {w} hlineto {h} vlineto -{w} hlineto closepath")
}

fn index(items: &[Vec<u8>]) -> Vec<u8> {
    let mut out = (items.len() as u16).to_be_bytes().to_vec();
    if items.is_empty() {
        return out;
    }
    out.push(4);
    let mut at = 1u32;
    out.extend(at.to_be_bytes());
    for i in items {
        at += i.len() as u32;
        out.extend(at.to_be_bytes());
    }
    out.extend(items.concat());
    out
}

fn dict_int(v: usize) -> Vec<u8> {
    let mut out = vec![29];
    out.extend((v as i32).to_be_bytes());
    out
}

/// A CFF font. With `cids`, a CID-keyed one with those CIDs; otherwise the
/// glyphs after `.notdef` have names of their own and the codes 65, 66...
pub(super) fn cff(glyphs: &[(&str, &str)], subrs: &[&str], cids: Option<&[u16]>) -> Vec<u8> {
    let programs: Vec<Vec<u8>> = glyphs.iter().map(|g| charstring(g.1)).collect();
    let programs = index(&programs);
    let names: Vec<Vec<u8>> = glyphs
        .iter()
        .skip(1)
        .map(|g| g.0.as_bytes().to_vec())
        .collect();
    let strings = index(&names);
    let subrs = index(&subrs.iter().map(|s| charstring(s)).collect::<Vec<_>>());
    let n = glyphs.len() - 1;
    let mut charset = vec![0];
    for i in 0..n {
        let sid = cids.map_or(391 + i as u16, |c| c[i]);
        charset.extend(sid.to_be_bytes());
    }
    let mut encoding = vec![0, n as u8];
    encoding.extend((0..n).map(|i| 65 + i as u8));
    // Local subroutines start right after the private dictionary.
    let mut private = dict_int(6);
    private.push(19);
    let top = |at: [usize; 5]| {
        let mut d = Vec::new();
        if cids.is_some() {
            d.extend([dict_int(391), dict_int(391), dict_int(0)].concat());
            d.extend([12, 30]);
            d.extend([dict_int(at[4]), vec![12, 36]].concat());
        } else {
            d.extend([dict_int(private.len()), dict_int(at[3]), vec![18]].concat());
            d.extend([dict_int(at[2]), vec![16]].concat());
        }
        d.extend([dict_int(at[1]), vec![15], dict_int(at[0]), vec![17]].concat());
        index(&[d])
    };
    let head = [vec![1, 0, 4, 4], index(&[b"Test".to_vec()])].concat();
    let size = head.len() + top([0; 5]).len() + strings.len() + 2;
    let at_charset = size + programs.len();
    let at_encoding = at_charset + charset.len();
    let at_private = at_encoding + encoding.len();
    let at_array = at_private + private.len() + subrs.len();
    let font_dict = [dict_int(private.len()), dict_int(at_private), vec![18]].concat();
    [
        head,
        top([size, at_charset, at_encoding, at_private, at_array]),
        strings,
        vec![0, 0],
        programs,
        charset,
        encoding,
        private,
        subrs,
        index(&[font_dict]),
    ]
    .concat()
}

fn encrypt(d: &[u8], mut key: u16) -> Vec<u8> {
    let bytes = d.iter().map(|&p| {
        let c = p ^ (key >> 8) as u8;
        key = u16::from(c)
            .wrapping_add(key)
            .wrapping_mul(52845)
            .wrapping_add(22719);
        c
    });
    bytes.collect()
}

/// A Type 1 font whose codes 65, 66... are its glyphs in order.
pub(super) fn type1(glyphs: &[(&str, &str)], subrs: &[&str], hex: bool, len_iv: usize) -> Vec<u8> {
    let mut clear =
        String::from("%!PS-AdobeFont-1.0: Test\n/FontMatrix [0.001 0 0 0.001 0 0] readonly def\n");
    clear.push_str("/Encoding 256 array 0 1 255 {1 index exch /.notdef put} for\n");
    for (i, g) in glyphs.iter().enumerate() {
        let _ = writeln!(clear, "dup {} /{} put", 65 + i, g.0);
    }
    clear.push_str("readonly def\ncurrentfile eexec\n");
    let program = |text: &str| encrypt(&[vec![0; len_iv], charstring(text)].concat(), 4330);
    let mut private =
        format!("0000dup /Private 9 dict dup begin /lenIV {len_iv} def\n").into_bytes();
    private.extend(format!("/Subrs {} array\n", subrs.len()).bytes());
    for (i, s) in subrs.iter().enumerate() {
        let p = program(s);
        private.extend(format!("dup {i} {} RD ", p.len()).bytes());
        private.extend(p);
        private.extend(b" NP\n");
    }
    private.extend(format!("ND\n2 index /CharStrings {} dict dup begin\n", glyphs.len()).bytes());
    for (name, s) in glyphs {
        let p = program(s);
        private.extend(format!("/{name} {} RD ", p.len()).bytes());
        private.extend(p);
        private.extend(b" ND\n");
    }
    private.extend(b"end end readonly put mark currentfile closefile\n");
    let mut out = clear.into_bytes();
    let private = encrypt(&private, 55665);
    if hex {
        out.extend(private.iter().flat_map(|b| format!("{b:02x}").into_bytes()));
    } else {
        out.extend(private);
    }
    out
}

/// A box as a simple TrueType glyph.
pub(super) fn glyf_square(x: i16, w: i16, h: i16) -> Vec<u8> {
    let words = [1, x, 0, x + w, h, 3, 0];
    let mut out: Vec<u8> = words.iter().flat_map(|v| v.to_be_bytes()).collect();
    out.extend([1, 1, 1, 1]);
    let steps = [x, w, 0, -w, 0, 0, h, 0];
    out.extend(steps.iter().flat_map(|v| v.to_be_bytes()));
    out
}

/// A composite glyph of parts: flags, glyph and the words after them.
pub(super) fn glyf_composite(parts: &[(u16, u16, &[i16])]) -> Vec<u8> {
    let mut out: Vec<u8> = [-1i16, 0, 0, 0, 0]
        .iter()
        .flat_map(|v| v.to_be_bytes())
        .collect();
    for (i, (flags, glyph, words)) in parts.iter().enumerate() {
        let more = if i + 1 < parts.len() { 0x20 } else { 0 };
        out.extend((flags | more).to_be_bytes());
        out.extend(glyph.to_be_bytes());
        out.extend(words.iter().flat_map(|v| v.to_be_bytes()));
    }
    out
}

/// A TrueType font of 1000 units with these glyphs, advances of 500 and side
/// bearings equal to the left of each glyph.
pub(super) fn truetype(
    glyphs: &[Vec<u8>],
    maps: &[(u16, u16, Vec<u8>)],
    more: &[(&[u8; 4], Vec<u8>)],
) -> Vec<u8> {
    let (mut glyf, mut loca, mut hmtx) = (Vec::new(), vec![0; 4], Vec::new());
    for g in glyphs {
        glyf.extend(g);
        glyf.resize(glyf.len().next_multiple_of(4), 0);
        loca.extend((glyf.len() as u32).to_be_bytes());
        hmtx.extend(500u16.to_be_bytes());
        hmtx.extend(g.get(2..4).unwrap_or(&[0, 0]));
    }
    let mut cmap = [0u16, maps.len() as u16]
        .iter()
        .flat_map(|v| v.to_be_bytes())
        .collect::<Vec<_>>();
    let mut at = 4 + 8 * maps.len();
    for (platform, encoding, d) in maps {
        cmap.extend([platform.to_be_bytes(), encoding.to_be_bytes()].concat());
        cmap.extend((at as u32).to_be_bytes());
        at += d.len();
    }
    for m in maps {
        cmap.extend(&m.2);
    }
    let count = glyphs.len() as u16;
    let mut head = vec![0; 54];
    head[18..20].copy_from_slice(&1000u16.to_be_bytes());
    head[51] = 1;
    let mut hhea = vec![0; 36];
    hhea[34..36].copy_from_slice(&count.to_be_bytes());
    let mut maxp = vec![0; 32];
    maxp[4..6].copy_from_slice(&count.to_be_bytes());
    let mut tables: Vec<(&[u8; 4], Vec<u8>)> = vec![
        (b"cmap", cmap),
        (b"glyf", glyf),
        (b"head", head),
        (b"hhea", hhea),
        (b"hmtx", hmtx),
        (b"loca", loca),
        (b"maxp", maxp),
    ];
    tables.extend(more.iter().cloned());
    let mut out = [
        &[0, 1, 0, 0],
        &(tables.len() as u16).to_be_bytes()[..],
        &[0; 6],
    ]
    .concat();
    let mut at = 12 + 16 * tables.len();
    let mut body: Vec<u8> = Vec::new();
    for (tag, d) in &tables {
        out.extend(*tag);
        out.extend([0; 4]);
        out.extend((at as u32).to_be_bytes());
        out.extend((d.len() as u32).to_be_bytes());
        body.extend(d);
        at += d.len();
    }
    out.extend(body);
    out
}

/// A `cmap` subtable from its 16-bit words.
pub(super) fn words(v: &[u16]) -> Vec<u8> {
    v.iter().flat_map(|v| v.to_be_bytes()).collect()
}
