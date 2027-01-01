//! Page boxes and page size (ISO 32000-2 §14.11.2): read and set the
//! media, crop, bleed, trim and art boxes, crop pages, and scale page
//! content by a factor or to fit a paper size.
//!
//! Scaling wraps the page content in `q <matrix> cm … Q`, maps every box
//! and every annotation `/Rect` through the same matrix, so links and
//! form fields stay over what they cover.

use pdfc_core::{Document, Object, ObjectId};

use crate::doc::{
    self, add_content_stream, crop_box, media_box, page_list, rotation, wrap_contents,
};
use crate::error::{OpsResult, invalid};
use crate::geom::{Matrix, Rect, push_number};

/// One of the five page boundaries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PageBox {
    /// `/MediaBox`: the extent of the medium.
    Media,
    /// `/CropBox`: the visible region (defaults to the media box).
    Crop,
    /// `/BleedBox`: the clip region in production (defaults to the crop box).
    Bleed,
    /// `/TrimBox`: the finished page (defaults to the crop box).
    Trim,
    /// `/ArtBox`: the meaningful content (defaults to the crop box).
    Art,
}

impl PageBox {
    /// All five boxes.
    pub const ALL: [Self; 5] = [Self::Media, Self::Crop, Self::Bleed, Self::Trim, Self::Art];

    /// The dictionary key.
    #[must_use]
    pub const fn key(self) -> &'static [u8] {
        match self {
            Self::Media => b"MediaBox",
            Self::Crop => b"CropBox",
            Self::Bleed => b"BleedBox",
            Self::Trim => b"TrimBox",
            Self::Art => b"ArtBox",
        }
    }
}

fn page_at(document: &Document<'_>, index: usize) -> OpsResult<ObjectId> {
    page_list(document)?
        .get(index)
        .copied()
        .ok_or_else(|| invalid(format!("page index {index} is out of range")))
}

/// The effective box of page `index` (0-based), with the defaults of the
/// specification applied and clipped to the media box.
///
/// # Errors
/// [`crate::OpsError::Invalid`] for an index out of range.
pub fn page_box(document: &Document<'_>, index: usize, which: PageBox) -> OpsResult<Rect> {
    let page = page_at(document, index)?;
    let media = media_box(document, page);
    let crop = crop_box(document, page);
    Ok(match which {
        PageBox::Media => media,
        PageBox::Crop => crop,
        other => doc::inherited(document, page, other.key())
            .and_then(|value| Rect::from_object(document, value))
            .and_then(|rect| rect.intersection(&media))
            .filter(Rect::is_usable)
            .unwrap_or(crop),
    })
}

/// The size of a page as displayed, and how it is turned.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageSize {
    /// Width in points, after the rotation.
    pub width_pt: f64,
    /// Height in points, after the rotation.
    pub height_pt: f64,
    /// Clockwise rotation: 0, 90, 180 or 270.
    pub rotation_deg: u16,
}

/// The size of every page, in one walk of the page tree.
///
/// # Errors
/// [`crate::OpsError::Invalid`] when the document has no pages.
pub fn page_sizes(document: &Document<'_>) -> OpsResult<Vec<PageSize>> {
    Ok(page_list(document)?
        .into_iter()
        .map(|page| {
            let (rect, turned) = (crop_box(document, page), rotation(document, page));
            let (width_pt, height_pt) = if turned % 180 == 0 {
                (rect.width(), rect.height())
            } else {
                (rect.height(), rect.width())
            };
            PageSize {
                width_pt,
                height_pt,
                rotation_deg: u16::try_from(turned).unwrap_or(0),
            }
        })
        .collect())
}

/// The size of page `index` as displayed (after `/Rotate`), in points.
///
/// # Errors
/// [`crate::OpsError::Invalid`] for an index out of range.
pub fn page_size(document: &Document<'_>, index: usize) -> OpsResult<(f64, f64)> {
    let page = page_at(document, index)?;
    let crop = crop_box(document, page);
    Ok(if rotation(document, page) % 180 == 0 {
        (crop.width(), crop.height())
    } else {
        (crop.height(), crop.width())
    })
}

/// Sets `which` to `rect` on the pages at `indices` (`None` means every
/// page). Setting the media box also drops other boxes that no longer fit.
///
/// # Errors
/// [`crate::OpsError::Invalid`] for an unusable rectangle or an index out
/// of range.
pub fn set_box(
    document: &mut Document<'_>,
    indices: Option<&[usize]>,
    which: PageBox,
    rect: Rect,
) -> OpsResult<()> {
    if !rect.is_usable() {
        return Err(invalid("a page box must have a positive, finite size"));
    }
    for page in target_pages(document, indices)? {
        doc::materialize_inherited(document, page);
        let dict = document
            .get_dictionary_mut(page)
            .map_err(|_| invalid("page is not a dictionary"))?;
        dict.set(which.key(), rect.to_object());
    }
    Ok(())
}

