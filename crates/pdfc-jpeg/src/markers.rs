//! Writers for the marker segments of a baseline JFIF file (T.81 Annex B,
//! T.871 for APP0).

use crate::tables::HuffmanSpec;

pub(crate) const SOI: u8 = 0xD8;
pub(crate) const EOI: u8 = 0xD9;
pub(crate) const APP0: u8 = 0xE0;

/// Bytes of the JFIF APP0 segment this module writes: marker, length and a
/// 14-byte payload.
pub(crate) const JFIF_APP0_SIZE: usize = 18;
const SOF0: u8 = 0xC0;
const SOF2: u8 = 0xC2;
const DHT: u8 = 0xC4;
const DQT: u8 = 0xDB;
const DRI: u8 = 0xDD;
const SOS: u8 = 0xDA;

/// One frame component: identifier, sampling factors and table selectors.
#[derive(Clone, Copy)]
pub(crate) struct Component {
    pub(crate) id: u8,
    pub(crate) h: u8,
    pub(crate) v: u8,
    pub(crate) quant: u8,
    pub(crate) dc_table: u8,
    pub(crate) ac_table: u8,
}

pub(crate) fn marker(out: &mut Vec<u8>, code: u8) {
    // 0x00 and 0xFF after an 0xFF are stuffing and fill, never markers.
    assert!(code != 0x00 && code != 0xFF);
    out.extend_from_slice(&[0xFF, code]);
}

/// Starts a marker segment; `payload_length` counts the payload only.
fn segment(out: &mut Vec<u8>, code: u8, payload_length: usize) {
    // The length field counts itself and holds 16 bits.
    assert!(u16::try_from(payload_length + 2).is_ok());
    marker(out, code);
    out.extend_from_slice(&((payload_length + 2) as u16).to_be_bytes());
}

/// Appends a JFIF 1.01 APP0 payload-including segment. With a density the
/// units are dots per inch; otherwise a 1:1 pixel aspect ratio is recorded.
pub(crate) fn jfif_app0(out: &mut Vec<u8>, density_dpi: Option<u16>) {
    let (units, density) = match density_dpi {
        Some(d) => (1u8, d),
        None => (0u8, 1u16),
    };
    let start = out.len();
    segment(out, APP0, 14);
    out.extend_from_slice(b"JFIF\0");
    out.extend_from_slice(&[1, 1, units]);
    out.extend_from_slice(&density.to_be_bytes());
    out.extend_from_slice(&density.to_be_bytes());
    out.extend_from_slice(&[0, 0]);
    assert_eq!(out.len() - start, JFIF_APP0_SIZE);
}

/// Writes 8-bit quantization tables (zig-zag order), one segment for all.
pub(crate) fn dqt(out: &mut Vec<u8>, tables: &[&[u8; 64]]) {
    assert!(!tables.is_empty() && tables.len() <= 4);
    segment(out, DQT, tables.len() * 65);
    for (id, table) in tables.iter().enumerate() {
        out.push(id as u8);
        out.extend_from_slice(&table[..]);
    }
}

/// Writes a baseline (`SOF0`) or progressive (`SOF2`) frame header.
fn sof(out: &mut Vec<u8>, code: u8, width: u16, height: u16, components: &[Component]) {
    assert!(width > 0 && height > 0);
    assert!(components.len() == 1 || components.len() == 3);
    segment(out, code, 6 + 3 * components.len());
    out.push(8);
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&width.to_be_bytes());
    out.push(components.len() as u8);
    for c in components {
        assert!((1..=4).contains(&c.h) && (1..=4).contains(&c.v));
        out.extend_from_slice(&[c.id, (c.h << 4) | c.v, c.quant]);
    }
}

/// Writes a baseline (SOF0) frame header.
pub(crate) fn sof0(out: &mut Vec<u8>, width: u16, height: u16, components: &[Component]) {
    sof(out, SOF0, width, height, components);
}

/// Writes a progressive (SOF2) frame header.
pub(crate) fn sof2(out: &mut Vec<u8>, width: u16, height: u16, components: &[Component]) {
    sof(out, SOF2, width, height, components);
}

/// Writes Huffman tables; each entry is (class: 0 = DC / 1 = AC, id, spec).
pub(crate) fn dht(out: &mut Vec<u8>, tables: &[(u8, u8, &HuffmanSpec)]) {
    let payload_length: usize = tables.iter().map(|(_, _, s)| 17 + s.len).sum();
    segment(out, DHT, payload_length);
    for &(class, id, spec) in tables {
        assert!(class <= 1 && id <= 3);
        out.push((class << 4) | id);
        out.extend_from_slice(&spec.bits);
        out.extend_from_slice(spec.symbols());
    }
}

/// Writes a restart interval definition.
pub(crate) fn dri(out: &mut Vec<u8>, interval: u16) {
    segment(out, DRI, 2);
    out.extend_from_slice(&interval.to_be_bytes());
}

/// Writes a sequential scan header covering all `comps`.
pub(crate) fn sos(out: &mut Vec<u8>, components: &[Component]) {
    assert!(components.len() == 1 || components.len() == 3);
    segment(out, SOS, 4 + 2 * components.len());
    out.push(components.len() as u8);
    for c in components {
        out.extend_from_slice(&[c.id, (c.dc_table << 4) | c.ac_table]);
    }
    out.extend_from_slice(&[0, 63, 0]);
}

/// Writes a progressive scan header covering `components` (each `(id, dc_table,
/// ac_table)`), spectral band `ss..=se` and successive approximation `(ah, al)`.
pub(crate) fn sos_progressive(
    out: &mut Vec<u8>,
    components: &[(u8, u8, u8)],
    ss: u8,
    se: u8,
    ah: u8,
    al: u8,
) {
    assert!(!components.is_empty() && components.len() <= 3);
    assert!(ss <= se && se <= 63 && ah <= 13 && al <= 13);
    segment(out, SOS, 4 + 2 * components.len());
    out.push(components.len() as u8);
    for &(id, dc_table, ac_table) in components {
        assert!(dc_table <= 3 && ac_table <= 3);
        out.extend_from_slice(&[id, (dc_table << 4) | ac_table]);
    }
    out.extend_from_slice(&[ss, se, (ah << 4) | al]);
}
