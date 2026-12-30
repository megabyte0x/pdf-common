//! What a document says about itself as a whole, carried into documents
//! made of its pages: document information and XMP metadata, the viewer
//! preferences, the page mode and layout, and the language.
//!
//! [`About`] is read from one source. [`AboutOutput`] combines the
//! sources of one output. The rules, as [`crate::merge`] documents them:
//!
//! - Information and metadata come from one source, so that the author of
//!   one document never stands beside the title of another: the first
//!   source with a title, or else the first that says anything.
//! - What a metadata packet claims about its file is left out: that it
//!   conforms to a standard, and which document and version it is. Pages
//!   taken from a file need not conform, and are another document.
//! - A viewer preference, the page mode, the page layout and the language
//!   are kept when every source states the same. The page range offered
//!   for printing follows its pages.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;

use pdfc_core::{Dictionary, Document, Object, ObjectId};

use crate::doc::catalog_id;
use crate::merge::compare_versions;
use crate::metadata::{read_xmp, set_xmp, xml_escape, xmp_from_entries};
use crate::pdf20::settle_info;
use crate::structure::{DC_NAMESPACE, PDFUA_ID_NAMESPACE};
use crate::text::decode_text;
use crate::viewer::PRINT_RANGES_MAX;
use crate::xmp::Reduced;

/// Namespaces whose properties say that a file conforms to a standard, or
/// which document a file is.
const CLAIM_NAMESPACES: [&str; 7] = [
    "http://www.aiim.org/pdfa/ns/id/",
    PDFUA_ID_NAMESPACE,
    "http://www.aiim.org/pdfe/ns/id/",
    "http://www.npes.org/pdfx/ns/id/",
    "http://www.npes.org/pdfvt/ns/id/",
    "http://pdfa.org/declarations/",
    "http://ns.adobe.com/xap/1.0/mm/",
];
/// Where older files state conformance to PDF/X, beside entries of their
/// own.
const PDFX_NAMESPACE: &str = "http://ns.adobe.com/pdfx/1.3/";
const PDF_NAMESPACE: &str = "http://ns.adobe.com/pdf/1.3/";
/// Viewer preferences that PDF 2.0 retires.
const RETIRED_PREFERENCES: [&[u8]; 4] = [b"ViewArea", b"ViewClip", b"PrintArea", b"PrintClip"];
/// How standards name their entries of `/Info`, such as
/// `GTS_PDFXVersion`.
const CLAIM_PREFIX: &str = "GTS_PDF";

fn is_claim(namespace: &str, name: &str) -> bool {
    CLAIM_NAMESPACES.contains(&namespace)
        || (namespace == PDFX_NAMESPACE && name.starts_with(CLAIM_PREFIX))
}

/// As [`is_claim`]; also whether the file is trapped, which one input
/// cannot say for the others.
fn is_claim_of_one(namespace: &str, name: &str) -> bool {
    is_claim(namespace, name) || (namespace == PDF_NAMESPACE && name == "Trapped")
}

/// Runs of pages, first and last, 0-based and inclusive, in order.
type Ranges = Vec<(usize, usize)>;

/// A metadata packet.
#[derive(Clone, Debug)]
enum Packet {
    /// As the source has it, decoded.
    Raw(Vec<u8>),
    /// Without the claims of the source, for any number of outputs.
    Read(Arc<Reduced>),
}

/// What one source says about itself as a whole.
#[derive(Clone, Debug, Default)]
pub(crate) struct About<'a> {
    /// The text entries of `/Info` and `/Trapped`.
    info: Dictionary<'a>,
    packet: Option<Packet>,
    /// Viewer preferences, without references. `/PrintPageRange` is kept
    /// apart.
    viewer: Dictionary<'a>,
    printed: Option<Ranges>,
    /// `/PageMode`, `/PageLayout` and `/Lang`.
    settings: [Option<Object<'a>>; 3],
    /// Number of pages of the source.
    pages: usize,
}

/// The catalog entries in [`About::settings`].
const SETTINGS: [&str; 3] = ["PageMode", "PageLayout", "Lang"];
/// Index of `/PageMode` in [`SETTINGS`].
const MODE: usize = 0;
/// Index of `/Lang` in [`SETTINGS`].
const LANGUAGE: usize = 2;

