//! Links the pinned OpenSSL 3.5.10 `libcrypto` (`OPENSSL_LIB_DIR`, default `/opt/refs/lib`).
fn main() {
    println!("cargo::rerun-if-env-changed=OPENSSL_LIB_DIR");
    let dir = std::env::var("OPENSSL_LIB_DIR").unwrap_or_else(|_| "/opt/refs/lib".into());
    println!("cargo::rustc-link-search=native={dir}");
    println!("cargo::rustc-link-lib=dylib=crypto");
}
