//! An open PDF, and its pages.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Duration;

use pdfc_compress::{CompressOptions, FontPolicy, ImagePolicy, PdfAProfile};
use pdfc_core::{Dictionary, ObjectId};
use pdfc_ops::boxes::{PageBox, page_box, page_size};
use pdfc_ops::doc as ops_doc;
use pdfc_ops::rotate::{Turn, rotate_pages};
use pdfc_ops::subset::PageSubsetter;
use pyo3::exceptions::{PyIndexError, PyTypeError};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PySlice, PyType};

use crate::encryption::Encryption;
use crate::failure::{Failure, Outcome, poisoned, run};
use crate::image::Image;
use crate::pdfa::{PdfaFinding, picture_pdf, profile, srgb_profile};
use crate::save::{prepare, refuse_signed};
use crate::source::{Bytes, Source, to_python};
use crate::text::{Glyph, TextSpan, VerticalMetrics, glyphs, spans, vertical_metrics};

/// Longest password looked at, in bytes, as in `pdfc-ops`.
const PASSWORD_BYTES_MAX: usize = ops_doc::PASSWORD_BYTES_MAX;
/// Steps up the page tree to find an inherited attribute.
const PAGE_TREE_DEPTH_MAX: usize = 256;
/// Most parts one `split` writes.
const SPLIT_PARTS_MAX: usize = 100_000;
/// A file with fewer bytes than this for each object number up to the
/// highest has gaps worth closing (see [`prepare`]).
const SPARSE_BYTES_MIN: usize = 8;
/// Largest picture `render` makes, in pixels (768 MiB of RGB).
const RENDER_PIXELS_MAX: f64 = (1_u32 << 28) as f64;
/// Longest time `render` can be given, in seconds (a day).
const RENDER_SECONDS_MAX: f64 = 86_400.0;

type Core = pdfc_core::Document<'static>;

/// What a document is made of. Shared by the Python objects that refer to
/// it. Locks are only taken without the GIL, so the two can't block each
/// other.
pub(crate) struct Inner {
    /// The file as it was given.
    file: Bytes,
    /// Its objects, and whether they were changed since.
    state: RwLock<State>,
    /// The same document for drawing, made when it is first needed and
    /// dropped when the document changes.
    viewer: Mutex<Option<Arc<pdfc_view::Document>>>,
    /// How far letters reach above and below the line, for each font name.
    metrics: OnceLock<HashMap<Vec<u8>, VerticalMetrics>>,
    /// The pages in order. Nothing here adds or removes one.
    pages: Vec<ObjectId>,
    was_encrypted: bool,
    was_repaired: bool,
}

struct State {
    core: Core,
    changed: bool,
}

impl Inner {
    fn open(source: &Source, password: Option<&str>) -> Outcome<Self> {
        let file = source.read()?;
        let mut core = pdfc_core::Document::load(&file)?;
        if core.is_encrypted() {
            unlock(&mut core, password)?;
        }
        let was_encrypted = core.was_encrypted();
        if was_encrypted {
            ops_doc::require_integrity(&core, &file)?;
            // The code fits only the bytes it was read from.
            core.trailer.remove(b"AuthCode");
        }
        let pages = core.page_ids();
        if pages.is_empty() {
            return Err(Failure::Invalid("the PDF has no pages".to_owned()));
        }
        let was_repaired = core.xref_recovery.is_some();
        let core = core.into_owned();
        Ok(Self {
            file,
            state: RwLock::new(State {
                core,
                changed: false,
            }),
            viewer: Mutex::new(None),
            metrics: OnceLock::new(),
            pages,
            was_encrypted,
            was_repaired,
        })
    }

