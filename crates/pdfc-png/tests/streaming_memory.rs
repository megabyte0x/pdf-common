//! Verifies that streaming PNG encoding bounds peak heap allocations well
//! below the input raster size (no full filtered raster and, for
//! `encode_to_writer`, no full encoded output buffer).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_possible_truncation
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use pdfc_png::{ColorType, EncodeOptions, decode, encode, encode_to_writer};

struct TrackingAlloc;

static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);
static PEAK_BYTES: AtomicUsize = AtomicUsize::new(0);
static LARGEST_ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);

fn record_alloc(size: usize) {
    let prev = LIVE_BYTES.fetch_add(size, Ordering::Relaxed);
    let now = prev + size;
    PEAK_BYTES.fetch_max(now, Ordering::Relaxed);
    LARGEST_ALLOC_BYTES.fetch_max(size, Ordering::Relaxed);
}

fn record_dealloc(size: usize) {
    LIVE_BYTES.fetch_sub(size, Ordering::Relaxed);
}

#[allow(unsafe_code)]
// SAFETY: Delegates directly to `std::alloc::System` with unchanged layouts and
// pointers while recording byte totals in lock-free atomics.
unsafe impl GlobalAlloc for TrackingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: Forwarded unchanged to `System::alloc`.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            record_alloc(layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        record_dealloc(layout.size());
        // SAFETY: Forwarded unchanged to `System::dealloc`.
        unsafe { System.dealloc(ptr, layout) };
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: Forwarded unchanged to `System::alloc_zeroed`.
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            record_alloc(layout.size());
        }
        ptr
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: Forwarded unchanged to `System::realloc`.
        let next = unsafe { System.realloc(ptr, layout, new_size) };
        if !next.is_null() {
            if new_size >= layout.size() {
                let delta = new_size - layout.size();
                let prev = LIVE_BYTES.fetch_add(delta, Ordering::Relaxed);
                PEAK_BYTES.fetch_max(prev + delta, Ordering::Relaxed);
            } else {
                LIVE_BYTES.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
            }
            LARGEST_ALLOC_BYTES.fetch_max(new_size, Ordering::Relaxed);
        }
        next
    }
}

#[global_allocator]
static ALLOC: TrackingAlloc = TrackingAlloc;

static TEST_LOCK: Mutex<()> = Mutex::new(());

struct AllocStats {
    peak_delta_bytes: usize,
    largest_alloc_bytes: usize,
}

fn measure<T>(_guard: &std::sync::MutexGuard<'_, ()>, f: impl FnOnce() -> T) -> (T, AllocStats) {
    let baseline = LIVE_BYTES.load(Ordering::SeqCst);
    PEAK_BYTES.store(baseline, Ordering::SeqCst);
    LARGEST_ALLOC_BYTES.store(0, Ordering::SeqCst);
    let value = f();
    let peak = PEAK_BYTES.load(Ordering::SeqCst);
    let largest = LARGEST_ALLOC_BYTES.load(Ordering::SeqCst);
    (
        value,
        AllocStats {
            peak_delta_bytes: peak.saturating_sub(baseline),
            largest_alloc_bytes: largest,
        },
    )
}

fn synthetic_photo(width: u32, height: u32, channels: usize) -> Vec<u8> {
    let mut out = vec![0u8; width as usize * height as usize * channels];
    let mut seed = 0x1234_5678u32;
    for y in 0..height as usize {
        for x in 0..width as usize {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let base = (y * width as usize + x) * channels;
            for c in 0..channels {
                let grad = ((x * 255 / width as usize) + (y * 255 / height as usize) + c * 40) / 2;
                let noise = (seed.wrapping_shr((c * 8) as u32) & 0x0f) as usize;
                out[base + c] = (grad + noise) as u8;
            }
        }
    }
    out
}

