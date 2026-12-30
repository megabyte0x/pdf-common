//! PDF 2.0 (ISO 32000-2) as a target: bringing a document up to it, and
//! the catalog's `/Extensions` dictionary.
//!
//! PDF 2.0 retires features by deprecating them: a file that declares 2.0
//! should not carry them, and a reader ignores them. [`upgrade`] declares
//! 2.0 and removes what can be removed without changing what the document
//! shows or says; what it leaves is listed in its report.
//!
//! What a file needs to *be* PDF 2.0, beyond its header, is handled where
//! it is written: `pdfc_core` adds the required trailer `/ID`,
//! [`crate::text`] writes UTF-8 text strings, and
//! [`crate::std14::StandardFont::add_to`] writes complete font
//! dictionaries.

use std::collections::HashMap;

use pdfc_core::{Dictionary, Document, Object};

use crate::doc::catalog_id;
use crate::error::{OpsError, OpsResult, invalid};
use crate::metadata::{read_info, read_xmp, set_xmp, xmp_from_info};
use crate::std14::StandardFont;
use crate::text::{decode_text, text_object_for};

/// Most developer extensions read from, or kept in, one document.
pub const EXTENSIONS_MAX: usize = 256;
/// Longest developer prefix, base version, URL or revision text, in bytes.
pub const EXTENSION_TEXT_BYTES_MAX: usize = 2048;

/// The `/Info` keys that PDF 2.0 keeps; every other one is deprecated in
/// favour of XMP metadata (ISO 32000-2 §14.3.3).
const INFO_KEYS_KEPT: [&[u8]; 2] = [b"CreationDate", b"ModDate"];

/// One developer extension declared in the catalog's `/Extensions`
/// dictionary (ISO 32000-2 §7.12): a feature set beyond the base version,
/// such as an ISO technical specification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeveloperExtension {
    /// The developer prefix the extension is filed under, for example
    /// `ADBE` or `ISO_`.
    pub prefix: String,
    /// The PDF version the extension builds on, for example `2.0`.
    pub base_version: String,
    /// The extension level; for an ISO extension, the number of the
    /// standard, for example `32003`.
    pub level: i64,
    /// Where the extension is documented (PDF 2.0).
    pub url: Option<String>,
    /// More about the revision, for example `:2023` (PDF 2.0).
    pub revision: Option<String>,
}

impl DeveloperExtension {
    /// An extension without URL or revision.
    #[must_use]
    pub fn new(prefix: &str, base_version: &str, level: i64) -> Self {
        Self {
            prefix: prefix.to_owned(),
            base_version: base_version.to_owned(),
            level,
            url: None,
            revision: None,
        }
    }

    /// An ISO extension to PDF 2.0, filed under the `ISO_` prefix with the
    /// number of the standard as its level: `iso(32003, ":2023")` declares
    /// ISO/TS 32003:2023 (AES-GCM encryption).
    #[must_use]
    pub fn iso(standard: i64, revision: &str) -> Self {
        Self {
            revision: Some(revision.to_owned()),
            ..Self::new("ISO_", "2.0", standard)
        }
    }

    /// ISO/TS 32003:2023, AES-GCM encryption (`/AESV4`), declared with the
    /// address of its page at ISO as the standard's registry gives it.
    #[must_use]
    pub fn aes_gcm() -> Self {
        Self {
            url: Some("https://www.iso.org/standard/45876.html".to_owned()),
            ..Self::iso(32003, ":2023")
        }
    }

    /// ISO/TS 32004:2024, integrity protection of encrypted documents (a
    /// message authentication code over the whole file).
    #[must_use]
    pub fn integrity_protection() -> Self {
        Self {
            url: Some("https://www.iso.org/standard/45877.html".to_owned()),
            ..Self::iso(32004, ":2024")
        }
    }

    /// ISO/TS 24064:2023, STEP AP 242 models in 3D and rich media
    /// annotations. The registry of extensions gives its revision as
    /// `1:2023`.
    #[must_use]
    pub fn step() -> Self {
        Self {
            url: Some("https://www.iso.org/standard/77686.html".to_owned()),
            ..Self::iso(24064, "1:2023")
        }
    }