    fn read(&self) -> Outcome<RwLockReadGuard<'_, State>> {
        self.state.read().map_err(|_| poisoned())
    }

    fn write(&self) -> Outcome<RwLockWriteGuard<'_, State>> {
        self.state.write().map_err(|_| poisoned())
    }

    /// The document as the bytes of an unencrypted PDF: the file itself
    /// while it still says the same, and written anew otherwise.
    pub(crate) fn bytes(&self) -> Outcome<Bytes> {
        let state = self.read()?;
        if state.changed || self.was_encrypted {
            return Ok(ops_doc::save(&state.core).into());
        }
        Ok(self.file.clone())
    }

    /// As [`Inner::bytes`], for the crates that refuse a damaged file and
    /// keep the object numbers: writing it anew is the repair.
    fn sound_bytes(&self) -> Outcome<Bytes> {
        let state = self.read()?;
        refuse_signed(&state.core)?;
        let sparse = state.core.max_id as usize > self.file.len() / SPARSE_BYTES_MIN;
        if self.was_repaired || sparse {
            return Ok(ops_doc::save(&prepare(&state.core)).into());
        }
        drop(state);
        self.bytes()
    }

    fn viewer(&self) -> Outcome<Arc<pdfc_view::Document>> {
        // Held while the document opens, so that threads don't open it
        // more than once.
        let mut slot = self.viewer.lock().map_err(|_| poisoned())?;
        if let Some(viewer) = &*slot {
            return Ok(Arc::clone(viewer));
        }
        let viewer = Arc::new(pdfc_view::Document::open(self.bytes()?.to_vec())?);
        *slot = Some(Arc::clone(&viewer));
        Ok(viewer)
    }

    /// Changes the document. `edit` must leave it as it was when it fails.
    /// It tells whether it changed anything.
    fn edit(&self, edit: impl FnOnce(&mut Core) -> Outcome<bool>) -> Outcome<()> {
        // In this order everywhere: a drawing waits for the lock on the
        // document only while it holds the one on the viewer.
        let mut viewer = self.viewer.lock().map_err(|_| poisoned())?;
        let mut state = self.write()?;
        if edit(&mut state.core)? {
            state.changed = true;
            *viewer = None;
        }
        Ok(())
    }

    fn metrics(&self, core: &Core) -> &HashMap<Vec<u8>, VerticalMetrics> {
        self.metrics.get_or_init(|| vertical_metrics(core))
    }

    fn save(&self, encryption: Option<&pdfc_core::EncryptionSettings>) -> Outcome<Vec<u8>> {
        let state = self.read()?;
        refuse_signed(&state.core)?;
        let ready = prepare(&state.core);
        drop(state);
        match encryption {
            None => Ok(ops_doc::save(&ready)),
            Some(settings) => Ok(ops_doc::save_encrypted(&ready, settings)?),
        }
    }
}

/// Tries `password` in each form a program may have stored it in.
fn unlock(core: &mut pdfc_core::Document<'_>, password: Option<&str>) -> Outcome<()> {
    let Some(password) = password else {
        // Loading has tried the empty password already. An error other than
        // a wrong password says that no password will do.
        return match core.decrypt(b"") {
            Err(pdfc_core::Error::Decryption(_)) | Ok(()) => {
                Err(Failure::Password("the PDF needs a password"))
            }
            Err(other) => Err(other.into()),
        };
    };
    if password.len() > PASSWORD_BYTES_MAX {
        return Err(Failure::Limit("password".to_owned()));
    }
    let mut forms: Vec<Vec<u8>> = Vec::with_capacity(3);
    // PDF 2.0 wants look-alike spellings made the same first. Not every
    // program does that, so the password as typed comes second.
    if let Ok(prepared) = pdfc_encoding::saslprep_query(password) {
        forms.push(prepared.into_owned().into_bytes());
    }
    forms.push(password.as_bytes().to_vec());
    // Encryption before PDF 2.0 stored one byte for each letter.
    if let Some(bytes) = latin1(password) {
        forms.push(bytes);
    }
    for form in &forms {
        match core.decrypt(form) {
            Ok(()) => return Ok(()),
            Err(pdfc_core::Error::Decryption(_)) => {}
            Err(other) => return Err(other.into()),
        }
    }
    Err(Failure::Password("incorrect password"))
}

/// `text` with one byte for each character, where that is possible.
pub(crate) fn latin1(text: &str) -> Option<Vec<u8>> {
    text.chars().map(|c| u8::try_from(c).ok()).collect()
}

/// An open PDF.
#[pyclass(module = "pdfc", frozen)]
pub(crate) struct Document {
    inner: Arc<Inner>,
}

impl Document {
    pub(crate) fn inner(&self) -> Arc<Inner> {
        Arc::clone(&self.inner)
    }

    fn page_count_now(&self) -> usize {
        self.inner.pages.len()
    }

    /// Page numbers from Python: 0 is the first page, -1 the last.
    fn index(&self, number: isize) -> Outcome<usize> {
        let count = self.page_count_now();
        let index = if number < 0 {
            count.checked_sub(number.unsigned_abs())
        } else {
            Some(number as usize)
        };
        index
            .filter(|&index| index < count)
            .ok_or_else(|| Failure::Index(format!("no page {number} in a PDF of {count} pages")))
    }

