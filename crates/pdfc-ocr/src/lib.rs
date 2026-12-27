//! Optical character recognition with Tesseract's LSTM models, written from
//! scratch in safe Rust (a few AVX2 routines aside) with no dependencies
//! beyond `pdfc-flate` and `pdfc-jpeg`.
//!
//! # Scope
//!
//! Replaces Tesseract OCR (as used through its JavaScript build) for
//! recognising printed text in page images:
//!
//! * **Models.** [`Model::from_bytes`] reads the `.traineddata` files of the
//!   `tessdata_fast` repository (8-bit integer LSTM networks) and of
//!   `tessdata_best` (float networks, quantized to 8 bits on load): the
//!   container's offset table, the serialized network graph (input,
//!   convolution, max-pooling, reconfiguration, fully connected, LSTM,
//!   summarizing LSTM, reversed, transposed, series and parallel layers),
//!   the unicharset and the recoder. The format was worked out from the
//!   model files; no Tesseract code was used.
//! * **Preprocessing** ([`preprocess`]): Otsu and Sauvola binarisation,
//!   speck removal, polarity detection, skew estimation by projection
//!   profiles with rotation, and upscaling of very small text (median
//!   component height under 6 pixels) before layout analysis.
//! * **Layout** ([`layout`]): 8-connected components, line finding,
//!   geometric word boxes, blocks and X-Y-cut reading order, with page
//!   segmentation modes for a whole page, a single block or a single line.
//! * **Recognition**: each line is scaled to the network's input height
//!   with the same black/white normalisation and feature layout as
//!   Tesseract, run through the network with 8-bit weights and activations,
//!   and decoded with a CTC beam search over recoder code sequences,
//!   optionally guided by a caller-built [`Lexicon`] prefix trie that
//!   retains unknown words.
//! * **Orientation** ([`recognize_with`]): optional quarter-turn detection
//!   ([`Orientation::Auto`]) scores capped line samples at all four quarter
//!   turns before deskewing, abstains on blank pages or ties, and maps all
//!   output boxes back through both transforms into input image coordinates.
//! * **Output** ([`Page`]): plain text, words with boxes and confidences,
//!   and hOCR.
//! * **Image input** ([`decode_image`]): PNG (all bit depths and colour
//!   types, non-interlaced and Adam7), JPEG (8-bit greyscale and YCbCr/RGB;
//!   EXIF orientation is ignored so coordinates match embedded PDF images)
//!   and binary or ASCII PGM/PPM/PBM.
//!
//! Not implemented: the legacy (non-LSTM) engine, reading DAWG word lists
//! stored inside `.traineddata` containers (callers supply a bounded
//! [`Lexicon`] instead), script detection, two-dimensional LSTM layers,
//! vertical text, and table or image region detection beyond dropping
//! non-text components.
//!
//! # Specifications
//!
//! Written from published descriptions, not from another implementation:
//!
//! * PNG: W3C Recommendation *Portable Network Graphics (PNG)
//!   Specification* (ISO/IEC 15948); JPEG: ITU-T Recommendation T.81
//!   (ISO/IEC 10918-1); Netpbm: the `pbm`, `pgm` and `ppm` format
//!   descriptions of the Netpbm project.
//! * Otsu, *A threshold selection method from gray-level histograms*,
//!   IEEE SMC 1979; Sauvola and Pietikäinen, *Adaptive document image
//!   binarization*, Pattern Recognition 2000.
//! * Nagy and Seth, *Hierarchical representation of optically scanned
//!   documents* (X-Y cut), ICPR 1984.
//! * Hochreiter and Schmidhuber, *Long short-term memory*, Neural
//!   Computation 1997; Graves et al., *Connectionist temporal
//!   classification*, ICML 2006.
//! * The `.traineddata` container and network serialization were read from
//!   the model files themselves, guided by the public documentation of the
//!   network specification language (VGSL) and of the training tools.
//!
//! # Examples
//!
//! ```no_run
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let model = pdfc_ocr::Model::from_bytes(&std::fs::read("eng.traineddata")?)?;
//! let image = pdfc_ocr::decode_image(&std::fs::read("page.png")?, &pdfc_ocr::Limits::default())?;
//! let lexicon = pdfc_ocr::Lexicon::from_words(
//!     ["hello", "world"],
//!     &pdfc_ocr::LexiconLimits::default(),
//! )?;
//! let (page, rotation) = pdfc_ocr::recognize_with(
//!     &model,
//!     &image,
//!     &pdfc_ocr::Options::default(),
//!     Some(&lexicon),
//!     pdfc_ocr::Orientation::auto(),
//! )?;
//! println!("rotation: {}°", rotation.degrees());
//! print!("{}", page.text());
//! for word in page.words() {
//!     println!("{} {:?} {:.0}", word.text, word.bbox, word.confidence);
//! }
//! # Ok(()) }
//! ```
//!
//! # Security
//!
//! * Model files and images are untrusted input: every count, size and
//!   offset is checked against [`Limits`] before it drives an allocation,
//!   the network graph is checked for consistent layer widths before use,
//!   recursion is bounded by the network depth limit, and malformed data
//!   returns an [`OcrError`], never a panic.
//! * The only `unsafe` code is in the AVX2 paths: calls into
//!   `#[target_feature]` functions after run-time feature detection (the
//!   integer matrix kernel and the activation and quantization loops), and
//!   unaligned vector loads and stores through fixed-size array references.
//!   Each carries a SAFETY comment; portable code runs on every other CPU
//!   and the tests compare the two.

mod binary;
mod codec;
mod components;
mod decode;
mod engine;
mod error;
mod image;
pub mod layout;
mod lexicon;
mod limits;
mod linerec;
mod model;
mod net;
mod output;
pub mod preprocess;

pub use binary::BinaryImage;
pub use codec::decode_image;
pub use components::{Component, Components, Run};
pub use engine::{
    Binarization, ORIENTATION_SAMPLE_LINES_MAX, Options, Orientation, OrientationOptions,
    recognize, recognize_with,
};
pub use error::OcrError;
pub use image::{GrayImage, Rect};
pub use lexicon::{Lexicon, LexiconBuilder, LexiconLimits};
pub use limits::Limits;
pub use linerec::Decoder;
pub use model::Model;
pub use output::{Block, Line, Page, Word};
pub use preprocess::Rotation;
