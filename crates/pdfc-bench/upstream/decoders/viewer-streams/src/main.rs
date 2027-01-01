//! `decode_image` of pdfc-jpx and pdfc-jbig2 (what pdfc-view draws with)
//! against hayro's decoders and the C libraries OpenJPEG and jbig2dec, on the
//! test streams that ship with hayro.
//!
//! Every decoder starts from the file's bytes on every call and returns its
//! own output buffer, on one thread. A pair is timed on the streams where
//! both sides give the same picture (JPEG 2000: within two of 255 levels
//! after scaling to eight bits, since the 9/7 wavelet is rounded differently;
//! JBIG2: every pixel).
//!
//! Usage: `viewer-streams jpx|jbig2 <streams dir> [rounds]`
#![allow(clippy::unwrap_used, clippy::expect_used)]
mod embed;

use std::hint::black_box;
use std::path::PathBuf;
use std::time::{Duration, Instant};

unsafe extern "C" {
    fn shim_openjpeg(
        data: *const u8,
        len: usize,
        out: *mut *mut u8,
        w: *mut u32,
        h: *mut u32,
        n: *mut u32,
    ) -> i32;
    fn shim_jbig2dec(
        page: *const u8,
        page_len: usize,
        globals: *const u8,
        globals_len: usize,
        out: *mut *mut u8,
        w: *mut u32,
        h: *mut u32,
        stride: *mut u32,
    ) -> i32;
    fn shim_free(p: *mut u8);
}

/// A buffer from the shim.
struct Owned(*mut u8, usize);
impl Owned {
    fn bytes(&self) -> &[u8] {
        // SAFETY: the shim allocated `self.1` bytes at `self.0`.
        unsafe { std::slice::from_raw_parts(self.0, self.1) }
    }
}
impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the pointer came from the shim's malloc and is freed once.
        unsafe { shim_free(self.0) }
    }
}

fn openjpeg(data: &[u8]) -> Option<(u32, u32, Owned)> {
    let (mut out, mut w, mut h, mut n) = (std::ptr::null_mut(), 0, 0, 0);
    // SAFETY: the input slice is valid for the call; outputs are local.
    let code =
        unsafe { shim_openjpeg(data.as_ptr(), data.len(), &mut out, &mut w, &mut h, &mut n) };
    (code == 0).then(|| (w, h, Owned(out, w as usize * h as usize * n as usize)))
}

fn jbig2dec(page: &[u8], globals: &[u8]) -> Option<(u32, u32, u32, Owned)> {
    let (mut out, mut w, mut h, mut stride) = (std::ptr::null_mut(), 0, 0, 0);
    // SAFETY: as above.
    let code = unsafe {
        shim_jbig2dec(
            page.as_ptr(),
            page.len(),
            globals.as_ptr(),
            globals.len(),
            &mut out,
            &mut w,
            &mut h,
            &mut stride,
        )
    };
    (code == 0).then(|| (w, h, stride, Owned(out, stride as usize * h as usize)))
}

fn hayro_jpx(data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut ctx = hayro_jpeg2000::DecoderContext::default();
    let image =
        hayro_jpeg2000::Image::new(data, &hayro_jpeg2000::DecodeSettings::default()).ok()?;
    let channels = image.color_space().num_channels() as usize + usize::from(image.has_alpha());
    let mut out = vec![0; image.width() as usize * image.height() as usize * channels];
    image.decode(&mut ctx).ok()?.store_u8_into(&mut out).ok()?;
    Some((image.width(), image.height(), out))
}

fn ours_jpx(data: &[u8]) -> Option<pdfc_jpx::Image> {
    pdfc_jpx::decode_image(data, &pdfc_jpx::Options::default()).ok()
}

/// Our samples scaled to eight bits.
fn eight(image: &pdfc_jpx::Image) -> Vec<u8> {
    let n = image.channels.len();
    let max: Vec<u32> = image.channels.iter().map(|c| (1 << c.bits) - 1).collect();
    let scale = |i: usize, v: u32| ((v * 255 + max[i % n] / 2) / max[i % n]) as u8;
    match &image.samples {
        pdfc_jpx::Samples::U8(v) => v
            .iter()
            .enumerate()
            .map(|(i, &v)| scale(i, v.into()))
            .collect(),
        pdfc_jpx::Samples::U16(v) => v
            .iter()
            .enumerate()
            .map(|(i, &v)| scale(i, v.into()))
            .collect(),
    }
}

fn close(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= 2)
}

