//! Right-angle rotation of pages.
//!
//! [`rotate_pages`] turns the pages you choose of an opened document.
//! [`rotate_pdf_right_angle`] takes and returns a whole file and turns all
//! of its pages: each page's effective `/Rotate` (its own, or the nearest ancestor's) is advanced by
//! `degrees` and written onto the page, then the whole document is saved
//! compactly. The same structural rejections as the merger apply, and a
//! signed document is refused, because the rewrite would break its
//! signature while the signature dictionary stays in the file.

use std::collections::HashSet;
use std::fmt;

use pdfc_core::{Document, Object, ObjectId};

use crate::boxes::target_pages;
use crate::doc::SignaturePolicy;
use crate::error::{OpsResult, invalid};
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

/// How far [`rotate_pages`] turns a page. Angles are multiples of 90
/// degrees, clockwise.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Turn {
    /// Turn the page this much further than it is; negative values turn it
    /// counter-clockwise.
    By(i32),
    /// Show the page at this angle, however it was turned before. `To(0)`
    /// takes a turn back.
    To(i32),
}

/// Turns the pages at `pages` (0-based; `None`: every page) of an opened
/// document and leaves the others as they are.
///
/// Only the angle at which a page is shown changes, so its content, links,
/// notes and form fields turn with it. An index that comes up twice counts
/// once. [`crate::range::parse_page_range`] reads a selection such as
/// `"1-3,7,end"`.
///
/// Any document that opens will do: with its password
/// ([`crate::doc::open_with_password`]), or with damaged cross-reference
/// data.
///
/// # Errors
/// [`crate::OpsError::Invalid`] for an angle that is not a multiple of 90
/// and for an index out of range; the document is then unchanged.
///
/// # Examples
/// ```
/// use pdfc_ops::pages::edit_bytes;
/// use pdfc_ops::rotate::{Turn, rotate_pages};
/// # let mut pdf = pdfc_core::Document::with_version("1.7");
/// # let tree = pdf.new_object_id();
/// # let page = pdf.add_object(pdfc_core::Dictionary::from_iter([
/// #     ("Type", pdfc_core::Object::name("Page")), ("Parent", tree.into())]));
/// # let pages = pdfc_core::Dictionary::from_iter([
/// #     ("Type", pdfc_core::Object::name("Pages")), ("Count", 1.into()),
/// #     ("Kids", vec![page.into()].into())]);
/// # pdf.objects.insert(tree, pages.into());
/// # let root = pdf.add_object(pdfc_core::Dictionary::from_iter([
/// #     ("Type", pdfc_core::Object::name("Catalog")), ("Pages", tree.into())]));
/// # pdf.trailer.set("Root", root);
/// # let file = pdf.save();
/// // The first page a quarter turn clockwise.
/// let turned = edit_bytes(&file, |doc| rotate_pages(doc, Some(&[0]), Turn::By(90)))?;
/// # Ok::<(), pdfc_ops::OpsError>(())
/// ```
pub fn rotate_pages(
    document: &mut Document<'_>,
    pages: Option<&[usize]>,
    turn: Turn,
) -> OpsResult<()> {
    let (Turn::By(degrees) | Turn::To(degrees)) = turn;
    if degrees % 90 != 0 {
        return Err(invalid("pages turn by multiples of 90 degrees"));
    }
    let degrees = i64::from(degrees);
    let targets = target_pages(document, pages)?;
    // All angles are read before any is written: a page tree can list one
    // page twice, and it must not be turned twice.
    let mut angles = Vec::with_capacity(targets.len());
    for page in targets {
        let before = match turn {
            Turn::By(_) => crate::doc::rotation(document, page),
            Turn::To(_) => 0,
        };
        let angle = (before + degrees).rem_euclid(360);
        debug_assert_eq!(angle % 90, 0);
        document.get_dictionary(page)?;
        angles.push((page, angle));
    }
    for (page, angle) in angles {
        document.get_dictionary_mut(page)?.set("Rotate", angle);
    }
    Ok(())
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
