//! pdfc-pptx against pptxgenjs, the JavaScript library it replaces.
//!
//! There is no Rust equivalent, so the reference runs in Node: the script
//! `benches/support/pptxgenjs_bench.js` builds the same deck many times and
//! reports its own time per deck (start-up excluded). Each row is skipped
//! when `node` or the `pptxgenjs` package is missing; see
//! `pdfc_bench::pptx_decks` for where the package is looked up.
#![allow(missing_docs, clippy::expect_used)]

use std::hint::black_box;

use pdfc_bench::harness::Harness;
use pdfc_bench::pptx_decks::{Assets, DECKS, build, run_pptxgenjs, scratch_dir};

fn main() {
    let assets = Assets::new();
    let dir = scratch_dir("bench");
    Assets::write_to(&dir).expect("write assets");
    let mut h = Harness::from_args();
    for deck in DECKS {
        let mut group = h.group(format!("pptx-{deck}"));
        group.sample_size(10);
        let iterations = match (group.is_quick(), deck) {
            (true, "table") => 5,
            (true, _) => 20,
            (false, "table") => 30,
            (false, _) => 100,
        };
        group
            .ours("pdfc-pptx", || {
                let pres = build(black_box(deck), &assets).expect("deck");
                pres.write().expect("write")
            })
            .reference_external("pptxgenjs", || {
                run_pptxgenjs(deck, iterations, &dir, None).map(|ms| ms / 1000.0)
            });
    }
    let _ = std::fs::remove_dir_all(&dir);
    h.finish();
}
