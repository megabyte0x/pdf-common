//! Compiles `shim.c` and links OpenJPEG and jbig2dec from `REFS_DIR`
//! (default `/opt/refs`).
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=shim.c");
    println!("cargo:rerun-if-env-changed=REFS_DIR");
    let refs = std::env::var("REFS_DIR").unwrap_or_else(|_| "/opt/refs".into());
    let out = std::env::var("OUT_DIR").expect("OUT_DIR");
    let object = format!("{out}/shim.o");
    let status = Command::new("cc")
        .args(["-O2", "-fPIC", "-c", "shim.c", "-o", &object])
        .arg(format!("-I{refs}/include"))
        .arg(format!("-I{refs}/include/openjpeg-2.5"))
        .status()
        .expect("cc");
    assert!(status.success());
    println!("cargo:rustc-link-arg={object}");
    println!("cargo:rustc-link-search=native={refs}/lib");
    println!("cargo:rustc-link-lib=static=jbig2dec");
    println!("cargo:rustc-link-lib=dylib=openjp2");
    println!("cargo:rustc-link-arg=-Wl,-rpath,{refs}/lib");
}