impl<'a> About<'a> {
    /// Reads what `document`, which has `pages` pages, says about itself.
    /// Malformed entries are left out; nothing here fails.
    pub(crate) fn read(document: &Document<'a>, pages: usize) -> Self {
        let mut about = Self {
            pages,
            packet: read_xmp(document)
                .filter(|packet| !packet.is_empty())
                .map(Packet::Raw),
            ..Self::default()
        };
        if let Ok(info) = document
            .trailer
            .get_deref(b"Info", document)
            .and_then(Object::as_dict)
        {
            for (key, value) in info.iter() {
                let value = document.dereference(value);
                let kept = match value {
                    // Some writers store a byte order mark and no text.
                    Object::String(text, _) => !decode_text(text).trim().is_empty(),
                    Object::Name(_) => key == b"Trapped",
                    _ => false,
                };
                if kept && !key.starts_with(CLAIM_PREFIX.as_bytes()) {
                    about.info.set(key, value.clone());
                }
            }
        }
        let Ok(catalog) = document.catalog() else {
            return about;
        };
        if let Ok(viewer) = catalog
            .get_deref(b"ViewerPreferences", document)
            .and_then(Object::as_dict)
        {
            for (key, value) in viewer.iter() {
                let value = document.dereference(value);
                if key == b"PrintPageRange" {
                    about.printed = print_ranges(document, value, pages);
                } else if let Some(value) = plain_value(document, value) {
                    about.viewer.set(key, value);
                }
            }
        }
        for (slot, key) in about.settings.iter_mut().zip(SETTINGS) {
            *slot = catalog
                .get_deref(key.as_bytes(), document)
                .ok()
                .filter(|value| match value {
                    Object::Name(_) => key != "Lang",
                    Object::String(text, _) => key == "Lang" && !text.is_empty(),
                    _ => false,
                })
                .cloned();
        }
        about
    }

    fn read_print_range(document: &Document<'_>, pages: usize) -> Option<Ranges> {
        let catalog = document.catalog().ok()?;
        let viewer = catalog.get_deref(b"ViewerPreferences", document).ok()?;
        let value = viewer
            .as_dict()
            .ok()?
            .get_deref(b"PrintPageRange", document);
        print_ranges(document, value.ok()?, pages)
    }

    /// The same without anything borrowed from the source.
    pub(crate) fn into_owned(self) -> About<'static> {
        About {
            info: self.info.into_owned(),
            packet: self.packet,
            viewer: self.viewer.into_owned(),
            printed: self.printed,
            settings: self.settings.map(|value| value.map(Object::into_owned)),
            pages: self.pages,
        }
    }

    /// `true` when the source has a title.
    fn has_title(&self) -> bool {
        self.info.has(b"Title")
            || match &self.packet {
                Some(Packet::Raw(packet)) => {
                    Reduced::read(packet, is_claim).is_ok_and(|p| p.has(DC_NAMESPACE, "title"))
                }
                Some(Packet::Read(packet)) => packet.has(DC_NAMESPACE, "title"),
                None => false,
            }
    }

    /// Reads the packet now, so that every output made from this source
    /// can share it. A packet that cannot be read is dropped.
    pub(crate) fn settled(mut self) -> Self {
        if let Some(Packet::Raw(packet)) = &self.packet {
            let read = Reduced::read(packet, is_claim).ok();
            self.packet = read.map(|packet| Packet::Read(Arc::new(packet)));
        }
        self
    }

    /// The part of this that holds for some pages of the source: those at
    /// `indices`, in that order.
    pub(crate) fn of_pages(&self, indices: impl Iterator<Item = usize>) -> AboutOutput<'a> {
        let mut output = AboutOutput {
            info: self.info.clone(),
            packet: self.packet.clone(),
            viewer: self.viewer.clone(),
            settings: self.settings.clone(),
            sources: 1,
            ..AboutOutput::default()
        };
        if let Some(printed) = &self.printed {
            output.any_printed = true;
            for (position, index) in indices.enumerate() {
                if printed.iter().any(|&(a, b)| (a..=b).contains(&index)) {
                    push_range(&mut output.printed, (position, position));
                }
            }
        }
        output
    }
}

