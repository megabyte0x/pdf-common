//! pdfc-ops page editing against qpdf 12.4.4 (target for split, extract,
//! delete, encrypt), pdf-lib 1.17.1 (target for stamp-text and n-up), and
//! lopdf 0.48 (Rust context), on a 400-page text PDF.
#![allow(missing_docs, clippy::expect_used)]

use std::fs;
use std::hint::black_box;
use std::path::Path;
use std::process::Command;

use pdfc_bench::harness::{Harness, Throughput};
#[cfg(feature = "industry-refs")]
use pdfc_bench::qpdf_ref;
use pdfc_bench::text_pdf;
use pdfc_core::{EncryptionSettings, Permissions};
use pdfc_ops::impose::{NupOptions, n_up};
use pdfc_ops::overlay::{OverlayOptions, overlay_pages};
use pdfc_ops::pages::{delete_pages, edit_bytes};
use pdfc_ops::stamp::{Anchor, TextStamp, stamp_text};
use pdfc_ops::subset::{PageSubsetter, split_single_pages};

const PAGES: usize = 400;

fn split(h: &mut Harness, pdf: &[u8]) {
    let mut group = h.group("split-singles/text-400p");
    group
        .throughput(Throughput::Bytes(pdf.len() as u64))
        .sample_size(5)
        .ours("pdfc-ops", || {
            split_single_pages(black_box(pdf)).expect("split")
        });
    #[cfg(feature = "industry-refs")]
    group.reference("qpdf", || {
        qpdf_ref::split_single_pages(black_box(pdf)).expect("qpdf split")
    });
    group.context("lopdf", || {
        pdfc_bench::baseline::editing::split_single_pages(black_box(pdf)).expect("split")
    });
}

fn extract(h: &mut Harness, pdf: &[u8]) {
    // Every fourth page: 100 pages spread over the document.
    let ours: Vec<usize> = (0..PAGES).step_by(4).collect();
    let theirs: Vec<u32> = ours.iter().map(|&i| i as u32 + 1).collect();
    let mut group = h.group("extract-100/text-400p");
    group.sample_size(20).ours("pdfc-ops", || {
        PageSubsetter::new(black_box(pdf))
            .and_then(|s| s.extract(&ours))
            .expect("extract")
    });
    #[cfg(feature = "industry-refs")]
    group.reference("qpdf", || {
        qpdf_ref::extract_pages(black_box(pdf), &ours).expect("qpdf extract")
    });
    group.context("lopdf", || {
        pdfc_bench::baseline::editing::extract_pages(black_box(pdf), &theirs).expect("extract")
    });
}

/// The strict copier behind `merge_pdfs`: four ranges of 100 pages each.
fn split_ranges(h: &mut Harness, pdf: &[u8]) {
    let ranges: Vec<std::ops::Range<u32>> = (0..4).map(|i| i * 100..(i + 1) * 100).collect();
    let parts = pdfc_ops::split::split_ranges(pdf, &ranges).expect("split ranges");
    assert_eq!(parts.len(), 4);
    for part in &parts {
        let pages = pdfc_core::Document::load(part).expect("load").page_ids();
        assert_eq!(pages.len(), 100, "split-ranges page count");
    }
    let mut group = h.group("split-ranges-4x100/text-400p");
    group
        .throughput(Throughput::Bytes(pdf.len() as u64))
        .sample_size(20)
        .ours("pdfc-ops", || {
            pdfc_ops::split::split_ranges(black_box(pdf), &ranges).expect("split ranges")
        });
    #[cfg(feature = "industry-refs")]
    group.reference("qpdf", || {
        (0..4_usize)
            .map(|i| {
                let pages: Vec<usize> = (i * 100..(i + 1) * 100).collect();
                qpdf_ref::extract_pages(black_box(pdf), &pages).expect("qpdf extract")
            })
            .collect::<Vec<_>>()
    });
}