/// Best average per call over samples of at least 2 ms, the two by turns.
fn race(rounds: usize, mut ours: impl FnMut(), mut theirs: impl FnMut()) -> [f64; 2] {
    let sample = |f: &mut dyn FnMut()| {
        let start = Instant::now();
        let mut runs = 0u32;
        while start.elapsed() < Duration::from_millis(2) {
            f();
            runs += 1;
        }
        start.elapsed().as_secs_f64() / f64::from(runs)
    };
    let mut best = [f64::MAX; 2];
    for _ in 0..rounds {
        best[0] = best[0].min(sample(&mut ours));
        best[1] = best[1].min(sample(&mut theirs));
    }
    best
}

fn summary(what: &str, rows: &[(String, [f64; 2])]) {
    if rows.is_empty() {
        println!("SUMMARY {what}: nothing to time");
        return;
    }
    for (name, [ours, theirs]) in rows {
        println!(
            "{what}\t{name}\t{:.2}\t{:.2}\t{:.3}",
            ours * 1e6,
            theirs * 1e6,
            theirs / ours
        );
    }
    let sum = |i: usize| rows.iter().map(|r| r.1[i]).sum::<f64>();
    let mut ratios: Vec<f64> = rows.iter().map(|r| r.1[1] / r.1[0]).collect();
    ratios.sort_by(f64::total_cmp);
    println!(
        "SUMMARY {what}: {} streams, total {:.0} us vs {:.0} us = {:.2}x, geometric mean {:.2}x, \
         lowest {:.2}x, {} at 1.5x or better, {} slower than the reference",
        rows.len(),
        sum(0) * 1e6,
        sum(1) * 1e6,
        sum(1) / sum(0),
        (ratios.iter().map(|r| r.ln()).sum::<f64>() / ratios.len() as f64).exp(),
        ratios[0],
        ratios.iter().filter(|&&r| r >= 1.5).count(),
        ratios.iter().filter(|&&r| r < 1.0).count(),
    );
}

fn paths(dir: &str, kinds: &[&str]) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("streams directory")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| kinds.contains(&e))
        })
        .collect();
    paths.sort();
    paths
}

fn jpx(dir: &str, rounds: usize) {
    let (mut hayro, mut openjpeg_rows) = (Vec::new(), Vec::new());
    let mut count = [0; 7];
    let files = paths(dir, &["j2k", "jp2", "j2c", "jpc"]);
    for path in &files {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let data = std::fs::read(path).unwrap();
        let ours = ours_jpx(&data);
        let h = hayro_jpx(&data);
        let o = openjpeg(&data);
        let plain = ours.as_ref().map(eight);
        // hayro returns colors for display, so luminance is turned into RGB.
        let shown = ours.clone().map(|mut image| {
            if image.color == pdfc_jpx::ColorSpec::Enumerated(18)
                || (image.color == pdfc_jpx::ColorSpec::Unspecified && image.chroma_subsampled)
            {
                image.ycc_to_rgb();
            }
            eight(&image)
        });
        let with_h = h
            .as_ref()
            .zip(shown.as_ref())
            .is_some_and(|(h, s)| close(&h.2, s))
            || h.as_ref()
                .zip(plain.as_ref())
                .is_some_and(|(h, s)| close(&h.2, s));
        let with_o = o
            .as_ref()
            .zip(plain.as_ref())
            .is_some_and(|(o, p)| close(o.2.bytes(), p));
        let h_o = h
            .as_ref()
            .zip(o.as_ref())
            .is_some_and(|(h, o)| close(&h.2, o.2.bytes()));
        for (slot, yes) in count.iter_mut().zip([
            ours.is_some(),
            h.is_some(),
            o.is_some(),
            with_h,
            with_o,
            ours.is_none() && (h.is_some() || o.is_some()),
            h_o && !with_h && !with_o,
        ]) {
            *slot += usize::from(yes);
        }
        if (h.is_some() || o.is_some()) && !with_h && !with_o {
            println!(
                "# {name}: ours {:?}, hayro {:?}, OpenJPEG {:?}, they agree: {h_o}",
                ours.as_ref()
                    .map(|i| (i.width, i.height, i.channels.len(), i.complete)),
                h.as_ref().map(|i| (i.0, i.1, i.2.len())),
                o.as_ref().map(|i| (i.0, i.1, i.2.1)),
            );
        }
        if with_h {
            hayro.push((
                name.clone(),
                race(
                    rounds,
                    || drop(black_box(ours_jpx(black_box(&data)))),
                    || drop(black_box(hayro_jpx(black_box(&data)))),
                ),
            ));
        }
        if with_o {
            openjpeg_rows.push((
                name,
                race(
                    rounds,
                    || drop(black_box(ours_jpx(black_box(&data)))),
                    || drop(black_box(openjpeg(black_box(&data)))),
                ),
            ));
        }
    }
    println!(
        "{} streams; decoded: ours {}, hayro-jpeg2000 {}, OpenJPEG {}; ours equals hayro {}, \
         equals OpenJPEG {}; refused by ours but not by both others {}; both others agree against ours {}",
        files.len(),
        count[0],
        count[1],
        count[2],
        count[3],
        count[4],
        count[5],
        count[6]
    );
    summary("hayro-jpeg2000", &hayro);
    summary("OpenJPEG", &openjpeg_rows);
}