/// `value` when it is a simple value or an array of them, without
/// references.
fn plain_value<'a>(document: &Document<'a>, value: &Object<'a>) -> Option<Object<'a>> {
    let simple = |value: &Object<'_>| {
        matches!(
            value,
            Object::Boolean(_) | Object::Integer(_) | Object::Real(_) | Object::Name(_)
        )
    };
    match value {
        Object::Array(items) => {
            let items = items.iter().map(|item| document.dereference(item));
            let items: Vec<Object<'a>> = items.filter(|item| simple(item)).cloned().collect();
            Some(Object::Array(items))
        }
        value => simple(value).then(|| value.clone()),
    }
}

/// The value of `/PrintPageRange` within a document of `pages` pages, or
/// `None` when it names none of them.
fn print_ranges(document: &Document<'_>, value: &Object<'_>, pages: usize) -> Option<Ranges> {
    let number = |value: &Object<'_>| {
        let number = document.dereference(value).as_i64().ok()?;
        usize::try_from(number).ok()?.checked_sub(1)
    };
    let mut ranges = Ranges::new();
    let pairs = value.as_array().ok()?.as_chunks::<2>().0;
    for [first, last] in pairs.iter().take(PRINT_RANGES_MAX) {
        if let (Some(first), Some(last)) = (number(first), number(last))
            && first <= last
            && first < pages
        {
            ranges.push((first, last.min(pages - 1)));
        }
    }
    (!ranges.is_empty()).then_some(ranges)
}

/// Adds a run of pages, joining it to the last one when it follows it.
fn push_range(ranges: &mut Ranges, (first, last): (usize, usize)) {
    debug_assert!(first <= last);
    match ranges.last_mut() {
        Some(before) if before.1.checked_add(1) == Some(first) => before.1 = last,
        _ => ranges.push((first, last)),
    }
}

/// Makes `/PrintPageRange` of a document of `before` pages follow its
/// pages into a new order: `sources` holds the earlier index of each page,
/// or `None` for a new page, which prints like the page before it.
pub(crate) fn move_print_range(
    document: &mut Document<'_>,
    before: usize,
    sources: impl Iterator<Item = Option<usize>>,
) {
    let Some(printed) = About::read_print_range(document, before) else {
        return;
    };
    let mut ranges = Ranges::new();
    let mut prints = true;
    for (position, source) in sources.enumerate() {
        if let Some(index) = source {
            prints = printed.iter().any(|&(a, b)| (a..=b).contains(&index));
        }
        if prints {
            push_range(&mut ranges, (position, position));
        }
    }
    let viewer = match document.catalog().map(|c| c.get(b"ViewerPreferences")) {
        Ok(Ok(Object::Reference(id))) => document.get_dictionary_mut(*id).ok(),
        _ => catalog_id(document)
            .ok()
            .and_then(|id| document.get_dictionary_mut(id).ok())
            .and_then(|catalog| catalog.get_mut(b"ViewerPreferences").ok())
            .and_then(|viewer| viewer.as_dict_mut().ok()),
    };
    if let Some(viewer) = viewer {
        match range_value(&ranges) {
            Some(value) => viewer.set("PrintPageRange", value),
            None => {
                viewer.remove(b"PrintPageRange");
            }
        }
    }
}

/// The value of `/PrintPageRange` for `ranges`, if there are any.
fn range_value(ranges: &Ranges) -> Option<Object<'static>> {
    let limit = ranges.len().min(PRINT_RANGES_MAX);
    let pages = ranges[..limit].iter();
    let pages = pages.flat_map(|&(first, last)| [first + 1, last + 1]);
    let pages = pages.map(|page| Object::Integer(page as i64)).collect();
    (limit > 0).then_some(Object::Array(pages))
}

