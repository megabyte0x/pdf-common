//! Malformed, truncated and bit-flipped inputs never panic: every
//! operation returns `Ok` or an error. The mutation loops are seeded and
//! bounded so the suite stays deterministic and fast.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::{Rng, flat_pdf, mutate, rich_pdf};
use pdfc_ops::{analyze_pdf, extract_pages, merge_pdfs, rotate_pdf_right_angle, split_ranges};

/// Runs every operation on `input`; the only requirement is not panicking
/// (and, when an operation succeeds, producing output that loads).
fn exercise(input: &[u8], good: &[u8]) {
    let _ = analyze_pdf(input);
    if let Ok(merged) = merge_pdfs(&[input]) {
        pdfc_core::Document::load(&merged).expect("merge output reloads");
    }
    let _ = merge_pdfs(&[good, input]);
    if let Ok(rotated) = rotate_pdf_right_angle(input, 90) {
        pdfc_core::Document::load(&rotated).expect("rotate output reloads");
    }
    let _ = extract_pages(input, &[0, 0]);
    let _ = split_ranges(input, &[0..1, 0..2]);
}

#[test]
fn every_prefix_of_a_small_file_is_handled() {
    let good = flat_pdf("t", "1.7", 2);
    for end in (0..good.len()).step_by(7) {
        exercise(&good[..end], &good);
    }
}

#[test]
fn random_mutations_of_classic_files_are_handled() {
    let good = rich_pdf("m", "1.7", false).bytes;
    let mut rng = Rng::new(0xC1A5_51C0);
    for _ in 0..1000 {
        let mutated = mutate(&good, &mut rng);
        exercise(&mutated, &good);
    }
}

#[test]
fn random_mutations_of_object_stream_files_are_handled() {
    let good = rich_pdf("m", "1.7", true).bytes;
    let mut rng = Rng::new(0x0B57_0B57);
    for _ in 0..1000 {
        let mutated = mutate(&good, &mut rng);
        exercise(&mutated, &good);
    }
}

#[test]
fn stacked_mutations_are_handled() {
    let good = rich_pdf("s", "1.7", false).bytes;
    let mut rng = Rng::new(0x5EED_5EED);
    for _ in 0..100 {
        let mut mutated = good.clone();
        for _ in 0..=rng.below(8) {
            mutated = mutate(&mutated, &mut rng);
        }
        exercise(&mutated, &good);
    }
}

#[test]
fn random_bytes_with_a_header_are_handled() {
    let good = flat_pdf("r", "1.7", 1);
    let mut rng = Rng::new(7);
    for length in [0_usize, 1, 16, 100, 1000] {
        let mut bytes = b"%PDF-1.7\n".to_vec();
        bytes.extend((0..length).map(|_| rng.next_u64() as u8));
        exercise(&bytes, &good);
    }
}

#[test]
fn random_merge_payloads_never_panic() {
    let mut rng = Rng::new(99);
    for _ in 0..2000 {
        let length = rng.below(48);
        let payload: Vec<u8> = (0..length)
            .map(|_| match rng.below(3) {
                0 => 0,
                1 => 1,
                _ => rng.next_u64() as u8,
            })
            .collect();
        let _ = pdfc_ops::unpack_inputs(&payload);
    }
}