    /// The pages that an iterable of numbers stands for.
    fn indices(&self, numbers: &Bound<'_, PyAny>) -> PyResult<Vec<usize>> {
        let mut indices = Vec::new();
        for number in numbers.try_iter()? {
            if indices.len() >= pdfc_ops::range::MAX_SELECTED_PAGES {
                return Err(Failure::Limit("pages selected".to_owned()).into());
            }
            indices.push(self.index(number?.extract()?)?);
        }
        Ok(indices)
    }
}

#[pymethods]
impl Document {
    /// Open a PDF from a path, bytes or a binary file.
    #[classmethod]
    #[pyo3(signature = (source, *, password=None))]
    fn open(
        _class: &Bound<'_, PyType>,
        py: Python<'_>,
        source: Source,
        password: Option<&str>,
    ) -> PyResult<Self> {
        open(py, source, password)
    }

    /// How many pages the PDF has.
    #[getter]
    fn page_count(&self) -> usize {
        self.page_count_now()
    }

    /// Whether the file was encrypted. Saving writes it without encryption
    /// unless you ask for it.
    #[getter]
    fn is_encrypted(&self) -> bool {
        self.inner.was_encrypted
    }

    /// Whether the file was damaged and had to be repaired to be read.
    #[getter]
    fn is_repaired(&self) -> bool {
        self.inner.was_repaired
    }

    /// Whether the PDF carries a digital signature.
    #[getter]
    fn is_signed(&self, py: Python<'_>) -> PyResult<bool> {
        run(py, || Ok(ops_doc::is_signed(&self.inner.read()?.core)))
    }

    fn __len__(&self) -> usize {
        self.page_count_now()
    }

    fn __iter__(slf: &Bound<'_, Self>) -> Pages {
        Pages {
            document: slf.get().inner(),
            next: AtomicUsize::new(0),
        }
    }

    fn __getitem__(slf: &Bound<'_, Self>, key: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        let py = slf.py();
        let this = slf.get();
        let page = |index| Page {
            document: this.inner(),
            index,
        };
        if let Ok(slice) = key.cast::<PySlice>() {
            let range = slice.indices(this.page_count_now() as isize)?;
            let pages = (0..range.slicelength)
                .map(|step| page((range.start + step as isize * range.step) as usize))
                .collect::<Vec<_>>();
            return Ok(pages.into_pyobject(py)?.unbind());
        }
        let number = key.extract::<isize>().map_err(|error| {
            if error.is_instance_of::<PyTypeError>(py) {
                PyTypeError::new_err("pages are numbered with integers or slices")
            } else {
                PyIndexError::new_err("page number out of range")
            }
        })?;
        Ok(Py::new(py, page(this.index(number)?))?.into_any())
    }

    fn __repr__(&self) -> String {
        let count = self.page_count_now();
        let plural = if count == 1 { "" } else { "s" };
        format!("<pdfc.Document of {count} page{plural}>")
    }

    /// Turn pages clockwise, by a multiple of 90 degrees.
    #[pyo3(signature = (degrees, pages=None, *, absolute=false))]
    fn rotate(
        &self,
        py: Python<'_>,
        degrees: i32,
        pages: Option<&Bound<'_, PyAny>>,
        absolute: bool,
    ) -> PyResult<()> {
        if degrees % 90 != 0 {
            return Err(Failure::Value("pages turn by multiples of 90 degrees".to_owned()).into());
        }
        let pages = pages.map(|pages| self.indices(pages)).transpose()?;
        let turn = if absolute {
            Turn::To(degrees)
        } else {
            Turn::By(degrees)
        };
        run(py, || {
            self.inner.edit(|core| {
                refuse_signed(core)?;
                rotate_pages(core, pages.as_deref(), turn)?;
                Ok(true)
            })
        })
    }

    /// Remove the digital signatures, so that the PDF can be changed and
    /// saved. Returns how many were removed.
    fn remove_signatures(&self, py: Python<'_>) -> PyResult<usize> {
        run(py, || {
            let mut removed = 0;
            self.inner.edit(|core| {
                removed = ops_doc::remove_signatures(core)?;
                Ok(removed > 0)
            })?;
            Ok(removed)
        })
    }