#[test]
fn encode_to_writer_uses_bounded_memory_across_all_levels() {
    let guard = TEST_LOCK.lock().unwrap();
    // 1500 x 1500 RGB8 = 6.75 MB raw (filtered raster would be 6.75 MB).
    let (width, height) = (1500u32, 1500u32);
    let pixels = synthetic_photo(width, height, 3);
    assert_eq!(pixels.len(), 6_750_000);

    // Every compression level must stream with working memory far below the
    // 6.75 MB input raster: peak live delta <= 2.5 MiB and no single
    // allocation above 1 MiB.
    for level in [0u8, 1, 2, 6] {
        let mut opts = EncodeOptions::new(ColorType::Rgb);
        opts.level = level;
        let (res, stats) = measure(&guard, || {
            encode_to_writer(&pixels, width, height, &opts, std::io::sink())
        });
        res.unwrap();
        assert!(
            stats.peak_delta_bytes <= 2_500_000,
            "level {level}: encode_to_writer peak delta {} bytes exceeded 2.5 MB budget",
            stats.peak_delta_bytes
        );
        assert!(
            stats.largest_alloc_bytes <= 1_024_000,
            "level {level}: encode_to_writer largest allocation {} bytes exceeded 1 MiB",
            stats.largest_alloc_bytes
        );
    }

    // Spot-check round-trip decoding on the streamed output at level 6.
    let mut streamed = Vec::new();
    encode_to_writer(
        &pixels,
        width,
        height,
        &EncodeOptions::new(ColorType::Rgb),
        &mut streamed,
    )
    .unwrap();
    assert_eq!(decode(&streamed).unwrap().pixels, pixels);
}

#[test]
fn encode_in_memory_does_not_materialize_full_filtered_raster() {
    let guard = TEST_LOCK.lock().unwrap();
    // 1500 x 1500 RGB8 = 6.75 MB raw. Previously `encode` at level 6
    // allocated a full 6.75 MB filtered raster alongside the output Vec.
    let (width, height) = (1500u32, 1500u32);
    let rgb = synthetic_photo(width, height, 3);
    let gray = synthetic_photo(width, height, 1);

    for (color, channels, data) in [
        (ColorType::Rgb, 3usize, rgb),
        (ColorType::Gray, 1usize, gray),
    ] {
        let opts = EncodeOptions::new(color);
        let (png, stats) = measure(&guard, || encode(&data, width, height, &opts).unwrap());
        let working_overhead = stats.peak_delta_bytes.saturating_sub(png.capacity());
        assert!(
            working_overhead <= 2_000_000,
            "{color:?} ({channels}ch): in-memory encode working overhead {working_overhead} bytes \
             (peak={} output_cap={}) suggests a full filtered buffer was allocated",
            stats.peak_delta_bytes,
            png.capacity(),
        );
        assert_eq!(decode(&png).unwrap().pixels, data);
    }
}

#[test]
#[ignore = "a timing and peak-memory measurement, not a check"]
#[allow(clippy::print_stdout)]
fn report_release_2000x2000_peak_memory_and_speed() {
    use std::io::Write;
    use std::time::Instant;

    struct CountingSink(usize);
    impl Write for CountingSink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 += buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let guard = TEST_LOCK.lock().unwrap();
    let (width, height) = (2000u32, 2000u32);
    for (name, color, channels) in [
        ("gray8_photo_2000x2000", ColorType::Gray, 1usize),
        ("rgb8_photo_2000x2000", ColorType::Rgb, 3usize),
    ] {
        let pixels = synthetic_photo(width, height, channels);
        let opts = EncodeOptions::new(color);

        // Warm up once.
        let _ = encode(&pixels, width, height, &opts).unwrap();

        let t0 = Instant::now();
        let (png, mem_stats) = measure(&guard, || encode(&pixels, width, height, &opts).unwrap());
        let mem_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let t1 = Instant::now();
        let (written, writer_stats) = measure(&guard, || {
            let mut sink = CountingSink(0);
            encode_to_writer(&pixels, width, height, &opts, &mut sink).unwrap();
            sink.0
        });
        let writer_ms = t1.elapsed().as_secs_f64() * 1000.0;

        println!(
            "{name} (raw={} B): encode -> {} B in {mem_ms:.2} ms (peak={} B, largest={} B, cap={} B) | \
             encode_to_writer -> {} B in {writer_ms:.2} ms (peak={} B, largest={} B)",
            pixels.len(),
            png.len(),
            mem_stats.peak_delta_bytes,
            mem_stats.largest_alloc_bytes,
            png.capacity(),
            written,
            writer_stats.peak_delta_bytes,
            writer_stats.largest_alloc_bytes,
        );
    }
}
