//! Shared helpers: a builder for small synthetic `.traineddata` files, so
//! the whole pipeline can be exercised without a real model, and a locator
//! for a real model when one is installed.
#![allow(dead_code, unreachable_pub, clippy::missing_panics_doc)]

use std::path::PathBuf;

/// Deterministic pseudo-random numbers.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub fn byte(&mut self) -> u8 {
        (self.next() >> 32) as u8
    }

    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
}

fn string(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u32).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

fn i32s(out: &mut Vec<u8>, values: &[i32]) {
    for v in values {
        out.extend_from_slice(&v.to_le_bytes());
    }
}

/// A layer header: type by name, no training state, no flags.
fn header(out: &mut Vec<u8>, kind: &str, inputs: i32, outputs: i32) {
    out.push(0);
    string(out, kind);
    out.extend_from_slice(&[0, 0]);
    i32s(out, &[0, inputs, outputs, 0]);
    string(out, kind);
}

/// An 8-bit weight matrix of `rows` by `cols + 1` (bias last).
fn matrix(out: &mut Vec<u8>, rows: usize, cols: usize, rng: &mut Rng) {
    out.push(1 | 128);
    out.extend_from_slice(&(rows as u32).to_le_bytes());
    out.extend_from_slice(&((cols + 1) as u32).to_le_bytes());
    out.push(0);
    for _ in 0..rows * (cols + 1) {
        out.push((rng.below(255) as i32 - 127) as i8 as u8);
    }
    out.extend_from_slice(&(rows as u32).to_le_bytes());
    for _ in 0..rows {
        out.extend_from_slice(&0.02f64.to_le_bytes());
    }
}

/// Characters of the synthetic model; "NULL" stands for the space.
pub const CHARSET: [&str; 4] = ["NULL", "a", "b", "c"];
/// Input height of the synthetic network.
pub const INPUT_HEIGHT: i32 = 8;

/// The LSTM component: `[1,8,0,1 Mp1,8 Lfx6 Lrx6 O1c5]` with random
/// weights, followed by the trailer.
fn network(seed: u64) -> Vec<u8> {
    let mut rng = Rng::new(seed);
    let classes = CHARSET.len() as i32 + 1;
    let cells = 6;
    let mut out = Vec::new();
    header(&mut out, "Series", INPUT_HEIGHT, classes);
    out.extend_from_slice(&5u32.to_le_bytes());
    header(&mut out, "Input", INPUT_HEIGHT, 1);
    i32s(&mut out, &[1, INPUT_HEIGHT, 0, 1, 0]);
    header(&mut out, "Maxpool", 1, 1);
    i32s(&mut out, &[1, INPUT_HEIGHT]);
    lstm(&mut out, 1, cells, &mut rng);
    header(&mut out, "RTLReversed", cells, cells);
    out.extend_from_slice(&1u32.to_le_bytes());
    lstm(&mut out, cells, cells, &mut rng);
    header(&mut out, "Softmax", cells, classes);
    matrix(&mut out, classes as usize, cells as usize, &mut rng);
    // Trailer: spec, flags, iterations, null output, three floats.
    string(&mut out, "[1,8,0,1Mp1,8Lfx6Lrx6O1c5]");
    i32s(&mut out, &[1, 0, 0, CHARSET.len() as i32]);
    for _ in 0..3 {
        out.extend_from_slice(&0f32.to_le_bytes());
    }
    out
}

fn lstm(out: &mut Vec<u8>, inputs: i32, cells: i32, rng: &mut Rng) {
    header(out, "LSTM", inputs, cells);
    i32s(out, &[inputs + cells]);
    for _ in 0..4 {
        matrix(out, cells as usize, (inputs + cells) as usize, rng);
    }
}

/// A complete synthetic `.traineddata` file.
pub fn synthetic_model(seed: u64) -> Vec<u8> {
    let mut charset = format!("{}\n", CHARSET.len());
    for c in CHARSET {
        charset.push_str(c);
        charset.push_str(" 0 0,255,0,255,0,0,0,0,0,0 Latin 0 0 0 0\n");
    }
    let components: [(usize, Vec<u8>); 3] = [
        (17, network(seed)),
        (21, charset.into_bytes()),
        (23, b"synthetic".to_vec()),
    ];
    let count = 24usize;
    let mut offsets = vec![-1i64; count];
    let mut body = Vec::new();
    let header_len = 4 + 8 * count;
    for (index, bytes) in &components {
        offsets[*index] = (header_len + body.len()) as i64;
        body.extend_from_slice(bytes);
    }
    let mut out = (count as i32).to_le_bytes().to_vec();
    for offset in offsets {
        out.extend_from_slice(&offset.to_le_bytes());
    }
    out.extend_from_slice(&body);
    out
}