    /// The PDF as bytes, written anew.
    #[pyo3(signature = (*, encryption=None))]
    fn to_bytes<'py>(
        &self,
        py: Python<'py>,
        encryption: Option<&Encryption>,
    ) -> PyResult<Bound<'py, PyBytes>> {
        let settings = encryption.map(Encryption::settings);
        let bytes = run(py, || self.inner.save(settings))?;
        to_python(py, &bytes)
    }

    /// Write the PDF to a file.
    #[pyo3(signature = (path, *, encryption=None))]
    fn save(&self, py: Python<'_>, path: PathBuf, encryption: Option<&Encryption>) -> PyResult<()> {
        let settings = encryption.map(Encryption::settings);
        run(py, || {
            // Made before the file is touched: a PDF that can't be saved
            // leaves what is there alone.
            let bytes = self.inner.save(settings)?;
            std::fs::write(&path, bytes).map_err(|error| Failure::io(error, &path))
        })
    }

    /// A new PDF with some of the pages, in the order you list them.
    fn extract<'py>(
        &self,
        py: Python<'py>,
        pages: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyBytes>> {
        let pages = self.indices(pages)?;
        if pages.is_empty() {
            return Err(Failure::Value("no pages selected".to_owned()).into());
        }
        let bytes = run(py, || {
            let core = self.inner.read()?.core.clone();
            Ok(PageSubsetter::from_document(core)?.extract(&pages)?)
        })?;
        to_python(py, &bytes)
    }

    /// Cut the PDF into several: every so many pages, or into the parts you
    /// list.
    #[pyo3(signature = (parts=None), text_signature = "($self, parts=1)")]
    fn split<'py>(
        &self,
        py: Python<'py>,
        parts: Option<&Bound<'py, PyAny>>,
    ) -> PyResult<Vec<Bound<'py, PyBytes>>> {
        let count = self.page_count_now();
        let every = match parts {
            None => Some(1),
            // A negative number is as wrong as 0.
            Some(parts) => parts
                .extract::<isize>()
                .ok()
                .map(|every| usize::try_from(every).unwrap_or(0)),
        };
        let parts: Vec<Vec<usize>> = match (every, parts) {
            (Some(0), _) => {
                return Err(Failure::Value("a part has at least one page".to_owned()).into());
            }
            (Some(every), _) => (0..count)
                .step_by(every)
                .map(|start| (start..count.min(start.saturating_add(every))).collect())
                .collect(),
            (None, Some(parts)) => {
                let mut lists = Vec::new();
                for part in parts.try_iter()? {
                    if lists.len() >= SPLIT_PARTS_MAX {
                        return Err(Failure::Limit("parts of a split".to_owned()).into());
                    }
                    lists.push(self.indices(&part?)?);
                }
                lists
            }
            (None, None) => Vec::new(),
        };
        if parts.len() > SPLIT_PARTS_MAX {
            return Err(Failure::Limit("parts of a split".to_owned()).into());
        }
        if parts.iter().any(Vec::is_empty) {
            return Err(Failure::Value("a part has at least one page".to_owned()).into());
        }
        let files = run(py, || {
            let core = self.inner.read()?.core.clone();
            let source = PageSubsetter::from_document(core)?;
            parts
                .iter()
                .map(|pages| Ok(source.extract(pages)?))
                .collect::<Outcome<Vec<_>>>()
        })?;
        files.iter().map(|file| to_python(py, file)).collect()
    }

    /// A smaller copy of the PDF, or the same when nothing could be saved.
    #[pyo3(signature = (*, dpi=None, quality=75, subset_fonts=true))]
    fn compress<'py>(
        &self,
        py: Python<'py>,
        dpi: Option<u16>,
        quality: u8,
        subset_fonts: bool,
    ) -> PyResult<Bound<'py, PyBytes>> {
        if !(1..=100).contains(&quality) {
            return Err(Failure::Value("quality goes from 1 to 100".to_owned()).into());
        }
        if dpi.is_some_and(|dpi| !(1..=2400).contains(&dpi)) {
            return Err(Failure::Value("dpi goes from 1 to 2400".to_owned()).into());
        }
        let options = CompressOptions {
            images: dpi.map_or(ImagePolicy::Lossless, |dpi| ImagePolicy::Dpi {
                dpi,
                quality,
            }),
            fonts: FontPolicy {
                dedupe: subset_fonts,
                subset: subset_fonts,
            },
        };
        let bytes = run(py, || {
            let file = self.inner.sound_bytes()?;
            Ok(pdfc_compress::compress_with(&file, &options)?.bytes)
        })?;
        to_python(py, &bytes)
    }

    /// The PDF as PDF/A, for archives.
    #[pyo3(signature = (level="2b", *, title=None, rasterize_dpi=None, icc_profile=None))]
    fn to_pdfa<'py>(
        &self,
        py: Python<'py>,
        level: &str,
        title: Option<&str>,
        rasterize_dpi: Option<u16>,
        icc_profile: Option<Source>,
    ) -> PyResult<Bound<'py, PyBytes>> {
        let profile: PdfAProfile = profile(level)?;
        if rasterize_dpi.is_some_and(|dpi| !(1..=600).contains(&dpi)) {
            return Err(Failure::Value("rasterize_dpi goes from 1 to 600".to_owned()).into());
        }
        let bytes = run(py, || {
            let icc = match &icc_profile {
                Some(source) => source.read()?,
                None => srgb_profile().into(),
            };
            let xmp = pdfc_compress::pdfa_xmp(profile, title, Some("pdfc"));
            let converted = if let Some(dpi) = rasterize_dpi {
                refuse_signed(&self.inner.read()?.core)?;
                let pictures = picture_pdf(&self.inner.viewer()?, self.inner.pages.len(), dpi)?;
                pdfc_compress::convert_pdfa(&pictures, profile, &icc, &xmp, &[])?
            } else {
                pdfc_compress::convert_pdfa(&self.inner.sound_bytes()?, profile, &icc, &xmp, &[])
                    .map_err(|error| Failure::from(error).or_rasterize())?
            };
            Ok(converted)
        })?;
        to_python(py, &bytes)
    }

    /// What keeps the file from being PDF/A, as far as pdfc checks it.
    #[pyo3(signature = (level="2b"))]
    fn check_pdfa(&self, py: Python<'_>, level: &str) -> PyResult<Vec<PdfaFinding>> {
        let profile = profile(level)?;
        run(py, || {
            // The file as it was given, unless it was changed since.
            let changed = self.inner.read()?.changed;
            let file = if changed {
                self.inner.bytes()?
            } else {
                self.inner.file.clone()
            };
            let report = pdfc_compress::preflight_pdfa(&file, profile)?;
            Ok(report.findings.into_iter().map(PdfaFinding::from).collect())
        })
    }
}

