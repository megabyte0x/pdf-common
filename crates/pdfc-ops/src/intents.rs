//! Output intents (ISO 32000-2 §14.11.5): the printing condition a
//! document, or since PDF 2.0 a single page, is prepared for, with the
//! ICC profile that describes it.
//!
//! PDF 2.0 adds three things, all read here as data: output intents on a
//! page, which override the document's for that page; a profile given by
//! reference (`/DestOutputProfileRef`) with its name, check sum and
//! addresses in place of an embedded one; and mixing hints and spectral
//! data, whose presence is reported. Writing covers intents with an
//! embedded or a referenced profile, on the document or on a page.
//!
//! Nothing here converts colours. The renderers of this workspace do not
//! use output intents yet.

use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};

use crate::doc::catalog_id;
use crate::error::{OpsError, OpsResult, invalid};
use crate::pdf20::require_pdf20;
use crate::text::{decode_text, text_object_for};

/// Most output intents read from or stored in one place.
pub const OUTPUT_INTENTS_MAX: usize = 64;
/// Most addresses read from or stored in one profile reference.
pub const PROFILE_URLS_MAX: usize = 16;
/// Largest profile embedded by [`add_output_intent`].
pub const PROFILE_BYTES_MAX: usize = 64 << 20;

/// Where output intents are stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IntentTarget {
    /// The whole document.
    Document,
    /// One page, by 0-based index (PDF 2.0).
    Page(usize),
}

/// A profile that is named, not embedded (`/DestOutputProfileRef`,
/// PDF 2.0).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProfileReference {
    /// The profile's name, as its description tag gives it.
    pub name: Option<String>,
    /// Where the profile can be fetched.
    pub urls: Vec<String>,
    /// The MD5 check sum of the profile, 16 bytes.
    pub checksum: Option<Vec<u8>>,
    /// The four bytes of the profile's ICC version.
    pub icc_version: Option<Vec<u8>>,
    /// The four-character signature of the profile's colour space, for
    /// example `CMYK`.
    pub color_space: Option<String>,
}

/// The profile of an output intent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IntentProfile {
    /// The intent names a registered condition and carries no profile.
    None,
    /// The profile is in the file.
    Embedded {
        /// The stream that holds it, when it is an object of its own.
        id: Option<ObjectId>,
        /// The number of colour components it declares (`/N`).
        components: Option<i64>,
    },
    /// The profile is named and fetched from elsewhere.
    Referenced(ProfileReference),
}

/// One output intent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputIntent {
    /// The kind of intent, for example `GTS_PDFX` or `GTS_PDFA1`.
    pub subtype: String,
    /// The condition's identifier in its registry, for example
    /// `FOGRA39`, or `Custom`.
    pub identifier: Option<String>,
    /// A description of the condition for people.
    pub condition: Option<String>,
    /// The registry that defines the condition.
    pub registry: Option<String>,
    /// More about the condition for people.
    pub info: Option<String>,
    /// The profile.
    pub profile: IntentProfile,
    /// The intent carries mixing hints (`/MixingHints`, PDF 2.0).
    pub has_mixing_hints: bool,
    /// The intent carries spectral data (`/SpectralData`, PDF 2.0).
    pub has_spectral_data: bool,
}

/// The dictionary that holds the `/OutputIntents` of `target`.
fn holder(document: &Document<'_>, target: IntentTarget) -> OpsResult<ObjectId> {
    match target {
        IntentTarget::Document => catalog_id(document),
        IntentTarget::Page(index) => document
            .page_ids()
            .get(index)
            .copied()
            .ok_or_else(|| invalid("the document has no such page")),
    }
}

fn entries<'s, 'a>(document: &'s Document<'a>, holder: ObjectId) -> &'s [Object<'a>] {
    document
        .get_dictionary(holder)
        .ok()
        .and_then(|dict| dict.get_optional(b"OutputIntents"))
        .map(|value| document.dereference(value))
        .and_then(|value| value.as_array().ok())
        .map_or(&[], Vec::as_slice)
}

fn read_reference(document: &Document<'_>, reference: &Dictionary<'_>) -> ProfileReference {
    let get = |key: &[u8]| {
        reference
            .get_optional(key)
            .map(|value| document.dereference(value))
    };
    let bytes = |key: &[u8]| get(key).and_then(|value| value.as_str().ok());
    let urls = get(b"URLs")
        .and_then(|urls| urls.as_array().ok())
        .map(|urls| {
            let urls = urls.iter().take(PROFILE_URLS_MAX);
            // Each address is a URL file specification; a bare string is
            // read too.
            urls.filter_map(|url| match document.dereference(url) {
                Object::Dictionary(spec) => spec
                    .get_optional(b"F")
                    .map(|file| document.dereference(file))
                    .and_then(|file| file.as_str().ok()),
                other => other.as_str().ok(),
            })
            .map(|url| String::from_utf8_lossy(url).into_owned())
            .collect()
        })
        .unwrap_or_default();
    ProfileReference {
        name: bytes(b"ProfileName").map(decode_text),
        urls,
        checksum: bytes(b"CheckSum").map(<[u8]>::to_vec),
        icc_version: bytes(b"ICCVersion").map(<[u8]>::to_vec),
        color_space: bytes(b"ProfileCS").map(|cs| String::from_utf8_lossy(cs).into_owned()),
    }
}

