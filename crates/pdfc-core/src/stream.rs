//! Stream objects (ISO 32000-1 §7.3.8) and their decoded form.

use std::borrow::Cow;

use crate::dictionary::Dictionary;
use crate::error::Result;
use crate::filters;
use crate::object::Object;

/// Default cap on the decoded size of a single stream: 256 MiB.
pub const DEFAULT_MAX_DECODED_STREAM: usize = 256 << 20;

/// A stream: its dictionary plus the bytes exactly as stored in the file.
///
/// The lifetime `'a` is that of the buffer a document was parsed from:
/// a loaded stream borrows its body from that buffer instead of copying
/// it ([`Cow::Borrowed`]); streams built in memory, decrypted streams and
/// streams given new content own their bytes ([`Cow::Owned`]).
/// [`Stream::into_owned`] detaches a stream from the input buffer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stream<'a> {
    /// The stream dictionary (`/Length`, `/Filter`, `/DecodeParms`, ...).
    pub dict: Dictionary<'a>,
    /// The raw (still encoded) bytes between `stream` and `endstream`.
    /// After loading an encrypted document with the empty password these
    /// are the decrypted, but still filtered, bytes.
    pub content: Cow<'a, [u8]>,
}

/// Limits applied while decoding a stream's filter chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodeOptions {
    /// Maximum number of bytes any filter stage may produce.
    pub max_output: usize,
}

impl Default for DecodeOptions {
    fn default() -> Self {
        Self {
            max_output: DEFAULT_MAX_DECODED_STREAM,
        }
    }
}

/// The result of running a stream's filter chain.
#[derive(Clone, Debug, PartialEq)]
pub enum Decoded {
    /// Every filter was applied; these are the fully decoded bytes.
    Data(Vec<u8>),
    /// The chain reached an image codec (`DCTDecode`, `JPXDecode`,
    /// `CCITTFaxDecode`, `JBIG2Decode`) that this crate does not decode.
    /// `data` holds the input to that codec, i.e. the encoded image.
    Image {
        /// Bytes still encoded with `filter`.
        data: Vec<u8>,
        /// The image filter name, e.g. `DCTDecode`.
        filter: Vec<u8>,
        /// The `/DecodeParms` entry for that filter, if any.
        params: Option<Dictionary<'static>>,
    },
}

impl Decoded {
    /// The decoded bytes if the whole chain was applied.
    #[must_use]
    pub fn into_data(self) -> Option<Vec<u8>> {
        match self {
            Self::Data(data) => Some(data),
            Self::Image { .. } => None,
        }
    }
}

impl<'a> Stream<'a> {
    /// Creates a stream and sets its `/Length` to `content.len()`.
    #[must_use]
    pub fn new(mut dict: Dictionary<'a>, content: Vec<u8>) -> Self {
        dict.set("Length", content.len());
        Self {
            dict,
            content: Cow::Owned(content),
        }
    }

    /// Creates a stream whose body borrows `content` (no copy) and sets its
    /// `/Length` to `content.len()`.
    #[must_use]
    pub fn borrowed(mut dict: Dictionary<'a>, content: &'a [u8]) -> Self {
        dict.set("Length", content.len());
        Self {
            dict,
            content: Cow::Borrowed(content),
        }
    }

    /// Replaces the raw content and updates `/Length`.
    pub fn set_content(&mut self, content: Vec<u8>) {
        let length = content.len();
        match self.dict.get_mut(b"Length") {
            Ok(value) => *value = length.into(),
            Err(_) => self.dict.set("Length", length),
        }
        self.content = Cow::Owned(content);
    }

    /// `true` when the body is borrowed from the buffer the document was
    /// loaded from rather than owned.
    #[must_use]
    pub const fn is_borrowed(&self) -> bool {
        matches!(self.content, Cow::Borrowed(_))
    }

    /// Copies a borrowed body (and any borrowed data in the dictionary),
    /// detaching the stream from the input buffer.
    #[must_use]
    pub fn into_owned(self) -> Stream<'static> {
        Stream {
            dict: self.dict.into_owned(),
            content: Cow::Owned(self.content.into_owned()),
        }
    }

    /// The filter names in application order (empty when unfiltered).
    #[must_use]
    pub fn filters(&self) -> Vec<&[u8]> {
        match self.dict.get(b"Filter") {
            Ok(Object::Name(name)) => vec![name.as_slice()],
            Ok(Object::Array(items)) => items.iter().filter_map(|o| o.as_name().ok()).collect(),
            _ => Vec::new(),
        }
    }

    /// Runs the filter chain with the default limits.
    ///
    /// # Errors
    /// [`crate::Error::Filter`] when a filter's input is corrupt,
    /// [`crate::Error::Unsupported`] for an unknown filter, and
    /// [`crate::Error::Limit`] when the decoded size exceeds
    /// [`DEFAULT_MAX_DECODED_STREAM`].
    pub fn decoded_content(&self) -> Result<Decoded> {
        self.decode(&DecodeOptions::default())
    }

    /// Runs the filter chain with explicit limits.
    ///
    /// # Errors
    /// See [`Stream::decoded_content`].
    pub fn decode(&self, options: &DecodeOptions) -> Result<Decoded> {
        filters::decode_stream(self, options.max_output)
    }

    /// Compresses an unfiltered stream with `FlateDecode` if that makes it
    /// smaller. Streams that already have a filter are left untouched.
    pub fn compress(&mut self, level: u8) {
        if self.dict.has(b"Filter") {
            return;
        }
        let compressed = pdfc_flate::zlib_compress(&self.content, level);
        if compressed.len() < self.content.len() {
            self.dict.set("Filter", Object::name("FlateDecode"));
            self.dict.remove(b"DecodeParms");
            self.set_content(compressed);
        }
    }

    /// Compresses an unfiltered stream with `BrotliDecode` if that makes
    /// it smaller. Streams that already have a filter are left untouched.
    ///
    /// The filter is an extension to PDF 2.0 ("Brotli compression in PDF",
    /// PDF Association): a file that uses it should be PDF 2.0 and declare
    /// the extension in its catalog, and readers without it cannot read
    /// the stream. It is not allowed in inline images.
    #[cfg(feature = "brotli")]
    pub fn compress_brotli(&mut self) {
        if self.dict.has(b"Filter") {
            return;
        }
        let compressed = pdfc_brotli::compress(&self.content);
        if compressed.len() < self.content.len() {
            self.dict.set("Filter", Object::name("BrotliDecode"));
            self.dict.remove(b"DecodeParms");
            self.set_content(compressed);
        }
    }
}