fn delete(h: &mut Harness, pdf: &[u8]) {
    let ours: Vec<usize> = (1..PAGES).step_by(2).collect();
    let theirs: Vec<u32> = ours.iter().map(|&i| i as u32 + 1).collect();
    let mut group = h.group("delete-every-other/text-400p");
    group.sample_size(20).ours("pdfc-ops", || {
        edit_bytes(black_box(pdf), |doc| delete_pages(doc, &ours)).expect("delete")
    });
    #[cfg(feature = "industry-refs")]
    group.reference("qpdf", || {
        qpdf_ref::delete_pages(black_box(pdf), &ours).expect("qpdf delete")
    });
    group.context("lopdf", || {
        pdfc_bench::baseline::editing::delete_pages(black_box(pdf), &theirs).expect("delete")
    });
}

fn encrypt(h: &mut Harness, pdf: &[u8]) {
    let settings = EncryptionSettings {
        permissions: Permissions {
            copy: false,
            ..Permissions::ALL
        },
        ..EncryptionSettings::aes256(b"user", b"owner")
    };
    let key = [0x5A_u8; 32];
    let mut group = h.group("encrypt-aes256/text-400p");
    group
        .throughput(Throughput::Bytes(pdf.len() as u64))
        .sample_size(20)
        .ours("pdfc-ops", || {
            pdfc_ops::doc::open(black_box(pdf))
                .expect("open")
                .save_encrypted(&settings)
                .expect("encrypt")
        });
    #[cfg(feature = "industry-refs")]
    group.reference("qpdf", || {
        qpdf_ref::encrypt_aes256(black_box(pdf), "user", "owner").expect("qpdf encrypt")
    });
    group.context("lopdf", || {
        pdfc_bench::baseline::editing::encrypt_aes256(black_box(pdf), "user", "owner", &key)
            .expect("encrypt")
    });
    drop(group);

    // The two extensions to PDF 2.0: AES-GCM (ISO/TS 32003) with an
    // integrity code over the file (ISO/TS 32004), saved and opened again
    // with the code checked. No other library in this bench has them.
    let settings = EncryptionSettings {
        algorithm: pdfc_core::EncryptionAlgorithm::Aes256Gcm,
        integrity_check: true,
        ..settings
    };
    let sealed = pdfc_ops::doc::open(pdf)
        .expect("open")
        .save_encrypted(&settings)
        .expect("encrypt");
    let mut group = h.group("encrypt-aes256-gcm-with-code/text-400p");
    group
        .throughput(Throughput::Bytes(pdf.len() as u64))
        .sample_size(20)
        .ours("pdfc-ops", || {
            pdfc_ops::doc::open(black_box(pdf))
                .expect("open")
                .save_encrypted(&settings)
                .expect("encrypt")
        });
    drop(group);
    let mut group = h.group("open-aes256-gcm-check-code/text-400p");
    group
        .throughput(Throughput::Bytes(sealed.len() as u64))
        .sample_size(20)
        .ours("pdfc-ops", || {
            pdfc_ops::doc::open_with_password(black_box(&sealed), b"user")
                .expect("open")
                .page_ids()
                .len()
        });
}

