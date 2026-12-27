//! Links system `harfbuzz`, `harfbuzz-subset`, and `lcms2` via pkg-config and
//! records the `libturbojpeg` pkg-config version when the `industry-refs`
//! feature is enabled.

#![allow(clippy::expect_used)]

fn main() {
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    if std::env::var_os("CARGO_FEATURE_INDUSTRY_REFS").is_none() {
        return;
    }
    pkg_config::Config::new()
        .atleast_version("10.0")
        .probe("harfbuzz")
        .expect("system harfbuzz via pkg-config");
    pkg_config::Config::new()
        .atleast_version("10.0")
        .probe("harfbuzz-subset")
        .expect("system harfbuzz-subset via pkg-config");
    pkg_config::Config::new()
        .atleast_version("2.0")
        .probe("lcms2")
        .expect("system lcms2 via pkg-config");
    let tj = pkg_config::Config::new()
        .atleast_version("3.0")
        .probe("libturbojpeg")
        .expect("system libturbojpeg via pkg-config");
    println!("cargo:rustc-env=PDFC_LIBJPEG_TURBO_VERSION={}", tj.version);
}
