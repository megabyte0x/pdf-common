use core::arch::aarch64::{
    uint8x16_t, vandq_u8, vcgeq_u8, vdupq_n_u8, veorq_u8, vextq_u8, vgetq_lane_u64, vld1q_u8,
    vmaxvq_u8, vorrq_u8, vqtbl1q_u8, vreinterpretq_u16_u8, vreinterpretq_u64_u8, vshrn_high_n_u16,
    vshrn_n_u16, vshrq_n_u8, vst1q_u8, vtstq_u8,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

use super::{
    CONTINUATION_BYTES_MAX, FIRST_HIGH, FIRST_LOW, SCALAR_BYTES_MAX, SECOND_HIGH, STEP_BYTES,
    boundary_at_or_before, resolve_local_error, step_utf8_scalar,
};

const ASCII_BYTES: usize = STEP_BYTES * 4;
const SUPERBLOCK_STEPS: usize = 16;
const SUPERBLOCK_BYTES: usize = STEP_BYTES * SUPERBLOCK_STEPS;
const ASCII_PRIOR: u8 = (FIRST_HIGH[0] & FIRST_LOW[0]) as u8;

/// Inputs at or above 256 KiB exceed a single P-core's 128 KiB L1D cache and
/// become bound by single-core L2 fill bandwidth (~88 GiB/s). ~85 KiB tiles
/// split 1 MiB into 12 cache-line-aligned work-stealing units (divisible
/// evenly across 2, 3, or 4 active P-cores).
const PARALLEL_BYTES_MIN: usize = 256 * 1024;
const TILE_BYTES_MIN: usize = 85 * 1024;
const TILES_MIN: usize = 2;
const TILES_MAX: usize = 64;
const HELPER_THREADS_MAX: usize = 3;
const LOSSY_PROBE_BYTES: usize = STEP_BYTES * 4;
const SPIN_POLL_ITERS: u32 = 8192;
const IDLE_SPIN_MS_MAX: u64 = 2;
const IDLE_SPIN_MAX: Duration = Duration::from_millis(IDLE_SPIN_MS_MAX);
const WAIT_YIELD_SPINS: u32 = 4096;

const _: () = {
    assert!(STEP_BYTES == 64);
    assert!(ASCII_BYTES == 256);
    assert!(ASCII_BYTES.is_power_of_two());
    assert!(SUPERBLOCK_STEPS > 0);
    assert!(SUPERBLOCK_BYTES == STEP_BYTES * SUPERBLOCK_STEPS);
    assert!(CONTINUATION_BYTES_MAX + 1 == SCALAR_BYTES_MAX);
    assert!(PARALLEL_BYTES_MIN >= TILE_BYTES_MIN * TILES_MIN);
    assert!(TILES_MIN >= 2);
    assert!(TILES_MAX >= TILES_MIN);
    assert!(HELPER_THREADS_MAX >= 1);
    assert!(LOSSY_PROBE_BYTES >= STEP_BYTES);
    assert!(LOSSY_PROBE_BYTES.is_multiple_of(STEP_BYTES));
    assert!(SPIN_POLL_ITERS.is_power_of_two());
    assert!(WAIT_YIELD_SPINS.is_power_of_two());
    assert!(size_of::<usize>() <= size_of::<u64>());
};

#[derive(Clone, Copy)]
struct Tables {
    first_high: uint8x16_t,
    first_low: uint8x16_t,
    second_high: uint8x16_t,
    mask_low: uint8x16_t,
    min_three: uint8x16_t,
    min_four: uint8x16_t,
    bit7: uint8x16_t,
}

#[inline]
fn has_neon() -> bool {
    #[cfg(target_feature = "neon")]
    {
        true
    }
    #[cfg(not(target_feature = "neon"))]
    {
        std::arch::is_aarch64_feature_detected!("neon")
    }
}

#[inline]
pub(crate) fn valid_up_to(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < STEP_BYTES || !has_neon() {
        return None;
    }
    if bytes.len() >= PARALLEL_BYTES_MIN
        && let Some(valid) = try_valid_up_to_parallel(bytes)
    {
        debug_assert!(valid <= bytes.len());
        return Some(valid);
    }
    Some(valid_up_to_single(bytes))
}

#[inline]
fn valid_up_to_single(bytes: &[u8]) -> usize {
    if bytes.len() < STEP_BYTES {
        return crate::utf8::valid_up_to_portable(bytes);
    }
    // SAFETY: `has_neon()` was verified before entering `valid_up_to_single`.
    #[allow(unsafe_code)]
    if let Some(fail) = unsafe { check_initial_step(bytes) } {
        let restart = boundary_at_or_before(bytes, fail);
        let end = fail.saturating_add(SCALAR_BYTES_MAX).min(bytes.len());
        return restart + crate::utf8::valid_up_to_portable(&bytes[restart..end]);
    }
    if bytes.len() < STEP_BYTES * 2 {
        let restart = boundary_at_or_before(bytes, STEP_BYTES);
        return restart + crate::utf8::valid_up_to_portable(&bytes[restart..]);
    }
    // SAFETY: `has_neon()` was verified before entering `valid_up_to_single`.
    #[allow(unsafe_code)]
    let checked = unsafe { checked_prefix_full(bytes) };
    debug_assert!(checked <= bytes.len());
    if checked == bytes.len() && bytes[checked - 1] < 0x80 {
        return checked;
    }
    let restart = boundary_at_or_before(bytes, checked);
    restart + crate::utf8::valid_up_to_portable(&bytes[restart..])
}

#[inline]
#[target_feature(enable = "neon")]
fn load(block: &[u8; 16]) -> uint8x16_t {
    // SAFETY: The array supplies exactly 16 readable bytes. The load accepts any alignment.
    #[allow(unsafe_code)]
    unsafe {
        vld1q_u8(block.as_ptr())
    }
}

#[inline]
#[target_feature(enable = "neon")]
fn tables() -> Tables {
    Tables {
        first_high: load(&FIRST_HIGH.map(|v| v as u8)),
        first_low: load(&FIRST_LOW.map(|v| v as u8)),
        second_high: load(&SECOND_HIGH.map(|v| v as u8)),
        mask_low: vdupq_n_u8(0x0f),
        min_three: vdupq_n_u8(0xe0),
        min_four: vdupq_n_u8(0xf0),
        bit7: vdupq_n_u8(0x80),
    }
}

#[inline]
#[target_feature(enable = "neon")]
fn errors(
    t: &Tables,
    previous: uint8x16_t,
    input: uint8x16_t,
    prior: &mut uint8x16_t,
) -> uint8x16_t {
    let two = vextq_u8::<14>(previous, input);
    let three = vextq_u8::<13>(previous, input);
    let high_nib = vshrq_n_u8::<4>(input);
    let high = vqtbl1q_u8(t.first_high, high_nib);
    let low = vqtbl1q_u8(t.first_low, vandq_u8(input, t.mask_low));
    let current = vqtbl1q_u8(t.second_high, high_nib);
    let first = vandq_u8(high, low);
    let classes = vandq_u8(vextq_u8::<15>(*prior, first), current);
    *prior = first;
    let required = vorrq_u8(vcgeq_u8(two, t.min_three), vcgeq_u8(three, t.min_four));
    veorq_u8(classes, vandq_u8(required, t.bit7))
}

#[inline]
#[target_feature(enable = "neon")]
fn pack32_mask(a: uint8x16_t, b: uint8x16_t) -> u128 {
    let ma = vreinterpretq_u16_u8(vtstq_u8(a, a));
    let mb = vreinterpretq_u16_u8(vtstq_u8(b, b));
    let packed = vreinterpretq_u64_u8(vshrn_high_n_u16::<4>(vshrn_n_u16::<4>(ma), mb));
    u128::from(vgetq_lane_u64::<0>(packed)) | (u128::from(vgetq_lane_u64::<1>(packed)) << 64)
}

#[inline]
#[target_feature(enable = "neon")]
fn first_nonzero_lane(flags: [uint8x16_t; 4]) -> usize {
    let p01 = pack32_mask(flags[0], flags[1]);
    let p23 = pack32_mask(flags[2], flags[3]);
    debug_assert!(p01 != 0 || p23 != 0);
    let lane = if p01 != 0 {
        (p01.trailing_zeros() as usize) / 4
    } else {
        32 + (p23.trailing_zeros() as usize) / 4
    };
    debug_assert!(lane < STEP_BYTES);
    lane
}

/// Lightweight leaf check of the first 64 bytes so inputs with an early error
/// return without saving callee vector registers or waking parallel helpers.
#[target_feature(enable = "neon")]
fn check_initial_step(bytes: &[u8]) -> Option<usize> {
    let first = bytes.first_chunk::<STEP_BYTES>()?;
    let blocks = first.as_chunks::<16>().0;
    let a = load(&blocks[0]);
    let b = load(&blocks[1]);
    let c = load(&blocks[2]);
    let d = load(&blocks[3]);
    if vmaxvq_u8(vorrq_u8(vorrq_u8(a, b), vorrq_u8(c, d))) < 0x80 {
        return None;
    }
    let t = tables();
    let previous = vdupq_n_u8(0);
    let mut prior = vdupq_n_u8(ASCII_PRIOR);
    let flags = [
        errors(&t, previous, a, &mut prior),
        errors(&t, a, b, &mut prior),
        errors(&t, b, c, &mut prior),
        errors(&t, c, d, &mut prior),
    ];
    let [w, x, y, z] = flags;
    if vmaxvq_u8(vorrq_u8(vorrq_u8(w, x), vorrq_u8(y, z))) != 0 {
        return Some(first_nonzero_lane(flags));
    }
    None
}

#[inline]
#[target_feature(enable = "neon")]
fn check_one_step(
    t: &Tables,
    step: &[u8; STEP_BYTES],
    previous: &mut uint8x16_t,
    prior: &mut uint8x16_t,
) -> Option<usize> {
    let blocks = step.as_chunks::<16>().0;
    let a = load(&blocks[0]);
    let b = load(&blocks[1]);
    let c = load(&blocks[2]);
    let d = load(&blocks[3]);
    let flags = [
        errors(t, *previous, a, prior),
        errors(t, a, b, prior),
        errors(t, b, c, prior),
        errors(t, c, d, prior),
    ];
    let [w, x, y, z] = flags;
    if vmaxvq_u8(vorrq_u8(vorrq_u8(w, x), vorrq_u8(y, z))) != 0 {
        return Some(first_nonzero_lane(flags));
    }
    *previous = d;
    None
}

/// Returns `None` when all `ASCII_BYTES` (256 B) are pure ASCII, or
/// `Some(leading_ascii_bytes)` (`0`, `64`, `128`, or `192`) for the first
/// non-ASCII 64-byte step.
#[inline]
#[target_feature(enable = "neon")]
fn advance_ascii_window(chunk: &[u8; ASCII_BYTES]) -> Option<usize> {
    let steps = chunk.as_chunks::<STEP_BYTES>().0;
    let s0 = steps[0].as_chunks::<16>().0;
    let s1 = steps[1].as_chunks::<16>().0;
    let s2 = steps[2].as_chunks::<16>().0;
    let s3 = steps[3].as_chunks::<16>().0;
    let o0 = vorrq_u8(
        vorrq_u8(load(&s0[0]), load(&s0[1])),
        vorrq_u8(load(&s0[2]), load(&s0[3])),
    );
    let o1 = vorrq_u8(
        vorrq_u8(load(&s1[0]), load(&s1[1])),
        vorrq_u8(load(&s1[2]), load(&s1[3])),
    );
    let o2 = vorrq_u8(
        vorrq_u8(load(&s2[0]), load(&s2[1])),
        vorrq_u8(load(&s2[2]), load(&s2[3])),
    );
    let o3 = vorrq_u8(
        vorrq_u8(load(&s3[0]), load(&s3[1])),
        vorrq_u8(load(&s3[2]), load(&s3[3])),
    );
    if vmaxvq_u8(vorrq_u8(vorrq_u8(o0, o1), vorrq_u8(o2, o3))) < 0x80 {
        return None;
    }
    let mut prefix = 0;
    for step_or in [o0, o1, o2] {
        if vmaxvq_u8(step_or) < 0x80 {
            prefix += STEP_BYTES;
        } else {
            break;
        }
    }
    debug_assert!(prefix < ASCII_BYTES);
    debug_assert!(prefix.is_multiple_of(STEP_BYTES));
    Some(prefix)
}

/// Validates one 1,024-byte superblock, returning `Ok(tail_is_ascii)` when
/// valid or `Err(first_error_offset)` within `superblock`.
#[inline]
#[target_feature(enable = "neon")]
fn check_superblock(
    t: &Tables,
    superblock: &[u8; SUPERBLOCK_BYTES],
    previous: &mut uint8x16_t,
    prior: &mut uint8x16_t,
) -> Result<bool, usize> {
    let saved_previous = *previous;
    let saved_prior = *prior;
    let mut e0 = vdupq_n_u8(0);
    let mut e1 = vdupq_n_u8(0);
    let mut e2 = vdupq_n_u8(0);
    let mut e3 = vdupq_n_u8(0);
    for step in superblock.as_chunks::<STEP_BYTES>().0 {
        let blocks = step.as_chunks::<16>().0;
        let a = load(&blocks[0]);
        let b = load(&blocks[1]);
        let c = load(&blocks[2]);
        let d = load(&blocks[3]);
        e0 = vorrq_u8(e0, errors(t, *previous, a, prior));
        e1 = vorrq_u8(e1, errors(t, a, b, prior));
        e2 = vorrq_u8(e2, errors(t, b, c, prior));
        e3 = vorrq_u8(e3, errors(t, c, d, prior));
        *previous = d;
    }
    if vmaxvq_u8(vorrq_u8(vorrq_u8(e0, e1), vorrq_u8(e2, e3))) != 0 {
        *previous = saved_previous;
        *prior = saved_prior;
        let mut offset = 0;
        for step in superblock.as_chunks::<STEP_BYTES>().0 {
            if let Some(fail) = check_one_step(t, step, previous, prior) {
                let pos = offset + fail;
                debug_assert!(pos < SUPERBLOCK_BYTES);
                return Err(pos);
            }
            offset += STEP_BYTES;
        }
        debug_assert!(false, "superblock accumulator set without step failure");
        return Err(0);
    }
    Ok(vmaxvq_u8(*previous) < 0x80)
}

#[target_feature(enable = "neon")]
fn checked_prefix_full(bytes: &[u8]) -> usize {
    debug_assert!(bytes.len() >= STEP_BYTES * 2);
    let t = tables();
    let mut previous = vdupq_n_u8(0);
    let mut prior = vdupq_n_u8(ASCII_PRIOR);
    let mut ascii_mode = true;
    let mut checked = 0;
    let max_steps = bytes.len() / STEP_BYTES;

    for _ in 0..max_steps {
        if bytes.len().saturating_sub(checked) < STEP_BYTES {
            break;
        }
        let before = checked;
        if ascii_mode {
            if let Some(chunk) = bytes[checked..].first_chunk::<ASCII_BYTES>() {
                let Some(leading_ascii) = advance_ascii_window(chunk) else {
                    checked += ASCII_BYTES;
                    debug_assert!(checked > before);
                    continue;
                };
                checked += leading_ascii;
                previous = vdupq_n_u8(0);
                prior = vdupq_n_u8(ASCII_PRIOR);
            }
            ascii_mode = false;
        }

        if let Some(superblock) = bytes[checked..].first_chunk::<SUPERBLOCK_BYTES>() {
            match check_superblock(&t, superblock, &mut previous, &mut prior) {
                Ok(tail_is_ascii) => {
                    checked += SUPERBLOCK_BYTES;
                    ascii_mode = tail_is_ascii;
                    debug_assert!(checked > before);
                    continue;
                }
                Err(fail) => return checked + fail,
            }
        }

        if let Some(step) = bytes[checked..].first_chunk::<STEP_BYTES>() {
            if let Some(fail) = check_one_step(&t, step, &mut previous, &mut prior) {
                return checked + fail;
            }
            checked += STEP_BYTES;
        }
        debug_assert!(checked > before);
    }
    debug_assert!(checked <= bytes.len());
    checked
}

/// First index in `pos..=pos.saturating_add(3).min(bytes.len())` that cannot
/// continue a valid UTF-8 scalar started before `pos`.
#[inline]
pub(crate) fn split_boundary(bytes: &[u8], pos: usize) -> usize {
    debug_assert!(pos <= bytes.len());
    let limit = pos.saturating_add(CONTINUATION_BYTES_MAX).min(bytes.len());
    let mut at = pos;
    for _ in 0..CONTINUATION_BYTES_MAX {
        if at >= limit || (bytes[at] & 0xc0) != 0x80 {
            break;
        }
        at += 1;
    }
    debug_assert!(at >= pos);
    debug_assert!(at <= limit);
    debug_assert!(at - pos <= CONTINUATION_BYTES_MAX);
    at
}

#[repr(align(128))]
struct WorkerSlot {
    refresh_ms: u64,
    parked: AtomicBool,
    relay_inflight: AtomicBool,
    relay_ready: AtomicBool,
    thread: Mutex<Option<Thread>>,
}

impl WorkerSlot {
    const fn new(refresh_ms: u64) -> Self {
        Self {
            refresh_ms,
            parked: AtomicBool::new(false),
            relay_inflight: AtomicBool::new(false),
            relay_ready: AtomicBool::new(false),
            thread: Mutex::new(None),
        }
    }
}

/// Shared zero-allocation work-stealing tile state.
#[repr(align(128))]
struct SharedJob {
    /// Odd (`2*g + 1`) while a parallel validation job is open; even when closed.
    job_id: AtomicUsize,
    active_workers: AtomicUsize,
    parked_workers: AtomicUsize,
    next_tile: AtomicUsize,
    first_error_tile: AtomicUsize,
    ptr: AtomicUsize,
    num_tiles: AtomicUsize,
    bounds: [AtomicUsize; TILES_MAX + 1],
    results: [AtomicUsize; TILES_MAX],
}

#[allow(clippy::declare_interior_mutable_const)]
const ZERO_ATOMIC: AtomicUsize = AtomicUsize::new(0);

static JOB: SharedJob = SharedJob {
    job_id: AtomicUsize::new(0),
    active_workers: AtomicUsize::new(0),
    parked_workers: AtomicUsize::new(0),
    next_tile: AtomicUsize::new(0),
    first_error_tile: AtomicUsize::new(usize::MAX),
    ptr: AtomicUsize::new(0),
    num_tiles: AtomicUsize::new(0),
    bounds: [ZERO_ATOMIC; TILES_MAX + 1],
    results: [ZERO_ATOMIC; TILES_MAX],
};

/// Staggered relay periods below XNU's 125 ms `sched_tick` timeshare decay window.
static SLOTS: [WorkerSlot; HELPER_THREADS_MAX] = [
    WorkerSlot::new(55),
    WorkerSlot::new(75),
    WorkerSlot::new(95),
];

struct Pool {
    claimed: AtomicBool,
    active_slots: usize,
}

static POOL: OnceLock<Option<Pool>> = OnceLock::new();

#[inline]
fn drain_tiles() {
    let base = JOB.ptr.load(Ordering::Relaxed) as *const u8;
    let num_tiles = JOB.num_tiles.load(Ordering::Relaxed);
    debug_assert!(!base.is_null());
    debug_assert!((TILES_MIN..=TILES_MAX).contains(&num_tiles));
    for _ in 0..num_tiles {
        let tile = JOB.next_tile.fetch_add(1, Ordering::Relaxed);
        if tile >= num_tiles || tile > JOB.first_error_tile.load(Ordering::Relaxed) {
            break;
        }
        let start = JOB.bounds[tile].load(Ordering::Relaxed);
        let end = JOB.bounds[tile + 1].load(Ordering::Relaxed);
        debug_assert!(start <= end);
        let len = end - start;
        // SAFETY: `start..end` lies within the caller's `bytes` slice, which
        // remains borrowed until `JobGuard::drop` observes `active_workers == 0`
        // after closing `job_id`.
        #[allow(unsafe_code)]
        let slice = unsafe { core::slice::from_raw_parts(base.add(start), len) };
        let valid = valid_up_to_single(slice);
        debug_assert!(valid <= len);
        JOB.results[tile].store(valid, Ordering::Relaxed);
        if valid < len {
            JOB.first_error_tile.fetch_min(tile, Ordering::Relaxed);
            break;
        }
    }
}

fn spawn_helper(slot: &'static WorkerSlot, initial_last_seen: usize, is_relay: bool) -> bool {
    thread::Builder::new()
        .spawn(move || worker_loop(slot, initial_last_seen, is_relay))
        .is_ok()
}

fn maybe_start_relay(
    slot: &'static WorkerSlot,
    last_seen: usize,
    refresh_limit: Duration,
    active_since: &mut Instant,
    retiring: &mut bool,
) {
    if !*retiring
        && active_since.elapsed() >= refresh_limit
        && !slot.relay_inflight.swap(true, Ordering::AcqRel)
    {
        slot.relay_ready.store(false, Ordering::Relaxed);
        if spawn_helper(slot, last_seen, true) {
            *retiring = true;
        } else {
            slot.relay_inflight.store(false, Ordering::Release);
            *active_since = Instant::now();
        }
    }
}

fn park_idle_worker(slot: &'static WorkerSlot, last_seen: usize) {
    *slot.thread.lock().unwrap_or_else(PoisonError::into_inner) = Some(thread::current());
    slot.parked.store(true, Ordering::Relaxed);
    JOB.parked_workers.fetch_add(1, Ordering::SeqCst);
    let cur = JOB.job_id.load(Ordering::SeqCst);
    if cur & 1 == 0 || cur == last_seen {
        thread::park();
    }
    slot.parked.store(false, Ordering::Relaxed);
    JOB.parked_workers.fetch_sub(1, Ordering::Relaxed);
}

fn worker_loop(slot: &'static WorkerSlot, initial_last_seen: usize, is_relay: bool) {
    if is_relay {
        slot.relay_ready.store(true, Ordering::Release);
    }
    let refresh_limit = Duration::from_millis(slot.refresh_ms);
    let mut last_seen = initial_last_seen;
    let mut spin_start: Option<Instant> = None;
    let mut active_since = Instant::now();
    let mut retiring = false;
    let mut spins = 0u32;

    loop {
        if retiring && slot.relay_ready.load(Ordering::Acquire) {
            slot.relay_inflight.store(false, Ordering::Release);
            return;
        }

        let jid = JOB.job_id.load(Ordering::Acquire);
        if jid & 1 == 1 && jid != last_seen {
            if spin_start.is_some() {
                active_since = Instant::now();
            }
            JOB.active_workers.fetch_add(1, Ordering::SeqCst);
            if JOB.job_id.load(Ordering::SeqCst) == jid {
                drain_tiles();
            }
            JOB.active_workers.fetch_sub(1, Ordering::Release);
            last_seen = jid;
            spin_start = None;
            spins = 0;
            maybe_start_relay(
                slot,
                last_seen,
                refresh_limit,
                &mut active_since,
                &mut retiring,
            );
            continue;
        }

        core::hint::spin_loop();
        spins = spins.wrapping_add(1);
        if spins & (SPIN_POLL_ITERS - 1) == 0 {
            if retiring && slot.relay_ready.load(Ordering::Acquire) {
                slot.relay_inflight.store(false, Ordering::Release);
                return;
            }
            let now = Instant::now();
            let start = *spin_start.get_or_insert(now);
            if !retiring && now.saturating_duration_since(start) >= IDLE_SPIN_MAX {
                park_idle_worker(slot, last_seen);
                spin_start = None;
                active_since = Instant::now();
                spins = 0;
            }
        }
    }
}

fn init_pool() -> Option<Pool> {
    let cpus = thread::available_parallelism().map_or(1, std::num::NonZero::get);
    let helpers = cpus.saturating_sub(1).min(HELPER_THREADS_MAX);
    if helpers == 0 {
        return None;
    }
    let mut started = 0;
    for slot in SLOTS.iter().take(helpers) {
        if !spawn_helper(slot, 0, false) {
            break;
        }
        started += 1;
    }
    if started == 0 {
        return None;
    }
    Some(Pool {
        claimed: AtomicBool::new(false),
        active_slots: started,
    })
}

#[inline]
fn wait_for_active_workers() {
    let mut spins = 0u32;
    while JOB.active_workers.load(Ordering::Acquire) != 0 {
        core::hint::spin_loop();
        spins = spins.wrapping_add(1);
        if spins & (WAIT_YIELD_SPINS - 1) == 0 {
            thread::yield_now();
        }
    }
}

/// Closes the active job, waits only for helpers that already entered
/// `active_workers`, and releases `claimed`.
struct JobGuard<'a> {
    pool: &'a Pool,
    closed_id: usize,
    open: bool,
}