    /// ISO/TS 32007:2024, glTF models in rich media annotations. The
    /// registry of extensions gives its revision as `1:2024`.
    #[must_use]
    pub fn gltf() -> Self {
        Self {
            url: Some("https://www.iso.org/standard/45880.html".to_owned()),
            ..Self::iso(32007, "1:2024")
        }
    }

    /// The PDF Association's extension to PDF 2.0 that adds the
    /// `BrotliDecode` stream filter ("Brotli compression in PDF"), filed
    /// under the `PDFa` prefix as that document says.
    #[must_use]
    pub fn brotli() -> Self {
        Self {
            url: Some("https://pdfa.org/resource/extension-brotli".to_owned()),
            revision: Some("2026".to_owned()),
            ..Self::new("PDFa", "2.0", 1)
        }
    }

    fn check(&self) -> OpsResult<()> {
        let texts = [
            Some(self.prefix.as_str()),
            Some(self.base_version.as_str()),
            self.url.as_deref(),
            self.revision.as_deref(),
        ];
        if texts
            .iter()
            .flatten()
            .any(|text| text.len() > EXTENSION_TEXT_BYTES_MAX)
        {
            return Err(OpsError::Limit("developer extension text"));
        }
        let name_ok = |name: &str| !name.is_empty() && name.bytes().all(|b| b.is_ascii_graphic());
        if !name_ok(&self.prefix) || !name_ok(&self.base_version) {
            return Err(invalid(
                "a developer extension needs a prefix and a base version of visible ASCII",
            ));
        }
        Ok(())
    }

