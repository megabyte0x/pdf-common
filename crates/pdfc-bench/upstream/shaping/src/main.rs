//! Replays two upstream benchmarks through pdfc-font, so their numbers can
//! be set next to the reference's own:
//!
//! - `shape FONT TEXT...`: HarfBuzz 15.2.0 `perf/benchmark-shape.cc`
//!   (`BM_Shape`): every line of TEXT is shaped on its own, script and
//!   direction guessed from the text. pdfc-font picks its layout mode from
//!   the first strong character of the line (Arabic and Hebrew right to
//!   left, Devanagari, otherwise the default mode). HarfBuzz is called on
//!   the same lines through its C API in the same process, alternating
//!   with pdfc-font round by round, and every line's glyphs, clusters,
//!   advances and offsets are compared first.
//! - `ftbench FONT`: FreeType 2.15.0 `ftbench -p -b eg`: "get glyph
//!   indices" (every character the cmap maps, at most one per glyph, in
//!   code order) and "open a new face" (parse the preloaded file).
#![allow(unsafe_code, clippy::print_stdout, clippy::cast_precision_loss)]

use std::ffi::{c_char, c_int, c_uint, c_void};
use std::hint::black_box;
use std::time::{Duration, Instant};

use pdfc_font::{ComplexScript, Font, GlyphId, Limits};

mod hb {
    use super::{c_char, c_int, c_uint, c_void};

