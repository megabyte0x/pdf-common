//! Industry-standard `qpdf` 12.4.3 reference operations for PDF load,
//! merge, rotate, size analysis, split, extract, delete and encrypt.

#![allow(clippy::missing_errors_doc)]

use qpdf::{
    EncryptionParams, EncryptionParamsR6, PrintPermission, QPdf, QPdfObjectLike, QPdfObjectType,
    QPdfScalar, QPdfStream,
};

/// Loads a PDF from memory with `qpdf`.
pub fn load(pdf: &[u8]) -> qpdf::Result<QPdf> {
    QPdf::read_from_memory(pdf)
}

/// Summary of PDF size breakdown computed via `qpdf`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SizeSummary {
    /// Number of pages in the document.
    pub page_count: u32,
    /// Total raw stream bytes across all indirect stream objects.
    pub stream_bytes: u64,
    /// Image stream bytes (`/Subtype /Image`).
    pub image_bytes: u64,
    /// Font stream bytes (`/FontFile*` / `/Subtype /Type1C` / `/CIDFontType0C`).
    pub font_bytes: u64,
}

/// Walks the PDF's objects via `qpdf` to compute page count and stream byte totals.
pub fn analyze_size(pdf: &[u8]) -> qpdf::Result<SizeSummary> {
    let doc = QPdf::read_from_memory(pdf)?;
    let page_count = doc.get_num_pages()?;
    let max_id = doc
        .get_trailer()
        .and_then(|t| t.get("/Size"))
        .map_or(0, |o| QPdfScalar::from(o).as_i64().max(0) as u32);
    let mut summary = SizeSummary {
        page_count,
        ..SizeSummary::default()
    };
    for id in 1..max_id {
        let Some(obj) = doc.get_object_by_id(id, 0) else {
            continue;
        };
        if obj.get_type() != QPdfObjectType::Stream {
            continue;
        }
        let dict = QPdfStream::from(obj).get_dictionary();
        let len = dict
            .get("/Length")
            .map_or(0, |l| QPdfScalar::from(l).as_i64().max(0) as u64);
        summary.stream_bytes += len;
        if let Some(sub) = dict.get("/Subtype") {
            let name = sub.as_name();
            if name == "/Image" {
                summary.image_bytes += len;
            } else if matches!(name.as_str(), "/Type1C" | "/CIDFontType0C" | "/OpenType") {
                summary.font_bytes += len;
            }
        }
    }
    Ok(summary)
}

/// Merges multiple PDFs in order using `qpdf`.
pub fn merge_pdfs(inputs: &[&[u8]]) -> qpdf::Result<Vec<u8>> {
    let dst = QPdf::empty();
    for input in inputs {
        let src = QPdf::read_from_memory(input)?;
        for page in src.get_pages()? {
            dst.add_page(page, false)?;
        }
    }
    dst.writer().write_to_memory()
}

/// Rotates every page by `degrees` (a multiple of 90) using `qpdf`.
pub fn rotate_pdf(pdf: &[u8], degrees: i64) -> qpdf::Result<Vec<u8>> {
    let doc = QPdf::read_from_memory(pdf)?;
    for page in doc.get_pages()? {
        let current = page
            .get("/Rotate")
            .map_or(0, |r| QPdfScalar::from(r).as_i64());
        let next = (current + degrees).rem_euclid(360);
        page.set("/Rotate", doc.new_integer(next));
    }
    doc.writer().write_to_memory()
}

/// Splits a PDF into one single-page PDF per page using `qpdf`.
pub fn split_single_pages(pdf: &[u8]) -> qpdf::Result<Vec<Vec<u8>>> {
    let src = QPdf::read_from_memory(pdf)?;
    let pages = src.get_pages()?;
    let mut out = Vec::with_capacity(pages.len());
    for page in pages {
        let single = QPdf::empty();
        single.add_page(page, false)?;
        out.push(single.writer().write_to_memory()?);
    }
    Ok(out)
}

/// Extracts the given 0-based page indices into a new PDF using `qpdf`.
pub fn extract_pages(pdf: &[u8], indices: &[usize]) -> qpdf::Result<Vec<u8>> {
    let src = QPdf::read_from_memory(pdf)?;
    let pages = src.get_pages()?;
    let dst = QPdf::empty();
    for &idx in indices {
        dst.add_page(&pages[idx], false)?;
    }
    dst.writer().write_to_memory()
}

/// Deletes the given 0-based page indices from the PDF using `qpdf`.
pub fn delete_pages(pdf: &[u8], indices: &[usize]) -> qpdf::Result<Vec<u8>> {
    let doc = QPdf::read_from_memory(pdf)?;
    let pages = doc.get_pages()?;
    let mut sorted: Vec<usize> = indices.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    for &idx in sorted.iter().rev() {
        doc.remove_page(&pages[idx])?;
    }
    doc.writer().write_to_memory()
}

/// Encrypts a PDF with AES-256 (R6) using `qpdf`.
pub fn encrypt_aes256(
    pdf: &[u8],
    user_password: &str,
    owner_password: &str,
) -> qpdf::Result<Vec<u8>> {
    let doc = QPdf::read_from_memory(pdf)?;
    let params = EncryptionParams::R6(EncryptionParamsR6 {
        user_password: user_password.to_owned(),
        owner_password: owner_password.to_owned(),
        allow_accessibility: true,
        allow_extract: false,
        allow_assemble: true,
        allow_annotate_and_form: true,
        allow_form_filling: true,
        allow_modify_other: true,
        allow_print: PrintPermission::Full,
        encrypt_metadata: true,
    });
    doc.writer().encryption_params(params).write_to_memory()
}
