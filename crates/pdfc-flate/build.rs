//! Enables the AVX-512 / VPCLMULQDQ and ARM dot-product kernels when the compiler can
//! build them. ARM dot-product intrinsics require Rust 1.98.
//!
//! The `avx512*` and `vpclmulqdq` target features and their intrinsics were
//! stabilised in Rust 1.89, above this crate's MSRV of 1.88. Older compilers
//! build only the SSE4.1/PCLMULQDQ and AVX2 kernels and the portable code.

use std::process::Command;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-env-changed=RUSTC");
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let minor = Command::new(rustc)
        .arg("--version")
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .and_then(|version| {
            // "rustc 1.97.0 (...)" -> 97
            let mut parts = version.split_whitespace().nth(1)?.split('.');
            let major: u32 = parts.next()?.parse().ok()?;
            let minor: u32 = parts.next()?.parse().ok()?;
            (major == 1).then_some(minor)
        });
    println!("cargo::rustc-check-cfg=cfg(pdfc_dotprod)");
    if minor.is_some_and(|minor| minor >= 98) {
        println!("cargo::rustc-cfg=pdfc_dotprod");
    }
    if minor.is_some_and(|minor| minor >= 89) {
        println!("cargo::rustc-cfg=pdfc_avx512");
    }
}