    #[repr(C)]
    pub(crate) struct Opaque(c_void);

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(crate) struct GlyphInfo {
        pub(crate) glyph_id: u32,
        _mask: u32,
        pub(crate) cluster: u32,
        _var1: u32,
        _var2: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(crate) struct GlyphPosition {
        pub(crate) x_advance: i32,
        pub(crate) y_advance: i32,
        pub(crate) x_offset: i32,
        pub(crate) y_offset: i32,
        _var: u32,
    }

    unsafe extern "C" {
        pub(crate) fn hb_blob_create(
            data: *const c_char,
            length: c_uint,
            mode: c_int,
            user_data: *mut c_void,
            destroy: *const c_void,
        ) -> *mut Opaque;
        pub(crate) fn hb_blob_destroy(blob: *mut Opaque);
        pub(crate) fn hb_face_create(blob: *mut Opaque, index: c_uint) -> *mut Opaque;
        pub(crate) fn hb_face_destroy(face: *mut Opaque);
        pub(crate) fn hb_font_create(face: *mut Opaque) -> *mut Opaque;
        pub(crate) fn hb_font_destroy(font: *mut Opaque);
        pub(crate) fn hb_buffer_create() -> *mut Opaque;
        pub(crate) fn hb_buffer_destroy(buffer: *mut Opaque);
        pub(crate) fn hb_buffer_clear_contents(buffer: *mut Opaque);
        pub(crate) fn hb_buffer_add_utf8(
            buffer: *mut Opaque,
            text: *const c_char,
            text_length: c_int,
            item_offset: c_uint,
            item_length: c_int,
        );
        pub(crate) fn hb_buffer_guess_segment_properties(buffer: *mut Opaque);
        pub(crate) fn hb_buffer_get_glyph_infos(
            buffer: *mut Opaque,
            length: *mut c_uint,
        ) -> *const GlyphInfo;
        pub(crate) fn hb_buffer_get_glyph_positions(
            buffer: *mut Opaque,
            length: *mut c_uint,
        ) -> *const GlyphPosition;
        pub(crate) fn hb_shape(
            font: *mut Opaque,
            buffer: *mut Opaque,
            features: *const c_void,
            num_features: c_uint,
        );
    }
}

/// A HarfBuzz font and buffer over bytes that outlive it.
struct Harfbuzz {
    face: *mut hb::Opaque,
    font: *mut hb::Opaque,
    buffer: *mut hb::Opaque,
}

impl Harfbuzz {
    fn new(data: &[u8]) -> Self {
        let len = c_uint::try_from(data.len()).expect("font size");
        // SAFETY: `data` outlives this value (both live in `main`'s frames
        // until the end of the benchmark) and HarfBuzz only reads it
        // (HB_MEMORY_MODE_READONLY = 1). Every pointer is checked.
        unsafe {
            let blob = hb::hb_blob_create(
                data.as_ptr().cast(),
                len,
                1,
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            assert!(!blob.is_null());
            let face = hb::hb_face_create(blob, 0);
            hb::hb_blob_destroy(blob);
            let font = hb::hb_font_create(face);
            let buffer = hb::hb_buffer_create();
            assert!(!face.is_null() && !font.is_null() && !buffer.is_null());
            Self { face, font, buffer }
        }
    }

    /// Shapes `text` line by line as `BM_Shape` does: the rest of the text
    /// is passed as post-context. Calls `each` with every line's output.
    fn shape(&self, text: &str, mut each: impl FnMut(&[hb::GlyphInfo], &[hb::GlyphPosition])) {
        let mut rest = text;
        while !rest.is_empty() {
            let line_len = rest.find('\n').unwrap_or(rest.len());
            // SAFETY: the buffer and font are valid; the text pointer and
            // lengths describe `rest`; the returned arrays stay valid until
            // the buffer is next modified, after `each` returns.
            unsafe {
                hb::hb_buffer_clear_contents(self.buffer);
                hb::hb_buffer_add_utf8(
                    self.buffer,
                    rest.as_ptr().cast(),
                    c_int::try_from(rest.len()).expect("text size"),
                    0,
                    c_int::try_from(line_len).expect("line size"),
                );
                hb::hb_buffer_guess_segment_properties(self.buffer);
                hb::hb_shape(self.font, self.buffer, std::ptr::null(), 0);
                let mut n: c_uint = 0;
                let infos = hb::hb_buffer_get_glyph_infos(self.buffer, &raw mut n);
                let mut m: c_uint = 0;
                let positions = hb::hb_buffer_get_glyph_positions(self.buffer, &raw mut m);
                let (infos, positions) = if n == 0 {
                    (&[][..], &[][..])
                } else {
                    (
                        std::slice::from_raw_parts(infos, n as usize),
                        std::slice::from_raw_parts(positions, m as usize),
                    )
                };
                each(infos, positions);
            }
            rest = rest.get(line_len + 1..).unwrap_or("");
        }
    }
}

impl Drop for Harfbuzz {
    fn drop(&mut self) {
        // SAFETY: created in `new`, destroyed once here.
        unsafe {
            hb::hb_buffer_destroy(self.buffer);
            hb::hb_font_destroy(self.font);
            hb::hb_face_destroy(self.face);
        }
    }
}

/// The pdfc-font layout mode for a line, from its first strong character.
fn mode(line: &str) -> Option<ComplexScript> {
    for c in line.chars() {
        match u32::from(c) {
            0x0590..=0x05FF | 0xFB1D..=0xFB4F => return Some(ComplexScript::Hebrew),
            0x0600..=0x06FF
            | 0x0750..=0x077F
            | 0x08A0..=0x08FF
            | 0xFB50..=0xFDFF
            | 0xFE70..=0xFEFF => return Some(ComplexScript::Arabic),
            0x0900..=0x097F => return Some(ComplexScript::Devanagari),
            _ if c.is_alphabetic() => return None,
            _ => {}
        }
    }
    None
}

/// Lays out every line of `text` with pdfc-font, calling `each` with the
/// glyphs of each line (None when the layout failed).
fn shape_ours(
    font: &Font<'_>,
    text: &str,
    mut each: impl FnMut(Option<&[pdfc_font::PositionedGlyph]>),
) {
    for line in text.split('\n') {
        let run = match mode(line) {
            Some(script) => font.layout_complex(line, script, &[]),
            None => font.layout(line, &[]),
        };
        each(run.as_ref().ok().map(|r| r.glyphs.as_slice()));
    }
}

/// Compares one line: HarfBuzz output is in visual order, pdfc-font's in
/// logical order (reversed for right-to-left lines).
fn same(
    ours: &[pdfc_font::PositionedGlyph],
    infos: &[hb::GlyphInfo],
    pos: &[hb::GlyphPosition],
) -> bool {
    if ours.len() != infos.len() {
        return false;
    }
    let rtl = infos.len() > 1 && infos[0].cluster > infos[infos.len() - 1].cluster;
    (0..ours.len()).all(|i| {
        let g = &ours[if rtl { ours.len() - 1 - i } else { i }];
        u32::from(g.glyph.0) == infos[i].glyph_id
            && g.cluster == infos[i].cluster
            && (g.x_advance, g.y_advance, g.x_offset, g.y_offset)
                == (
                    pos[i].x_advance,
                    pos[i].y_advance,
                    pos[i].x_offset,
                    pos[i].y_offset,
                )
    })
}

fn sorted_ms(mut v: Vec<Duration>) -> Vec<f64> {
    v.sort();
    v.into_iter().map(|d| d.as_secs_f64() * 1e3).collect()
}

fn bench_shape(font_path: &str, text_path: &str, rounds: usize) {
    let data = std::fs::read(font_path).expect("read font");
    let text = std::fs::read_to_string(text_path).expect("read text");
    let font = Font::parse(&data, Limits::default()).expect("parse font");
    let hb = Harfbuzz::new(&data);

    // Parity, line by line.
    let mut ours_lines: Vec<Option<Vec<pdfc_font::PositionedGlyph>>> = Vec::new();
    shape_ours(&font, &text, |g| ours_lines.push(g.map(<[_]>::to_vec)));
    let failed = ours_lines.iter().filter(|l| l.is_none()).count();
    let (mut lines, mut equal, mut k) = (0usize, 0usize, 0usize);
    hb.shape(&text, |infos, pos| {
        lines += 1;
        if let Some(Some(o)) = ours_lines.get(k)
            && same(o, infos, pos)
        {
            equal += 1;
        }
        k += 1;
    });
    let name = |p: &str| p.rsplit('/').next().unwrap_or(p).to_string();
    if failed > 0 {
        println!(
            "BM_Shape/{}/{}  lines {lines} identical {equal}  pdfc-font failed on {failed} lines: not timed",
            name(font_path),
            name(text_path)
        );
        return;
    }

    // Interleaved timing: one whole-text pass of each per round.
    let (mut t_ours, mut t_hb) = (Vec::new(), Vec::new());
    for _ in 0..3 {
        shape_ours(&font, black_box(&text), |g| {
            black_box(g.map(<[_]>::len));
        });
        hb.shape(black_box(&text), |i, _| {
            black_box(i.len());
        });
    }
    for round in 0..rounds {
        let mut run_ours = || {
            let t = Instant::now();
            shape_ours(&font, black_box(&text), |g| {
                black_box(g.map(<[_]>::len));
            });
            t_ours.push(t.elapsed());
        };
        let mut run_hb = || {
            let t = Instant::now();
            hb.shape(black_box(&text), |i, _| {
                black_box(i.len());
            });
            t_hb.push(t.elapsed());
        };
        if round % 2 == 0 {
            run_ours();
            run_hb();
        } else {
            run_hb();
            run_ours();
        }
    }
    let (o, h) = (sorted_ms(t_ours), sorted_ms(t_hb));
    println!(
        "BM_Shape/{}/{}  lines {lines} identical {equal}  pdfc-font min {:.3} med {:.3} ms  harfbuzz min {:.3} med {:.3} ms  speedup min {:.2}x med {:.2}x",
        name(font_path),
        name(text_path),
        o[0],
        o[o.len() / 2],
        h[0],
        h[h.len() / 2],
        h[0] / o[0],
        h[h.len() / 2] / o[o.len() / 2]
    );
}

fn bench_ftbench(font_path: &str, seconds: f64) {
    let data = std::fs::read(font_path).expect("read font");
    let font = Font::parse(&data, Limits::default()).expect("parse font");
    // ftbench's charset: the cmap's characters in code order, at most one
    // per glyph.
    let mut codes = Vec::new();
    font.for_each_char(|c, _| {
        if codes.len() < usize::from(font.num_glyphs()) {
            codes.push(c);
        }
    });
    let budget = Duration::from_secs_f64(seconds);

    let start = Instant::now();
    let (mut done, mut found) = (0u64, 0u64);
    while start.elapsed() < budget {
        for &c in &codes {
            if black_box(&font)
                .glyph_for_char(black_box(c))
                .is_some_and(|g| g != GlyphId(0))
            {
                found += 1;
            }
        }
        done += 1;
    }
    let per = start.elapsed().as_secs_f64() * 1e6 / found.max(1) as f64;
    println!(
        "{}  Get_Char_Index {per:.4} us/op  {found} done ({} chars x {done} passes)",
        font_path.rsplit('/').next().unwrap_or(font_path),
        codes.len()
    );

    let start = Instant::now();
    let mut faces = 0u64;
    while start.elapsed() < budget {
        let face = Font::parse(black_box(&data), Limits::default()).expect("parse font");
        black_box(face.num_glyphs());
        faces += 1;
    }
    let per = start.elapsed().as_secs_f64() * 1e6 / faces as f64;
    println!(
        "{}  New_Face {per:.3} us/op  {faces} done",
        font_path.rsplit('/').next().unwrap_or(font_path)
    );
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("shape") => {
            let rounds = std::env::var("ROUNDS")
                .ok()
                .and_then(|r| r.parse().ok())
                .unwrap_or(20);
            for pair in args[1..].chunks(2) {
                if let [font, text] = pair {
                    bench_shape(font, text, rounds);
                }
            }
        }
        Some("ftbench") => {
            let seconds = std::env::var("SECONDS_PER_TEST")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(2.0);
            for font in &args[1..] {
                bench_ftbench(font, seconds);
            }
        }
        _ => {
            eprintln!("usage: pdfc-upstream-shaping shape FONT TEXT [FONT TEXT...]");
            eprintln!("       pdfc-upstream-shaping ftbench FONT...");
            std::process::exit(2);
        }
    }
}
