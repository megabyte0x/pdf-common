//! Links the C libraries: `REFS_DIR` (default `/opt/refs`) holds zlib-ng,
//! libdeflate, simdutf and libwebp, `OPENSSL4_DIR` (default `/opt/ossl41`)
//! OpenSSL 4.
fn main() {
    println!("cargo:rerun-if-env-changed=REFS_DIR");
    println!("cargo:rerun-if-env-changed=OPENSSL4_DIR");
    let refs = std::env::var("REFS_DIR").unwrap_or_else(|_| "/opt/refs".into());
    let openssl = std::env::var("OPENSSL4_DIR").unwrap_or_else(|_| "/opt/ossl41".into());
    println!("cargo:rustc-link-arg={openssl}/lib/libcrypto.so");
    for library in ["libz-ng.a", "libdeflate.a", "libsimdutf.a", "libwebp.so"] {
        println!("cargo:rustc-link-arg={refs}/lib/{library}");
    }
    println!("cargo:rustc-link-lib=dylib=stdc++");
    println!("cargo:rustc-link-arg=-Wl,-rpath,{openssl}/lib,-rpath,{refs}/lib");
}
