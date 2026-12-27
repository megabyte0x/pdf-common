//! Build script: tells the crate whether the compiler can build its
//! AVX-512 code paths (the VNNI matrix kernel and the 16-lane activation
//! loops).
//!
//! Those target features and their intrinsics became stable in Rust 1.89,
//! after this workspace's MSRV (1.88). On a newer compiler the script sets
//! `--cfg pdfc_avx512`; on 1.88 the crate still builds, with the AVX2 paths
//! and the portable fallbacks only.

use std::env;
use std::process::Command;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-env-changed=RUSTC");
    let rustc = env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let Ok(output) = Command::new(rustc).arg("--version").output() else {
        return;
    };
    let version = String::from_utf8_lossy(&output.stdout);
    // "rustc 1.89.0 (29483883e 2025-08-04)"
    let minor = version
        .split_whitespace()
        .nth(1)
        .and_then(|v| v.split('.').nth(1))
        .and_then(|m| m.parse::<u32>().ok());
    if minor.is_some_and(|m| m >= 89) {
        println!("cargo::rustc-cfg=pdfc_avx512");
    }
}
