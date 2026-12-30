//! The two entries PDF 2.0 adds to graphics state parameter dictionaries
//! (ISO 32000-2 §8.4.5): whether colour conversions use black point
//! compensation (`/UseBlackPtComp`), and where the halftone grid starts
//! (`/HTO`).
//!
//! They are read and written as data. The renderers of this workspace
//! write RGB without halftones and do not apply black point compensation;
//! a press workflow that honours PDF 2.0 does.

use pdfc_core::{Dictionary, Document, Object};

use crate::doc::{add_resource, inherited};
use crate::error::{OpsResult, invalid};
use crate::geom::number;
use crate::pdf20::require_pdf20;

/// Most graphics states read from one page.
pub const GRAPHICS_STATES_MAX: usize = 4_096;

/// Whether colour conversions use black point compensation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BlackPointCompensation {
    /// Use it.
    On,
    /// Do not use it.
    Off,
    /// Leave the choice to the reader.
    Default,
}

/// The PDF 2.0 entries of one graphics state. `None` means the entry is
/// not there, which leaves the earlier setting in force.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GraphicsStateExtras {
    /// Black point compensation (`/UseBlackPtComp`).
    pub black_point_compensation: Option<BlackPointCompensation>,
    /// The origin of the halftone grid in device space (`/HTO`).
    pub halftone_origin: Option<[f64; 2]>,
}

fn read_extras(document: &Document<'_>, state: &Dictionary<'_>) -> GraphicsStateExtras {
    let compensation = state
        .get_optional(b"UseBlackPtComp")
        .map(|value| document.dereference(value))
        .and_then(|value| value.as_name().ok())
        .and_then(|name| match name {
            b"ON" => Some(BlackPointCompensation::On),
            b"OFF" => Some(BlackPointCompensation::Off),
            b"Default" => Some(BlackPointCompensation::Default),
            _ => None,
        });
    let origin = state
        .get_optional(b"HTO")
        .map(|value| document.dereference(value))
        .and_then(|value| value.as_array().ok())
        .and_then(|pair| match pair.as_slice() {
            [x, y] => {
                let x = document.dereference(x).as_f64().ok()?;
                let y = document.dereference(y).as_f64().ok()?;
                (x.is_finite() && y.is_finite()).then_some([x, y])
            }
            _ => None,
        });
    GraphicsStateExtras {
        black_point_compensation: compensation,
        halftone_origin: origin,
    }
}

/// The graphics states in the resources of the page at `page` (0-based),
/// each with its resource name and its PDF 2.0 entries, in name order.
///
/// # Errors
/// [`crate::OpsError::Invalid`] when the document has no such page.
pub fn graphics_states_of(
    document: &Document<'_>,
    page: usize,
) -> OpsResult<Vec<(String, GraphicsStateExtras)>> {
    let pages = document.page_ids();
    let page = *pages
        .get(page)
        .ok_or_else(|| invalid("the document has no such page"))?;
    let Some(states) = inherited(document, page, b"Resources")
        .map(|resources| document.dereference(resources))
        .and_then(|resources| resources.as_dict().ok())
        .and_then(|resources| resources.get_optional(b"ExtGState"))
        .map(|states| document.dereference(states))
        .and_then(|states| states.as_dict().ok())
    else {
        return Ok(Vec::new());
    };
    let mut found = Vec::new();
    for (name, state) in states.iter().take(GRAPHICS_STATES_MAX) {
        if let Ok(state) = document.dereference(state).as_dict() {
            let name = String::from_utf8_lossy(name).into_owned();
            found.push((name, read_extras(document, state)));
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(found)
}

/// Adds a graphics state with the entries of `extras` to the resources of
/// the page at `page` (0-based) and returns its resource name, for use
/// with the `gs` operator in content added to that page. An equal state
/// the page already has is reused.
///
/// # Errors
/// [`crate::OpsError::Unsupported`] when the document is not PDF 2.0;
/// [`crate::OpsError::Invalid`] when the document has no such page, when
/// `extras` states nothing, or when the origin is not finite.
pub fn add_graphics_state(
    document: &mut Document<'_>,
    page: usize,
    extras: &GraphicsStateExtras,
) -> OpsResult<String> {
    require_pdf20(document)?;
    let pages = document.page_ids();
    let page = *pages
        .get(page)
        .ok_or_else(|| invalid("the document has no such page"))?;
    let mut state = Dictionary::with_capacity(3);
    state.set("Type", Object::name("ExtGState"));
    if let Some(compensation) = extras.black_point_compensation {
        let name = match compensation {
            BlackPointCompensation::On => "ON",
            BlackPointCompensation::Off => "OFF",
            BlackPointCompensation::Default => "Default",
        };
        state.set("UseBlackPtComp", Object::name(name));
    }
    if let Some([x, y]) = extras.halftone_origin {
        if !x.is_finite() || !y.is_finite() {
            return Err(invalid("the halftone origin must be finite"));
        }
        state.set("HTO", Object::Array(vec![number(x), number(y)]));
    }
    if state.len() == 1 {
        return Err(invalid("the graphics state sets nothing"));
    }
    let name = add_resource(
        document,
        page,
        b"ExtGState",
        "GSx",
        Object::Dictionary(state),
    )?;
    Ok(String::from_utf8_lossy(&name).into_owned())
}
