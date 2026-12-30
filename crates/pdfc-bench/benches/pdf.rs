//! pdfc-core / pdfc-ops against qpdf 12.4.3 (target, `industry-refs`) and lopdf 0.48 (Rust context).
#![allow(missing_docs, clippy::expect_used)]

use std::hint::black_box;

use pdfc_bench::harness::{Harness, Throughput};
#[cfg(feature = "industry-refs")]
use pdfc_bench::qpdf_ref;
use pdfc_bench::{image_pdf, text_pdf};
use pdfc_core::{EncryptionAlgorithm, EncryptionSettings};

fn fixtures() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("text-40p", text_pdf(40, false)),
        ("text-40p-objstm", text_pdf(40, true)),
        ("text-400p", text_pdf(400, false)),
        ("image-6MiB", image_pdf(1448, 1448)),
    ]
}

fn load(h: &mut Harness, fixtures: &[(&str, Vec<u8>)]) {
    for (name, pdf) in fixtures {
        #[cfg(feature = "industry-refs")]
        {
            let ours_pages = pdfc_core::Document::load(pdf)
                .expect("load")
                .page_ids()
                .len();
            let qpdf_pages = qpdf_ref::load(pdf)
                .expect("qpdf load")
                .get_num_pages()
                .expect("pages");
            assert_eq!(ours_pages, qpdf_pages as usize, "load/{name} page count");
        }

        let mut group = h.group(format!("load/{name}"));
        group
            .throughput(Throughput::Bytes(pdf.len() as u64))
            .ours("pdfc-core", || {
                pdfc_core::Document::load(black_box(pdf)).expect("load")
            });
        #[cfg(feature = "industry-refs")]
        group.reference("qpdf", || {
            qpdf_ref::load(black_box(pdf)).expect("qpdf load")
        });
        group.context("lopdf", || {
            lopdf::Document::load_mem(black_box(pdf)).expect("load")
        });
    }
}

fn size_analysis(h: &mut Harness, fixtures: &[(&str, Vec<u8>)]) {
    for (name, pdf) in fixtures {
        #[cfg(feature = "industry-refs")]
        {
            let ours_info = pdfc_ops::analyze_pdf(pdf).expect("analyze");
            let qpdf_info = qpdf_ref::analyze_size(pdf).expect("qpdf analyze");
            assert_eq!(
                ours_info.images, qpdf_info.image_bytes,
                "size-analysis/{name} image bytes"
            );
        }

        let mut group = h.group(format!("size-analysis/{name}"));
        group.ours("pdfc-ops", || {
            pdfc_ops::analyze_pdf(black_box(pdf)).expect("analyze")
        });
        #[cfg(feature = "industry-refs")]
        group.reference("qpdf", || {
            qpdf_ref::analyze_size(black_box(pdf)).expect("qpdf analyze")
        });
        group.context("lopdf", || {
            pdfc_bench::baseline::size::analyze_pdf(black_box(pdf)).expect("analyze")
        });
    }
}

fn merge(h: &mut Harness, fixtures: &[(&str, Vec<u8>)]) {
    for (name, pdf) in fixtures {
        let inputs = [pdf.as_slice(), pdf.as_slice()];
        #[cfg(feature = "industry-refs")]
        {
            let ours_merged = pdfc_ops::merge_pdfs(&inputs).expect("merge");
            let qpdf_merged = qpdf_ref::merge_pdfs(&inputs).expect("qpdf merge");
            assert_eq!(
                pdfc_core::Document::load(&ours_merged)
                    .expect("load")
                    .page_ids()
                    .len(),
                pdfc_core::Document::load(&qpdf_merged)
                    .expect("load")
                    .page_ids()
                    .len(),
                "merge-2x/{name} page count"
            );
        }

        let mut group = h.group(format!("merge-2x/{name}"));
        group.sample_size(20).ours("pdfc-ops", || {
            pdfc_ops::merge_pdfs(black_box(&inputs)).expect("merge")
        });
        #[cfg(feature = "industry-refs")]
        group.reference("qpdf", || {
            qpdf_ref::merge_pdfs(black_box(&inputs)).expect("qpdf merge")
        });
        group.context("lopdf", || {
            pdfc_bench::baseline::merge::merge_pdfs(black_box(&inputs)).expect("merge")
        });
    }
}