/// Opens a PDF.
pub(crate) fn open(py: Python<'_>, source: Source, password: Option<&str>) -> PyResult<Document> {
    let inner = run(py, || Inner::open(&source, password))?;
    Ok(Document {
        inner: Arc::new(inner),
    })
}

/// The pages of a document, one after the other.
#[pyclass(module = "pdfc", frozen)]
struct Pages {
    document: Arc<Inner>,
    next: AtomicUsize,
}

#[pymethods]
impl Pages {
    fn __iter__(slf: Py<Self>) -> Py<Self> {
        slf
    }

    fn __next__(&self) -> Option<Page> {
        let index = self.next.fetch_add(1, Ordering::Relaxed);
        if index >= self.document.pages.len() {
            return None;
        }
        Some(Page {
            document: Arc::clone(&self.document),
            index,
        })
    }
}

/// One page of a [`Document`].
#[pyclass(module = "pdfc", frozen)]
pub(crate) struct Page {
    document: Arc<Inner>,
    index: usize,
}

impl Page {
    fn with_core<T: Send>(
        &self,
        py: Python<'_>,
        look: impl FnOnce(&Core) -> Outcome<T> + Send,
    ) -> PyResult<T> {
        run(py, || look(&self.document.read()?.core))
    }

    fn rotation_in(&self, core: &Core) -> i64 {
        let mut node = core.get_dictionary(self.document.pages[self.index]).ok();
        for _ in 0..PAGE_TREE_DEPTH_MAX {
            let Some(dict) = node else { break };
            if let Some(angle) = integer(core, dict, b"Rotate") {
                return angle.rem_euclid(360) / 90 * 90;
            }
            node = dict
                .get(b"Parent")
                .ok()
                .and_then(|parent| core.dereference(parent).as_dict().ok());
        }
        0
    }
}

fn integer(core: &Core, dict: &Dictionary<'_>, key: &[u8]) -> Option<i64> {
    let value = dict.get(key).ok()?;
    if let Ok(id) = value.as_reference() {
        return core.get_object(id).ok()?.as_i64().ok();
    }
    value.as_i64().ok()
}

