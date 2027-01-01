//! Reading and changing whole pages.

use pdfc_core::Document;
use pdfc_ops::boxes::{crop_pages, page_sizes, scale_pages, scale_to_fit};
use pdfc_ops::doc::{self, SignaturePolicy};
use pdfc_ops::geom::Rect;
use pdfc_ops::merge::{MAX_MERGE_INPUTS, MergeError, MergeOptions, merge_pdfs_with};
use pdfc_ops::range::parse_page_range;
use pdfc_ops::size::{SizeError, analyze_document, analyze_pdf};
use pdfc_ops::subset::PageSubsetter;
use pdfc_ops::{Turn, rotate_pages};

use crate::failure::Failure;
use crate::wire::{Reader, Writer};

/// Most ranges in one request to split.
const SPLIT_RANGES_MAX: usize = 1 << 16;
/// Most pages that the parts of one split hold together: a range can name a
/// page again and again.
const SPLIT_PAGES_MAX: usize = 1 << 20;

/// Why a PDF is refused that has a signature.
const SIGNED: &str = "the PDF is signed, and changing it would break the signature";

/// Opens a PDF that is about to be changed.
pub(crate) fn open(pdf: &[u8], remove_signatures: bool) -> Result<Document<'_>, Failure> {
    let mut document = Document::load(pdf)?;
    if document.is_encrypted() || document.was_encrypted() {
        return Err(Failure::encrypted());
    }
    if doc::is_signed(&document) {
        if !remove_signatures {
            return Err(Failure::unsupported(SIGNED));
        }
        doc::remove_signatures(&mut document)?;
    }
    Ok(document)
}

/// Saves a changed PDF without what the change left over.
pub(crate) fn save(document: &mut Document<'_>) -> Vec<u8> {
    doc::remove_unused_objects(document);
    doc::save(document)
}

/// The pages a range names, counted from 0; `None` for all of them.
fn chosen(document: &Document<'_>, range: &str) -> Result<Option<Vec<usize>>, Failure> {
    if range.is_empty() {
        return Ok(None);
    }
    let count = document.page_ids().len();
    Ok(Some(parse_page_range(range, count)?))
}

pub(crate) fn info(request: &[u8]) -> Result<Vec<u8>, Failure> {
    let document = Document::load(request)?;
    if document.is_encrypted() {
        return Err(Failure::encrypted());
    }
    let pages = page_sizes(&document)?;
    let mut answer = Writer::default();
    answer.u8(document.was_encrypted().into());
    answer.u8(doc::is_signed(&document).into());
    answer.count(pages.len())?;
    for page in pages {
        answer.f64(page.width_pt);
        answer.f64(page.height_pt);
        answer.count(usize::from(page.rotation_deg))?;
    }
    Ok(answer.finish())
}

pub(crate) fn size(request: &[u8]) -> Result<Vec<u8>, Failure> {
    let document = Document::load(request)?;
    if document.is_encrypted() || document.was_encrypted() {
        return Err(Failure::encrypted());
    }
    let size = match analyze_document(&document) {
        // Written in several goes, or damaged: look at what it comes to.
        Err(SizeError::Unsupported(_)) => analyze_pdf(&doc::save(&document)),
        size => size,
    };
    let size = size.map_err(|error| match error {
        SizeError::Invalid(error) => error.into(),
        SizeError::Unsupported(what) => Failure::unsupported(what),
    })?;
    let mut answer = Writer::default();
    for bytes in [
        size.pages,
        size.images,
        size.fonts,
        size.page_content,
        size.metadata,
        size.other_streams,
    ] {
        answer.f64(bytes as f64);
    }
    Ok(answer.finish())
}

