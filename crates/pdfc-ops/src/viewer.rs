//! Viewer preferences (ISO 32000-2 §12.2): how the document asks to be
//! shown and printed, and, since PDF 2.0, which of those wishes a reader
//! must not let the user override (`/Enforce`).

use pdfc_core::{Dictionary, Document, Object};

use crate::doc::catalog_id;
use crate::error::{OpsError, OpsResult, invalid};
use crate::pdf20::require_pdf20;

/// Most page ranges in the print page range.
pub const PRINT_RANGES_MAX: usize = 4_096;

/// What is shown beside the page after leaving full-screen mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PageMode {
    /// Nothing.
    None,
    /// The bookmarks.
    Outlines,
    /// Page thumbnails.
    Thumbnails,
    /// The layers.
    Layers,
    /// The attachments (PDF 2.0).
    Attachments,
}

/// The reading order, which decides how pages sit side by side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// Left to right.
    LeftToRight,
    /// Right to left, also used for vertical writing.
    RightToLeft,
}

/// Page scaling offered in the print dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PrintScaling {
    /// No scaling: print at actual size.
    None,
    /// The reader's own default.
    AppDefault,
}

/// One- or two-sided printing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Duplex {
    /// One side.
    Simplex,
    /// Two sides, flipped on the short edge.
    FlipShortEdge,
    /// Two sides, flipped on the long edge.
    FlipLongEdge,
}

/// The viewer preferences this crate reads and writes. `None` and empty
/// mean "not stated": the reader then uses its default.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ViewerPreferences {
    /// Hide the reader's tool bars.
    pub hide_toolbar: Option<bool>,
    /// Hide the reader's menu bar.
    pub hide_menubar: Option<bool>,
    /// Hide scroll bars and navigation controls.
    pub hide_window_ui: Option<bool>,
    /// Size the window to the first page.
    pub fit_window: Option<bool>,
    /// Centre the window on the screen.
    pub center_window: Option<bool>,
    /// Show the document title, not the file name, in the title bar.
    pub display_doc_title: Option<bool>,
    /// What is shown beside the page after full-screen mode.
    pub non_full_screen_page_mode: Option<PageMode>,
    /// Reading order.
    pub direction: Option<Direction>,
    /// Print scaling.
    pub print_scaling: Option<PrintScaling>,
    /// One- or two-sided printing.
    pub duplex: Option<Duplex>,
    /// Pick the paper tray by page size.
    pub pick_tray_by_pdf_size: Option<bool>,
    /// The pages the print dialog starts with: runs of pages, each first
    /// and last, 0-based and inclusive.
    pub print_page_range: Vec<(usize, usize)>,
    /// The number of copies the print dialog starts with.
    pub num_copies: Option<u32>,
    /// PDF 2.0: the reader must apply [`Self::print_scaling`] and not let
    /// the user change it. Only allowed with [`PrintScaling::None`].
    pub enforce_print_scaling: bool,
}

fn preferences<'s, 'a>(document: &'s Document<'a>) -> Option<&'s Dictionary<'a>> {
    let catalog = document.catalog().ok()?;
    document
        .dereference(catalog.get(b"ViewerPreferences").ok()?)
        .as_dict()
        .ok()
}

/// Reads the viewer preferences. A document without any yields the
/// default value, in which nothing is stated.
#[must_use]
pub fn read_viewer_preferences(document: &Document<'_>) -> ViewerPreferences {
    let Some(dict) = preferences(document) else {
        return ViewerPreferences::default();
    };
    let value = |key: &[u8]| dict.get_deref(key, document);
    let flag = |key: &[u8]| value(key).and_then(Object::as_bool).ok();
    let name = |key: &[u8]| value(key).and_then(Object::as_name).ok();
    let print_page_range = dict
        .get(b"PrintPageRange")
        .map(|value| document.dereference(value))
        .and_then(Object::as_array)
        .map(|numbers| {
            numbers
                .as_chunks::<2>()
                .0
                .iter()
                .take(PRINT_RANGES_MAX)
                .filter_map(|[first, last]| {
                    let first = usize::try_from(first.as_i64().ok()?).ok()?;
                    let last = usize::try_from(last.as_i64().ok()?).ok()?;
                    (first >= 1 && last >= first).then(|| (first - 1, last - 1))
                })
                .collect()
        })
        .unwrap_or_default();
    ViewerPreferences {
        hide_toolbar: flag(b"HideToolbar"),
        hide_menubar: flag(b"HideMenubar"),
        hide_window_ui: flag(b"HideWindowUI"),
        fit_window: flag(b"FitWindow"),
        center_window: flag(b"CenterWindow"),
        display_doc_title: flag(b"DisplayDocTitle"),
        non_full_screen_page_mode: name(b"NonFullScreenPageMode").and_then(|mode| match mode {
            b"UseNone" => Some(PageMode::None),
            b"UseOutlines" => Some(PageMode::Outlines),
            b"UseThumbs" => Some(PageMode::Thumbnails),
            b"UseOC" => Some(PageMode::Layers),
            b"UseAttachments" => Some(PageMode::Attachments),
            _ => None,
        }),
        direction: name(b"Direction").and_then(|direction| match direction {
            b"L2R" => Some(Direction::LeftToRight),
            b"R2L" => Some(Direction::RightToLeft),
            _ => None,
        }),
        print_scaling: name(b"PrintScaling").and_then(|scaling| match scaling {
            b"None" => Some(PrintScaling::None),
            b"AppDefault" => Some(PrintScaling::AppDefault),
            _ => None,
        }),
        duplex: name(b"Duplex").and_then(|duplex| match duplex {
            b"Simplex" => Some(Duplex::Simplex),
            b"DuplexFlipShortEdge" => Some(Duplex::FlipShortEdge),
            b"DuplexFlipLongEdge" => Some(Duplex::FlipLongEdge),
            _ => None,
        }),
        pick_tray_by_pdf_size: flag(b"PickTrayByPDFSize"),
        print_page_range,
        num_copies: dict
            .get(b"NumCopies")
            .and_then(Object::as_i64)
            .ok()
            .and_then(|copies| u32::try_from(copies).ok())
            .filter(|&copies| copies > 0),
        enforce_print_scaling: dict
            .get(b"Enforce")
            .map(|value| document.dereference(value))
            .and_then(Object::as_array)
            .is_ok_and(|names| {
                names
                    .iter()
                    .any(|name| name.as_name().is_ok_and(|name| name == b"PrintScaling"))
            }),
    }
}