#[pymethods]
impl Page {
    /// Where the page is in the document: 0 for the first.
    #[getter]
    fn index(&self) -> usize {
        self.index
    }

    /// The visible part of the page in PDF coordinates: left, bottom,
    /// right, top, in points, before the page is turned.
    #[getter]
    fn bounds(&self, py: Python<'_>) -> PyResult<(f64, f64, f64, f64)> {
        self.with_core(py, |core| {
            let rect = page_box(core, self.index, PageBox::Crop)?;
            Ok((rect.x0, rect.y0, rect.x1, rect.y1))
        })
    }

    /// Width and height as shown, in points (1/72 inch).
    #[getter]
    fn size(&self, py: Python<'_>) -> PyResult<(f64, f64)> {
        self.with_core(py, |core| Ok(page_size(core, self.index)?))
    }

    /// How far the page is turned clockwise: 0, 90, 180 or 270.
    #[getter]
    fn rotation(&self, py: Python<'_>) -> PyResult<i64> {
        self.with_core(py, |core| Ok(self.rotation_in(core)))
    }

    fn __repr__(&self) -> String {
        format!("<pdfc.Page {}>", self.index)
    }

    /// The text of the page, with a line break after each line.
    #[pyo3(signature = (*, order="content"))]
    fn text(&self, py: Python<'_>, order: &str) -> PyResult<String> {
        let options = crate::text::options(order)?;
        self.with_core(py, |core| {
            let number = self.index as u32 + 1;
            Ok(pdfc_text::text_content(core, number, &options)?.text())
        })
    }

    /// Pieces of text in one font and size on one line, with their boxes.
    #[pyo3(signature = (*, order="content"))]
    fn spans(&self, py: Python<'_>, order: &str) -> PyResult<Vec<TextSpan>> {
        let options = crate::text::options(order)?;
        self.with_core(py, |core| {
            spans(
                core,
                self.index as u32 + 1,
                options,
                self.document.metrics(core),
            )
        })
    }

    /// Every glyph with its box, in the order the page draws them.
    fn glyphs(&self, py: Python<'_>) -> PyResult<Vec<Glyph>> {
        self.with_core(py, |core| {
            glyphs(
                core,
                self.document.pages[self.index],
                self.document.metrics(core),
            )
        })
    }

    /// Draw the page.
    #[pyo3(signature = (*, dpi=150.0, annotations=true, threads=0, timeout=Some(60.0)),
           text_signature = "($self, *, dpi=150.0, annotations=True, threads=0, timeout=60.0)")]
    fn render(
        &self,
        py: Python<'_>,
        dpi: f64,
        annotations: bool,
        threads: usize,
        timeout: Option<f64>,
    ) -> PyResult<Image> {
        if !(dpi.is_finite() && dpi > 0.0) {
            return Err(Failure::Value("dpi must be a number above 0".to_owned()).into());
        }
        let time_limit = match timeout {
            None => None,
            Some(seconds) if seconds > 0.0 && seconds <= RENDER_SECONDS_MAX => {
                Some(Duration::from_secs_f64(seconds))
            }
            Some(_) => {
                return Err(
                    Failure::Value("timeout goes from 0 to 86400 seconds".to_owned()).into(),
                );
            }
        };
        let bitmap = run(py, || {
            let viewer = self.document.viewer()?;
            let page = viewer.page(self.index + 1)?;
            let scale = dpi / 72.0;
            let (width, height) = page.size();
            let [width, height] = [width, height].map(|side| (side * scale).round().max(1.0));
            // Also false for NaN.
            let fits = width * height <= RENDER_PIXELS_MAX;
            if !fits {
                return Err(Failure::Limit(
                    "pixels of a drawn page; use a lower dpi".to_owned(),
                ));
            }
            let mut bitmap = pdfc_view::Bitmap {
                width: width as u32,
                height: height as u32,
                rgb: Vec::new(),
            };
            let options = pdfc_view::RenderOptions {
                threads,
                time_limit,
                refine: None,
                without_annotations: !annotations,
                scale: Some(scale),
            };
            if !viewer.render_in_time(&page, &mut bitmap, &options)? {
                return Err(Failure::Limit(
                    "time to draw the page; give a longer timeout".to_owned(),
                ));
            }
            Ok(bitmap)
        })?;
        Image::from_bitmap(py, &bitmap)
    }
}
