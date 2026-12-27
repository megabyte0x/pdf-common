//! Links the pinned HarfBuzz from `HARFBUZZ_LIB_DIR` (default /opt/refs/lib).

fn main() {
    println!("cargo:rerun-if-env-changed=HARFBUZZ_LIB_DIR");
    let dir = std::env::var("HARFBUZZ_LIB_DIR").unwrap_or_else(|_| "/opt/refs/lib".into());
    println!("cargo:rustc-link-search=native={dir}");
    println!("cargo:rustc-link-arg=-Wl,-rpath,{dir}");
    println!("cargo:rustc-link-lib=dylib=harfbuzz");
}