fn read_intent(document: &Document<'_>, entry: &Object<'_>) -> Option<OutputIntent> {
    let intent = document.dereference(entry).as_dict().ok()?;
    let subtype = intent.get_optional(b"S")?;
    let subtype = document.dereference(subtype).as_name().ok()?;
    let text = |key: &[u8]| {
        intent
            .get_optional(key)
            .map(|value| document.dereference(value))
            .and_then(|value| value.as_str().ok())
            .map(decode_text)
    };
    let profile = match intent.get_optional(b"DestOutputProfile") {
        Some(profile) => match document.dereference(profile) {
            Object::Stream(stream) => IntentProfile::Embedded {
                id: profile.as_reference().ok(),
                components: stream.dict.get_optional(b"N").and_then(|n| n.as_i64().ok()),
            },
            _ => IntentProfile::None,
        },
        None => intent
            .get_optional(b"DestOutputProfileRef")
            .map(|reference| document.dereference(reference))
            .and_then(|reference| reference.as_dict().ok())
            .map_or(IntentProfile::None, |reference| {
                IntentProfile::Referenced(read_reference(document, reference))
            }),
    };
    Some(OutputIntent {
        subtype: String::from_utf8_lossy(subtype).into_owned(),
        identifier: text(b"OutputConditionIdentifier"),
        condition: text(b"OutputCondition"),
        registry: text(b"RegistryName"),
        info: text(b"Info"),
        profile,
        has_mixing_hints: intent.has(b"MixingHints"),
        has_spectral_data: intent.has(b"SpectralData"),
    })
}

/// The output intents of `target`, in order. Entries that are not output
/// intents are skipped. A page without intents of its own yields an empty
/// list: the document's then apply to it.
///
/// # Errors
/// [`OpsError::Invalid`] when the document has no catalog or no such
/// page.
pub fn read_output_intents(
    document: &Document<'_>,
    target: IntentTarget,
) -> OpsResult<Vec<OutputIntent>> {
    let holder = holder(document, target)?;
    let entries = entries(document, holder).iter().take(OUTPUT_INTENTS_MAX);
    Ok(entries
        .filter_map(|entry| read_intent(document, entry))
        .collect())
}

/// An output intent to add.
#[derive(Clone, Debug, Default)]
pub struct NewOutputIntent<'p> {
    /// The kind of intent, for example `GTS_PDFX`.
    pub subtype: &'p str,
    /// The condition's identifier, for example `FOGRA39` or `Custom`.
    pub identifier: &'p str,
    /// A description of the condition for people.
    pub condition: Option<&'p str>,
    /// The registry that defines the condition.
    pub registry: Option<&'p str>,
    /// More about the condition for people.
    pub info: Option<&'p str>,
    /// An ICC profile to embed.
    pub profile: Option<&'p [u8]>,
    /// A profile to name in place of an embedded one (PDF 2.0). Not
    /// together with [`Self::profile`].
    pub reference: Option<ProfileReference>,
}

/// The number of colour components of an ICC profile, from the colour
/// space its header names.
fn profile_components(profile: &[u8]) -> OpsResult<i64> {
    if profile.len() < 128 || profile.len() > PROFILE_BYTES_MAX || &profile[36..40] != b"acsp" {
        return Err(invalid("the profile is not an ICC profile"));
    }
    match &profile[16..20] {
        b"GRAY" => Ok(1),
        b"RGB " | b"Lab " => Ok(3),
        b"CMYK" => Ok(4),
        _ => Err(invalid(
            "the profile's colour space is not gray, RGB, Lab or CMYK",
        )),
    }
}