    fn dictionary(&self, document: &Document<'_>) -> Dictionary<'static> {
        let mut dict = Dictionary::with_capacity(5);
        dict.set("Type", Object::name("DeveloperExtensions"));
        dict.set("BaseVersion", Object::name(self.base_version.as_str()));
        dict.set("ExtensionLevel", self.level);
        if let Some(url) = &self.url {
            dict.set("URL", Object::string_literal(url.as_str()));
        }
        if let Some(revision) = &self.revision {
            dict.set("ExtensionRevision", text_object_for(document, revision));
        }
        dict
    }

    fn read(prefix: &[u8], dict: &Dictionary<'_>, document: &Document<'_>) -> Option<Self> {
        let get = |key: &[u8]| {
            dict.get_optional(key)
                .map(|value| document.dereference(value))
        };
        let base_version = get(b"BaseVersion")?.as_name().ok()?;
        let level = get(b"ExtensionLevel")?.as_i64().ok()?;
        let text = |key: &[u8]| {
            get(key)
                .and_then(|value| value.as_str().ok())
                .filter(|bytes| bytes.len() <= EXTENSION_TEXT_BYTES_MAX)
                .map(decode_text)
        };
        if prefix.len() > EXTENSION_TEXT_BYTES_MAX || base_version.len() > EXTENSION_TEXT_BYTES_MAX
        {
            return None;
        }
        Some(Self {
            prefix: String::from_utf8_lossy(prefix).into_owned(),
            base_version: String::from_utf8_lossy(base_version).into_owned(),
            level,
            url: text(b"URL"),
            revision: text(b"ExtensionRevision"),
        })
    }
}

/// The developer extensions the document declares, in the order of its
/// `/Extensions` dictionary. Entries that are not well formed are skipped,
/// and at most [`EXTENSIONS_MAX`] are returned.
#[must_use]
pub fn read_extensions(document: &Document<'_>) -> Vec<DeveloperExtension> {
    let mut found = Vec::new();
    let Some(extensions) = document
        .catalog()
        .ok()
        .and_then(|catalog| catalog.get_optional(b"Extensions"))
        .map(|extensions| document.dereference(extensions))
        .and_then(|extensions| extensions.as_dict().ok())
    else {
        return found;
    };
    for (prefix, value) in extensions.iter() {
        // `/Type /Extensions` is the dictionary's own type, not a prefix.
        let value = document.dereference(value);
        let entries: &[Object<'_>] = match value {
            Object::Array(items) => items,
            Object::Dictionary(_) => std::slice::from_ref(value),
            _ => continue,
        };
        for entry in entries {
            if found.len() >= EXTENSIONS_MAX {
                return found;
            }
            if let Ok(dict) = document.dereference(entry).as_dict()
                && let Some(extension) = DeveloperExtension::read(prefix, dict, document)
            {
                found.push(extension);
            }
        }
    }
    found
}

/// The extensions of `document` that still hold for pages copied out of
/// it into a new, unencrypted document: all but the two that describe
/// how the file itself is encrypted and protected.
pub(crate) fn carried_extensions(document: &Document<'_>) -> Vec<DeveloperExtension> {
    let mut extensions = read_extensions(document);
    extensions.retain(|extension| {
        let file_level = [
            DeveloperExtension::aes_gcm(),
            DeveloperExtension::integrity_protection(),
        ];
        let same = |other: &DeveloperExtension| {
            other.prefix == extension.prefix && other.level == extension.level
        };
        !file_level.iter().any(same)
    });
    extensions
}

/// Declares `extension` in the catalog's `/Extensions` dictionary. An
/// extension that is already declared (same prefix, base version and
/// level) is left as it is.
///
/// A prefix can hold several extensions only in PDF 2.0, where its value
/// may be an array. Below 2.0 a second, different extension under the same
/// prefix replaces the first when its level is higher, as ISO 32000-1
/// expects levels to be cumulative, and is ignored when it is lower.
///
/// # Errors
/// [`OpsError::Invalid`] for an empty or non-ASCII prefix or base version,
/// or a document without a catalog; [`OpsError::Limit`] for over-long text
/// or more than [`EXTENSIONS_MAX`] extensions.
pub fn add_extension(document: &mut Document<'_>, extension: &DeveloperExtension) -> OpsResult<()> {
    extension.check()?;
    let existing = read_extensions(document);
    if existing.iter().any(|other| {
        other.prefix == extension.prefix
            && other.base_version == extension.base_version
            && other.level == extension.level
    }) {
        return Ok(());
    }
    if existing.len() >= EXTENSIONS_MAX {
        return Err(OpsError::Limit("developer extensions"));
    }
    let arrays_allowed = document.is_pdf20();
    let new_entry = Object::Dictionary(extension.dictionary(document));
    let catalog = catalog_id(document)?;
    // The dictionary may be indirect; bring it into the catalog so that
    // there is one place to edit.
    let mut extensions = document
        .get_dictionary(catalog)
        .ok()
        .and_then(|catalog| catalog.get_optional(b"Extensions"))
        .map(|value| document.dereference(value))
        .and_then(|value| value.as_dict().ok())
        .cloned()
        .unwrap_or_default();
    let prefix = extension.prefix.as_bytes();
    let current = extensions
        .get_optional(prefix)
        .map(|value| document.dereference(value).clone());
    let value = match current {
        Some(Object::Array(mut items)) if arrays_allowed => {
            items.push(new_entry);
            Object::Array(items)
        }
        Some(first @ Object::Dictionary(_)) if arrays_allowed => {
            Object::Array(vec![first, new_entry])
        }
        Some(Object::Dictionary(first)) => {
            let level = first
                .get_optional(b"ExtensionLevel")
                .and_then(|level| document.dereference(level).as_i64().ok());
            if level.is_some_and(|level| level >= extension.level) {
                return Ok(());
            }
            new_entry
        }
        _ => new_entry,
    };
    extensions.set(prefix.to_vec(), value);
    document
        .get_dictionary_mut(catalog)
        .map_err(|_| invalid("the catalog is not a dictionary"))?
        .set("Extensions", Object::Dictionary(extensions));
    Ok(())
}

/// What [`upgrade`] changed and what it had to leave.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpgradeReport {
    /// The document's effective version before the upgrade.
    pub previous_version: String,
    /// An XMP packet was created from the `/Info` dictionary, because the
    /// document had none.
    pub xmp_created: bool,
    /// Deprecated `/Info` entries removed, each after its value was found
    /// in the XMP metadata.
    pub info_keys_removed: usize,
    /// Deprecated `/Info` entries kept, because the existing XMP metadata
    /// does not hold the same value and removing them would lose it.
    pub info_keys_kept: usize,
    /// Retired keys removed: `/ProcSet`, the `/Name` of fonts and
    /// `XObjects`, `/CharSet` and `/CIDSet` of font descriptors.
    pub retired_keys_removed: usize,
    /// Standard 14 fonts given `/FirstChar`, `/LastChar`, `/Widths` and a
    /// font descriptor.
    pub fonts_completed: usize,
    /// Standard 14 fonts left without those entries, because their
    /// encoding is not one the built-in width tables are keyed by.
    pub fonts_left_incomplete: usize,
    /// Embedded TrueType-based CID fonts given `/CIDToGIDMap /Identity`,
    /// which PDF 2.0 requires to be written and older versions assume.
    pub cid_maps_added: usize,
    /// Retired features that are still in the document, by name, with how
    /// often each was seen. They are kept because removing them would
    /// change the document: a reader of PDF 2.0 ignores them.
    pub retired_left: Vec<(RetiredFeature, usize)>,
}

