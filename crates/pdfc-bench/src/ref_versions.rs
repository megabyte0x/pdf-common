//! Runtime version verification for every linked C/C++ reference library
//! against the exact versions pinned in `docs/benchmarks/REFERENCES.md`.
//!
//! Catches keg-only / wrong-prefix mismatches (such as macOS's system zlib
//! 1.2.12 instead of Homebrew's zlib 1.4, or OpenSSL 4 instead of `openssl@3`)
//! before a benchmark times the wrong library.

#![allow(unsafe_code, clippy::print_stdout, clippy::panic)]

use std::ffi::{CStr, c_char, c_int};
use std::sync::Once;

/// Expected versions from `docs/benchmarks/REFERENCES.md`.
pub const EXPECTED_ZLIB: &str = "1.4";
/// Expected `OpenSSL` 3 version.
pub const EXPECTED_OPENSSL: &str = "3.5.10";
/// Expected `HarfBuzz` version.
pub const EXPECTED_HARFBUZZ: &str = "15.2.0";
/// Expected `FreeType` version.
pub const EXPECTED_FREETYPE: &str = "2.15.0";
/// Expected `LittleCMS` version.
pub const EXPECTED_LCMS2: &str = "2.20";
/// Expected `qpdf` version.
pub const EXPECTED_QPDF: &str = "12.4.4";
/// Expected `libjpeg-turbo` version.
pub const EXPECTED_LIBJPEG_TURBO: &str = "3.2.2";

unsafe extern "C" {
    fn hb_version_string() -> *const c_char;
    fn cmsGetEncodedCMMversion() -> c_int;
    fn FT_Library_Version(
        library: freetype::ffi::FT_Library,
        amajor: *mut c_int,
        aminor: *mut c_int,
        apatch: *mut c_int,
    );
}

/// Snapshot of every linked C/C++ reference library's version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Versions {
    /// Runtime `zlibVersion()`.
    pub zlib: String,
    /// Runtime `OpenSSL_version()` semantic version token (e.g. `"3.5.10"`).
    pub openssl: String,
    /// Runtime `hb_version_string()`.
    pub harfbuzz: String,
    /// Runtime `FT_Library_Version`.
    pub freetype: String,
    /// Runtime `cmsGetEncodedCMMversion()` formatted as `major.minor` (or `major.minor.patch`).
    pub lcms2: String,
    /// Runtime `qpdf_get_qpdf_version()`.
    pub qpdf: String,
    /// Build-time `pkg-config --modversion libturbojpeg`.
    pub libjpeg_turbo: String,
}

impl Versions {
    /// Queries every C/C++ reference library's version at runtime (and
    /// `libturbojpeg` from pkg-config at build time).
    #[must_use]
    pub fn query() -> Self {
        Self {
            zlib: zlib_version(),
            openssl: openssl_version(),
            harfbuzz: harfbuzz_version(),
            freetype: freetype_version(),
            lcms2: lcms2_version(),
            qpdf: qpdf::QPdf::library_version(),
            libjpeg_turbo: env!("PDFC_LIBJPEG_TURBO_VERSION").to_owned(),
        }
    }

    /// One-line summary suitable for printing at benchmark startup.
    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "ref libs: zlib={} openssl={} harfbuzz={} freetype={} lcms2={} qpdf={} libjpeg-turbo={}",
            self.zlib,
            self.openssl,
            self.harfbuzz,
            self.freetype,
            self.lcms2,
            self.qpdf,
            self.libjpeg_turbo,
        )
    }

    /// Checks every library version against `docs/benchmarks/REFERENCES.md`,
    /// returning a list of human-readable mismatches (empty on success).
    #[must_use]
    pub fn mismatches(&self) -> Vec<String> {
        let checks = [
            ("zlib", self.zlib.as_str(), EXPECTED_ZLIB),
            ("openssl", self.openssl.as_str(), EXPECTED_OPENSSL),
            ("harfbuzz", self.harfbuzz.as_str(), EXPECTED_HARFBUZZ),
            ("freetype", self.freetype.as_str(), EXPECTED_FREETYPE),
            ("lcms2", self.lcms2.as_str(), EXPECTED_LCMS2),
            ("qpdf", self.qpdf.as_str(), EXPECTED_QPDF),
            (
                "libjpeg-turbo",
                self.libjpeg_turbo.as_str(),
                EXPECTED_LIBJPEG_TURBO,
            ),
        ];
        let mut bad = Vec::new();
        for (name, actual, expected) in checks {
            if actual != expected {
                bad.push(format!("{name}: got {actual:?}, expected {expected:?}"));
            }
        }
        bad
    }
}

