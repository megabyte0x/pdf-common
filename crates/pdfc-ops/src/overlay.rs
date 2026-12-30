//! The pages of one document drawn over or under the pages of another,
//! page by page: a letterhead under a letter, a translation over a form,
//! page numbers made elsewhere.
//!
//! [`overlay_pages`] puts the first page on the first, the second on the
//! second and so on. [`overlay_pairs`] takes the pairs from you, so one page
//! can go on all odd pages and another on the first. To put a single page on
//! many, [`crate::stamp::stamp_page`] does.
//!
//! Each page is taken as it is displayed: cropped, turned by its `/Rotate`,
//! and with its layers in the state they have in their own document. It is
//! stored once as a form `XObject`, and what several pages use, such as
//! fonts, is copied once. **Links, notes and form fields of the overlaid
//! pages are not carried over**; those of the document underneath stay as
//! they are.

use std::collections::HashMap;

use pdfc_core::{Document, Object, ObjectId};

use crate::doc::{own_resources, page_list};
use crate::error::{OpsResult, invalid};
use crate::stamp::{PageStamp, Shared, draw_form};
use crate::xobject::{PageForm, PageImporter, draw_as_one};

/// What happens to the pages of the document after the last page of the
/// overlay.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum WhenShort {
    /// They stay as they are.
    #[default]
    Stop,
    /// They all get the last page of the overlay.
    RepeatLast,
    /// The overlay starts again from its first page.
    Cycle,
}

/// How pages are overlaid. Start from the default and change what differs:
///
/// ```
/// use pdfc_ops::overlay::{OverlayOptions, WhenShort};
/// let mut options = OverlayOptions::default();
/// options.stamp.placement.underneath = true;
/// options.stamp.fit = true;
/// options.when_short = WhenShort::RepeatLast;
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct OverlayOptions {
    /// Where and how each page is drawn. By default it lies on top of the
    /// page, centred, at its own size.
    pub stamp: PageStamp,
    /// What to do when the overlay has fewer pages than the document.
    pub when_short: WhenShort,
}

/// Draws page 1 of `over` on page 1 of `document`, page 2 on page 2 and so
/// on, over or under what is there. Pages of `over` beyond the last page of
/// `document` are not used.
///
/// `document` stays as it was when this fails, but for unused objects that
/// [`crate::doc::remove_unused_objects`] removes.
///
/// # Errors
/// [`crate::OpsError::Invalid`] for a document without pages, bad placement
/// or a non-positive scale; [`crate::OpsError::Unsupported`] when `over` is
/// still encrypted.
///
/// # Examples
/// ```no_run
/// use pdfc_ops::{OverlayOptions, overlay_pages, pages::edit_bytes};
/// let (letter, paper) = (std::fs::read("letter.pdf")?, std::fs::read("paper.pdf")?);
/// let paper = pdfc_ops::doc::open(&paper)?;
/// let mut options = OverlayOptions::default();
/// options.stamp.placement.underneath = true;
/// let printed = edit_bytes(&letter, |letter| overlay_pages(letter, &paper, &options))?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn overlay_pages(
    document: &mut Document<'_>,
    over: &Document<'_>,
    options: &OverlayOptions,
) -> OpsResult<()> {
    let count = page_list(document)?.len();
    let available = page_list(over)?.len();
    let pairs: Vec<(usize, usize)> = match options.when_short {
        WhenShort::Stop => (0..count.min(available)).map(|page| (page, page)).collect(),
        WhenShort::RepeatLast => (0..count)
            .map(|page| (page, page.min(available - 1)))
            .collect(),
        WhenShort::Cycle => (0..count).map(|page| (page, page % available)).collect(),
    };
    overlay_pairs(document, over, &pairs, options)
}

/// Draws pages of `over` on pages of `document` as `pairs` say: each is a
/// page of `document` and the page of `over` that goes on it, both 0-based.
/// Pages that no pair names stay as they are. When several pairs name one
/// page of `document`, a later one lies over an earlier one on top, and
/// under it underneath. `options.when_short` has no part in this.
///
/// # Errors
/// As [`overlay_pages`], and [`crate::OpsError::Invalid`] for a page that
/// does not exist.
///
/// # Examples
/// ```no_run
/// use pdfc_ops::{OverlayOptions, overlay_pairs, pages::page_count};
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let (book, frames) = (std::fs::read("book.pdf")?, std::fs::read("frames.pdf")?);
/// let (mut book, frames) = (pdfc_ops::doc::open(&book)?, pdfc_ops::doc::open(&frames)?);
/// // One frame for right-hand pages, another for left-hand pages.
/// let pairs: Vec<_> = (0..page_count(&book)).map(|page| (page, page % 2)).collect();
/// overlay_pairs(&mut book, &frames, &pairs, &OverlayOptions::default())?;
/// # Ok(())
/// # }
/// ```
pub fn overlay_pairs(
    document: &mut Document<'_>,
    over: &Document<'_>,
    pairs: &[(usize, usize)],
    options: &OverlayOptions,
) -> OpsResult<()> {
    let options = &options.stamp;
    options.validate()?;
    let pages = page_list(document)?;
    let mut importer = PageImporter::new(over)?;
    for &(page, overlay) in pairs {
        if page >= pages.len() {
            return Err(invalid(format!("page {page} is out of range")));
        }
        if overlay >= importer.page_count() {
            return Err(invalid(format!("overlay page {overlay} is out of range")));
        }
    }
    if pairs.is_empty() {
        return Ok(());
    }
    // All forms are made before any page is touched: a page that cannot be
    // drawn stops the work while the document is still whole.
    let mut forms: HashMap<usize, PageForm> = HashMap::new();
    for &(_, overlay) in pairs {
        if let std::collections::hash_map::Entry::Vacant(slot) = forms.entry(overlay) {
            let form = importer.form(document, overlay)?;
            if options.placement.opacity < 1.0 {
                draw_as_one(document, form.id);
            }
            slot.insert(form);
        }
    }
    importer.finish(document)?;
    // Pages often share one resource dictionary. Each gets its own, or all
    // of them would list the overlays of every page.
    let users = resource_users(document, &pages);
    let mut shared = Shared::new(
        document,
        None,
        options.placement.opacity,
        options.placement.underneath,
    );
    for (page, overlay) in pairs {
        let page = pages[*page];
        own_resources(document, page, |id| {
            users.get(&id).is_none_or(|&users| users > 1)
        })?;
        draw_form(document, &mut shared, page, &forms[overlay], options)?;
    }
    Ok(())
}

/// How many of `pages` use each indirect dictionary of resources, and of
/// `XObjects` in them.
fn resource_users(document: &Document<'_>, pages: &[ObjectId]) -> HashMap<ObjectId, usize> {
    let mut users: HashMap<ObjectId, usize> = HashMap::new();
    for &page in pages {
        let Some(resources) = document
            .get_dictionary(page)
            .ok()
            .and_then(|page| page.get(b"Resources").ok())
        else {
            continue;
        };
        if let Object::Reference(id) = resources {
            *users.entry(*id).or_default() += 1;
        }
        let forms = document
            .dereference(resources)
            .as_dict()
            .and_then(|resources| resources.get(b"XObject"));
        if let Ok(Object::Reference(id)) = forms {
            *users.entry(*id).or_default() += 1;
        }
    }
    users
}
