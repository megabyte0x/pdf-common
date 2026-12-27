use hayro_ccitt::{DecodeSettings as CcittSettings, EncodingMode};
use pdfc_bench::harness::Harness;
use std::hint::black_box;

const WIDTH: u32 = 2701;
const HEIGHT: u32 = 210;
const G3: &[u8] = include_bytes!("../../../pdfc-ccitt/tests/2701.g3");
const G4: &[u8] = include_bytes!("../../../pdfc-ccitt/tests/2701.g4");
const JBIG2_ARITH_GENERIC: &[u8] = include_bytes!("jbig2-arith-generic.jb2");
const JBIG2_SYMBOL_TEXT: &[u8] = include_bytes!("jbig2-symbol-text.jb2");

fn size(width: u32, height: u32) -> usize {
    (width.div_ceil(8) * height) as usize
}

/// Packs a row of color-change positions (starting from white) into MSB-first
/// bytes with black = 1, appending `width.div_ceil(8)` bytes to `out`.
fn pack_transitions(out: &mut Vec<u8>, changes: &[u32], width: u32) {
    let row_bytes = width.div_ceil(8) as usize;
    let base = out.len();
    out.resize(base + row_bytes, 0);
    let row = &mut out[base..base + row_bytes];
    let mut i = 0;
    while i < changes.len() {
        let start = (changes[i].min(width)) as usize;
        let end = (changes.get(i + 1).copied().unwrap_or(width).min(width)) as usize;
        i += 2;
        if start >= end {
            continue;
        }
        let first_byte = start / 8;
        let last_byte = (end - 1) / 8;
        let start_mask = 0xffu8 >> (start % 8);
        let end_mask = 0xffu8 << (7 - (end - 1) % 8);
        if first_byte == last_byte {
            row[first_byte] |= start_mask & end_mask;
        } else {
            row[first_byte] |= start_mask;
            row[first_byte + 1..last_byte].fill(0xff);
            row[last_byte] |= end_mask;
        }
    }
}

struct CcittPacked {
    bytes: Vec<u8>,
    width: u32,
}

impl CcittPacked {
    fn new(width: u32, height: u32) -> Self {
        Self {
            bytes: Vec::with_capacity(size(width, height)),
            width,
        }
    }
}

impl hayro_ccitt::Decoder for CcittPacked {
    fn push_row(&mut self, changes: &[u32]) {
        pack_transitions(&mut self.bytes, changes, self.width);
    }
}

/// Converts a `hayro_jbig2::PageBitmap` (black = 1 in MSB-first `u32` words)
/// into PDF JBIG2 packed bytes (white = 1, zero-padded to byte boundary).
fn jbig2_bitmap_to_pdf_bytes(bitmap: &hayro_jbig2::PageBitmap) -> Vec<u8> {
    let width = bitmap.width();
    let height = bitmap.height();
    let row_bytes = width.div_ceil(8) as usize;
    let rem = width % 8;
    let tail_mask = if rem == 0 {
        0xffu8
    } else {
        0xffu8 << (8 - rem)
    };
    let mut out = Vec::with_capacity(row_bytes * height as usize);
    for row in bitmap.rows() {
        let start = out.len();
        for &word in row {
            let remaining = (start + row_bytes).saturating_sub(out.len());
            if remaining == 0 {
                break;
            }
            let bytes = (!word).to_be_bytes();
            let take = remaining.min(4);
            out.extend_from_slice(&bytes[..take]);
        }
        if rem != 0
            && let Some(last) = out.last_mut()
        {
            *last &= tail_mask;
        }
    }
    out
}

fn segment(page: &mut Vec<u8>, number: u32, kind: u8, body: &[u8]) {
    page.extend(number.to_be_bytes());
    page.extend([kind, 0, 1]);
    page.extend(
        u32::try_from(body.len())
            .expect("segment length")
            .to_be_bytes(),
    );
    page.extend(body);
}

// Embedded T.88 page with immediate MMR generic regions combined by OR.
fn page(width: u32, height: u32, offsets: &[(u32, u32)]) -> Vec<u8> {
    let mut data = Vec::new();
    let mut info = Vec::from(width.to_be_bytes());
    info.extend(height.to_be_bytes());
    info.extend([0; 11]);
    segment(&mut data, 0, 48, &info);
    let mut number = 1;
    for &(x, y) in offsets {
        let mut region: Vec<_> = [WIDTH, HEIGHT, x, y]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect();
        region.extend([0, 1]);
        region.extend(G4);
        segment(&mut data, number, 38, &region);
        number += 1;
    }
    segment(&mut data, number, 49, &[]);
    data
}

