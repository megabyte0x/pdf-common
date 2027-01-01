//! Reading text in pictures.

use pdfc_ocr::layout::PageSegMode;
use pdfc_ocr::{GrayImage, Lexicon, LexiconLimits, Limits, Model, Options, Orientation};
use pyo3::prelude::*;
use pyo3::pybacked::PyBackedBytes;

use crate::failure::{Failure, run};
use crate::image::Image;
use crate::source::Source;

/// Most threads one call starts.
const THREADS_MAX: usize = 64;

/// A Tesseract LSTM model, from a `.traineddata` file.
#[pyclass(module = "pdfc", frozen)]
pub(crate) struct OcrModel {
    model: Model,
    lexicon: Option<Lexicon>,
}

/// What to read: a drawn page, or an image file.
enum Picture {
    Drawn(u32, u32, PyBackedBytes),
    File(Source),
}

impl<'py> FromPyObject<'_, 'py> for Picture {
    type Error = PyErr;

    fn extract(object: Borrowed<'_, 'py, PyAny>) -> PyResult<Self> {
        if let Ok(image) = object.cast::<Image>() {
            let py = object.py();
            let (width, height, rgb) = image.get().pixels(py);
            return Ok(Self::Drawn(width, height, rgb.into_bound(py).into()));
        }
        Ok(Self::File(object.extract()?))
    }
}

#[pymethods]
impl OcrModel {
    #[new]
    #[pyo3(signature = (source, *, words=None))]
    fn new(py: Python<'_>, source: Source, words: Option<&Bound<'_, PyAny>>) -> PyResult<Self> {
        let lexicon = match words {
            None => None,
            Some(words) => {
                // Word by word, so that an endless iterable meets the limit.
                let mut builder = Lexicon::builder(LexiconLimits::default());
                for word in words.try_iter()? {
                    let word: String = word?.extract()?;
                    builder.insert(&word).map_err(Failure::from)?;
                }
                Some(builder.build().map_err(Failure::from)?)
            }
        };
        let model = run(py, || Ok(Model::from_bytes(&source.read()?)?))?;
        Ok(Self { model, lexicon })
    }

    /// Read the text in a picture.
    #[pyo3(signature = (image, *, layout="page", deskew=true, detect_rotation=false, threads=1))]
    fn recognize(
        &self,
        py: Python<'_>,
        image: Picture,
        layout: &str,
        deskew: bool,
        detect_rotation: bool,
        threads: usize,
    ) -> PyResult<OcrPage> {
        let mode = match layout {
            "page" => PageSegMode::Auto,
            "block" => PageSegMode::SingleBlock,
            "line" => PageSegMode::SingleLine,
            other => {
                return Err(Failure::Value(format!(
                    "layout is \"page\", \"block\" or \"line\", not {other:?}"
                ))
                .into());
            }
        };
        if !(1..=THREADS_MAX).contains(&threads) {
            return Err(Failure::Value(format!("threads goes from 1 to {THREADS_MAX}")).into());
        }
        let options = Options {
            mode,
            deskew,
            threads,
            ..Options::default()
        };
        let orientation = if detect_rotation {
            Orientation::auto()
        } else {
            Orientation::Off
        };
        let (page, rotation) = run(py, || {
            let limits = Limits::default();
            let gray = match &image {
                Picture::Drawn(width, height, rgb) => {
                    GrayImage::from_interleaved(*width, *height, 3, rgb, &limits)?
                }
                Picture::File(source) => pdfc_ocr::decode_image(&source.read()?, &limits)?,
            };
            Ok(pdfc_ocr::recognize_with(
                &self.model,
                &gray,
                &options,
                self.lexicon.as_ref(),
                orientation,
            )?)
        })?;
        Ok(OcrPage {
            page,
            rotation: rotation.degrees(),
        })
    }

    fn __repr__(&self) -> &'static str {
        "<pdfc.OcrModel>"
    }
}

/// What a model read in a picture.
#[pyclass(module = "pdfc", frozen)]
pub(crate) struct OcrPage {
    page: pdfc_ocr::Page,
    rotation: u16,
}

#[pymethods]
impl OcrPage {
    /// The text: a line for each line, and an empty one between blocks.
    #[getter]
    fn text(&self) -> String {
        self.page.text()
    }

    /// The words in reading order.
    #[getter]
    fn words(&self) -> Vec<OcrWord> {
        let lines = self
            .page
            .blocks
            .iter()
            .enumerate()
            .flat_map(|(block, content)| content.lines.iter().map(move |line| (block, line)));
        lines
            .enumerate()
            .flat_map(|(line, (block, content))| {
                content.words.iter().map(move |word| OcrWord {
                    text: word.text.clone(),
                    bounds: (word.bbox.x0, word.bbox.y0, word.bbox.x1, word.bbox.y1),
                    confidence: word.confidence,
                    line,
                    block,
                })
            })
            .collect()
    }

    /// How sure the model is of the words, on average: 0 to 100.
    #[getter]
    fn confidence(&self) -> f32 {
        self.page.mean_confidence()
    }

    /// How far the picture had to be turned clockwise to be upright: 0
    /// unless `detect_rotation` was on.
    #[getter]
    fn rotation(&self) -> u16 {
        self.rotation
    }

    /// How far the lines were tilted, in degrees.
    #[getter]
    fn skew(&self) -> f32 {
        self.page.skew_degrees
    }

    /// Width and height of the picture in pixels.
    #[getter]
    fn size(&self) -> (u32, u32) {
        (self.page.width, self.page.height)
    }

    /// The words and their places as an hOCR file.
    fn to_hocr(&self) -> String {
        self.page.to_hocr()
    }

    fn __repr__(&self) -> String {
        format!("<pdfc.OcrPage with {} words>", self.page.words().count())
    }
}

/// One word a model read.
#[pyclass(module = "pdfc", frozen, get_all)]
pub(crate) struct OcrWord {
    /// The word.
    text: String,
    /// Left, top, right and bottom in pixels, from the upper left corner.
    bounds: (u32, u32, u32, u32),
    /// How sure the model is: 0 to 100.
    confidence: f32,
    /// The line it is on, counted from 0 over the whole picture.
    line: usize,
    /// The block it is in, counted from 0.
    block: usize,
}

#[pymethods]
impl OcrWord {
    fn __repr__(&self) -> String {
        format!("<pdfc.OcrWord {:?} at {:?}>", self.text, self.bounds)
    }
}