/// A feature PDF 2.0 retires that [`upgrade`] reports and leaves in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum RetiredFeature {
    /// Movie or Sound annotations (use Screen annotations and renditions).
    MovieOrSoundAnnotation,
    /// Movie or Sound actions.
    MovieOrSoundAction,
    /// An XFA form in the interactive form dictionary.
    XfaForm,
    /// `/NeedAppearances` in the interactive form dictionary.
    NeedAppearances,
    /// Transfer functions (`/TR`, `/TR2`) in a graphics state.
    TransferFunction,
    /// A blend mode given as an array of names.
    BlendModeArray,
    /// Open Prepress Interface dictionaries.
    Opi,
    /// A trap network annotation.
    TrapNetwork,
}

/// Brings `document` up to PDF 2.0 where that takes nothing away from it.
///
/// * The version becomes 2.0 (a later version is kept).
/// * Metadata moves to XMP: without an XMP packet one is created from the
///   `/Info` dictionary. `/Info` entries other than the two dates are then
///   removed where the XMP packet holds the same value.
/// * Retired keys that carry no information are removed: `/ProcSet`, the
///   `/Name` of Type 1, TrueType and multiple master fonts and of image
///   and form `XObjects`, `/CharSet` and `/CIDSet` of font descriptors.
/// * Standard 14 fonts get the widths and font descriptor that PDF 2.0
///   requires, when their encoding is `WinAnsiEncoding` (or built in, for
///   Symbol and `ZapfDingbats`).
///
/// Saving adds the trailer `/ID` that PDF 2.0 requires. Retired features
/// that mean something (movie annotations, XFA, transfer functions, ...)
/// are left alone and listed in the report.
///
/// # Errors
/// [`OpsError::Invalid`] for a document without a catalog and
/// [`OpsError::Unsupported`] for one that is still encrypted.
///
/// # Examples
/// ```
/// use pdfc_core::{Dictionary, Document, Object};
/// let mut doc = Document::with_version("1.4");
/// let catalog = doc.add_object(Dictionary::from_iter([("Type", Object::name("Catalog"))]));
/// doc.trailer.set("Root", catalog);
/// pdfc_ops::metadata::set_info(&mut doc, "Title", Some("Report"));
/// let report = pdfc_ops::pdf20::upgrade(&mut doc).unwrap();
/// assert_eq!(report.previous_version, "1.4");
/// assert!(report.xmp_created && report.info_keys_removed == 1);
/// assert!(doc.is_pdf20());
/// ```
pub fn upgrade(document: &mut Document<'_>) -> OpsResult<UpgradeReport> {
    if document.is_encrypted() {
        return Err(OpsError::Unsupported("the document is still encrypted"));
    }
    catalog_id(document)?;
    let mut report = UpgradeReport {
        previous_version: document.effective_version().to_owned(),
        ..UpgradeReport::default()
    };
    if !document.is_pdf20() {
        document
            .set_version("2.0")
            .map_err(|error| invalid(error.to_string()))?;
    }
    move_info_to_xmp(document, &mut report)?;
    let mut left: HashMap<RetiredFeature, usize> = HashMap::new();
    let mut incomplete_fonts = Vec::new();
    let mut unmapped_fonts = Vec::new();
    for (&id, object) in &mut document.objects {
        let (dict, is_stream) = match object {
            Object::Dictionary(dict) => (dict, false),
            Object::Stream(stream) => (&mut stream.dict, true),
            _ => continue,
        };
        report.retired_keys_removed += remove_retired_keys(dict, is_stream);
        note_retired(dict, &mut left);
        if let Some(font) = bare_standard_font(dict) {
            incomplete_fonts.push((id, font));
        }
        let cid_true_type = dict.has_type(b"Font")
            && matches!(dict.get_optional(b"Subtype"), Some(Object::Name(name)) if name == b"CIDFontType2")
            && !dict.has(b"CIDToGIDMap");
        if cid_true_type && let Some(descriptor) = dict.get_optional(b"FontDescriptor") {
            unmapped_fonts.push((id, descriptor.clone().into_owned()));
        }
    }
    for (id, descriptor) in unmapped_fonts {
        // Only an embedded font has glyph numbers to map to.
        let embedded = document
            .dereference(&descriptor)
            .as_dict()
            .is_ok_and(|descriptor| descriptor.has(b"FontFile2"));
        if embedded && let Ok(font) = document.get_dictionary_mut(id) {
            font.set("CIDToGIDMap", Object::name("Identity"));
            report.cid_maps_added += 1;
        }
    }
    for (id, font) in incomplete_fonts {
        let BareFont::Completable(font) = font else {
            report.fonts_left_incomplete += 1;
            continue;
        };
        let descriptor = document.add_object(font.font_descriptor());
        let complete = font.complete_font_dictionary(descriptor);
        if let Ok(dict) = document.get_dictionary_mut(id) {
            for key in [
                b"FirstChar".as_slice(),
                b"LastChar",
                b"Widths",
                b"FontDescriptor",
            ] {
                if let Ok(value) = complete.get(key) {
                    dict.set(key.to_vec(), value.clone());
                }
            }
            report.fonts_completed += 1;
        }
    }
    let mut left: Vec<_> = left.into_iter().collect();
    left.sort_unstable();
    report.retired_left = left;
    Ok(report)
}