impl Drop for JobGuard<'_> {
    fn drop(&mut self) {
        if self.open {
            JOB.job_id.store(self.closed_id, Ordering::SeqCst);
            wait_for_active_workers();
        }
        self.pool.claimed.store(false, Ordering::Release);
    }
}

fn setup_job_tiles(bytes: &[u8]) -> usize {
    let len = bytes.len();
    debug_assert!(len >= PARALLEL_BYTES_MIN);
    let num_tiles = (len / TILE_BYTES_MIN).clamp(TILES_MIN, TILES_MAX);
    debug_assert!((TILES_MIN..=TILES_MAX).contains(&num_tiles));

    JOB.ptr.store(bytes.as_ptr() as usize, Ordering::Relaxed);
    JOB.num_tiles.store(num_tiles, Ordering::Relaxed);
    JOB.next_tile.store(0, Ordering::Relaxed);
    JOB.first_error_tile.store(usize::MAX, Ordering::Relaxed);
    JOB.bounds[0].store(0, Ordering::Relaxed);
    let mut prev_bound = 0;
    for (t, bound) in JOB.bounds.iter().enumerate().take(num_tiles).skip(1) {
        // Widen to u128 so `len * t` cannot overflow `usize`, then align to
        // 256 B (two 128 B Apple Silicon cache lines) before stepping off
        // any UTF-8 continuation byte.
        let scaled = ((len as u128) * (t as u128)) / (num_tiles as u128);
        let approx = (scaled as usize) & !(ASCII_BYTES - 1);
        let split = split_boundary(bytes, approx);
        debug_assert!(split >= prev_bound);
        debug_assert!(split <= len);
        bound.store(split, Ordering::Relaxed);
        prev_bound = split;
    }
    JOB.bounds[num_tiles].store(len, Ordering::Relaxed);
    num_tiles
}

