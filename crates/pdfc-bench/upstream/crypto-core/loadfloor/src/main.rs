//! Records every heap call of one `pdfc_core::Document::load` + drop, then times a replay of
//! exactly those malloc/realloc/free calls (same sizes, same order), interleaved with the real
//! load and with qpdf 12.4.4's load (`QPdf::read_from_memory`, as in benches/pdf.rs). The replay
//! is the cost of the allocations that the public object model (one heap vector per name,
//! dictionary, array and string) makes unavoidable for an eager load. See ../README.md.
//!
//! Usage: `pdfc-core-loadfloor <fixture-dir> <name> [rounds]`, name one of text-40p,
//! text-40p-objstm, text-400p, image-6MiB (written by `--example pdf_fixtures`).
#![allow(clippy::all)]
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::RefCell;
use std::hint::black_box;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

#[derive(Clone, Copy, Debug)]
enum Ev {
    Alloc {
        id: usize,
        size: usize,
        align: usize,
    },
    Realloc {
        id: usize,
        new: usize,
    },
    Free {
        id: usize,
    },
}

struct Rec;
static ON: AtomicBool = AtomicBool::new(false);
thread_local! {
    static LOG: RefCell<(Vec<Ev>, std::collections::HashMap<usize, (usize, Layout)>, usize)> = RefCell::new((Vec::new(), std::collections::HashMap::new(), 0));
}
unsafe impl GlobalAlloc for Rec {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if ON.load(Ordering::Relaxed) {
            ON.store(false, Ordering::Relaxed);
            LOG.with(|g| {
                let mut g = g.borrow_mut();
                let id = g.2;
                g.2 += 1;
                g.0.push(Ev::Alloc {
                    id,
                    size: l.size(),
                    align: l.align(),
                });
                g.1.insert(p as usize, (id, l));
            });
            ON.store(true, Ordering::Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if ON.load(Ordering::Relaxed) {
            ON.store(false, Ordering::Relaxed);
            LOG.with(|g| {
                let mut g = g.borrow_mut();
                if let Some((id, _)) = g.1.remove(&(p as usize)) {
                    g.0.push(Ev::Free { id });
                }
            });
            ON.store(true, Ordering::Relaxed);
        }
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        let q = unsafe { System.realloc(p, l, new) };
        if ON.load(Ordering::Relaxed) {
            ON.store(false, Ordering::Relaxed);
            LOG.with(|g| {
                let mut g = g.borrow_mut();
                if let Some((id, l0)) = g.1.remove(&(p as usize)) {
                    g.0.push(Ev::Realloc { id, new });
                    g.1.insert(
                        q as usize,
                        (id, Layout::from_size_align(new, l0.align()).unwrap()),
                    );
                }
            });
            ON.store(true, Ordering::Relaxed);
        }
        q
    }
}
#[global_allocator]
static A: Rec = Rec;

fn replay(evs: &[Ev], slots: &mut Vec<(*mut u8, Layout)>) {
    for e in evs {
        match *e {
            Ev::Alloc { id, size, align } => {
                let l = Layout::from_size_align(size, align).unwrap();
                slots[id] = (unsafe { System.alloc(l) }, l);
            }
            Ev::Realloc { id, new } => {
                let (p, l) = slots[id];
                let q = unsafe { System.realloc(p, l, new) };
                slots[id] = (q, Layout::from_size_align(new, l.align()).unwrap());
            }
            Ev::Free { id } => {
                let (p, l) = slots[id];
                unsafe { System.dealloc(p, l) };
            }
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = &args[1];
    let name = &args[2];
    let rounds: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(100);
    let d = std::fs::read(format!("{dir}/{name}.pdf")).unwrap();
    for _ in 0..3 {
        drop(black_box(pdfc_core::Document::load(&d).unwrap()));
    }
    ON.store(true, Ordering::Relaxed);
    let doc = pdfc_core::Document::load(&d).unwrap();
    drop(black_box(doc));
    ON.store(false, Ordering::Relaxed);
    let (evs, live, n) = LOG.with(|g| {
        let g = g.borrow();
        (g.0.clone(), g.1.len(), g.2)
    });
    let allocs = evs.iter().filter(|e| matches!(e, Ev::Alloc { .. })).count();
    let reallocs = evs
        .iter()
        .filter(|e| matches!(e, Ev::Realloc { .. }))
        .count();
    let bytes: usize = evs
        .iter()
        .map(|e| {
            if let Ev::Alloc { size, .. } = e {
                *size
            } else {
                0
            }
        })
        .sum();
    println!(
        "{name}: {allocs} allocs, {reallocs} reallocs, {bytes} bytes requested, {live} live after drop (ids {n})"
    );
    let mut slots = vec![(std::ptr::null_mut(), Layout::new::<u8>()); n];
    let (mut a, mut b, mut c) = (Vec::new(), Vec::new(), Vec::new());
    let reps = if d.len() > 100_000 { 4 } else { 40 };
    for _ in 0..rounds {
        let t = Instant::now();
        for _ in 0..reps {
            black_box(pdfc_core::Document::load(black_box(&d)).unwrap());
        }
        a.push(t.elapsed().as_secs_f64() * 1e6 / reps as f64);
        let t = Instant::now();
        for _ in 0..reps {
            replay(black_box(&evs), &mut slots);
        }
        b.push(t.elapsed().as_secs_f64() * 1e6 / reps as f64);
        let t = Instant::now();
        for _ in 0..reps {
            black_box(qpdf::QPdf::read_from_memory(black_box(&d)).unwrap());
        }
        c.push(t.elapsed().as_secs_f64() * 1e6 / reps as f64);
    }
    for v in [&mut a, &mut b, &mut c] {
        v.sort_by(f64::total_cmp);
    }
    let m = |v: &Vec<f64>| v[v.len() / 2];
    println!("  load+drop  min {:8.1} med {:8.1} us", a[0], m(&a));
    println!(
        "  allocs only min {:8.1} med {:8.1} us  ({:.0}% of load)",
        b[0],
        m(&b),
        100.0 * m(&b) / m(&a)
    );
    println!(
        "  qpdf       min {:8.1} med {:8.1} us  (1.5x target for ours: {:.1} us)",
        c[0],
        m(&c),
        m(&c) / 1.5
    );
}