fn reference_dictionary(
    document: &Document<'_>,
    reference: &ProfileReference,
) -> OpsResult<Dictionary<'static>> {
    if reference.urls.len() > PROFILE_URLS_MAX {
        return Err(OpsError::Limit("profile addresses"));
    }
    if reference.name.is_none() && reference.urls.is_empty() && reference.checksum.is_none() {
        return Err(invalid(
            "a profile reference needs a name, an address or a check sum",
        ));
    }
    let mut dict = Dictionary::with_capacity(5);
    if let Some(name) = &reference.name {
        dict.set("ProfileName", text_object_for(document, name));
    }
    if let Some(checksum) = &reference.checksum {
        if checksum.len() != 16 {
            return Err(invalid("the check sum of a profile is 16 bytes"));
        }
        dict.set(
            "CheckSum",
            Object::String(checksum.clone(), StringFormat::Hexadecimal),
        );
    }
    if let Some(version) = &reference.icc_version {
        if version.len() != 4 {
            return Err(invalid("the ICC version of a profile is 4 bytes"));
        }
        dict.set(
            "ICCVersion",
            Object::String(version.clone(), StringFormat::Hexadecimal),
        );
    }
    if let Some(space) = &reference.color_space {
        if space.len() != 4 || !space.is_ascii() {
            return Err(invalid("a colour space signature is four ASCII characters"));
        }
        dict.set(
            "ProfileCS",
            Object::string_literal(space.as_bytes().to_vec()),
        );
    }
    if !reference.urls.is_empty() {
        let mut urls = Vec::with_capacity(reference.urls.len());
        for url in &reference.urls {
            let plain = url.bytes().all(|byte| byte.is_ascii_graphic());
            if url.is_empty() || !plain || url.len() > 2_048 {
                return Err(invalid("a profile address is a plain ASCII URL"));
            }
            let mut spec = Dictionary::with_capacity(3);
            spec.set("Type", Object::name("Filespec"));
            spec.set("FS", Object::name("URL"));
            spec.set("F", Object::string_literal(url.as_bytes().to_vec()));
            urls.push(Object::Dictionary(spec));
        }
        dict.set("URLs", Object::Array(urls));
    }
    Ok(dict)
}

/// Adds an output intent to `target`. A place holds one intent of each
/// kind; adding a second of the same kind is refused.
///
/// # Errors
/// [`OpsError::Unsupported`] when the document is not PDF 2.0 and the
/// target is a page or the profile is given by reference;
/// [`OpsError::Invalid`] for an empty kind or identifier, a kind the
/// place already has, a profile together with a reference, bytes that
/// are not an ICC profile, a reference that names nothing, or a document
/// without such a page; [`OpsError::Limit`] above
/// [`OUTPUT_INTENTS_MAX`] intents or [`PROFILE_URLS_MAX`] addresses.
pub fn add_output_intent(
    document: &mut Document<'_>,
    target: IntentTarget,
    intent: &NewOutputIntent<'_>,
) -> OpsResult<()> {
    if matches!(target, IntentTarget::Page(_)) || intent.reference.is_some() {
        require_pdf20(document)?;
    }
    let plain = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_graphic());
    if !plain(intent.subtype) || intent.subtype.len() > 127 {
        return Err(invalid("the kind of an output intent is a plain name"));
    }
    if intent.identifier.is_empty() {
        return Err(invalid("an output intent needs a condition identifier"));
    }
    if intent.profile.is_some() && intent.reference.is_some() {
        return Err(invalid(
            "a profile is embedded or named by reference, not both",
        ));
    }
    let holder = holder(document, target)?;
    let existing = read_output_intents(document, target)?;
    if existing.iter().any(|other| other.subtype == intent.subtype) {
        return Err(invalid(
            "the place already has an output intent of this kind",
        ));
    }
    let mut list: Vec<Object<'static>> = entries(document, holder)
        .iter()
        .map(|entry| entry.clone().into_owned())
        .collect();
    if list.len() >= OUTPUT_INTENTS_MAX {
        return Err(OpsError::Limit("output intents"));
    }
    let mut dict = Dictionary::with_capacity(7);
    dict.set("Type", Object::name("OutputIntent"));
    dict.set("S", Object::name(intent.subtype.as_bytes()));
    let identifier = text_object_for(document, intent.identifier);
    dict.set("OutputConditionIdentifier", identifier);
    let optional = [
        ("OutputCondition", intent.condition),
        ("RegistryName", intent.registry),
        ("Info", intent.info),
    ];
    for (key, text) in optional {
        if let Some(text) = text {
            dict.set(key, text_object_for(document, text));
        }
    }
    if let Some(profile) = intent.profile {
        let components = profile_components(profile)?;
        let mut stream_dict = Dictionary::with_capacity(3);
        stream_dict.set("N", components);
        let mut stream = Stream::new(stream_dict, profile.to_vec());
        stream.compress(6);
        let id = document.add_object(stream);
        dict.set("DestOutputProfile", id);
    }
    if let Some(reference) = &intent.reference {
        let reference = reference_dictionary(document, reference)?;
        dict.set("DestOutputProfileRef", Object::Dictionary(reference));
    }
    list.push(Object::Reference(document.add_object(dict)));
    document
        .get_dictionary_mut(holder)
        .map_err(|_| invalid("the place for the output intents is not a dictionary"))?
        .set("OutputIntents", Object::Array(list));
    Ok(())
}

/// Removes the output intents of `target` and returns how many there
/// were. Their objects stay in the file until
/// [`crate::doc::remove_unused_objects`] runs.
///
/// # Errors
/// [`OpsError::Invalid`] when the document has no catalog or no such
/// page.
pub fn remove_output_intents(
    document: &mut Document<'_>,
    target: IntentTarget,
) -> OpsResult<usize> {
    let holder = holder(document, target)?;
    let count = entries(document, holder).len();
    if let Ok(dict) = document.get_dictionary_mut(holder) {
        dict.remove(b"OutputIntents");
    }
    Ok(count)
}