/// A page with dark bars of varying width on light paper, like words on
/// lines, plus `noise` amplitude of pseudo-random variation.
pub fn bars_page(width: u32, height: u32, noise: u8, seed: u64) -> Vec<u8> {
    let mut rng = Rng::new(seed);
    let mut pixels = vec![235u8; width as usize * height as usize];
    let line_pitch = 30u32;
    for top in (20..height.saturating_sub(30)).step_by(line_pitch as usize) {
        let mut x = 20u32;
        while x + 40 < width {
            let glyph_width = 4 + rng.below(9) as u32;
            let glyph_height = 10 + rng.below(8) as u32;
            for y in top + 18 - glyph_height..top + 18 {
                for dx in 0..glyph_width {
                    pixels[(y * width + x + dx) as usize] = 30;
                }
            }
            x += glyph_width + if rng.below(5) == 0 { 14 } else { 3 };
        }
    }
    if noise > 0 {
        for p in &mut pixels {
            let delta = (rng.below(u64::from(noise) * 2 + 1) as i32) - i32::from(noise);
            *p = (i32::from(*p) + delta).clamp(0, 255) as u8;
        }
    }
    pixels
}

/// A real model, if one is installed: `PDFC_OCR_MODEL`, else
/// `eng.traineddata` under `TESSDATA_PREFIX` or the usual system paths.
pub fn real_model_path() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("PDFC_OCR_MODEL") {
        return Some(PathBuf::from(path)).filter(|p| p.is_file());
    }
    let mut candidates = Vec::new();
    if let Ok(prefix) = std::env::var("TESSDATA_PREFIX") {
        candidates.push(PathBuf::from(prefix).join("eng.traineddata"));
    }
    for version in ["5", "4.00"] {
        candidates.push(PathBuf::from(format!(
            "/usr/share/tesseract-ocr/{version}/tessdata/eng.traineddata"
        )));
    }
    candidates.push(PathBuf::from("/usr/share/tessdata/eng.traineddata"));
    candidates.into_iter().find(|p| p.is_file())
}

/// Characters of the deterministic asymmetric bar-glyph test model.
pub const BAR_CHARSET: [&str; 7] = ["NULL", "a", "b", "c", "d", "k", "n"];
/// Input height of the deterministic bar-glyph test model.
pub const BAR_INPUT_HEIGHT: i32 = 16;

/// 3-bit vertical barcode for each letter in [`BAR_CHARSET`][1..].
/// Pairs `(a, d)`, `(c, k)`, `(b, n)` each differ by exactly one bit so an
/// ambiguous intermediate gray level produces controlled close logits.
fn bar_bits(ch: char) -> Option<[bool; 3]> {
    match ch {
        'a' => Some([true, false, false]),
        'b' => Some([false, true, false]),
        'c' => Some([false, false, true]),
        'd' => Some([true, true, false]),
        'k' => Some([true, false, true]),
        'n' => Some([false, true, true]),
        _ => None,
    }
}

fn float_matrix(out: &mut Vec<u8>, rows: usize, cols: usize, values: &[f64]) {
    assert_eq!(values.len(), rows * (cols + 1));
    out.push(128); // MODE_CURRENT, float64
    out.extend_from_slice(&(rows as u32).to_le_bytes());
    out.extend_from_slice(&((cols + 1) as u32).to_le_bytes());
    out.extend_from_slice(&0.0f64.to_le_bytes());
    for &v in values {
        out.extend_from_slice(&v.to_le_bytes());
    }
}