/// Stores `preferences`. Every preference of [`ViewerPreferences`] is
/// set or, when not stated, removed. Other entries of the dictionary
/// (the page-box preferences that PDF 2.0 retired, say) stay as they are.
///
/// # Errors
/// [`OpsError::Unsupported`] when the attachments page mode or
/// enforcement is asked for and the document is not PDF 2.0;
/// [`OpsError::Invalid`] when enforcement is asked for without
/// [`PrintScaling::None`], when the copy count is zero, or when a print
/// range is reversed, reaches past the last page, or overlaps or
/// precedes the range before it; [`OpsError::Limit`] above
/// [`PRINT_RANGES_MAX`] ranges.
pub fn write_viewer_preferences(
    document: &mut Document<'_>,
    preferences: &ViewerPreferences,
) -> OpsResult<()> {
    if preferences.enforce_print_scaling
        || preferences.non_full_screen_page_mode == Some(PageMode::Attachments)
    {
        require_pdf20(document)?;
    }
    if preferences.enforce_print_scaling && preferences.print_scaling != Some(PrintScaling::None) {
        return Err(invalid(
            "print scaling can only be enforced when it is set to none",
        ));
    }
    if preferences.num_copies == Some(0) {
        return Err(invalid("the number of copies is at least 1"));
    }
    if preferences.print_page_range.len() > PRINT_RANGES_MAX {
        return Err(OpsError::Limit("print page ranges"));
    }
    let page_count = document.page_ids().len();
    let mut next_free = 0_usize;
    for &(first, last) in &preferences.print_page_range {
        if last < first || last >= page_count || first < next_free {
            return Err(invalid(
                "print ranges must be in page order, inside the document and apart",
            ));
        }
        next_free = last + 1;
    }
    let catalog = catalog_id(document)?;
    let mut dict = self::preferences(document).cloned().unwrap_or_default();

    let mut put = |key: &str, value: Option<Object<'static>>| match value {
        Some(value) => dict.set(key, value),
        None => {
            dict.remove(key.as_bytes());
        }
    };
    let flag = |value: Option<bool>| value.map(Object::Boolean);
    put("HideToolbar", flag(preferences.hide_toolbar));
    put("HideMenubar", flag(preferences.hide_menubar));
    put("HideWindowUI", flag(preferences.hide_window_ui));
    put("FitWindow", flag(preferences.fit_window));
    put("CenterWindow", flag(preferences.center_window));
    put("DisplayDocTitle", flag(preferences.display_doc_title));
    put("PickTrayByPDFSize", flag(preferences.pick_tray_by_pdf_size));
    put(
        "NonFullScreenPageMode",
        preferences.non_full_screen_page_mode.map(|mode| {
            Object::name(match mode {
                PageMode::None => "UseNone",
                PageMode::Outlines => "UseOutlines",
                PageMode::Thumbnails => "UseThumbs",
                PageMode::Layers => "UseOC",
                PageMode::Attachments => "UseAttachments",
            })
        }),
    );
    put(
        "Direction",
        preferences.direction.map(|direction| {
            Object::name(match direction {
                Direction::LeftToRight => "L2R",
                Direction::RightToLeft => "R2L",
            })
        }),
    );
    put(
        "PrintScaling",
        preferences.print_scaling.map(|scaling| {
            Object::name(match scaling {
                PrintScaling::None => "None",
                PrintScaling::AppDefault => "AppDefault",
            })
        }),
    );
    put(
        "Duplex",
        preferences.duplex.map(|duplex| {
            Object::name(match duplex {
                Duplex::Simplex => "Simplex",
                Duplex::FlipShortEdge => "DuplexFlipShortEdge",
                Duplex::FlipLongEdge => "DuplexFlipLongEdge",
            })
        }),
    );
    put(
        "PrintPageRange",
        (!preferences.print_page_range.is_empty()).then(|| {
            Object::Array(
                preferences
                    .print_page_range
                    .iter()
                    .flat_map(|&(first, last)| [Object::from(first + 1), Object::from(last + 1)])
                    .collect(),
            )
        }),
    );
    put("NumCopies", preferences.num_copies.map(Object::from));
    put(
        "Enforce",
        preferences
            .enforce_print_scaling
            .then(|| Object::Array(vec![Object::name("PrintScaling")])),
    );

    let catalog = document
        .get_dictionary_mut(catalog)
        .map_err(|_| invalid("the catalog is not a dictionary"))?;
    if dict.is_empty() {
        catalog.remove(b"ViewerPreferences");
    } else {
        catalog.set("ViewerPreferences", Object::Dictionary(dict.into_owned()));
    }
    Ok(())
}
