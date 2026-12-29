//! Fonts: from a font dictionary to character codes, advances and outlines.
use crate::doc::Document;
use crate::obj::{Dict, Obj, Stream};
use crate::path::{Matrix, Path};
use std::sync::Arc;

/// One shown character.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Char {
    /// The character code.
    pub(crate) code: u32,
    /// Bytes the code took; word spacing applies to a one-byte 32.
    pub(crate) len: u8,
    /// What [`Font::outline`] takes. For Type 3, the character code.
    pub(crate) glyph: u32,
    /// Horizontal advance in text space units (thousandths already divided).
    pub(crate) width: f64,
    /// Vertical writing: advance (usually -1) and the position vector.
    pub(crate) vertical: f64,
    pub(crate) origin: [f64; 2],
}

/// A Type 3 font: its glyphs are content streams.
#[derive(Debug)]
pub(crate) struct Type3 {
    pub(crate) matrix: Matrix,
    pub(crate) resources: Obj,
    pub(crate) bbox: Option<[f64; 4]>,
    /// The procedure of each character code.
    pub(crate) procs: Vec<Option<Arc<Stream>>>,
}

/// A loaded font.
#[derive(Debug, Default)]
pub(crate) struct Font {
    pub(crate) vertical: bool,
    pub(crate) type3: Option<Type3>,
}

/// Fonts already loaded, shared by all the pages of a document.
#[derive(Debug, Default)]
pub(crate) struct FontCache {}

impl FontCache {
    /// The font of a dictionary, loaded once.
    pub(crate) fn get(&self, _doc: &Document, _dict: &Arc<Dict>) -> Arc<Font> {
        Arc::default()
    }
}

impl Font {
    /// Splits a string into characters.
    pub(crate) fn decode(&self, _text: &[u8], out: &mut Vec<Char>) {
        out.clear();
    }
    /// A glyph's outline in units of the em, y up; `None` when it is blank.
    pub(crate) fn outline(&self, _glyph: u32) -> Option<Arc<Path>> {
        None
    }
}