/// What an output says about itself as a whole.
#[derive(Clone, Debug, Default)]
pub(crate) struct AboutOutput<'a> {
    info: Dictionary<'a>,
    packet: Option<Packet>,
    /// `true` once a source with a title gave the information.
    titled: bool,
    viewer: Dictionary<'a>,
    /// The pages offered for printing, as far as any source says so.
    printed: Ranges,
    any_printed: bool,
    settings: [Option<Object<'a>>; 3],
    pages: usize,
    sources: usize,
}

impl<'a> AboutOutput<'a> {
    /// Adds the next source of a merge.
    pub(crate) fn add(&mut self, source: About<'a>) {
        let first = self.sources == 0;
        // At most one packet is looked into for every source before the
        // first with a title.
        if !self.titled {
            let titled = source.has_title();
            let silent = self.info.is_empty() && self.packet.is_none();
            if titled || silent {
                self.info = source.info;
                self.packet = source.packet;
            }
            self.titled = titled;
        }
        if first {
            self.viewer = source.viewer;
            self.settings = source.settings;
        } else {
            let kept = self
                .viewer
                .iter()
                .filter(|&(key, value)| source.viewer.get(key).is_ok_and(|other| other == value));
            self.viewer = kept
                .map(|(key, value)| (key.to_vec(), value.clone()))
                .collect();
            for (slot, other) in self.settings.iter_mut().zip(&source.settings) {
                if *slot != *other {
                    *slot = None;
                }
            }
        }
        // A source without a range prints whole.
        self.any_printed |= source.printed.is_some();
        let whole = source.pages.checked_sub(1).map(|last| vec![(0, last)]);
        for (from, to) in source.printed.or(whole).unwrap_or_default() {
            push_range(&mut self.printed, (self.pages + from, self.pages + to));
        }
        self.pages += source.pages;
        self.sources += 1;
    }

    /// Writes everything into the finished `document`. `identifier` is
    /// the part and revision of PDF/UA that the output may claim. A tagged
    /// document gets its title as metadata too, as that standard asks.
    pub(crate) fn write(
        mut self,
        document: &mut Document<'a>,
        identifier: Option<&(String, Option<String>)>,
    ) {
        let Ok(catalog_id) = catalog_id(document) else {
            return;
        };
        self.write_settings(document, catalog_id);
        let tagged = document
            .catalog()
            .is_ok_and(|catalog| catalog.has(b"StructTreeRoot"));
        let modern = compare_versions(document.effective_version(), "2.0").is_ge();
        if self.sources > 1 {
            self.info.remove(b"Trapped");
        }
        if let Some(packet) = self.packet_text(tagged, identifier) {
            // Fails only without a catalog, which was there above.
            let _ = set_xmp(document, packet.as_bytes());
        }
        if !self.info.is_empty() {
            let info = document.add_object(self.info);
            document.trailer.set("Info", info);
            if modern {
                // PDF 2.0 keeps the two dates there and the rest as XMP.
                settle_info(document);
            }
        }
    }