#[inline]
fn unpark_idle_workers(active_slots: usize) {
    if JOB.parked_workers.load(Ordering::SeqCst) != 0 {
        for slot in SLOTS.iter().take(active_slots) {
            if slot.parked.load(Ordering::Acquire)
                && let Some(thread) = slot
                    .thread
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .as_ref()
            {
                thread.unpark();
            }
        }
    }
}

fn collect_tile_prefix(
    bounds_copy: &[usize; TILES_MAX + 1],
    results_copy: &[usize; TILES_MAX],
    num_tiles: usize,
    len: usize,
) -> usize {
    debug_assert_eq!(bounds_copy[0], 0);
    debug_assert_eq!(bounds_copy[num_tiles], len);
    for t in 0..num_tiles {
        let start = bounds_copy[t];
        let end = bounds_copy[t + 1];
        debug_assert!(start <= end);
        let seg_len = end - start;
        let valid = results_copy[t];
        debug_assert!(valid <= seg_len);
        if valid < seg_len {
            return start + valid;
        }
    }
    len
}

fn try_valid_up_to_parallel(bytes: &[u8]) -> Option<usize> {
    // Check the first 64 bytes locally so inputs with an immediate error
    // return without touching atomics or waking helpers.
    // SAFETY: `has_neon()` was verified by `valid_up_to`.
    #[allow(unsafe_code)]
    if let Some(fail) = unsafe { check_initial_step(bytes) } {
        let restart = boundary_at_or_before(bytes, fail);
        let end = fail.saturating_add(SCALAR_BYTES_MAX).min(bytes.len());
        return Some(restart + crate::utf8::valid_up_to_portable(&bytes[restart..end]));
    }

    let pool = POOL.get_or_init(init_pool).as_ref()?;
    if pool
        .claimed
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        return None;
    }

    let even = JOB.job_id.load(Ordering::Relaxed);
    debug_assert_eq!(even & 1, 0);
    let open_id = even.wrapping_add(1);
    let closed_id = even.wrapping_add(2);
    let mut guard = JobGuard {
        pool,
        closed_id,
        open: false,
    };

    let num_tiles = setup_job_tiles(bytes);
    guard.open = true;
    JOB.job_id.store(open_id, Ordering::SeqCst);
    unpark_idle_workers(pool.active_slots);

    drain_tiles();

    JOB.job_id.store(closed_id, Ordering::SeqCst);
    wait_for_active_workers();
    guard.open = false;

    let mut bounds_copy = [0usize; TILES_MAX + 1];
    let mut results_copy = [0usize; TILES_MAX];
    for (dst, src) in bounds_copy
        .iter_mut()
        .zip(JOB.bounds.iter())
        .take(num_tiles + 1)
    {
        *dst = src.load(Ordering::Relaxed);
    }
    for (dst, src) in results_copy
        .iter_mut()
        .zip(JOB.results.iter())
        .take(num_tiles)
    {
        *dst = src.load(Ordering::Relaxed);
    }
    drop(guard);

    Some(collect_tile_prefix(
        &bounds_copy,
        &results_copy,
        num_tiles,
        bytes.len(),
    ))
}