/// A deterministic `.traineddata` model (`[1,16,0,1 Rc1,16 Ct5,1,80 O1c8]`)
/// whose asymmetric vertical-barcode classifier recognises upright bar glyphs
/// cleanly, suppresses 180°-inverted glyphs, and yields controllable ambiguous
/// logits when a glyph bit is rendered at mid-gray.
pub fn bar_glyph_model() -> Vec<u8> {
    let classes = BAR_CHARSET.len() + 1; // 7 chars + null
    let h = BAR_INPUT_HEIGHT as usize;
    let features = h * 5; // Convolve(half_x = 2, half_y = 0) over Reconfig(1, 16)
    let mut weights = vec![0.0f64; classes * (features + 1)];

    // Class 0: space (" ") fires when all 5 columns across rows 3..=12 are white (+1).
    let space_row = &mut weights[0..=features];
    for col in 0..5 {
        for r in 3..=12 {
            space_row[col * h + r] = 0.4;
        }
    }
    space_row[features] = -10.0;

    // Classes 1..=6: letters scored on the centre column (col = 2) with
    // asymmetric upright markers (top row 3 black, bottom row 12 white).
    let letters = ['a', 'b', 'c', 'd', 'k', 'n'];
    let center = 2 * h;
    for (idx, &ch) in letters.iter().enumerate() {
        let bits = bar_bits(ch).expect("known letter");
        let row = &mut weights[(idx + 1) * (features + 1)..(idx + 2) * (features + 1)];
        row[center + 3] = -3.0; // upright top ink (-1 -> +3)
        row[center + 12] = 3.0; // upright bottom white (+1 -> +3)
        for (bit_idx, &is_ink) in bits.iter().enumerate() {
            let w = if is_ink { -1.5 } else { 1.5 };
            let r0 = 5 + bit_idx * 2;
            row[center + r0] = w;
            row[center + r0 + 1] = w;
        }
        row[features] = -3.0;
    }

    // Class 7: CTC null blank with constant bias.
    weights[7 * (features + 1) + features] = 7.5;

    let mut net = Vec::new();
    header(&mut net, "Series", BAR_INPUT_HEIGHT, classes as i32);
    net.extend_from_slice(&4u32.to_le_bytes());
    header(&mut net, "Input", BAR_INPUT_HEIGHT, 1);
    i32s(&mut net, &[1, BAR_INPUT_HEIGHT, 0, 1, 0]);
    header(&mut net, "Reconfig", 1, BAR_INPUT_HEIGHT);
    i32s(&mut net, &[1, BAR_INPUT_HEIGHT]);
    header(&mut net, "Convolve", BAR_INPUT_HEIGHT, features as i32);
    i32s(&mut net, &[2, 0]);
    header(&mut net, "Softmax", features as i32, classes as i32);
    float_matrix(&mut net, classes, features, &weights);
    // Trailer: spec, flags, iterations, null output, three floats.
    string(&mut net, "[1,16,0,1Rc1,16Ct5,1,80O1c8]");
    i32s(&mut net, &[1, 0, 0, BAR_CHARSET.len() as i32]);
    for _ in 0..3 {
        net.extend_from_slice(&0f32.to_le_bytes());
    }

    let mut charset = format!("{}\n", BAR_CHARSET.len());
    for c in BAR_CHARSET {
        charset.push_str(c);
        charset.push_str(" 0 0,255,0,255,0,0,0,0,0,0 Latin 0 0 0 0\n");
    }
    let components: [(usize, Vec<u8>); 3] = [
        (17, net),
        (21, charset.into_bytes()),
        (23, b"bar-glyph".to_vec()),
    ];
    let count = 24usize;
    let mut offsets = vec![-1i64; count];
    let mut body = Vec::new();
    let header_len = 4 + 8 * count;
    for (index, bytes) in &components {
        offsets[*index] = (header_len + body.len()) as i64;
        body.extend_from_slice(bytes);
    }
    let mut out = (count as i32).to_le_bytes().to_vec();
    for offset in offsets {
        out.extend_from_slice(&offset.to_le_bytes());
    }
    out.extend_from_slice(&body);
    out
}

/// Rendered synthetic bar-glyph page: dimensions, grayscale pixels, and expected word boxes.
pub type RenderedBarPage = (u32, u32, Vec<u8>, Vec<(String, [u32; 4])>);

