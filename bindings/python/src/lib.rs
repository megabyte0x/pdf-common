//! The Python package `pdfc`: a thin layer over the `pdfc-*` crates.
//!
//! Python sees this as `pdfc._pdfc`; `python/pdfc/__init__.py` passes on
//! what is public, and `python/pdfc/_pdfc.pyi` has the types and the
//! documentation. docs/PYTHON.md says why it is built this way.
//!
//! - Every call into a crate goes through [`failure::run`], which lets other
//!   Python threads run and turns errors and panics into exceptions.
//! - Limits are those of the crates, unless a constant here adds one.
//! - There is no `unsafe` code in this crate.

mod document;
mod encryption;
mod failure;
mod image;
mod merge;
mod ocr;
mod office;
mod pdfa;
mod save;
mod source;
mod text;

use pyo3::prelude::*;

/// Open a PDF from a path, bytes or a binary file.
#[pyfunction]
#[pyo3(signature = (source, *, password=None))]
fn open(
    py: Python<'_>,
    source: source::Source,
    password: Option<&str>,
) -> PyResult<document::Document> {
    document::open(py, source, password)
}

/// Panics, as a bug in a crate would.
#[cfg(feature = "panic-test")]
#[pyfunction]
#[allow(clippy::panic)]
fn panic(py: Python<'_>) -> PyResult<()> {
    failure::run(py, || panic!("a test"))
}

#[pymodule]
fn _pdfc(module: &Bound<'_, PyModule>) -> PyResult<()> {
    failure::register(module)?;
    module.add("__version__", env!("CARGO_PKG_VERSION"))?;
    module.add_function(wrap_pyfunction!(open, module)?)?;
    module.add_function(wrap_pyfunction!(merge::merge, module)?)?;
    module.add_function(wrap_pyfunction!(merge::merge_to_file, module)?)?;
    module.add_function(wrap_pyfunction!(office::office_to_pdf, module)?)?;
    #[cfg(feature = "panic-test")]
    module.add_function(wrap_pyfunction!(panic, module)?)?;
    module.add_class::<document::Document>()?;
    module.add_class::<document::Page>()?;
    module.add_class::<encryption::Encryption>()?;
    module.add_class::<image::Image>()?;
    module.add_class::<merge::MergeNote>()?;
    module.add_class::<ocr::OcrModel>()?;
    module.add_class::<ocr::OcrPage>()?;
    module.add_class::<ocr::OcrWord>()?;
    module.add_class::<office::Font>()?;
    module.add_class::<pdfa::PdfaFinding>()?;
    module.add_class::<text::Glyph>()?;
    module.add_class::<text::TextSpan>()?;
    Ok(())
}