fn rotate(h: &mut Harness, fixtures: &[(&str, Vec<u8>)]) {
    for (name, pdf) in fixtures {
        #[cfg(feature = "industry-refs")]
        {
            let ours_rot = pdfc_ops::rotate_pdf_right_angle(pdf, 90).expect("rotate");
            let qpdf_rot = qpdf_ref::rotate_pdf(pdf, 90).expect("qpdf rotate");
            assert_eq!(
                pdfc_core::Document::load(&ours_rot)
                    .expect("load")
                    .page_ids()
                    .len(),
                pdfc_core::Document::load(&qpdf_rot)
                    .expect("load")
                    .page_ids()
                    .len(),
                "rotate-90/{name} page count"
            );
        }

        let mut group = h.group(format!("rotate-90/{name}"));
        group.sample_size(20).ours("pdfc-ops", || {
            pdfc_ops::rotate_pdf_right_angle(black_box(pdf), 90).expect("rotate")
        });
        #[cfg(feature = "industry-refs")]
        group.reference("qpdf", || {
            qpdf_ref::rotate_pdf(black_box(pdf), 90).expect("qpdf rotate")
        });
        group.context("lopdf", || {
            pdfc_bench::baseline::rotate::rotate_pdf_right_angle(black_box(pdf), 90)
                .expect("rotate")
        });
    }
}

/// Loading a file that is encrypted with an empty user password, which
/// decrypts every string and stream on the way in. qpdf decrypts lazily, so
/// its side is the same call as in `load/*`.
fn load_encrypted(h: &mut Harness) {
    let plain = text_pdf(400, false);
    let document = pdfc_core::Document::load(&plain).expect("load");
    let algorithms = [
        ("aes256", EncryptionAlgorithm::Aes256),
        ("aes128", EncryptionAlgorithm::Aes128),
        ("rc4-128", EncryptionAlgorithm::Rc4_128),
    ];
    for (name, algorithm) in algorithms {
        let settings = EncryptionSettings {
            algorithm,
            seed: Some(b"load-encrypted bench".to_vec()),
            integrity_check: false,
            ..EncryptionSettings::aes256(b"", b"owner")
        };
        let pdf = document.save_encrypted(&settings).expect("encrypt");
        let opened = pdfc_core::Document::load(&pdf).expect("load");
        assert!(opened.was_encrypted() && !opened.is_encrypted());
        assert_eq!(opened.page_ids().len(), 400, "load-encrypted/{name}");

        let mut group = h.group(format!("load-encrypted/{name}-text-400p"));
        group
            .throughput(Throughput::Bytes(pdf.len() as u64))
            .ours("pdfc-core", || {
                pdfc_core::Document::load(black_box(&pdf)).expect("load")
            });
        #[cfg(feature = "industry-refs")]
        group.reference("qpdf", || {
            qpdf_ref::load(black_box(&pdf)).expect("qpdf load")
        });
    }
}

/// Checking a loaded document against the object model of PDF. No other
/// library here does the same job, so the race has only our side.
fn check_model(h: &mut Harness, fixtures: &[(&str, Vec<u8>)]) {
    for (name, pdf) in fixtures {
        let document = pdfc_core::Document::load(pdf).expect("load");
        let options = pdfc_check::Options::default();
        let report = pdfc_check::check(&document, &options);
        assert!(
            report.conforms(),
            "check-model/{name}: {:?}",
            report.findings.first()
        );
        let mut group = h.group(format!("check-model/{name}"));
        group.ours("pdfc-check", || {
            pdfc_check::check(black_box(&document), black_box(&options))
        });
    }
}

fn main() {
    pdfc_bench::check_industry_refs();
    let fixtures = fixtures();
    let mut h = Harness::from_args();
    load(&mut h, &fixtures);
    load_encrypted(&mut h);
    size_analysis(&mut h, &fixtures);
    merge(&mut h, &fixtures);
    rotate(&mut h, &fixtures);
    check_model(&mut h, &fixtures);
    h.finish();
}
