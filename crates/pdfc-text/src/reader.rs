//! Text of many pages of one document, reading each font once.
use crate::content::{TextContent, TextOptions};
use crate::font::Face;
use crate::{ExtractOptions, Sink, content, lines_text, run};
use pdfc_content::Page;
use pdfc_core::{Dictionary, Document, ObjectId, Result};
use std::collections::HashMap;

/// Most fonts kept between pages. Past it the next page starts afresh.
const FACES_MAX: usize = 256;
/// Most character mappings and widths kept between pages, over all fonts.
/// One page may read `FONT_ENTRIES_MAX` more before the limit is checked.
const FACE_ENTRIES_MAX: u32 = 1 << 20;
/// Most character mappings and widths one page's fonts may hold.
pub(crate) const FONT_ENTRIES_MAX: u32 = 131_072;

const _: () = assert!(FONT_ENTRIES_MAX < FACE_ENTRIES_MAX);

struct Cached<'a> {
    face: Face<'a>,
    /// What reading the font took from the page's entry budget.
    entries: u32,
}

/// Fonts already read, by the address of their dictionary. The document is
/// borrowed for `'a`, so an address keeps naming the same dictionary.
#[derive(Default)]
pub(crate) struct Faces<'a> {
    list: Vec<Cached<'a>>,
    index: HashMap<(*const Dictionary<'a>, bool), usize>,
    entries: u32,
}

impl<'a> Faces<'a> {
    /// Drops everything once the fonts kept reach a limit. Called between
    /// pages only, since a page refers to its fonts by position.
    pub(crate) fn start_page(&mut self) {
        if self.list.len() >= FACES_MAX || self.entries >= FACE_ENTRIES_MAX {
            self.list.clear();
            self.index.clear();
            self.entries = 0;
        }
        debug_assert_eq!(self.list.len(), self.index.len());
    }

    pub(crate) fn get(&self, position: usize) -> &Face<'a> {
        &self.list[position].face
    }

    /// The position of a font, read now if no earlier page needed it. Takes
    /// the same share of the page's `budget` either way, so that a page's
    /// result does not depend on the pages before it.
    pub(crate) fn select(
        &mut self,
        doc: &'a Document<'a>,
        font: &'a Dictionary<'a>,
        budget: &mut u32,
        lossy: bool,
    ) -> Result<usize> {
        let key = (std::ptr::from_ref(font), lossy);
        if let Some(&position) = self.index.get(&key)
            && let Some(left) = budget.checked_sub(self.list[position].entries)
        {
            *budget = left;
            return Ok(position);
        }
        // A font that no longer fits is read again for its own error.
        let before = *budget;
        let face = Face::read(doc, font, budget, lossy)?;
        debug_assert!(*budget <= before);
        let entries = before - *budget;
        let position = self.list.len();
        self.list.push(Cached { face, entries });
        self.index.insert(key, position);
        self.entries = self.entries.saturating_add(entries);
        Ok(position)
    }
}

/// Reads the text of a document's pages, keeping what the pages share.
///
/// [`crate::text_content`] and its siblings take one page at a time: each call
/// finds the page in the page tree and reads the page's fonts. For several
/// pages of one document this reader does both once. Its results, errors and
/// per-page limits are those of the single-page functions.
///
/// ```no_run
/// # fn main() -> pdfc_core::Result<()> {
/// # let bytes = Vec::new();
/// let document = pdfc_core::Document::load(&bytes)?;
/// let mut reader = pdfc_text::TextReader::new(&document);
/// for page in 1..=reader.page_count() {
///     println!("{}", reader.extract_text(page)?);
/// }
/// # Ok(())
/// # }
/// ```
pub struct TextReader<'a> {
    doc: &'a Document<'a>,
    pages: Vec<ObjectId>,
    faces: Faces<'a>,
}

impl<'a> TextReader<'a> {
    /// Lists the pages of `doc`. No font or content is read yet.
    #[must_use]
    pub fn new(doc: &'a Document<'a>) -> Self {
        Self {
            doc,
            pages: doc.page_ids(),
            faces: Faces::default(),
        }
    }

    /// Pages in the document.
    #[must_use]
    pub fn page_count(&self) -> u32 {
        u32::try_from(self.pages.len()).unwrap_or(u32::MAX)
    }

    /// Looks up a one-based page number, like [`Page::new`].
    /// # Errors
    /// Those of [`Page::new`].
    pub fn page(&self, number: u32) -> Result<Page<'a>> {
        let id = number
            .checked_sub(1)
            .and_then(|index| self.pages.get(index as usize));
        match id {
            Some(&id) => Page::from_id(self.doc, id),
            None => Page::new(self.doc, number),
        }
    }

    /// As [`crate::interpret`].
    /// # Errors
    /// Those of [`crate::interpret`].
    pub fn interpret(&mut self, page: &Page<'a>, sink: &mut impl Sink) -> Result<()> {
        run(page, &mut self.faces, sink, |_| None)
    }

    /// As [`crate::extract_text`].
    /// # Errors
    /// Those of [`crate::extract_text`].
    pub fn extract_text(&mut self, page: u32) -> Result<String> {
        self.extract_text_with(page, ExtractOptions::default())
    }

    /// As [`crate::extract_text_with`].
    /// # Errors
    /// Those of [`crate::extract_text_with`].
    pub fn extract_text_with(&mut self, page: u32, options: ExtractOptions) -> Result<String> {
        lines_text(&self.page(page)?, &mut self.faces, options)
    }

    /// As [`crate::text_content`].
    /// # Errors
    /// Those of [`crate::text_content`].
    pub fn text_content(&mut self, page: u32, options: &TextOptions) -> Result<TextContent> {
        content::page_content(&self.page(page)?, &mut self.faces, *options)
    }
}
