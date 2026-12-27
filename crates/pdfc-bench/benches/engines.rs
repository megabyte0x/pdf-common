//! Head-to-head checks for the PDF engines added after Stage 2.
#![allow(missing_docs, clippy::expect_used)]

use pdfc_bench::harness::Harness;
#[path = "engines/bilevel.rs"]
mod bilevel;
#[path = "engines/color.rs"]
mod color;
#[path = "engines/jpx.rs"]
mod jpx;
#[path = "engines/shape.rs"]
mod shape;

fn main() {
    pdfc_bench::check_industry_refs();
    let mut h = Some(Harness::from_args());
    bilevel::run(&mut h);
    jpx::run(&mut h);
    color::run(&mut h);
    shape::run(&mut h);
    if let Some(h) = h {
        h.finish();
    }
}
