//! A drawn page.

use pdfc_png::{ColorType, EncodeOptions};
use pyo3::prelude::*;
use pyo3::types::PyBytes;

use crate::failure::{Failure, run};
use crate::source::to_python;

/// A picture with 8-bit red, green and blue for each pixel.
#[pyclass(module = "pdfc", frozen)]
pub(crate) struct Image {
    width: u32,
    height: u32,
    /// Rows from the top, without gaps. A Python object, so that handing it
    /// out is free.
    rgb: Py<PyBytes>,
}

impl Image {
    pub(crate) fn from_bitmap(py: Python<'_>, bitmap: &pdfc_view::Bitmap) -> PyResult<Self> {
        debug_assert_eq!(
            bitmap.rgb.len(),
            bitmap.width as usize * bitmap.height as usize * 3
        );
        Ok(Self {
            width: bitmap.width,
            height: bitmap.height,
            rgb: to_python(py, &bitmap.rgb)?.unbind(),
        })
    }

    /// Width, height and pixels.
    pub(crate) fn pixels(&self, py: Python<'_>) -> (u32, u32, Py<PyBytes>) {
        (self.width, self.height, self.rgb.clone_ref(py))
    }
}

#[pymethods]
impl Image {
    /// Width and height in pixels.
    #[getter]
    fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// The pixels: red, green and blue bytes, row by row from the top.
    #[getter]
    fn data(&self, py: Python<'_>) -> Py<PyBytes> {
        self.rgb.clone_ref(py)
    }

    /// The picture as a PNG file.
    fn to_png<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyBytes>> {
        let pixels = self.rgb.bind(py).as_bytes();
        let png = run(py, || {
            pdfc_png::encode(
                pixels,
                self.width,
                self.height,
                &EncodeOptions::new(ColorType::Rgb),
            )
            .map_err(|error| Failure::Internal(error.to_string()))
        })?;
        to_python(py, &png)
    }

    fn __repr__(&self) -> String {
        format!("<pdfc.Image {}x{}>", self.width, self.height)
    }
}