/// The XMP properties that mirror the deprecated `/Info` keys: the Info
/// key, the namespace URI and the property name.
const XMP_MIRRORS: [(&str, &str, &str); 6] = [
    ("Title", "http://purl.org/dc/elements/1.1/", "title"),
    ("Author", "http://purl.org/dc/elements/1.1/", "creator"),
    ("Subject", "http://purl.org/dc/elements/1.1/", "description"),
    ("Keywords", "http://ns.adobe.com/pdf/1.3/", "Keywords"),
    ("Producer", "http://ns.adobe.com/pdf/1.3/", "Producer"),
    ("Creator", "http://ns.adobe.com/xap/1.0/", "CreatorTool"),
];

/// Moves what a PDF 2.0 document states in retired `/Info` entries into
/// its metadata packet. An entry that an existing packet does not repeat
/// stays where it is.
pub(crate) fn settle_info(document: &mut Document<'_>) {
    // Fails only without a catalog, which leaves nothing to move to.
    let _ = move_info_to_xmp(document, &mut UpgradeReport::default());
}

fn move_info_to_xmp(document: &mut Document<'_>, report: &mut UpgradeReport) -> OpsResult<()> {
    let info = read_info(document);
    let deprecated: Vec<&String> = info
        .keys()
        .filter(|key| !INFO_KEYS_KEPT.contains(&key.as_bytes()))
        .collect();
    if deprecated.is_empty() {
        return Ok(());
    }
    if read_xmp(document).is_none() {
        let packet = xmp_from_info(document);
        set_xmp(document, &packet)?;
        report.xmp_created = true;
    }
    let properties = read_xmp(document)
        .and_then(|packet| crate::xmp::read_properties(&packet).ok())
        .unwrap_or_default();
    let mirrored = |key: &str, value: &str| {
        XMP_MIRRORS
            .iter()
            .find(|(info_key, _, _)| *info_key == key)
            .is_some_and(|(_, namespace, name)| {
                properties.iter().any(|p| {
                    p.namespace == *namespace && p.name == *name && p.value == value.trim()
                })
            })
    };
    let removable: Vec<String> = deprecated
        .into_iter()
        .filter(|key| mirrored(key, &info[*key]))
        .cloned()
        .collect();
    report.info_keys_kept = info.len()
        - removable.len()
        - info
            .keys()
            .filter(|key| INFO_KEYS_KEPT.contains(&key.as_bytes()))
            .count();
    report.info_keys_removed = removable.len();
    let info_id = match document.trailer.get(b"Info") {
        Ok(Object::Reference(id)) => Some(*id),
        _ => None,
    };
    let remove = |dict: &mut Dictionary<'_>| {
        for key in &removable {
            dict.remove(key.as_bytes());
        }
        dict.is_empty()
    };
    let emptied = match info_id {
        Some(id) => document.get_dictionary_mut(id).is_ok_and(remove),
        None => match document.trailer.get_mut(b"Info") {
            Ok(Object::Dictionary(dict)) => remove(dict),
            _ => false,
        },
    };
    if emptied {
        document.trailer.remove(b"Info");
        if let Some(id) = info_id {
            document.objects.remove(&id);
        }
    }
    Ok(())
}

