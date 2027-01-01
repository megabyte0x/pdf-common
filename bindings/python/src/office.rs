//! Word, Excel and `PowerPoint` files to PDF.

use pdfc_office::{Fonts, Limits};
use pyo3::prelude::*;
use pyo3::types::PyBytes;

use crate::failure::{Failure, run};
use crate::source::{Bytes, Source, to_python};

/// Most pages `max_pages` can ask for, as in `pdfc-office`.
const PAGES_MAX: usize = 10_000;
/// Most fonts for one conversion.
const FONTS_MAX: usize = 1024;

/// A TrueType or OpenType font for [`office_to_pdf`].
#[pyclass(module = "pdfc", frozen)]
pub(crate) struct Font {
    data: Bytes,
    family: String,
    bold: bool,
    italic: bool,
}

#[pymethods]
impl Font {
    #[new]
    #[pyo3(signature = (source, family="", *, bold=false, italic=false))]
    fn new(
        py: Python<'_>,
        source: Source,
        family: &str,
        bold: bool,
        italic: bool,
    ) -> PyResult<Self> {
        Ok(Self {
            data: run(py, || source.read())?,
            family: family.to_owned(),
            bold,
            italic,
        })
    }

    fn __repr__(&self) -> String {
        format!("<pdfc.Font {:?}>", self.family)
    }
}

/// Convert a DOCX, XLSX or PPTX file to PDF.
#[pyfunction]
#[pyo3(signature = (source, *, fonts=None, max_pages=500))]
pub(crate) fn office_to_pdf<'py>(
    py: Python<'py>,
    source: Source,
    fonts: Option<&Bound<'py, PyAny>>,
    max_pages: usize,
) -> PyResult<Bound<'py, PyBytes>> {
    if !(1..=PAGES_MAX).contains(&max_pages) {
        return Err(Failure::Value(format!("max_pages goes from 1 to {PAGES_MAX}")).into());
    }
    let mut given: Vec<Py<Font>> = Vec::new();
    if let Some(fonts) = fonts {
        for font in fonts.try_iter()? {
            if given.len() >= FONTS_MAX {
                return Err(Failure::Limit("fonts".to_owned()).into());
            }
            given.push(font?.extract()?);
        }
    }
    let faces: Vec<&Font> = given.iter().map(Py::get).collect();
    let pdf = run(py, || {
        let catalog = faces.iter().fold(Fonts::new(), |catalog, font| {
            catalog.add(&font.family, font.bold, font.italic, &font.data)
        });
        let limits = Limits {
            max_pages,
            ..Limits::DEFAULT
        };
        Ok(pdfc_office::convert_with(
            &source.read()?,
            &catalog,
            limits,
        )?)
    })?;
    to_python(py, &pdf)
}
