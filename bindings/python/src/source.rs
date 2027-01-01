//! What Python code may hand over as a file: a path, bytes, an open binary
//! file, or a document that is already open.

use std::io::Read;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pyo3::exceptions::PyTypeError;
use pyo3::prelude::*;
use pyo3::pybacked::PyBackedBytes;
use pyo3::types::{PyByteArray, PyBytes, PyMemoryView, PyString};

use crate::document::{Document, Inner};
use crate::failure::{Failure, Outcome};

/// Most bytes read for one input (4 GiB, as far as PDF's classic
/// cross-reference tables are of use; without it a pipe that never ends
/// would fill the memory).
const INPUT_BYTES_MAX: u64 = 4 << 30;

/// The bytes of a file, shared and never copied.
#[derive(Clone)]
pub(crate) enum Bytes {
    /// A Python `bytes` object, which can't change.
    Python(Arc<PyBackedBytes>),
    /// Read or made by pdfc.
    Owned(Arc<Vec<u8>>),
}

impl Deref for Bytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Self::Python(bytes) => bytes,
            Self::Owned(bytes) => bytes,
        }
    }
}

impl From<Vec<u8>> for Bytes {
    fn from(bytes: Vec<u8>) -> Self {
        Self::Owned(Arc::new(bytes))
    }
}

/// An input whose bytes are at hand or still to be read.
pub(crate) enum Source {
    Bytes(Bytes),
    Path(PathBuf),
    Document(Arc<Inner>),
}

impl Source {
    /// The bytes, read now when they come from a file. Runs without the GIL.
    pub(crate) fn read(&self) -> Outcome<Bytes> {
        let bytes = match self {
            Self::Bytes(bytes) => bytes.clone(),
            Self::Path(path) => read_file(path)?,
            Self::Document(inner) => inner.bytes()?,
        };
        if bytes.len() as u64 > INPUT_BYTES_MAX {
            return Err(Failure::Limit("input bytes".to_owned()));
        }
        Ok(bytes)
    }
}

fn read_file(path: &Path) -> Outcome<Bytes> {
    let file = std::fs::File::open(path).map_err(|error| Failure::io(error, path))?;
    let length = file
        .metadata()
        .map_err(|error| Failure::io(error, path))?
        .len();
    if length > INPUT_BYTES_MAX {
        return Err(Failure::Limit("input bytes".to_owned()));
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(length as usize + 1)
        .map_err(|_| Failure::Limit("memory for the input".to_owned()))?;
    // One byte more than allowed, to tell "at the limit" from "over it".
    file.take(INPUT_BYTES_MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| Failure::io(error, path))?;
    Ok(bytes.into())
}

impl<'py> FromPyObject<'_, 'py> for Source {
    type Error = PyErr;

    fn extract(object: Borrowed<'_, 'py, PyAny>) -> PyResult<Self> {
        if let Ok(document) = object.cast::<Document>() {
            return Ok(Self::Document(document.get().inner()));
        }
        if let Ok(bytes) = object.cast::<PyBytes>() {
            return Ok(Self::python(bytes.to_owned()));
        }
        // These two can change under our feet, so they are copied.
        if let Ok(array) = object.cast::<PyByteArray>() {
            return Ok(Self::Bytes(array.to_vec().into()));
        }
        if object.is_instance_of::<PyMemoryView>() {
            let copy = object.call_method0("tobytes")?;
            return Ok(Self::python(copy.cast_into()?));
        }
        if object.is_instance_of::<PyString>() || object.hasattr("__fspath__")? {
            return Ok(Self::Path(object.extract()?));
        }
        if object.hasattr("read")? {
            let read = object.call_method0("read")?;
            let bytes = read.cast_into::<PyBytes>().map_err(|_| {
                PyTypeError::new_err(
                    "the file must be open in binary mode, as with open(path, \"rb\")",
                )
            })?;
            return Ok(Self::python(bytes));
        }
        Err(PyTypeError::new_err(format!(
            "expected a path, bytes, a binary file or a pdfc.Document, not {}",
            object.get_type().name()?
        )))
    }
}

impl Source {
    fn python(bytes: Bound<'_, PyBytes>) -> Self {
        Self::Bytes(Bytes::Python(Arc::new(bytes.into())))
    }
}

/// Results longer than this are copied without the GIL, in bytes.
const COPY_WITH_GIL_BYTES_MAX: usize = 1 << 20;

/// `bytes` as a Python object. Raises `MemoryError` where there is no room,
/// where `PyBytes::new` would panic.
pub(crate) fn to_python<'py>(py: Python<'py>, bytes: &[u8]) -> PyResult<Bound<'py, PyBytes>> {
    PyBytes::new_with(py, bytes.len(), |target| {
        if bytes.len() > COPY_WITH_GIL_BYTES_MAX {
            py.detach(|| target.copy_from_slice(bytes));
        } else {
            target.copy_from_slice(bytes);
        }
        Ok(())
    })
}
