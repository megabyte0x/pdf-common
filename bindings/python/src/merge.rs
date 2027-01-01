//! Joining PDFs.

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use pdfc_ops::doc::SignaturePolicy;
use pdfc_ops::merge::{
    MAX_MERGE_INPUTS, MergeError, MergeNoteKind, MergeOptions, merge_fetched, merge_pdfs_with,
};
use pyo3::prelude::*;
use pyo3::types::PyBytes;

use crate::failure::{Failure, Outcome, run};
use crate::source::{Bytes, Source, to_python};

/// Names tried for the file a merge is written to before it is complete.
const NAMES_MAX: u32 = 1000;

fn options(remove_signatures: bool) -> MergeOptions {
    MergeOptions {
        signatures: if remove_signatures {
            SignaturePolicy::Remove
        } else {
            SignaturePolicy::Reject
        },
        ..MergeOptions::default()
    }
}

fn sources(list: &Bound<'_, PyAny>) -> PyResult<Vec<Source>> {
    let mut sources = Vec::new();
    for source in list.try_iter()? {
        if sources.len() >= MAX_MERGE_INPUTS {
            return Err(Failure::Limit(format!("{MAX_MERGE_INPUTS} inputs in one merge")).into());
        }
        sources.push(source?.extract()?);
    }
    if sources.is_empty() {
        return Err(Failure::Value("nothing to merge".to_owned()).into());
    }
    Ok(sources)
}

/// The failure of a merge, with the input that caused it: the first one
/// that can't be merged by itself either.
fn blame(
    error: MergeError,
    count: usize,
    options: MergeOptions,
    mut input: impl FnMut(usize) -> Outcome<Bytes>,
) -> Failure {
    for index in 0..count {
        let alone = match input(index) {
            Ok(bytes) => merge_pdfs_with(&[&bytes], &options),
            Err(failure) => return failure,
        };
        if let Err(error) = alone {
            return Failure::from(error).at_input(index);
        }
    }
    error.into()
}

/// Join PDFs into one and return it as bytes.
#[pyfunction]
#[pyo3(signature = (sources, *, remove_signatures=false))]
pub(crate) fn merge<'py>(
    py: Python<'py>,
    #[pyo3(from_py_with = sources)] sources: Vec<Source>,
    remove_signatures: bool,
) -> PyResult<Bound<'py, PyBytes>> {
    let options = options(remove_signatures);
    let merged = run(py, || {
        let inputs = sources
            .iter()
            .map(Source::read)
            .collect::<Outcome<Vec<_>>>()?;
        let slices: Vec<&[u8]> = inputs.iter().map(|input| &**input).collect();
        let merged = merge_pdfs_with(&slices, &options).map_err(|error| {
            blame(error, inputs.len(), options, |index| {
                Ok(inputs[index].clone())
            })
        })?;
        Ok(merged.bytes)
    })?;
    to_python(py, &merged)
}

/// Something a merge changed or repaired in one of its inputs.
#[pyclass(module = "pdfc", frozen, get_all)]
pub(crate) struct MergeNote {
    /// Which input, from 0.
    input: usize,
    /// What happened.
    kind: &'static str,
    /// How many, where the note counts something.
    count: Option<usize>,
}

#[pymethods]
impl MergeNote {
    fn __repr__(&self) -> String {
        let count = self
            .count
            .map_or(String::new(), |count| format!(" ({count})"));
        format!(
            "<pdfc.MergeNote input {}: {}{count}>",
            self.input, self.kind
        )
    }
}

