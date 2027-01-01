//! Reading text.

use pdfc_core::Document;
use pdfc_ops::range::parse_page_range;
use pdfc_text::{TextOptions, text_content};

use crate::failure::Failure;
use crate::wire::{Reader, Writer};

pub(crate) fn extract(request: &[u8]) -> Result<Vec<u8>, Failure> {
    let mut request = Reader::new(request);
    let range = request.text()?;
    let document = Document::load(request.rest())?;
    if document.is_encrypted() {
        return Err(Failure::encrypted());
    }
    let count = document.page_ids().len();
    let pages = if range.is_empty() {
        (0..count).collect()
    } else {
        parse_page_range(range, count)?
    };
    let mut answer = Writer::default();
    answer.count(pages.len())?;
    for page in pages {
        let number = u32::try_from(page + 1).map_err(|_| Failure::limit("too many pages"))?;
        // One page that can't be read is no reason to keep the others back.
        let (text, error) = match text_content(&document, number, &TextOptions::new()) {
            Ok(content) => (content.text(), String::new()),
            Err(error) => (String::new(), error.to_string()),
        };
        answer.count(page + 1)?;
        answer.bytes(text.as_bytes())?;
        answer.bytes(error.as_bytes())?;
    }
    Ok(answer.finish())
}
