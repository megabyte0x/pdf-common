//! Progressive scans decoded in groups, the scans of different components
//! at the same time.
//!
//! Each scan's entropy-coded data is a separate stream, and a scan of one
//! component writes only that component's coefficients, so scans of
//! different components are independent. The marker segments between
//! scans are read first, up to [`SCAN_GROUP_MAX`] scans at a time, keeping
//! a copy of the tables each scan was given; the group is then decoded
//! with one worker per component, each taking its component's scans in
//! file order. An interleaved (DC) scan is decoded on its own, after the
//! scans before it and before those after it.
//!
//! The result is the same as decoding the scans one after another: the
//! same coefficients, the same warnings, and on failure the error of the
//! earliest scan that fails (or of the marker segments, if they fail
//! first).

use super::Job;
use super::frame::{Frame, Scan};
#[cfg(target_arch = "x86_64")]
use super::has_avx2;
use super::parser::{Event, Tables};
use super::progressive::{self, Coefficients, ComponentPlane};
use super::render::Layout;
use super::restart::Entropy;
use crate::DecodeError;
use std::sync::Mutex;

/// Scans read ahead and decoded together at most; bounds the table copies.
pub(crate) const SCAN_GROUP_MAX: usize = 16;
/// Bytes of the table copies a group holds at most, which the decode's
/// memory budget must also cover.
pub(crate) const TABLE_COPY_BYTES: u64 = (SCAN_GROUP_MAX * size_of::<Tables>()) as u64;
/// Most components a frame has; one worker each at most.
const WORKERS_MAX: usize = 4;

/// A scan and the tables in effect for it.
struct Planned {
    scan: Scan,
    tables: Box<Tables>,
}

/// What ended a read-ahead: more scans follow, the image ended (possibly
/// with a concealed problem in the marker segments), or the marker
/// segments failed.
enum Stop {
    More,
    End,
    Failed(DecodeError),
}

/// See [`super::decode_scans`]; `job.grouped` must be set.
pub(super) fn decode_scans(
    job: Job<'_>,
    layout: &mut Layout,
    store: &mut Coefficients,
) -> Result<u32, DecodeError> {
    let Job {
        mut parser,
        frame,
        first_scan,
        strict,
        threads,
        simd,
        ..
    } = job;
    let mut latched = [false; 4];
    let mut warnings = 0u32;
    let mut next = Some(first_scan);
    // As in the one-by-one loop: at most one scan per byte of data.
    let scans_max = parser.data.len();
    let mut scans_read = 0usize;
    let groups_max = scans_max / SCAN_GROUP_MAX + 1;
    for _ in 0..groups_max {
        let mut group: Vec<Planned> = Vec::with_capacity(SCAN_GROUP_MAX);
        let mut stop = Stop::More;
        // Each pass reads one scan's marker segments.
        while let Some(scan) = next.take() {
            for c in &scan.components {
                let index = frame.components[c.index].quant_index;
                if !latched[c.index] && parser.tables.quant_defined[index] {
                    layout.set_quant(c.index, &parser.tables.quant[index]);
                    latched[c.index] = true;
                }
            }
            // The next marker after the scan's data is found from its
            // start: the bytes between are entropy-coded data and restart
            // markers, which the walk passes over as decoding would.
            parser.seek(scan.data_start);
            group.push(Planned {
                scan,
                tables: Box::new((*parser.tables).clone()),
            });
            scans_read += 1;
            if scans_read >= scans_max {
                stop = Stop::End;
                break;
            }
            match parser.next_event() {
                Ok(Event::Scan(scan)) => next = Some(scan),
                Ok(Event::End) => {
                    stop = Stop::End;
                    break;
                }
                Err(e) if strict || matches!(e, DecodeError::LimitExceeded(_)) => {
                    stop = Stop::Failed(e);
                    break;
                }
                Err(_) => {
                    warnings = warnings.saturating_add(1);
                    stop = Stop::End;
                    break;
                }
            }
            if group.len() == SCAN_GROUP_MAX {
                break;
            }
        }
        let data = parser.data;
        warnings = warnings.saturating_add(decode_group(
            &frame, data, &group, store, threads, strict, simd,
        )?);
        match stop {
            Stop::More => {}
            Stop::End => return Ok(warnings),
            Stop::Failed(e) => return Err(e),
        }
    }
    Ok(warnings)
}

/// Decodes `group` into `store`; returns the warnings, or the error of the
/// earliest scan that failed.
fn decode_group(
    frame: &Frame,
    data: &[u8],
    group: &[Planned],
    store: &mut Coefficients,
    threads: usize,
    strict: bool,
    simd: bool,
) -> Result<u32, DecodeError> {
    let mut warnings = 0u32;
    let mut start = 0;
    // Each pass decodes one interleaved scan or one run of single-component
    // scans, and moves `start` past it.
    while start < group.len() {
        let planned = &group[start];
        if planned.scan.interleaved() {
            let mut entropy = entropy_for(data, planned, strict);
            progressive::decode_scan(frame, &planned.scan, &planned.tables, &mut entropy, store)?;
            warnings = warnings.saturating_add(entropy.warnings);
            start += 1;
            continue;
        }
        let end = group[start..]
            .iter()
            .position(|p| p.scan.interleaved())
            .map_or(group.len(), |offset| start + offset);
        warnings = warnings.saturating_add(decode_run(
            frame,
            data,
            &group[start..end],
            store,
            threads,
            strict,
            simd,
        )?);
        start = end;
    }
    Ok(warnings)
}