/// Appends `src[..valid]` (`valid <= 64`, `src.len() >= 64`) plus U+FFFD into
/// `buf` using four vector stores so external `memcpy` never clobbers live
/// NEON table registers.
#[inline]
#[target_feature(enable = "neon")]
fn push_short_prefix_and_replacement(buf: &mut Vec<u8>, src: &[u8], valid: usize) {
    debug_assert!(valid <= STEP_BYTES);
    debug_assert!(src.len() >= STEP_BYTES);
    let len = buf.len();
    if buf.capacity().saturating_sub(len) >= STEP_BYTES + SCALAR_BYTES_MAX {
        let s = src.as_ptr();
        let d = buf.as_mut_ptr();
        // SAFETY: `src.len() >= 64` guarantees 64 readable bytes from `s`.
        // `buf.capacity() - len >= 68` guarantees room for the 64-byte vector
        // copy and the 3-byte U+FFFD written at `len + valid` (`<= len + 67`).
        #[allow(unsafe_code)]
        unsafe {
            let dst = d.add(len);
            vst1q_u8(dst, vld1q_u8(s));
            vst1q_u8(dst.add(16), vld1q_u8(s.add(16)));
            vst1q_u8(dst.add(32), vld1q_u8(s.add(32)));
            vst1q_u8(dst.add(48), vld1q_u8(s.add(48)));
            let rep = dst.add(valid);
            *rep = 0xef;
            *rep.add(1) = 0xbf;
            *rep.add(2) = 0xbd;
            buf.set_len(len + valid + crate::sink::REPLACEMENT_UTF8.len());
        }
    } else {
        buf.reserve(STEP_BYTES + 128);
        buf.extend_from_slice(&src[..valid]);
        buf.extend_from_slice(&crate::sink::REPLACEMENT_UTF8);
    }
    debug_assert_eq!(buf.len(), len + valid + crate::sink::REPLACEMENT_UTF8.len());
}

