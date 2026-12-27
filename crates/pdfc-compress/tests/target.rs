//! Tests for target-size compression search.
#![allow(clippy::unwrap_used)]

#[path = "../../pdfc-font/tests/common/mod.rs"]
mod common;

use pdfc_build::Builder;
use pdfc_compress::{
    CompressOptions, FontPolicy, ImagePolicy, TargetOptions, compress_to_size, compress_with,
};
use pdfc_ops::OpsError;

fn noisy_letter_pdf() -> Vec<u8> {
    let mut rng = common::Rng(0x5EED_CAFE_1234_5678);
    let w = 1600u32;
    let h = 1600u32;
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    for _ in 0..(w * h) {
        let v = rng.next();
        rgb.push((v & 0xFF) as u8);
        rgb.push(((v >> 8) & 0xFF) as u8);
        rgb.push(((v >> 16) & 0xFF) as u8);
    }
    let png = pdfc_png::encode(
        &rgb,
        w,
        h,
        &pdfc_png::EncodeOptions::new(pdfc_png::ColorType::Rgb),
    )
    .unwrap();
    let mut b = Builder::new();
    let page = b.add_page(612.0, 792.0).unwrap();
    let graphic = b.embed_png(&png).unwrap();
    b.graphic(page, &graphic, [0.0, 0.0, 612.0, 792.0]).unwrap();
    b.save().unwrap()
}

fn tiny_pdf() -> Vec<u8> {
    let mut b = Builder::new();
    let _page = b.add_page(612.0, 792.0).unwrap();
    b.save().unwrap()
}

#[test]
fn generous_target_succeeds_in_one_lossless_attempt() {
    let input = noisy_letter_pdf();
    let out = compress_to_size(&input, input.len(), &TargetOptions::default()).unwrap();
    assert!(out.met);
    assert!(out.bytes.len() <= input.len());
    assert_eq!(out.attempts.len(), 1);
    assert_eq!(out.attempts[0].dpi, None);
    assert_eq!(out.attempts[0].quality, None);
}

#[test]
fn mid_target_searches_quality_and_dpi() {
    let input = noisy_letter_pdf();
    let high = compress_with(
        &input,
        &CompressOptions {
            images: ImagePolicy::Dpi {
                dpi: 300,
                quality: 90,
            },
            fonts: FontPolicy {
                dedupe: true,
                subset: true,
            },
        },
    )
    .unwrap();
    let target = high.bytes.len() * 40 / 100;

    let out = compress_to_size(&input, target, &TargetOptions::default()).unwrap();
    assert!(out.met, "expected to meet target {target}");
    assert!(out.bytes.len() <= target);
    assert!(out.attempts.len() <= 12);

    let chosen = out
        .attempts
        .iter()
        .find(|a| a.bytes == out.bytes.len())
        .unwrap();
    assert!(
        chosen.quality.is_some_and(|q| q < 90) || chosen.dpi.is_some_and(|d| d < 300),
        "expected reduced quality or dpi, got {chosen:?}"
    );
}

#[test]
fn impossible_target_reports_unmet_with_two_attempts() {
    let input = noisy_letter_pdf();
    let out = compress_to_size(&input, 1_000, &TargetOptions::default()).unwrap();
    assert!(!out.met);
    assert_eq!(out.attempts.len(), 2);
    let min_bytes = out.attempts.iter().map(|a| a.bytes).min().unwrap();
    assert_eq!(out.bytes.len(), min_bytes);
}

#[test]
fn validates_bounds_and_attempt_limits() {
    let input = tiny_pdf();
    let base = TargetOptions::default();

    assert!(matches!(
        compress_to_size(&input, 0, &base),
        Err(OpsError::Invalid(_))
    ));
    assert!(matches!(
        compress_to_size(
            &input,
            100_000,
            &TargetOptions {
                dpi: (0, 300),
                ..base
            }
        ),
        Err(OpsError::Invalid(_))
    ));
    assert!(matches!(
        compress_to_size(
            &input,
            100_000,
            &TargetOptions {
                dpi: (300, 72),
                ..base
            }
        ),
        Err(OpsError::Invalid(_))
    ));
    assert!(matches!(
        compress_to_size(
            &input,
            100_000,
            &TargetOptions {
                dpi: (1, 2401),
                ..base
            }
        ),
        Err(OpsError::Invalid(_))
    ));
    assert!(matches!(
        compress_to_size(
            &input,
            100_000,
            &TargetOptions {
                quality: (0, 90),
                ..base
            }
        ),
        Err(OpsError::Invalid(_))
    ));
    assert!(matches!(
        compress_to_size(
            &input,
            100_000,
            &TargetOptions {
                quality: (1, 101),
                ..base
            }
        ),
        Err(OpsError::Invalid(_))
    ));
    assert!(
        compress_to_size(
            &input,
            100_000,
            &TargetOptions {
                dpi: (1, 2400),
                quality: (1, 100),
                ..base
            }
        )
        .is_ok()
    );
    assert!(matches!(
        compress_to_size(
            &input,
            100_000,
            &TargetOptions {
                max_attempts: 0,
                ..base
            }
        ),
        Err(OpsError::Invalid(_))
    ));
    assert!(matches!(
        compress_to_size(
            &input,
            100_000,
            &TargetOptions {
                max_attempts: 25,
                ..base
            }
        ),
        Err(OpsError::Invalid(_))
    ));

    // max_attempts == 24 is Ok.
    let ok24 = compress_to_size(
        &input,
        100_000,
        &TargetOptions {
            max_attempts: 24,
            ..base
        },
    )
    .unwrap();
    assert!(ok24.met);

    // max_attempts == 1 runs only the lossless probe; met reflects whether lossless fits.
    let ok1_met = compress_to_size(
        &input,
        input.len(),
        &TargetOptions {
            max_attempts: 1,
            ..base
        },
    )
    .unwrap();
    assert!(ok1_met.met);
    assert_eq!(ok1_met.attempts.len(), 1);
    assert_eq!(ok1_met.attempts[0].dpi, None);

    let ok1_unmet = compress_to_size(
        &input,
        10,
        &TargetOptions {
            max_attempts: 1,
            ..base
        },
    )
    .unwrap();
    assert!(!ok1_unmet.met);
    assert_eq!(ok1_unmet.attempts.len(), 1);
    assert_eq!(ok1_unmet.attempts[0].dpi, None);
}

#[test]
fn target_search_is_deterministic() {
    let input = noisy_letter_pdf();
    let opts = TargetOptions {
        max_attempts: 6,
        ..TargetOptions::default()
    };
    let a = compress_to_size(&input, 200_000, &opts).unwrap();
    let b = compress_to_size(&input, 200_000, &opts).unwrap();
    assert_eq!(a.bytes, b.bytes);
    assert_eq!(a.met, b.met);
    assert_eq!(a.attempts, b.attempts);
}
