//! pdfc-sanitize against `ammonia` (Rust stand-in for `DOMPurify`).
#![allow(missing_docs, clippy::expect_used)]

use std::hint::black_box;

use pdfc_bench::harness::{Harness, Throughput};
use pdfc_bench::html::{article_html, hostile_html};

fn main() {
    let ours = pdfc_sanitize::Sanitizer::new(pdfc_sanitize::Config::default());
    let reference = ammonia::Builder::default();
    let inputs = [
        ("sanitize-article-100k", article_html(100_000)),
        ("sanitize-article-1m", article_html(1_000_000)),
        ("sanitize-hostile-200k", hostile_html(200_000)),
    ];
    let mut h = Harness::from_args();
    for (name, input) in &inputs {
        h.group(*name)
            .throughput(Throughput::Bytes(input.len() as u64))
            .ours("pdfc-sanitize", || {
                ours.sanitize(black_box(input)).expect("sanitize").len()
            })
            .reference("ammonia", || {
                reference.clean(black_box(input)).to_string().len()
            });
    }
    h.finish();
}