/// Removes `which` from the pages at `indices` (`None`: every page), so it
/// falls back to its default. The media box cannot be removed.
///
/// # Errors
/// [`crate::OpsError::Invalid`] for [`PageBox::Media`] or an index out of
/// range.
pub fn remove_box(
    document: &mut Document<'_>,
    indices: Option<&[usize]>,
    which: PageBox,
) -> OpsResult<()> {
    if which == PageBox::Media {
        return Err(invalid("the media box is required"));
    }
    for page in target_pages(document, indices)? {
        doc::materialize_inherited(document, page);
        if let Ok(dict) = document.get_dictionary_mut(page) {
            dict.remove(which.key());
        }
    }
    Ok(())
}

/// Sets the crop box: what viewers show and printers print.
///
/// # Errors
/// As [`set_box`].
pub fn crop_pages(
    document: &mut Document<'_>,
    indices: Option<&[usize]>,
    rect: Rect,
) -> OpsResult<()> {
    set_box(document, indices, PageBox::Crop, rect)
}

pub(crate) fn target_pages(
    document: &Document<'_>,
    indices: Option<&[usize]>,
) -> OpsResult<Vec<ObjectId>> {
    let pages = page_list(document)?;
    let Some(indices) = indices else {
        return Ok(pages);
    };
    let mut seen = std::collections::HashSet::with_capacity(indices.len());
    let mut out = Vec::with_capacity(indices.len());
    for &index in indices {
        let page = *pages.get(index).ok_or_else(|| {
            invalid(format!(
                "page index {index} is out of range ({} pages)",
                pages.len()
            ))
        })?;
        if seen.insert(page) {
            out.push(page);
        }
    }
    Ok(out)
}

/// Applies `matrix` to the page: content, every box and annotation
/// rectangles. The page content is wrapped in `q matrix cm … Q`.
///
/// # Errors
/// [`crate::OpsError::Invalid`] when the page is not a dictionary.
pub fn transform_page(
    document: &mut Document<'_>,
    page: ObjectId,
    matrix: &Matrix,
) -> OpsResult<()> {
    doc::materialize_inherited(document, page);
    let mut prefix = b"q ".to_vec();
    matrix.push_cm(&mut prefix);
    let before = add_content_stream(document, prefix);
    let after = add_content_stream(document, b"\nQ\n".to_vec());
    wrap_contents(document, page, &[before], &[after])?;
    let boxes: Vec<(PageBox, Rect)> = PageBox::ALL
        .iter()
        .filter_map(|&which| {
            let dict = document.get_dictionary(page).ok()?;
            let value = dict.get(which.key()).ok()?;
            Some((which, Rect::from_object(document, value)?))
        })
        .collect();
    let dict = document
        .get_dictionary_mut(page)
        .map_err(|_| invalid("page is not a dictionary"))?;
    for (which, rect) in boxes {
        dict.set(which.key(), rect.transform(matrix).to_object());
    }
    transform_annotations(document, page, matrix);
    Ok(())
}

fn transform_annotations(document: &mut Document<'_>, page: ObjectId, matrix: &Matrix) {
    let annots: Vec<Object<'_>> = document
        .get_dictionary(page)
        .ok()
        .and_then(|dict| dict.get(b"Annots").ok())
        .map(|annots| document.dereference(annots))
        .and_then(|annots| annots.as_array().ok())
        .map(|items| items.iter().map(|item| item.clone().into_owned()).collect())
        .unwrap_or_default();
    for annot in annots {
        let Ok(id) = annot.as_reference() else {
            continue;
        };
        let rect = document
            .get_dictionary(id)
            .ok()
            .and_then(|dict| dict.get(b"Rect").ok())
            .and_then(|value| Rect::from_object(document, value));
        if let (Some(rect), Ok(dict)) = (rect, document.get_dictionary_mut(id)) {
            dict.set("Rect", rect.transform(matrix).to_object());
        }
    }
}

/// Scales the content of the pages at `indices` (`None`: every page) by
/// `sx`, `sy` about the origin, and the page boxes with it.
///
/// # Errors
/// [`crate::OpsError::Invalid`] for a non-positive or non-finite factor or
/// an index out of range.
pub fn scale_pages(
    document: &mut Document<'_>,
    indices: Option<&[usize]>,
    sx: f64,
    sy: f64,
) -> OpsResult<()> {
    if !(sx.is_finite() && sy.is_finite() && sx > 0.0 && sy > 0.0) {
        return Err(invalid("scale factors must be positive and finite"));
    }
    let matrix = Matrix::scale(sx, sy);
    for page in target_pages(document, indices)? {
        transform_page(document, page, &matrix)?;
    }
    Ok(())
}