#[inline(always)]
fn consume_invalid_single_bytes<'a>(buf: &mut Vec<u8>, mut rest: &'a [u8]) -> &'a [u8] {
    let max_bytes = rest.len();
    for _ in 0..max_bytes {
        let Some(&b) = rest.first() else {
            break;
        };
        if matches!(b, 0x80..=0xc1 | 0xf5..=0xff) {
            buf.extend_from_slice(&crate::sink::REPLACEMENT_UTF8);
            rest = &rest[1..];
        } else {
            break;
        }
    }
    rest
}

enum ProbeOutcome {
    Error { valid: usize, skip: usize },
    CleanPrefix(usize),
}

#[inline]
#[target_feature(enable = "neon")]
fn probe_lossy_window(t: &Tables, rest: &[u8]) -> ProbeOutcome {
    debug_assert!(rest.len() >= STEP_BYTES);
    let window = rest.len().min(LOSSY_PROBE_BYTES);
    let mut previous = vdupq_n_u8(0);
    let mut prior = vdupq_n_u8(ASCII_PRIOR);
    let mut checked = 0;
    for step in rest[..window].as_chunks::<STEP_BYTES>().0 {
        if let Some(fail) = check_one_step(t, step, &mut previous, &mut prior) {
            let restart = boundary_at_or_before(rest, checked + fail);
            let (valid, skip) = resolve_local_error(rest, restart);
            debug_assert_eq!(valid, crate::utf8::valid_up_to_portable(rest));
            debug_assert!((1..=CONTINUATION_BYTES_MAX).contains(&skip));
            return ProbeOutcome::Error { valid, skip };
        }
        checked += STEP_BYTES;
    }
    let flush = boundary_at_or_before(rest, checked);
    debug_assert!(flush > 0);
    debug_assert!(flush <= checked);
    ProbeOutcome::CleanPrefix(flush)
}

