use pdfc_bench::{html::article_html, random_bytes, text_bytes, text_pdf};
use sha2::Digest as _;
use std::hint::black_box;
use std::io::Write as _;

pub(super) trait Measure {
    fn pair<A, B>(
        &mut self,
        group: String,
        ours: &str,
        run: impl FnMut() -> A,
        reference: &str,
        compare: impl FnMut() -> B,
    );
}

pub(super) fn sweep(h: &mut impl Measure) {
    for step in 0..6 {
        pages(h, 16 << step);
        bytes(h, 32768 << step);
    }
}

fn pages(h: &mut impl Measure, count: usize) {
    let pdf = text_pdf(count, false);
    h.pair(
        format!("load/{count}"),
        "pdfc-core",
        || pdfc_core::Document::load(black_box(&pdf)).expect("load"),
        "lopdf",
        || lopdf::Document::load_mem(black_box(&pdf)).expect("load"),
    );
    h.pair(
        format!("analyze/{count}"),
        "pdfc-ops",
        || pdfc_ops::analyze_pdf(black_box(&pdf)).expect("analyze"),
        "lopdf",
        || pdfc_bench::baseline::size::analyze_pdf(black_box(&pdf)).expect("analyze"),
    );
}

fn bytes(h: &mut impl Measure, size: usize) {
    let data = random_bytes(size);
    h.pair(
        format!("sha256/{}", data.len()),
        "pdfc-crypto",
        || pdfc_crypto::sha2::sha256(black_box(&data)),
        "sha2",
        || sha2::Sha256::digest(black_box(&data)),
    );
    let text = text_bytes(size);
    h.pair(
        format!("utf8/{}", text.len()),
        "pdfc-encoding",
        || pdfc_encoding::utf8_valid_up_to(black_box(&text)),
        "encoding_rs",
        || encoding_rs::Encoding::utf8_valid_up_to(black_box(&text)),
    );
    h.pair(
        format!("zlib/{}", text.len()),
        "pdfc-flate",
        || pdfc_flate::zlib_compress(black_box(&text), 6),
        "flate2",
        || {
            let mut encoder =
                flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(6));
            encoder.write_all(black_box(&text)).expect("compress");
            encoder.finish().expect("finish")
        },
    );
    let html = article_html(size);
    let ours = pdfc_sanitize::Sanitizer::new(pdfc_sanitize::Config::default());
    let reference = ammonia::Builder::default();
    h.pair(
        format!("article/{}", html.len()),
        "pdfc-sanitize",
        || ours.sanitize(black_box(&html)).expect("sanitize").len(),
        "ammonia",
        || reference.clean(black_box(&html)).to_string().len(),
    );
}