fn zlib_version() -> String {
    // SAFETY: `zlibVersion()` returns a static NUL-terminated ASCII string.
    unsafe {
        CStr::from_ptr(libz_sys::zlibVersion())
            .to_string_lossy()
            .into_owned()
    }
}

fn openssl_version() -> String {
    // `openssl::version::version()` wraps `OpenSSL_version(OPENSSL_VERSION)`,
    // e.g. `"OpenSSL 3.5.10 10 Feb 2026"`.
    let raw = openssl::version::version();
    raw.split_ascii_whitespace()
        .nth(1)
        .unwrap_or(raw)
        .to_owned()
}

fn harfbuzz_version() -> String {
    // SAFETY: `hb_version_string()` returns a static NUL-terminated ASCII string.
    unsafe {
        CStr::from_ptr(hb_version_string())
            .to_string_lossy()
            .into_owned()
    }
}

fn freetype_version() -> String {
    let lib = freetype::Library::init().expect("freetype init");
    let (mut major, mut minor, mut patch) = (0, 0, 0);
    // SAFETY: `lib.raw()` is a valid `FT_Library` handle and out-pointers are valid.
    unsafe {
        FT_Library_Version(lib.raw(), &raw mut major, &raw mut minor, &raw mut patch);
    }
    format!("{major}.{minor}.{patch}")
}

fn lcms2_version() -> String {
    // SAFETY: `cmsGetEncodedCMMversion()` is a pure function returning `M*1000 + m*10 + p`.
    let encoded = unsafe { cmsGetEncodedCMMversion() };
    let major = encoded / 1000;
    let minor = (encoded % 1000) / 10;
    let patch = encoded % 10;
    if patch == 0 {
        format!("{major}.{minor}")
    } else {
        format!("{major}.{minor}.{patch}")
    }
}

/// Prints a one-line summary of all linked C/C++ reference library versions
/// (at most once per process) and panics with a clear message if any differs
/// from `docs/benchmarks/REFERENCES.md`.
///
/// With `PDFC_BENCH_REFS=installed` in the environment a difference is printed
/// and not refused, for machines whose package manager has other releases.
pub fn check_and_print() {
    static PRINTED: Once = Once::new();
    let versions = Versions::query();
    let bad = versions.mismatches();
    let accept_installed = std::env::var_os("PDFC_BENCH_REFS").is_some_and(|v| v == "installed");
    assert!(
        bad.is_empty() || accept_installed,
        "C/C++ reference library version mismatch against docs/benchmarks/REFERENCES.md:\n  {}\n\
         Hint: set PKG_CONFIG_PATH=\"$(brew --prefix zlib)/lib/pkgconfig:$(brew --prefix openssl@3)/lib/pkgconfig\" \
         and OPENSSL_DIR=\"$(brew --prefix openssl@3)\" before building.",
        bad.join("\n  ")
    );
    PRINTED.call_once(|| {
        println!("{}", versions.summary());
        if !bad.is_empty() {
            println!(
                "ref libs that differ from REFERENCES.md: {}",
                bad.join("; ")
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_c_libraries_match_references_md() {
        let v = Versions::query();
        assert!(
            v.mismatches().is_empty(),
            "unexpected version mismatches: {:?}\nfull: {}",
            v.mismatches(),
            v.summary()
        );
        check_and_print();
    }

    #[test]
    fn detects_wrong_keg_only_versions() {
        let mut v = Versions::query();
        v.zlib = "1.2.12".to_owned();
        v.openssl = "4.1.1".to_owned();
        let bad = v.mismatches();
        assert_eq!(bad.len(), 2);
        assert!(bad[0].contains("zlib") && bad[0].contains("1.2.12"));
        assert!(bad[1].contains("openssl") && bad[1].contains("4.1.1"));
    }
}