fn jbig2(dir: &str, rounds: usize) {
    let settings = hayro_jbig2::DecodeSettings::default();
    let hayro_decode = |e: &embed::Embedded| -> Option<hayro_jbig2::PageBitmap> {
        let globals = if e.globals.is_empty() {
            None
        } else {
            Some(hayro_jbig2::Globals::new(black_box(&e.globals), &settings).ok()?)
        };
        hayro_jbig2::Page::new_embedded(black_box(&e.page), globals.as_ref(), &settings)
            .ok()?
            .decode()
            .ok()
    };
    let ours_decode = |e: &embed::Embedded| {
        pdfc_jbig2::decode_image(
            black_box(&e.page),
            black_box(&e.globals),
            e.width,
            e.height,
            pdfc_jbig2::Limits::default(),
        )
        .ok()
    };
    let (mut hayro, mut dec) = (Vec::new(), Vec::new());
    let mut count = [0; 8];
    let files = paths(dir, &["jbig2", "jb2"]);
    for path in &files {
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        let Some(e) = embed::embed(&std::fs::read(path).unwrap()) else {
            count[7] += 1;
            continue;
        };
        let ours = ours_decode(&e);
        let h = hayro_decode(&e).map(|b| embed::pdf_rows(&b));
        let row = e.width.div_ceil(8) as usize;
        let tail = if e.width % 8 == 0 {
            0xff
        } else {
            0xffu8 << (8 - e.width % 8)
        };
        // jbig2dec 0.20 works for minutes on three of the damaged streams.
        let d = (!name.starts_with("malformed_") && name != "lenient_failing_region")
            .then(|| jbig2dec(&e.page, &e.globals))
            .flatten()
            .filter(|d| (d.0, d.1) == (e.width, e.height))
            .map(|d| {
                let mut rows = Vec::with_capacity(row * e.height as usize);
                for line in d.3.bytes().chunks_exact(d.2 as usize) {
                    rows.extend(line[..row].iter().map(|b| !b));
                    *rows.last_mut().unwrap() &= tail;
                }
                rows
            });
        let samples = ours.as_ref().map(|p| &p.samples);
        let with_h = h.is_some() && samples == h.as_ref();
        let with_d = d.is_some() && samples == d.as_ref();
        let h_d = h.is_some() && h == d;
        for (slot, yes) in count.iter_mut().zip([
            ours.is_some(),
            h.is_some(),
            d.is_some(),
            with_h,
            with_d,
            ours.is_none() && (h.is_some() || d.is_some()),
            h_d && !with_h,
        ]) {
            *slot += usize::from(yes);
        }
        if (h.is_some() || d.is_some()) && !with_h && !with_d {
            println!(
                "# {name}: ours {:?}, hayro {}, jbig2dec {}, they agree: {h_d}",
                ours.as_ref().map(|p| p.complete),
                h.is_some(),
                d.is_some()
            );
        }
        if with_h {
            hayro.push((
                name.clone(),
                race(
                    rounds,
                    || drop(black_box(ours_decode(&e))),
                    || drop(black_box(hayro_decode(&e))),
                ),
            ));
        }
        if with_d {
            dec.push((
                name,
                race(
                    rounds,
                    || drop(black_box(ours_decode(&e))),
                    || {
                        drop(black_box(jbig2dec(
                            black_box(&e.page),
                            black_box(&e.globals),
                        )))
                    },
                ),
            ));
        }
    }
    println!(
        "{} streams, {} not convertible to one embedded page; decoded: ours {}, hayro-jbig2 {}, \
         jbig2dec {}; ours equals hayro {}, equals jbig2dec {}; refused by ours but not by both others {}; \
         both others agree against ours {}",
        files.len(),
        count[7],
        count[0],
        count[1],
        count[2],
        count[3],
        count[4],
        count[5],
        count[6]
    );
    summary("hayro-jbig2", &hayro);
    summary("jbig2dec", &dec);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rounds = args.get(2).map_or(10, |r| r.parse().unwrap());
    match args.first().map(String::as_str) {
        Some("jpx") => jpx(&args[1], rounds),
        Some("jbig2") => jbig2(&args[1], rounds),
        _ => eprintln!("usage: viewer-streams jpx|jbig2 <streams dir> [rounds]"),
    }
}