/// The entropy decoder for `planned`.
fn entropy_for<'a>(data: &'a [u8], planned: &Planned, strict: bool) -> Entropy<'a> {
    let interval = planned.tables.restart_interval;
    Entropy::new(data, planned.scan.data_start, interval, strict)
}

/// One worker's share of a run: its scans with their position in the run,
/// and the planes of its components.
struct Share<'p, 'c> {
    scans: Vec<(usize, &'p Planned)>,
    planes: Vec<(usize, ComponentPlane<'c>)>,
}

/// What a worker reports: warnings, and the first failure with the
/// position of its scan in the run.
type ShareResult = (u32, Option<(usize, DecodeError)>);

/// Decodes a run of single-component scans, the scans of different
/// components on different threads.
fn decode_run(
    frame: &Frame,
    data: &[u8],
    run: &[Planned],
    store: &mut Coefficients,
    threads: usize,
    strict: bool,
    simd: bool,
) -> Result<u32, DecodeError> {
    let components = frame.components.len();
    assert!((1..=WORKERS_MAX).contains(&components));
    let mut planes: Vec<Option<ComponentPlane<'_>>> =
        store.planes_mut().into_iter().map(Some).collect();
    assert_eq!(planes.len(), components);
    // One share per component that has scans in the run.
    let mut shares: Vec<Share<'_, '_>> = Vec::with_capacity(components);
    for (component, plane) in planes.iter_mut().enumerate() {
        let scans: Vec<(usize, &Planned)> = run
            .iter()
            .enumerate()
            .filter(|(_, p)| p.scan.components[0].index == component)
            .collect();
        if let (false, Some(plane)) = (scans.is_empty(), plane.take()) {
            shares.push(Share {
                scans,
                planes: vec![(component, plane)],
            });
        }
    }
    let helpers = shares.len().min(threads).saturating_sub(1);
    let queue = Mutex::new(shares);
    let results: Mutex<Vec<ShareResult>> = Mutex::new(Vec::with_capacity(components));
    let work = || {
        // Each pass takes one share off the queue, which holds at most
        // `WORKERS_MAX`.
        for _ in 0..WORKERS_MAX {
            let share = queue.lock().ok().and_then(|mut q| q.pop());
            let Some(share) = share else {
                return;
            };
            let result = decode_share(frame, data, share, strict, simd);
            if let Ok(mut results) = results.lock() {
                results.push(result);
            }
        }
    };
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(helpers);
        for _ in 0..helpers {
            let builder = std::thread::Builder::new().name("pdfc-jpeg-scan".into());
            // Without a helper, this thread takes its shares.
            if let Ok(handle) = builder.spawn_scoped(scope, work) {
                handles.push(handle);
            }
        }
        work();
        for handle in handles {
            if let Err(panic) = handle.join() {
                std::panic::resume_unwind(panic);
            }
        }
    });
    let results = results
        .into_inner()
        .map_err(|_| DecodeError::Malformed("scan worker failed"))?;
    let mut warnings = 0u32;
    let mut first_failure: Option<(usize, DecodeError)> = None;
    for (share_warnings, failure) in results {
        warnings = warnings.saturating_add(share_warnings);
        if let Some((order, error)) = failure
            && first_failure
                .as_ref()
                .is_none_or(|(first, _)| order < *first)
        {
            first_failure = Some((order, error));
        }
    }
    match first_failure {
        Some((_, error)) => Err(error),
        None => Ok(warnings),
    }
}

/// Decodes a share's scans in order, stopping at the first failure.
fn decode_share(
    frame: &Frame,
    data: &[u8],
    share: Share<'_, '_>,
    strict: bool,
    simd: bool,
) -> ShareResult {
    #[cfg(target_arch = "x86_64")]
    if simd && has_avx2() {
        #[allow(unsafe_code)]
        // SAFETY: the AVX2 build only requires `avx2`, `bmi1` and `bmi2`,
        // which `has_avx2` has just confirmed.
        return unsafe { decode_share_avx2(frame, data, share, strict) };
    }
    let _ = simd;
    decode_share_generic(frame, data, share, strict)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,bmi1,bmi2")]
fn decode_share_avx2(
    frame: &Frame,
    data: &[u8],
    share: Share<'_, '_>,
    strict: bool,
) -> ShareResult {
    decode_share_generic(frame, data, share, strict)
}

#[inline(always)]
fn decode_share_generic(
    frame: &Frame,
    data: &[u8],
    mut share: Share<'_, '_>,
    strict: bool,
) -> ShareResult {
    let mut warnings = 0u32;
    for &(order, planned) in &share.scans {
        let component = planned.scan.components[0].index;
        let Some((_, plane)) = share.planes.iter_mut().find(|(c, _)| *c == component) else {
            unreachable!("a share holds the plane of each of its scans");
        };
        let mut entropy = entropy_for(data, planned, strict);
        let result = progressive::decode_component_scan(
            frame,
            &planned.scan,
            &planned.tables,
            &mut entropy,
            plane,
        );
        warnings = warnings.saturating_add(entropy.warnings);
        if let Err(error) = result {
            return (warnings, Some((order, error)));
        }
    }
    (warnings, None)
}