/// Removes the retired keys that carry no information; returns how many.
fn remove_retired_keys(dict: &mut Dictionary<'_>, is_stream: bool) -> usize {
    let mut removed = 0;
    // `/ProcSet` only ever appears in a resource dictionary: one that is an
    // object of its own, or one written inside its page, form or pattern.
    if dict.has(b"ProcSet") && dict.type_name().is_none() {
        removed += usize::from(dict.remove(b"ProcSet").is_some());
    }
    if let Ok(Object::Dictionary(resources)) = dict.get_mut(b"Resources") {
        removed += usize::from(resources.remove(b"ProcSet").is_some());
    }
    let subtype = match dict.get_optional(b"Subtype") {
        Some(Object::Name(name)) => name.as_slice(),
        _ => b"",
    };
    let named = match dict.type_name() {
        Some(b"Font") => matches!(subtype, b"Type1" | b"TrueType" | b"MMType1"),
        Some(b"XObject") | None => is_stream && matches!(subtype, b"Image" | b"Form"),
        _ => false,
    };
    if named {
        removed += usize::from(dict.remove(b"Name").is_some());
    }
    if dict.has_type(b"FontDescriptor") {
        removed += usize::from(dict.remove(b"CharSet").is_some());
        removed += usize::from(dict.remove(b"CIDSet").is_some());
    }
    removed
}

/// Counts the retired features of `dict` that stay in the document.
fn note_retired(dict: &Dictionary<'_>, left: &mut HashMap<RetiredFeature, usize>) {
    let name = |key: &[u8]| match dict.get_optional(key) {
        Some(Object::Name(name)) => name.as_slice(),
        _ => b"",
    };
    let mut note = |feature| *left.entry(feature).or_default() += 1;
    match name(b"Subtype") {
        b"Movie" | b"Sound" if dict.has(b"Rect") => note(RetiredFeature::MovieOrSoundAnnotation),
        b"TrapNet" if dict.has(b"Rect") => note(RetiredFeature::TrapNetwork),
        _ => {}
    }
    if matches!(name(b"S"), b"Movie" | b"Sound") && !dict.has(b"Rect") {
        note(RetiredFeature::MovieOrSoundAction);
    }
    if dict.has(b"XFA") && dict.has(b"Fields") {
        note(RetiredFeature::XfaForm);
    }
    if dict.has(b"NeedAppearances") && dict.has(b"Fields") {
        note(RetiredFeature::NeedAppearances);
    }
    if dict.has(b"OPI") {
        note(RetiredFeature::Opi);
    }
    let is_graphics_state = dict.has_type(b"ExtGState")
        || (dict.type_name().is_none()
            && [b"BM".as_slice(), b"ca", b"CA", b"SMask", b"LW"]
                .iter()
                .any(|key| dict.has(key)));
    if is_graphics_state {
        if dict.has(b"TR") || dict.has(b"TR2") {
            note(RetiredFeature::TransferFunction);
        }
        if matches!(dict.get_optional(b"BM"), Some(Object::Array(_))) {
            note(RetiredFeature::BlendModeArray);
        }
    }
}