/// Borrow valid input and resume validation immediately after each maximal subpart.
#[inline]
pub(crate) fn decode(bytes: &[u8]) -> (std::borrow::Cow<'_, str>, bool) {
    let valid = crate::utf8::utf8_valid_up_to(bytes);
    debug_assert_eq!(valid, crate::utf8::valid_up_to_portable(bytes));
    if valid == bytes.len() {
        // SAFETY: `utf8_valid_up_to` verified that all of `bytes` is well-formed UTF-8.
        #[allow(unsafe_code)]
        let text = unsafe { core::str::from_utf8_unchecked(bytes) };
        return (std::borrow::Cow::Borrowed(text), false);
    }
    (
        std::borrow::Cow::Owned(decode_lossy_tail(bytes, valid)),
        true,
    )
}

#[inline(never)]
fn decode_lossy_tail(bytes: &[u8], first_valid: usize) -> String {
    if has_neon() {
        // SAFETY: `has_neon()` was checked above.
        #[allow(unsafe_code)]
        return unsafe { decode_lossy_neon(bytes, first_valid) };
    }
    String::from_utf8_lossy(bytes).into_owned()
}

#[target_feature(enable = "neon")]
fn decode_lossy_neon(bytes: &[u8], mut valid: usize) -> String {
    debug_assert!(valid < bytes.len());
    let t = tables();
    let extra = (bytes.len() / 8).saturating_add(128);
    let mut buf = Vec::with_capacity(bytes.len().saturating_add(extra));
    let mut rest = bytes;
    let first_step = step_utf8_scalar(&rest[valid..]);
    debug_assert!(first_step.is_err());
    let mut skip = first_step.err().unwrap_or(1);
    let mut short_probe = true;
    let max_passes = bytes.len();

    for _ in 0..=max_passes {
        let prev_len = rest.len();
        if valid <= STEP_BYTES && rest.len() >= STEP_BYTES {
            push_short_prefix_and_replacement(&mut buf, rest, valid);
        } else {
            buf.extend_from_slice(&rest[..valid]);
            buf.extend_from_slice(&crate::sink::REPLACEMENT_UTF8);
        }
        rest = consume_invalid_single_bytes(&mut buf, &rest[valid + skip..]);
        debug_assert!(rest.len() < prev_len);
        if rest.is_empty() {
            break;
        }

        if short_probe && rest.len() >= STEP_BYTES {
            match probe_lossy_window(&t, rest) {
                ProbeOutcome::Error {
                    valid: local_valid,
                    skip: local_skip,
                } => {
                    valid = local_valid;
                    skip = local_skip;
                    continue;
                }
                ProbeOutcome::CleanPrefix(flush) => {
                    buf.extend_from_slice(&rest[..flush]);
                    rest = &rest[flush..];
                }
            }
        }

        valid = crate::utf8::utf8_valid_up_to(rest);
        debug_assert_eq!(valid, crate::utf8::valid_up_to_portable(rest));
        if valid == rest.len() {
            buf.extend_from_slice(rest);
            break;
        }
        let next_step = step_utf8_scalar(&rest[valid..]);
        debug_assert!(next_step.is_err());
        skip = next_step.err().unwrap_or(1);
        short_probe = valid < LOSSY_PROBE_BYTES;
    }

    debug_assert!(core::str::from_utf8(&buf).is_ok());
    // SAFETY: Every slice appended to `buf` is either a verified well-formed
    // UTF-8 prefix (`rest[..valid]` or `rest[..flush]`) or the 3-byte UTF-8
    // encoding of U+FFFD (`REPLACEMENT_UTF8`).
    #[allow(unsafe_code)]
    unsafe {
        String::from_utf8_unchecked(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_step_superblock_and_parallel_limits_match_portable() {
        let limits = [
            STEP_BYTES,
            STEP_BYTES * 2,
            ASCII_BYTES,
            SUPERBLOCK_BYTES,
            PARALLEL_BYTES_MIN,
        ];
        for limit in limits {
            for len in [limit - 1, limit, limit + 1] {
                let mut ascii = vec![b'a'; len];
                assert_eq!(
                    crate::utf8::utf8_valid_up_to(&ascii),
                    crate::utf8::valid_up_to_portable(&ascii),
                    "valid ascii len={len}"
                );
                assert_eq!(decode(&ascii).0.len(), len);

                for bad_pos in [0, len / 2, len - 1] {
                    ascii[bad_pos] = 0x80;
                    assert_eq!(
                        crate::utf8::utf8_valid_up_to(&ascii),
                        crate::utf8::valid_up_to_portable(&ascii),
                        "malformed len={len} pos={bad_pos}"
                    );
                    assert_eq!(
                        decode(&ascii).0,
                        String::from_utf8_lossy(&ascii),
                        "decode malformed len={len} pos={bad_pos}"
                    );
                    ascii[bad_pos] = b'a';
                }
            }
        }
    }

    #[test]
    fn parallel_and_split_boundaries_match_portable() {
        let sample = "aé€😀b\u{7FF}\u{FFFF}\u{10000}\u{10FFFF}日本語Русский";
        let mut buf = Vec::with_capacity(PARALLEL_BYTES_MIN + 4096);
        while buf.len() < PARALLEL_BYTES_MIN + 2048 {
            buf.extend_from_slice(sample.as_bytes());
        }
        assert_eq!(valid_up_to(&buf), Some(buf.len()));

        let len = buf.len();
        let probes = [
            0,
            1,
            STEP_BYTES - 1,
            STEP_BYTES,
            ASCII_BYTES - 2,
            ASCII_BYTES - 1,
            ASCII_BYTES,
            ASCII_BYTES + 1,
            TILE_BYTES_MIN,
            len / 4,
            len / 2,
            (len * 3) / 4,
            len - 3,
            len - 1,
        ];
        let bad_bytes = [
            0x80u8, 0xbf, 0xc0, 0xc2, 0xe0, 0xed, 0xf0, 0xf4, 0xf5, 0xff, b'x',
        ];
        for &center in &probes {
            for delta in -3isize..=3 {
                let Some(pos) = center.checked_add_signed(delta).filter(|&p| p < len) else {
                    continue;
                };
                for &bad in &bad_bytes {
                    let prev = buf[pos];
                    buf[pos] = bad;
                    assert_eq!(
                        valid_up_to(&buf),
                        Some(crate::utf8::valid_up_to_portable(&buf)),
                        "pos={pos} bad={bad:#x}"
                    );
                    assert_eq!(
                        decode(&buf).0,
                        String::from_utf8_lossy(&buf),
                        "decode pos={pos} bad={bad:#x}"
                    );
                    buf[pos] = prev;
                }
            }
        }
    }

    #[test]
    #[allow(clippy::expect_used)]
    fn step_scalar_matches_std_utf8_chunks() {
        for b0 in 0..=u8::MAX {
            for b1 in [
                0x00u8, 0x41, 0x7f, 0x80, 0x8f, 0x90, 0x9f, 0xa0, 0xbf, 0xc0, 0xff,
            ] {
                for b2 in [0x41u8, 0x80, 0xbf, 0xc0] {
                    let seq = [b0, b1, b2, 0x80];
                    for len in 1..=4 {
                        let s = &seq[..len];
                        let chunk = s.utf8_chunks().next().expect("non-empty");
                        let got = step_utf8_scalar(s);
                        if chunk.valid().is_empty() {
                            assert_eq!(got, Err(chunk.invalid().len()), "{s:x?}");
                        } else {
                            let first = chunk.valid().chars().next().expect("char").len_utf8();
                            assert_eq!(got, Ok(first), "{s:x?}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn concurrent_callers_validate_accurately() {
        let valid = "Hello, 世界! Grüße 😀 ".repeat(20_000).into_bytes();
        let mut invalid = valid.clone();
        let err_at = valid.len() / 2 + 17;
        invalid[err_at] = 0xff;
        let expected_err = crate::utf8::valid_up_to_portable(&invalid);

        thread::scope(|scope| {
            for t in 0..4 {
                let v = &valid;
                let inv = &invalid;
                scope.spawn(move || {
                    for round in 0..20 {
                        if (t + round) % 2 == 0 {
                            assert_eq!(valid_up_to(v), Some(v.len()));
                        } else {
                            assert_eq!(valid_up_to(inv), Some(expected_err));
                        }
                    }
                });
            }
        });
    }
}
