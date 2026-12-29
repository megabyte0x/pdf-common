//! Right-angle rotation of every page.
//!
//! Each page's
//! effective `/Rotate` (its own, or the nearest ancestor's) is advanced by
//! `degrees` and written onto the page, then the whole document is saved
//! compactly. The same structural rejections as the merger apply, and a
//! signed document is refused, because the rewrite would break its
//! signature while the signature dictionary stays in the file.

use std::collections::HashSet;
use std::fmt;

use pdfc_core::{Document, Object, ObjectId};

use crate::doc::SignaturePolicy;
use crate::support::{PageTreeError, StructuralProblem, collect_ordered_pages, resolve};

/// Why a rotation failed.
#[derive(Debug)]
pub enum RotateError {
    /// The angle or the PDF variant is not supported.
    Unsupported(&'static str),
    /// The input is not a usable PDF.
    Invalid(String),
}

impl fmt::Display for RotateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(message) => f.write_str(message),
            Self::Invalid(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for RotateError {}

impl From<PageTreeError> for RotateError {
    fn from(error: PageTreeError) -> Self {
        match error {
            PageTreeError::Invalid(message) => Self::Invalid(message.to_string()),
            PageTreeError::CountMismatch => {
                Self::Unsupported("input PDF page tree count does not match traversed pages")
            }
        }
    }
}

/// Rotates every page of `input` clockwise by `degrees`, which must be a
/// multiple of 90 (negative values rotate counter-clockwise).
///
/// # Errors
/// [`RotateError::Unsupported`] for other angles, unsupported PDF variants
/// and signed documents; [`RotateError::Invalid`] for unreadable input.
///
/// # Examples
/// ```
/// use pdfc_ops::rotate::{RotateError, rotate_pdf_right_angle};
/// assert!(matches!(rotate_pdf_right_angle(b"%PDF-1.7", 45), Err(RotateError::Unsupported(_))));
/// ```
pub fn rotate_pdf_right_angle(input: &[u8], degrees: i32) -> Result<Vec<u8>, RotateError> {
    rotate_pdf_right_angle_with(input, degrees, SignaturePolicy::Reject)
}

/// As [`rotate_pdf_right_angle`], with a choice of what happens to a signed
/// document: refuse it, or remove its signatures and rotate.
///
/// # Errors
/// As [`rotate_pdf_right_angle`].
pub fn rotate_pdf_right_angle_with(
    input: &[u8],
    degrees: i32,
    signatures: SignaturePolicy,
) -> Result<Vec<u8>, RotateError> {
    if degrees.rem_euclid(90) != 0 {
        return Err(RotateError::Unsupported(
            "only right-angle rotations (multiples of 90 degrees) are supported",
        ));
    }
    let delta = degrees.rem_euclid(360);
    debug_assert!(delta % 90 == 0 && (0..360).contains(&delta));
    let mut document = load_supported_document(input)?;
    crate::doc::apply_signature_policy(&mut document, signatures).map_err(|error| match error {
        crate::OpsError::Unsupported(message) => RotateError::Unsupported(message),
        other => RotateError::Invalid(other.to_string()),
    })?;
    let page_ids = collect_ordered_pages(&document)?;
    for page_id in page_ids {
        let next = (effective_page_rotation(&document, page_id) + delta).rem_euclid(360);
        debug_assert!((0..360).contains(&next));
        let page = document
            .get_dictionary_mut(page_id)
            .map_err(|_| RotateError::Invalid("page object is not a dictionary".to_string()))?;
        page.set("Rotate", Object::Integer(i64::from(next)));
    }
    Ok(document.save_modern())
}

fn load_supported_document(input: &[u8]) -> Result<Document<'_>, RotateError> {
    if input.is_empty() {
        return Err(RotateError::Invalid("input PDF is empty".to_string()));
    }
    let document =
        Document::load(input).map_err(|error| RotateError::Invalid(error.to_string()))?;
    match crate::support::structural_rejection(&document) {
        Some(StructuralProblem::Encrypted) => Err(RotateError::Unsupported(
            "encrypted PDFs are not supported by the Rust PDF rotator",
        )),
        Some(StructuralProblem::Repaired) => Err(RotateError::Unsupported(
            "PDFs whose cross-reference data had to be repaired are not supported by the Rust PDF rotator",
        )),
        Some(StructuralProblem::Accounting) => Err(RotateError::Unsupported(
            "cross-reference entries do not match the loaded objects",
        )),
        None => {
            let mut document = document;
            crate::support::drop_input_layout(&mut document);
            Ok(document)
        }
    }
}

/// The page's `/Rotate`, inherited through `/Parent` links, normalised to
/// `0..360`; `0` when no integer value is found.
fn effective_page_rotation(document: &Document<'_>, page_id: ObjectId) -> i32 {
    let mut visited = HashSet::new();
    let mut current = Some(page_id);
    // Every pass visits a new object or stops, so there are at most as many
    // passes as objects.
    while let Some(id) = current {
        if !visited.insert(id) {
            break;
        }
        let Some(Object::Dictionary(dict)) = document.objects.get(&id) else {
            break;
        };
        if let Ok(value) = dict.get(b"Rotate")
            && let Ok(angle) = resolve(document, value).as_i64()
        {
            // Truncation mirrors the original `as i32` conversion.
            return (angle as i32).rem_euclid(360);
        }
        current = dict.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
    }
    0
}