/// Scales each page (`None`: every page) to fit `width_pt` x `height_pt`
/// as displayed, keeping its aspect ratio and centring it. The page's
/// media box becomes the new size; the other boxes are mapped.
///
/// # Errors
/// [`crate::OpsError::Invalid`] for an unusable size or an index out of
/// range.
pub fn scale_to_fit(
    document: &mut Document<'_>,
    indices: Option<&[usize]>,
    width_pt: f64,
    height_pt: f64,
) -> OpsResult<()> {
    if !Rect::from_size(0.0, 0.0, width_pt, height_pt).is_usable() {
        return Err(invalid("the target size must be positive and finite"));
    }
    for page in target_pages(document, indices)? {
        let crop = crop_box(document, page);
        // The target is given as displayed; turn it into page space.
        let (target_w, target_h) = if rotation(document, page) % 180 == 0 {
            (width_pt, height_pt)
        } else {
            (height_pt, width_pt)
        };
        let scale = (target_w / crop.width()).min(target_h / crop.height());
        let offset_x = (target_w - crop.width() * scale) / 2.0;
        let offset_y = (target_h - crop.height() * scale) / 2.0;
        let matrix = Matrix::translate(-crop.x0, -crop.y0)
            .then(&Matrix::scale(scale, scale))
            .then(&Matrix::translate(offset_x, offset_y));
        transform_page(document, page, &matrix)?;
        let dict = document
            .get_dictionary_mut(page)
            .map_err(|_| invalid("page is not a dictionary"))?;
        dict.set(
            "MediaBox",
            Rect::from_size(0.0, 0.0, target_w, target_h).to_object(),
        );
        for which in [PageBox::Crop, PageBox::Bleed, PageBox::Trim, PageBox::Art] {
            dict.remove(which.key());
        }
    }
    Ok(())
}

/// Writes `x y w h re` (used by stamps and redaction).
pub(crate) fn push_rect(out: &mut Vec<u8>, rect: &Rect) {
    push_number(out, rect.x0);
    push_number(out, rect.y0);
    push_number(out, rect.width());
    push_number(out, rect.height());
    out.extend_from_slice(b"re ");
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::doc::tests_support::one_page_document;

    #[test]
    fn boxes_default_and_set() {
        let mut document = one_page_document();
        assert_eq!(
            page_box(&document, 0, PageBox::Trim).unwrap(),
            Rect::new(0.0, 0.0, 612.0, 792.0)
        );
        crop_pages(&mut document, None, Rect::new(10.0, 10.0, 300.0, 400.0)).unwrap();
        assert_eq!(
            page_box(&document, 0, PageBox::Art).unwrap(),
            Rect::new(10.0, 10.0, 300.0, 400.0)
        );
        assert_eq!(page_size(&document, 0).unwrap(), (290.0, 390.0));
        remove_box(&mut document, None, PageBox::Crop).unwrap();
        assert_eq!(page_size(&document, 0).unwrap(), (612.0, 792.0));
        assert!(remove_box(&mut document, None, PageBox::Media).is_err());
        crate::rotate_pages(&mut document, None, crate::Turn::To(270)).unwrap();
        let (width_pt, height_pt) = page_size(&document, 0).unwrap();
        assert_eq!((width_pt, height_pt), (792.0, 612.0));
        let turned = PageSize {
            width_pt,
            height_pt,
            rotation_deg: 270,
        };
        assert_eq!(page_sizes(&document).unwrap(), [turned]);
        assert!(
            set_box(
                &mut document,
                Some(&[3]),
                PageBox::Trim,
                Rect::new(0.0, 0.0, 1.0, 1.0)
            )
            .is_err()
        );
    }

    #[test]
    fn scale_to_fit_maps_media_box() {
        let mut document = one_page_document();
        scale_to_fit(&mut document, None, 306.0, 306.0).unwrap();
        assert_eq!(page_size(&document, 0).unwrap(), (306.0, 306.0));
        let page = page_list(&document).unwrap()[0];
        let content = doc::page_content(&document, page);
        let text = String::from_utf8_lossy(&content);
        assert!(text.starts_with("q 0.3864 0 0 0.3864 "), "{text}");
        assert!(text.trim_end().ends_with('Q'));
        assert!(scale_pages(&mut document, None, 0.0, 1.0).is_err());
    }
}