impl From<pdfc_ops::merge::MergeNote> for MergeNote {
    fn from(note: pdfc_ops::merge::MergeNote) -> Self {
        let (kind, count) = match note.kind {
            MergeNoteKind::Recovered => ("recovered", None),
            MergeNoteKind::MissingObjects => ("missing-objects", None),
            MergeNoteKind::PageTreeRepaired => ("page-tree-repaired", None),
            MergeNoteKind::SignaturesRemoved(count) => ("signatures-removed", Some(count)),
            MergeNoteKind::XfaRemoved => ("xfa-removed", None),
            MergeNoteKind::FieldsRenamed(count) => ("fields-renamed", Some(count)),
            MergeNoteKind::ScriptsNotFollowed(count) => ("scripts-not-followed", Some(count)),
            MergeNoteKind::Untagged => ("untagged", None),
            MergeNoteKind::DocumentPartsRemoved => ("document-parts-removed", None),
            MergeNoteKind::CollectionRemoved => ("collection-removed", None),
            _ => ("other", None),
        };
        Self {
            input: note.input,
            kind,
            count,
        }
    }
}

/// Join PDFs into a file, one input in memory at a time.
#[pyfunction]
#[pyo3(signature = (sources, path, *, remove_signatures=false))]
pub(crate) fn merge_to_file(
    py: Python<'_>,
    #[pyo3(from_py_with = sources)] sources: Vec<Source>,
    path: PathBuf,
    remove_signatures: bool,
) -> PyResult<Vec<MergeNote>> {
    let options = options(remove_signatures);
    run(py, || {
        let (part, file) = PartFile::create(&path)?;
        // What went wrong with a file, kept apart because the merge only
        // passes on that something did.
        let mut unread = None;
        let mut target = Target {
            writer: BufWriter::with_capacity(1 << 20, file),
            error: None,
        };
        let fetch = |index: usize| match sources[index].read() {
            Ok(bytes) => Ok(bytes.to_vec()),
            Err(failure) => {
                unread = Some(failure);
                Err(std::io::Error::other("unreadable input"))
            }
        };
        let merged = merge_fetched(sources.len(), fetch, &options, &mut target);
        let flushed = target.writer.flush();
        if let Some(error) = target.error.take().or(flushed.err()) {
            return Err(Failure::io(error, &path));
        }
        if let Some(failure) = unread {
            return Err(failure);
        }
        let notes = merged
            .map_err(|error| blame(error, sources.len(), options, |index| sources[index].read()))?;
        drop(target);
        part.keep(&path)?;
        Ok(notes.into_iter().map(MergeNote::from).collect())
    })
}

/// Writes, and remembers the first thing that went wrong.
struct Target {
    writer: BufWriter<File>,
    error: Option<std::io::Error>,
}

impl Write for Target {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.writer.write(bytes).map_err(|error| self.keep(error))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.writer.flush().map_err(|error| self.keep(error))
    }
}

impl Target {
    fn keep(&mut self, error: std::io::Error) -> std::io::Error {
        let kind = error.kind();
        if kind != std::io::ErrorKind::Interrupted {
            self.error.get_or_insert(error);
        }
        kind.into()
    }
}

/// A file next to the one that is wanted, which takes its place when it is
/// complete. So a failed merge leaves no half a PDF, and a merge can write
/// over one of its own inputs. Deleted unless kept.
struct PartFile(Option<PathBuf>);

impl PartFile {
    fn create(path: &Path) -> Outcome<(Self, File)> {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let Some(name) = path.file_name() else {
            return Err(Failure::Value("the output path names no file".to_owned()));
        };
        for _ in 0..NAMES_MAX {
            let number = NUMBER.fetch_add(1, Ordering::Relaxed);
            let mut part = std::ffi::OsString::from(".");
            part.push(name);
            part.push(format!(".{}-{number}.part", std::process::id()));
            let part = path.with_file_name(part);
            match OpenOptions::new().write(true).create_new(true).open(&part) {
                Ok(file) => return Ok((Self(Some(part)), file)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(Failure::io(error, path)),
            }
        }
        Err(Failure::Limit("names for an unfinished file".to_owned()))
    }

    fn keep(mut self, path: &Path) -> Outcome<()> {
        if let Some(part) = &self.0 {
            std::fs::rename(part, path).map_err(|error| Failure::io(error, path))?;
        }
        self.0 = None;
        Ok(())
    }
}

impl Drop for PartFile {
    fn drop(&mut self) {
        if let Some(part) = &self.0 {
            // Nothing to be done where even this fails.
            let _ = std::fs::remove_file(part);
        }
    }
}