/// What [`upgrade`] can do for a standard 14 font that has neither widths
/// nor a descriptor.
enum BareFont {
    /// Its widths are known for the encoding it uses.
    Completable(StandardFont),
    /// Its encoding is not one the built-in width tables are keyed by.
    UnknownWidths,
}

/// `Some` when `dict` is a standard 14 font without widths or descriptor.
fn bare_standard_font(dict: &Dictionary<'_>) -> Option<BareFont> {
    if !dict.has_type(b"Font") || dict.has(b"FontDescriptor") || dict.has(b"Widths") {
        return None;
    }
    let name = |key: &[u8]| match dict.get_optional(key) {
        Some(Object::Name(name)) => Some(name.as_slice()),
        _ => None,
    };
    if name(b"Subtype") != Some(b"Type1") {
        return None;
    }
    // Exact names only: an alias such as Arial is not one of the 14.
    let font = StandardFont::from_name(name(b"BaseFont")?)
        .filter(|font| Some(font.base_name().as_bytes()) == name(b"BaseFont"))?;
    let encoding_fits = if font.is_symbolic() {
        !dict.has(b"Encoding")
    } else {
        name(b"Encoding") == Some(b"WinAnsiEncoding")
    };
    Some(if encoding_fits {
        BareFont::Completable(font)
    } else {
        BareFont::UnknownWidths
    })
}

/// What [`compress_streams_with_brotli`] did.
#[cfg(feature = "brotli")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BrotliReport {
    /// Streams that now use `BrotliDecode`.
    pub streams: usize,
    /// Their size before, in bytes as stored.
    pub bytes_before: usize,
    /// Their size after.
    pub bytes_after: usize,
}

/// Recompresses the streams of a PDF 2.0 document with Brotli where that
/// makes them smaller, and declares the extension in the catalog.
///
/// Streams without a filter and streams with `FlateDecode` alone are
/// taken; a predictor stays as it is, since `BrotliDecode` takes the same
/// parameters. XMP metadata stays readable as text, and cross-reference
/// and object streams are written by the saver with `FlateDecode`, so that
/// a reader finds the catalog (and the extension in it) without Brotli.
///
/// `BrotliDecode` is an extension to PDF 2.0 ("Brotli compression in
/// PDF", PDF Association). Readers without it cannot show the document.
///
/// # Errors
/// [`OpsError::Invalid`] when the document is not PDF 2.0 (raise it with
/// [`upgrade`] first) or has no catalog; [`OpsError::Unsupported`] when it
/// is still encrypted.
#[cfg(feature = "brotli")]
pub fn compress_streams_with_brotli(document: &mut Document<'_>) -> OpsResult<BrotliReport> {
    if !document.effective_version().starts_with('2') {
        return Err(OpsError::Invalid(
            "Brotli streams need a PDF 2.0 document".to_owned(),
        ));
    }
    if document.is_encrypted() {
        return Err(OpsError::Unsupported("recompressing an encrypted document"));
    }
    let inflate = pdfc_flate::InflateOptions {
        max_output: pdfc_core::DEFAULT_MAX_DECODED_STREAM,
        verify_checksum: false,
        allow_truncated: false,
    };
    let mut report = BrotliReport::default();
    for object in document.objects.values_mut() {
        let Object::Stream(stream) = object else {
            continue;
        };
        if [&b"XRef"[..], b"ObjStm", b"Metadata"]
            .iter()
            .any(|kind| stream.dict.has_type(kind))
        {
            continue;
        }
        let raw = match stream.dict.get_optional(b"Filter") {
            None => None,
            Some(Object::Name(name)) if name == b"FlateDecode" => Some(()),
            Some(Object::Array(filters)) if matches!(filters.as_slice(), [Object::Name(name)] if name == b"FlateDecode") => {
                Some(())
            }
            Some(_) => continue,
        };
        let packed = match raw {
            None => pdfc_brotli::compress(&stream.content),
            Some(()) => match pdfc_flate::zlib_decompress_with(&stream.content, &inflate) {
                Ok(plain) => pdfc_brotli::compress(&plain),
                // A stream that does not inflate cleanly is left alone.
                Err(_) => continue,
            },
        };
        if packed.len() >= stream.content.len() {
            continue;
        }
        report.streams += 1;
        report.bytes_before += stream.content.len();
        report.bytes_after += packed.len();
        stream.dict.set("Filter", Object::name("BrotliDecode"));
        stream.set_content(packed);
    }
    if report.streams > 0 {
        add_extension(document, &DeveloperExtension::brotli())?;
    }
    Ok(report)
}