fn run_pdf_lib(mode: &str, pdf: &[u8], expected_pages: usize, quick: bool) -> Option<f64> {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let node_modules = format!("{manifest_dir}/node_modules");
    if !Command::new("node")
        .env("NODE_PATH", &node_modules)
        .args(["-e", "require.resolve('pdf-lib')"])
        .output()
        .ok()?
        .status
        .success()
    {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("pdfc-editing-{mode}-{}", std::process::id()));
    fs::create_dir_all(&dir).ok()?;
    let input = dir.join("in.pdf");
    let output = dir.join("out.pdf");
    fs::write(&input, pdf).ok()?;
    let samples = if quick { "3" } else { "7" };
    let script = Path::new(manifest_dir).join("helpers/editing.cjs");
    let status = Command::new("node")
        .env("NODE_PATH", &node_modules)
        .arg(&script)
        .arg(mode)
        .arg(&input)
        .arg(&output)
        .arg(samples)
        .output()
        .ok()?;
    assert!(
        status.status.success(),
        "pdf-lib {mode} failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    let result_bytes = fs::read(&output).expect("pdf-lib output");
    let parsed = lopdf::Document::load_mem(&result_bytes).expect("valid pdf-lib output");
    assert_eq!(
        parsed.get_pages().len(),
        expected_pages,
        "pdf-lib {mode} page count"
    );
    if mode == "stamp" {
        let text = parsed.extract_text(&[1]).expect("extract stamped text");
        assert!(
            text.contains("CONFIDENTIAL"),
            "pdf-lib stamp missing CONFIDENTIAL"
        );
    }
    let _ = fs::remove_dir_all(&dir);
    String::from_utf8_lossy(&status.stdout).trim().parse().ok()
}

fn stamp(h: &mut Harness, pdf: &[u8]) {
    let mut stamp = TextStamp::new("CONFIDENTIAL");
    stamp.size_pt = 24.0;
    stamp.placement.anchor = Anchor::BottomLeft;
    stamp.placement.offset_pt = (72.0, 72.0);
    let mut group = h.group("stamp-text/text-400p");
    let quick = group.is_quick();
    group
        .sample_size(20)
        .ours("pdfc-ops", || {
            edit_bytes(black_box(pdf), |doc| stamp_text(doc, None, &stamp)).expect("stamp")
        })
        .reference_external("pdf-lib", || run_pdf_lib("stamp", pdf, PAGES, quick))
        .context("lopdf", || {
            pdfc_bench::baseline::editing::stamp_text(black_box(pdf), "CONFIDENTIAL", 72.0, 72.0)
                .expect("stamp")
        });
}

fn nup(h: &mut Harness, pdf: &[u8]) {
    let mut group = h.group("n-up-4/text-400p");
    let quick = group.is_quick();
    group
        .sample_size(20)
        .ours("pdfc-ops", || {
            edit_bytes(black_box(pdf), |doc| n_up(doc, &NupOptions::per_sheet(4))).expect("n-up")
        })
        .reference_external("pdf-lib", || {
            run_pdf_lib("nup", pdf, PAGES.div_ceil(4), quick)
        })
        .context("lopdf", || {
            pdfc_bench::baseline::editing::n_up_4(black_box(pdf)).expect("n-up")
        });
}

/// The best time in seconds of a few runs of the `qpdf` program laying
/// `over` on `pdf`. Its library offers no overlay to other languages, so
/// this includes starting the program and its files. `None` without `qpdf`.
fn run_qpdf_overlay(pdf: &[u8], over: &[u8], quick: bool) -> Option<f64> {
    let dir = std::env::temp_dir().join(format!("pdfc-overlay-{}", std::process::id()));
    fs::create_dir_all(&dir).ok()?;
    let (input, layer, output) = (
        dir.join("in.pdf"),
        dir.join("over.pdf"),
        dir.join("out.pdf"),
    );
    fs::write(&input, pdf).ok()?;
    fs::write(&layer, over).ok()?;
    let mut best = None;
    for _ in 0..if quick { 3 } else { 7 } {
        let start = std::time::Instant::now();
        let status = Command::new("qpdf")
            .arg(&input)
            .arg("--overlay")
            .arg(&layer)
            .arg("--")
            .arg("--object-streams=generate")
            .arg(&output)
            .status();
        let time = start.elapsed().as_secs_f64();
        if !status.is_ok_and(|status| status.success()) {
            best = None;
            break;
        }
        best = Some(best.map_or(time, |best: f64| best.min(time)));
    }
    let _ = fs::remove_dir_all(&dir);
    best
}

/// 400 pages drawn one by one on 400 others.
fn overlay(h: &mut Harness, pdf: &[u8]) {
    let mut group = h.group("overlay-pages/text-400p");
    let quick = group.is_quick();
    group
        .sample_size(20)
        .ours("pdfc-ops", || {
            let over = pdfc_ops::doc::open(black_box(pdf)).expect("open");
            let options = OverlayOptions::default();
            edit_bytes(black_box(pdf), |doc| overlay_pages(doc, &over, &options)).expect("overlay")
        })
        .reference_external("qpdf", || run_qpdf_overlay(pdf, pdf, quick));
}

/// One page rotated and saved as a revision after the original bytes,
/// as a signed file has to be saved. No reference library: qpdf rewrites.
fn append_revision(h: &mut Harness, pdf: &[u8]) {
    let mut group = h.group("append-revision/text-400p");
    group.sample_size(20).ours("pdfc-core", || {
        let mut document = pdfc_core::Document::load(black_box(pdf)).expect("load");
        let page = document.page_ids()[0];
        document
            .get_dictionary_mut(page)
            .expect("page")
            .set("Rotate", 90);
        let revised = document.save_incremental(pdf).expect("append");
        assert!(revised.len() > pdf.len());
        revised.len()
    });
}

/// A one-page form with `count` text fields, each with a value, none
/// drawn yet: the shape of a form filled in by a program.
fn form_pdf(count: usize) -> Vec<u8> {
    use pdfc_core::{Dictionary, Document, Object};
    let pdf = text_pdf(1, false);
    let mut document = Document::load(&pdf).expect("load").into_owned();
    let font = document.add_object(Dictionary::from_iter([
        ("Type", Object::name("Font")),
        ("Subtype", Object::name("Type1")),
        ("BaseFont", Object::name("Helvetica")),
        ("Encoding", Object::name("WinAnsiEncoding")),
    ]));
    let page = document.page_ids()[0];
    let mut fields = Vec::with_capacity(count);
    for index in 0..count {
        let (column, row) = (index % 4, index / 4);
        let left = 40 + column * 130;
        let bottom = 760 - row * 14;
        let rect: Vec<Object<'static>> = [left, bottom, left + 120, bottom + 12]
            .iter()
            .map(|&v| Object::from(v))
            .collect();
        let field = document.add_object(Dictionary::from_iter([
            ("Type", Object::name("Annot")),
            ("Subtype", Object::name("Widget")),
            ("FT", Object::name("Tx")),
            ("T", Object::string_literal(format!("field{index}"))),
            ("V", Object::string_literal(format!("Value number {index}"))),
            ("Rect", Object::Array(rect)),
            ("P", Object::Reference(page)),
        ]));
        fields.push(Object::Reference(field));
    }
    document
        .get_dictionary_mut(page)
        .expect("page")
        .set("Annots", Object::Array(fields.clone()));
    let resources = Dictionary::from_iter([(
        "Font",
        Dictionary::from_iter([("Helv", Object::Reference(font))]),
    )]);
    let form = document.add_object(Dictionary::from_iter([
        ("Fields", Object::Array(fields)),
        ("NeedAppearances", Object::Boolean(true)),
        ("DA", Object::string_literal("/Helv 0 Tf 0 g")),
        ("DR", Object::Dictionary(resources)),
    ]));
    let catalog = document
        .trailer
        .get(b"Root")
        .and_then(Object::as_reference)
        .expect("catalog");
    document
        .get_dictionary_mut(catalog)
        .expect("catalog")
        .set("AcroForm", Object::Reference(form));
    document.save()
}

/// Filling in a form: open it, set one field, draw all 200 and save. No
/// other library in this bench fills in forms.
fn fill_form(h: &mut Harness) {
    const FIELDS: usize = 200;
    let pdf = form_pdf(FIELDS);
    let mut group = h.group("fill-form/200-fields");
    group
        .throughput(Throughput::Bytes(pdf.len() as u64))
        .sample_size(20)
        .ours("pdfc-ops", || {
            let mut document = pdfc_ops::doc::open(black_box(&pdf)).expect("open");
            let value = pdfc_ops::forms::FieldValue::Text("Changed".to_owned());
            pdfc_ops::forms::set_field(&mut document, "field7", &value).expect("set");
            let report = pdfc_ops::forms::generate_appearances(&mut document).expect("draw");
            assert_eq!(report.widgets_drawn, FIELDS);
            pdfc_ops::doc::save(&document).len()
        });
}

fn main() {
    pdfc_bench::check_industry_refs();
    let pdf = text_pdf(PAGES, false);
    let mut h = Harness::from_args();
    split(&mut h, &pdf);
    extract(&mut h, &pdf);
    split_ranges(&mut h, &pdf);
    delete(&mut h, &pdf);
    encrypt(&mut h, &pdf);
    stamp(&mut h, &pdf);
    nup(&mut h, &pdf);
    overlay(&mut h, &pdf);
    append_revision(&mut h, &pdf);
    fill_form(&mut h);
    h.finish();
}