    /// The metadata packet of the output, if it needs one.
    fn packet_text(
        &self,
        tagged: bool,
        identifier: Option<&(String, Option<String>)>,
    ) -> Option<String> {
        let drop = if self.sources > 1 {
            is_claim_of_one
        } else {
            is_claim
        };
        let own = match &self.packet {
            Some(Packet::Raw(packet)) => Reduced::read(packet, drop).ok().map(Arc::new),
            Some(Packet::Read(packet)) => Some(Arc::clone(packet)),
            None => None,
        };
        let own = own.filter(|packet| !packet.properties.is_empty() || identifier.is_some());
        let title = self.info.get(b"Title").and_then(Object::as_str).ok();
        let title = title.map(decode_text);
        let packet = match own {
            Some(packet) => packet,
            None if (tagged && title.is_some()) || identifier.is_some() => {
                let entries: BTreeMap<String, String> = self
                    .info
                    .iter()
                    .filter_map(|(key, value)| {
                        let key = std::str::from_utf8(key).ok()?.to_owned();
                        Some((key, decode_text(value.as_str().ok()?)))
                    })
                    .collect();
                Arc::new(Reduced::read(&xmp_from_entries(&entries), drop).ok()?)
            }
            None => return None,
        };
        let mut added = String::new();
        if tagged
            && let Some(title) = title
            && !packet.has(DC_NAMESPACE, "title")
        {
            added.push_str("   <dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">");
            added.push_str(&xml_escape(&title));
            added.push_str("</rdf:li></rdf:Alt></dc:title>\n");
        }
        if let Some((part, revision)) = identifier {
            for (tag, value) in [("part", Some(part)), ("rev", revision.as_ref())] {
                if let Some(value) = value {
                    let value = xml_escape(value);
                    let _ = writeln!(added, "   <pdfuaid:{tag}>{value}</pdfuaid:{tag}>");
                }
            }
        }
        if added.is_empty() {
            return Some(packet.text().to_owned());
        }
        let namespaces =
            format!("xmlns:dc=\"{DC_NAMESPACE}\" xmlns:pdfuaid=\"{PDFUA_ID_NAMESPACE}\"");
        Some(packet.with_description(&namespaces, &added))
    }

    /// Writes the viewer preferences, page mode, page layout and language.
    fn write_settings(&mut self, document: &mut Document<'a>, catalog_id: ObjectId) {
        let modern = compare_versions(document.effective_version(), "2.0").is_ge();
        if modern {
            for key in RETIRED_PREFERENCES {
                self.viewer.remove(key);
            }
        }
        if !self.viewer.has(b"PrintScaling") || !modern {
            // It enforces another preference, which is gone.
            self.viewer.remove(b"Enforce");
        }
        if self.any_printed
            && let Some(pages) = range_value(&self.printed)
        {
            self.viewer.set("PrintPageRange", pages);
        }
        let mode = self.settings[MODE].as_ref();
        let panel: Option<&[u8]> = match mode.and_then(|mode| mode.as_name().ok()) {
            Some(b"UseOutlines") => Some(b"Outlines"),
            Some(b"UseOC") => Some(b"OCProperties"),
            Some(b"UseAttachments") => Some(b"EmbeddedFiles"),
            _ => None,
        };
        let Ok(catalog) = document.get_dictionary_mut(catalog_id) else {
            return;
        };
        let names = catalog.get(b"Names").and_then(Object::as_dict);
        let shown = |panel| catalog.has(panel) || names.is_ok_and(|names| names.has(panel));
        if !panel.is_none_or(shown) {
            // It would open an empty panel.
            self.settings[MODE] = None;
        }
        if catalog.has(b"Lang") || catalog.has(b"StructTreeRoot") {
            // The tags settled the language of their document.
            self.settings[LANGUAGE] = None;
        }
        for (value, key) in self.settings.iter_mut().zip(SETTINGS) {
            if let Some(value) = value.take() {
                catalog.set(key, value);
            }
        }
        if !self.viewer.is_empty() {
            catalog.set("ViewerPreferences", std::mem::take(&mut self.viewer));
        }
    }
}

/// The open action of `document` when it only shows a page that is
/// copied, as an explicit destination in the output: `new_id` gives the
/// output id of a copied page. Scripts and other actions belong to the
/// whole document and are not taken along with some of its pages.
pub(crate) fn opening_destination<'a>(
    document: &Document<'a>,
    new_id: impl Fn(ObjectId) -> Option<ObjectId>,
) -> Option<Object<'a>> {
    let action = document
        .catalog()
        .ok()?
        .get_deref(b"OpenAction", document)
        .ok()?;
    let destination = match action {
        Object::Dictionary(action) => {
            let kind = action.get_deref(b"S", document).ok()?.as_name().ok()?;
            if kind != b"GoTo" {
                return None;
            }
            action.get_deref(b"D", document).ok()?
        }
        action => action,
    };
    let (page, view) = destination.as_array().ok()?.split_first()?;
    let page = new_id(page.as_reference().ok()?)?;
    let view = view.iter().map(|item| document.dereference(item));
    let view = view.filter(|item| {
        matches!(
            item,
            Object::Name(_) | Object::Integer(_) | Object::Real(_) | Object::Null
        )
    });
    let mut destination = vec![Object::Reference(page)];
    destination.extend(view.cloned());
    Some(Object::Array(destination))
}