pub(crate) fn merge(request: &[u8]) -> Result<Vec<u8>, Failure> {
    let mut request = Reader::new(request);
    let remove_signatures = request.flag()?;
    let pdfs = request.list(MAX_MERGE_INPUTS, Reader::bytes)?;
    let options = MergeOptions {
        signatures: policy(remove_signatures),
        ..MergeOptions::default()
    };
    merge_pdfs_with(&pdfs, &options)
        .map(|merged| merged.bytes)
        .map_err(|error| {
            // Say which one it was, when one of them alone is the reason.
            for (pdf, number) in pdfs.iter().zip(1..) {
                if let Err(failure) = open(pdf, remove_signatures) {
                    return failure.at(format_args!("PDF {number}"));
                }
            }
            match error {
                MergeError::Unsupported(what) => Failure::unsupported(what),
                MergeError::Invalid(what) => Failure::invalid(what),
            }
        })
}

fn policy(remove_signatures: bool) -> SignaturePolicy {
    if remove_signatures {
        SignaturePolicy::Remove
    } else {
        SignaturePolicy::Reject
    }
}

pub(crate) fn split(request: &[u8]) -> Result<Vec<u8>, Failure> {
    let mut request = Reader::new(request);
    let remove_signatures = request.flag()?;
    let every = request.u32()? as usize;
    let ranges = if every == 0 {
        request.list(SPLIT_RANGES_MAX, Reader::text)?
    } else {
        Vec::new()
    };
    let source = PageSubsetter::from_document(open(request.rest(), remove_signatures)?)?;
    let pages: Vec<usize> = (0..source.page_count()).collect();
    let parts: Vec<Vec<usize>> = if every == 0 {
        let mut pages_left = SPLIT_PAGES_MAX;
        let mut parts = Vec::with_capacity(ranges.len());
        for range in ranges {
            let part = parse_page_range(range, pages.len())?;
            pages_left = pages_left
                .checked_sub(part.len())
                .ok_or_else(|| Failure::limit("too many pages in the parts"))?;
            parts.push(part);
        }
        parts
    } else {
        pages.chunks(every).map(<[usize]>::to_vec).collect()
    };
    if parts.is_empty() {
        return Err(Failure::invalid("there is nothing to split into"));
    }
    let mut answer = Writer::default();
    answer.count(parts.len())?;
    for part in parts {
        answer.bytes(&source.extract(&part)?)?;
    }
    Ok(answer.finish())
}

pub(crate) fn extract(request: &[u8]) -> Result<Vec<u8>, Failure> {
    let mut request = Reader::new(request);
    let remove_signatures = request.flag()?;
    let range = request.text()?;
    let source = PageSubsetter::from_document(open(request.rest(), remove_signatures)?)?;
    let pages = parse_page_range(range, source.page_count())?;
    Ok(source.extract(&pages)?)
}

pub(crate) fn rotate(request: &[u8]) -> Result<Vec<u8>, Failure> {
    let mut request = Reader::new(request);
    let remove_signatures = request.flag()?;
    let range = request.text()?;
    let upright = request.flag()?;
    let degrees = request.i32()?;
    let mut document = open(request.rest(), remove_signatures)?;
    let pages = chosen(&document, range)?;
    let turn = if upright {
        Turn::To(degrees)
    } else {
        Turn::By(degrees)
    };
    rotate_pages(&mut document, pages.as_deref(), turn)?;
    Ok(save(&mut document))
}

pub(crate) fn crop(request: &[u8]) -> Result<Vec<u8>, Failure> {
    let mut request = Reader::new(request);
    let remove_signatures = request.flag()?;
    let range = request.text()?;
    let rect = Rect::new(
        request.f64()?,
        request.f64()?,
        request.f64()?,
        request.f64()?,
    );
    let mut document = open(request.rest(), remove_signatures)?;
    let pages = chosen(&document, range)?;
    crop_pages(&mut document, pages.as_deref(), rect)?;
    Ok(save(&mut document))
}

pub(crate) fn scale(request: &[u8]) -> Result<Vec<u8>, Failure> {
    let mut request = Reader::new(request);
    let remove_signatures = request.flag()?;
    let range = request.text()?;
    let fit = request.flag()?;
    let (across, up) = (request.f64()?, request.f64()?);
    let mut document = open(request.rest(), remove_signatures)?;
    let pages = chosen(&document, range)?;
    let job = if fit { scale_to_fit } else { scale_pages };
    job(&mut document, pages.as_deref(), across, up)?;
    Ok(save(&mut document))
}