/// What [`remove_xfa`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct XfaRemoval {
    /// The form carried XFA data, and it was removed.
    pub removed: bool,
    /// How many ordinary form fields the document still has. With none,
    /// the form existed only as XFA: the pages then usually hold nothing
    /// but a notice that the reader cannot show the form.
    pub fields_left: usize,
    /// The catalog's `/NeedsRendering` flag, which marks a document whose
    /// pages a reader has to build from the XFA data, was removed.
    pub needs_rendering_removed: bool,
}

fn form_dictionary<'s, 'a>(document: &'s Document<'a>) -> Option<&'s Dictionary<'a>> {
    let catalog = document.catalog().ok()?;
    document
        .dereference(catalog.get(b"AcroForm").ok()?)
        .as_dict()
        .ok()
}

/// Whether the document's form carries XFA data, which PDF 2.0 retired.
#[must_use]
pub fn has_xfa(document: &Document<'_>) -> bool {
    form_dictionary(document).is_some_and(|form| form.has(b"XFA"))
}

/// Removes the XFA data of the document's form, leaving its ordinary
/// form fields in place, and the catalog's `/NeedsRendering` flag.
///
/// XFA is a second description of a form that PDF 2.0 retired. Where a
/// form has both descriptions, readers that know XFA show that one, and
/// removing it makes every reader show the ordinary fields. The XFA
/// streams stay in the file until [`crate::doc::remove_unused_objects`]
/// runs.
///
/// # Errors
/// [`OpsError::Invalid`] for a document without a catalog.
pub fn remove_xfa(document: &mut Document<'_>) -> OpsResult<XfaRemoval> {
    let catalog_id = catalog_id(document)?;
    let mut report = XfaRemoval::default();
    if let Some(form) = form_dictionary(document) {
        report.fields_left = form
            .get(b"Fields")
            .map(|fields| document.dereference(fields))
            .and_then(Object::as_array)
            .map_or(0, Vec::len);
        report.removed = form.has(b"XFA");
    }
    let catalog = document
        .get_dictionary_mut(catalog_id)
        .map_err(|_| invalid("the catalog is not a dictionary"))?;
    report.needs_rendering_removed = catalog.remove(b"NeedsRendering").is_some();
    if !report.removed {
        return Ok(report);
    }
    let holder = catalog.get(b"AcroForm").cloned();
    match holder {
        Ok(Object::Reference(id)) => {
            if let Ok(form) = document.get_dictionary_mut(id) {
                form.remove(b"XFA");
            }
        }
        _ => {
            if let Ok(Object::Dictionary(form)) = catalog.get_mut(b"AcroForm") {
                form.remove(b"XFA");
            }
        }
    }
    Ok(report)
}

/// Refuses a document that is not PDF 2.0, for a feature that only
/// PDF 2.0 has.
pub(crate) fn require_pdf20(document: &Document<'_>) -> OpsResult<()> {
    if document.is_pdf20() {
        Ok(())
    } else {
        Err(OpsError::Unsupported(
            "this is a PDF 2.0 feature and the document is an earlier version; \
             call pdf20::upgrade first",
        ))
    }
}