pub(super) fn run(h: &mut Option<Harness>) {
    let len = size(WIDTH, HEIGHT);
    for (name, data, encoding, g4) in [
        ("ccitt/g3-2701x210", G3, EncodingMode::Group3_1D, false),
        ("ccitt/g4-2701x210", G4, EncodingMode::Group4, true),
    ] {
        let params = pdfc_ccitt::Params {
            columns: WIDTH,
            rows: HEIGHT,
            k: if g4 { -1 } else { 0 },
            end_of_line: !g4,
            end_of_block: g4,
            black_is_1: true,
            ..Default::default()
        };
        let settings = CcittSettings {
            columns: WIDTH,
            rows: HEIGHT,
            encoding,
            end_of_line: !g4,
            end_of_block: g4,
            rows_are_byte_aligned: false,
            strict: false,
            cancel: None,
        };
        let ours = || pdfc_ccitt::decode(black_box(data), WIDTH, HEIGHT, params, len).expect("fax");
        let fax_ref = || {
            let mut out = Vec::with_capacity(len);
            if g4 {
                fax::decoder::decode_g4(
                    black_box(data).iter().copied(),
                    WIDTH,
                    Some(HEIGHT),
                    |changes| pack_transitions(&mut out, changes, WIDTH),
                )
                .expect("fax g4");
            } else {
                let reader = black_box(data)
                    .iter()
                    .copied()
                    .map(Ok::<u8, std::convert::Infallible>);
                let mut decoder = fax::decoder::Group3Decoder::new(reader).expect("fax g3 init");
                for _ in 0..HEIGHT {
                    let status = decoder.advance().expect("fax g3 row");
                    pack_transitions(&mut out, decoder.transitions(), WIDTH);
                    if status == fax::decoder::DecodeStatus::End {
                        break;
                    }
                }
            }
            out
        };
        let hayro_ctx = || {
            let mut output = CcittPacked::new(WIDTH, HEIGHT);
            hayro_ccitt::decode(black_box(data), &mut output, &settings).expect("hayro-ccitt");
            output.bytes
        };
        let expected = ours();
        assert!(expected == fax_ref(), "{name} fax packed rows differ");
        assert!(
            expected == hayro_ctx(),
            "{name} hayro-ccitt packed rows differ"
        );
        if let Some(h) = h {
            h.group(name)
                .ours("pdfc-ccitt", ours)
                .reference("fax", fax_ref)
                .context("hayro-ccitt", hayro_ctx);
        }
    }

    let jbig2_settings = hayro_jbig2::DecodeSettings::default();
    for (name, offsets) in [
        ("jbig2/mmr-single", &[(0, 0)][..]),
        ("jbig2/mmr-overlap", &[(0, 0), (13, 175), (5, 350)][..]),
    ] {
        let width = WIDTH + offsets.iter().map(|p| p.0).max().expect("region");
        let height = HEIGHT + offsets.iter().map(|p| p.1).max().expect("region");
        let data = page(width, height, offsets);
        let budget = size(width, height) + len * offsets.len();
        let ours = || {
            pdfc_jbig2::decode(black_box(data.as_slice()), &[], width, height, budget)
                .expect("JBIG2")
                .samples
        };
        let reference = || {
            let page =
                hayro_jbig2::Page::new_embedded(black_box(data.as_slice()), None, &jbig2_settings)
                    .expect("embedded page");
            let bitmap = page.decode().expect("reference JBIG2");
            jbig2_bitmap_to_pdf_bytes(&bitmap)
        };
        assert!(ours() == reference(), "{name} packed rows differ");
        if let Some(h) = h {
            h.group(name)
                .ours("pdfc-jbig2", ours)
                .reference("hayro-jbig2", reference);
        }
    }

    // CCITT uncompressed mode and damaged-row recovery (decode_with_recovery) have no
    // equivalent in fax / hayro-ccitt, so they are skipped here.
    for (name, data, width, height, budget) in [
        (
            "jbig2/arith-generic",
            JBIG2_ARITH_GENERIC,
            256u32,
            128u32,
            8 << 20,
        ),
        (
            "jbig2/symbol-text",
            JBIG2_SYMBOL_TEXT,
            256u32,
            256u32,
            8 << 20,
        ),
    ] {
        let ours = || {
            pdfc_jbig2::decode(black_box(data), &[], width, height, budget)
                .expect("JBIG2")
                .samples
        };
        let reference = || {
            let page = hayro_jbig2::Page::new_embedded(black_box(data), None, &jbig2_settings)
                .expect("embedded page");
            let bitmap = page.decode().expect("reference JBIG2");
            jbig2_bitmap_to_pdf_bytes(&bitmap)
        };
        assert!(ours() == reference(), "{name} packed rows differ");
        if let Some(h) = h {
            h.group(name)
                .ours("pdfc-jbig2", ours)
                .reference("hayro-jbig2", reference);
        }
    }
}