/// Renders lines of bar-glyph text onto a light page and returns `(width, height, pixels, word_boxes)`.
///
/// Lowercase `'a'`, `'b'`, `'c'`, `'d'`, `'k'`, `'n'` render crisp glyphs.
/// Uppercase `'A'` renders `'a'` with an ambiguous bit slightly biased toward `'d'`;
/// `'C'` renders `'c'` slightly biased toward `'k'`;
/// `'B'` renders `'b'` slightly biased toward `'n'`.
pub fn render_bar_page(lines: &[&str]) -> RenderedBarPage {
    const PAPER: u8 = 235;
    const INK: u8 = 25;
    const AMBIG_GRAY: u8 = 124; // slightly darker than midpoint (130), tipping raw logits to 1-bit
    const GLYPH_W: u32 = 5;
    const GLYPH_H: u32 = 20;
    const LETTER_GAP: u32 = 5;
    const WORD_GAP: u32 = 24;
    const LINE_PITCH: u32 = 38;
    const MARGIN_X: u32 = 28;
    const MARGIN_Y: u32 = 28;

    let max_line_w = lines
        .iter()
        .map(|line| {
            let mut w = 0u32;
            for (i, ch) in line.chars().enumerate() {
                if ch == ' ' {
                    w += WORD_GAP;
                } else {
                    if i > 0 && line.as_bytes()[i - 1] != b' ' {
                        w += LETTER_GAP;
                    }
                    w += GLYPH_W;
                }
            }
            w
        })
        .max()
        .unwrap_or(0);
    let width = (max_line_w + 2 * MARGIN_X).max(160);
    let height = (lines.len() as u32 * LINE_PITCH + 2 * MARGIN_Y).max(100);
    let mut pixels = vec![PAPER; width as usize * height as usize];
    let mut boxes = Vec::new();

    for (line_idx, line) in lines.iter().enumerate() {
        let top = MARGIN_Y + line_idx as u32 * LINE_PITCH;
        let mut x = MARGIN_X;
        let mut word_start: Option<u32> = None;
        let mut word_end = 0u32;
        let mut word_text = String::new();
        for ch in line.chars() {
            if ch == ' ' {
                if let Some(ws) = word_start.take() {
                    boxes.push((
                        std::mem::take(&mut word_text),
                        [ws, top, word_end, top + GLYPH_H],
                    ));
                }
                x += WORD_GAP;
                continue;
            }
            if word_start.is_some() {
                x += LETTER_GAP;
            } else {
                word_start = Some(x);
            }
            let (base_ch, ambig_bit) = match ch {
                'A' => ('a', Some(1usize)),
                'C' => ('c', Some(0usize)),
                'B' => ('b', Some(2usize)),
                other => (other, None),
            };
            let bits = bar_bits(base_ch).expect("supported bar glyph");
            // Left full-height stem (2 px wide) keeps component height exact.
            for dy in 0..GLYPH_H {
                for dx in 0..2 {
                    pixels[((top + dy) * width + x + dx) as usize] = INK;
                }
            }
            // Right barcode body (10 px wide).
            for dy in 0..4 {
                for dx in 2..GLYPH_W {
                    pixels[((top + dy) * width + x + dx) as usize] = INK;
                }
            }
            for (bit_idx, &is_ink) in bits.iter().enumerate() {
                let gray = if ambig_bit == Some(bit_idx) {
                    AMBIG_GRAY
                } else if is_ink {
                    INK
                } else {
                    PAPER
                };
                if gray != PAPER {
                    let y0 = 4 + bit_idx as u32 * 4;
                    for dy in y0..y0 + 4 {
                        for dx in 2..GLYPH_W {
                            pixels[((top + dy) * width + x + dx) as usize] = gray;
                        }
                    }
                }
            }
            word_text.push(base_ch);
            x += GLYPH_W;
            word_end = x;
        }
        if let Some(ws) = word_start {
            boxes.push((word_text, [ws, top, word_end, top + GLYPH_H]));
        }
    }
    (width, height, pixels, boxes)
}

/// Word error rate: Levenshtein edit distance on whitespace-separated words
/// divided by the number of reference words.
pub fn word_error_rate(reference: &str, hypothesis: &str) -> f64 {
    let ref_words: Vec<&str> = reference.split_whitespace().collect();
    let hyp_words: Vec<&str> = hypothesis.split_whitespace().collect();
    if ref_words.is_empty() {
        return if hyp_words.is_empty() { 0.0 } else { 1.0 };
    }
    let cols = hyp_words.len() + 1;
    let mut prev: Vec<usize> = (0..cols).collect();
    let mut curr = vec![0usize; cols];
    for (i, rw) in ref_words.iter().enumerate() {
        curr[0] = i + 1;
        for (j, hw) in hyp_words.iter().enumerate() {
            let cost = usize::from(rw != hw);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[hyp_words.len()] as f64 / ref_words.len() as f64
}
