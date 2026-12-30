//! Output intents (ISO 32000-2 §14.11.5): the printing condition a
//! document, or since PDF 2.0 a single page, is prepared for, with the
//! ICC profile that describes it.
//!
//! PDF 2.0 adds three things, all read here as data: output intents on a
//! page, which override the document's for that page; a profile given by
//! reference (`/DestOutputProfileRef`) with its name, check sum and
//! addresses in place of an embedded one; and, for spot colours, mixing
//! hints and measured spectral data. All of it can be written too.
//!
//! Nothing here converts colours. The renderers of this workspace do not
//! use output intents yet.

use pdfc_core::{DecodeOptions, Dictionary, Document, Object, ObjectId, Stream, StringFormat};

use crate::doc::catalog_id;
use crate::error::{OpsError, OpsResult, invalid};
use crate::geom::number;
use crate::pdf20::require_pdf20;
use crate::text::{decode_text, text_object_for};

/// Most output intents read from or stored in one place.
pub const OUTPUT_INTENTS_MAX: usize = 64;
/// Most addresses read from or stored in one profile reference.
pub const PROFILE_URLS_MAX: usize = 16;
/// Largest profile embedded by [`add_output_intent`].
pub const PROFILE_BYTES_MAX: usize = 64 << 20;
/// Most colorants read or written in the hints or spectral data of one
/// output intent.
pub const COLORANTS_MAX: usize = 256;
/// Most samples of a dot gain curve written.
pub const DOT_GAIN_SAMPLES_MAX: usize = 4_096;
/// Longest spectral data of one colorant written or read.
pub const SPECTRAL_BYTES_MAX: usize = 16 << 20;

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

/// How the inks of a printing condition behave (ISO 32000-2 §8.6.6.5,
/// Table 72), named by colorant; `Default` stands for the others.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MixingHints {
    /// How much each ink covers what lies under it, 0 to 1.
    pub solidities: Vec<(String, f64)>,
    /// The inks in the order they are laid down. Needed with solidities.
    pub printing_order: Vec<String>,
    /// The dot gain of each ink.
    pub dot_gain: Vec<(String, DotGain)>,
}

/// The dot gain of one ink: what the amount of ink comes out as.
#[derive(Clone, Debug, PartialEq)]
pub enum DotGain {
    /// The amounts at evenly spaced inputs from 0 to 1, 2 to
    /// [`DOT_GAIN_SAMPLES_MAX`] of them.
    Samples(Vec<f64>),
    /// Read only: a function this module does not evaluate.
    Function(Option<ObjectId>),
}

/// One output intent.
#[derive(Clone, Debug, PartialEq)]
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
    /// The mixing hints, when the intent has some.
    pub mixing_hints: Option<MixingHints>,
    /// The colorants whose spectral data the intent holds, in order. Read
    /// one with [`spectral_data`].
    pub spectral_colorants: Vec<String>,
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

fn decoded(stream: &Stream<'_>, most: usize) -> Option<Vec<u8>> {
    let options = DecodeOptions { max_output: most };
    stream.decode(&options).ok()?.into_data()
}

fn utf8(name: &[u8]) -> String {
    String::from_utf8_lossy(name).into_owned()
}

/// The dot gain in `function`: its samples when it is a sampled function
/// in the form this module writes, else only where it is.
fn read_dot_gain(document: &Document<'_>, function: &Object<'_>) -> DotGain {
    let samples = || {
        let stream = document.dereference(function).as_stream().ok()?;
        let entry = |key: &[u8]| Some(document.dereference(stream.dict.get_optional(key)?));
        let unit = |key: &[u8]| {
            let range = entry(key).and_then(|range| range.as_array().ok());
            range.is_some_and(|range| {
                range.len() == 2
                    && range[0].as_f64().ok() == Some(0.0)
                    && range[1].as_f64().ok() == Some(1.0)
            })
        };
        let count = entry(b"Size")?.as_array().ok()?.first()?.as_i64().ok()?;
        let count = usize::try_from(count).ok()?;
        let plain = entry(b"FunctionType")?.as_i64().ok()? == 0
            && entry(b"BitsPerSample")?.as_i64().ok()? == 16
            && !stream.dict.has(b"Encode")
            && !stream.dict.has(b"Decode")
            && unit(b"Domain")
            && unit(b"Range");
        if !plain || !(2..=DOT_GAIN_SAMPLES_MAX).contains(&count) {
            return None;
        }
        let data = decoded(stream, count * 2 + 64)?;
        let (pairs, _) = data.get(..count * 2)?.as_chunks::<2>();
        let sample = |pair: &[u8; 2]| f64::from(u16::from_be_bytes(*pair)) / 65_535.0;
        Some(pairs.iter().map(sample).collect())
    };
    samples().map_or_else(
        || DotGain::Function(function.as_reference().ok()),
        DotGain::Samples,
    )
}

fn read_hints(document: &Document<'_>, hints: &Dictionary<'_>) -> MixingHints {
    let get = |key: &[u8]| {
        hints
            .get_optional(key)
            .map(|value| document.dereference(value))
    };
    let by_ink = |key: &[u8]| {
        let entries = get(key).and_then(|value| value.as_dict().ok());
        entries.into_iter().flat_map(Dictionary::iter)
    };
    MixingHints {
        solidities: by_ink(b"Solidities")
            .filter_map(|(ink, value)| {
                Some((utf8(ink), document.dereference(value).as_f64().ok()?))
            })
            .take(COLORANTS_MAX)
            .collect(),
        printing_order: get(b"PrintingOrder")
            .and_then(|order| order.as_array().ok())
            .into_iter()
            .flatten()
            .filter_map(|ink| document.dereference(ink).as_name().ok())
            .take(COLORANTS_MAX)
            .map(utf8)
            .collect(),
        dot_gain: by_ink(b"DotGain")
            .map(|(ink, function)| (utf8(ink), read_dot_gain(document, function)))
            .take(COLORANTS_MAX)
            .collect(),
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
        mixing_hints: intent
            .get_optional(b"MixingHints")
            .and_then(|hints| document.dereference(hints).as_dict().ok())
            .map(|hints| read_hints(document, hints)),
        spectral_colorants: intent
            .get_optional(b"SpectralData")
            .and_then(|data| document.dereference(data).as_dict().ok())
            .map(|data| {
                let names = data.iter().take(COLORANTS_MAX);
                names.map(|(name, _)| utf8(name)).collect()
            })
            .unwrap_or_default(),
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

/// The spectral data of `colorant` in the output intent at `intent` in the
/// list [`read_output_intents`] gives: a CxF/X-4 file.
///
/// # Errors
/// [`OpsError::Invalid`] when there is no such intent or colorant, or the
/// data cannot be decoded within [`SPECTRAL_BYTES_MAX`].
pub fn spectral_data(
    document: &Document<'_>,
    target: IntentTarget,
    intent: usize,
    colorant: &str,
) -> OpsResult<Vec<u8>> {
    let holder = holder(document, target)?;
    let entries = entries(document, holder).iter().take(OUTPUT_INTENTS_MAX);
    entries
        .filter(|entry| read_intent(document, entry).is_some())
        .nth(intent)
        .and_then(|entry| document.dereference(entry).as_dict().ok())
        .and_then(|intent| intent.get_optional(b"SpectralData"))
        .and_then(|data| document.dereference(data).as_dict().ok())
        .and_then(|data| data.get_optional(colorant.as_bytes()))
        .and_then(|data| document.dereference(data).as_stream().ok())
        .and_then(|data| decoded(data, SPECTRAL_BYTES_MAX))
        .ok_or_else(|| invalid("the output intent has no readable data for this colorant"))
}

/// Whether `inks` can be written as the names of a dictionary.
fn check_inks<'n>(inks: impl ExactSizeIterator<Item = &'n str>) -> OpsResult<()> {
    if inks.len() > COLORANTS_MAX {
        return Err(OpsError::Limit("colorants of an output intent"));
    }
    let mut seen = std::collections::BTreeSet::new();
    for ink in inks {
        if ink.is_empty() || ink.len() > 127 || !seen.insert(ink) {
            return Err(invalid(
                "a colorant has a name of up to 127 bytes and stands once in a list",
            ));
        }
    }
    Ok(())
}

fn check_hints(hints: &MixingHints) -> OpsResult<()> {
    check_inks(hints.solidities.iter().map(|(ink, _)| ink.as_str()))?;
    check_inks(hints.printing_order.iter().map(String::as_str))?;
    check_inks(hints.dot_gain.iter().map(|(ink, _)| ink.as_str()))?;
    let unit = |value: &f64| (0.0..=1.0).contains(value);
    if !hints.solidities.iter().all(|(_, solidity)| unit(solidity)) {
        return Err(invalid("a solidity lies between 0 and 1"));
    }
    if hints.printing_order.is_empty() && !hints.solidities.is_empty() {
        return Err(invalid("solidities need the printing order of the inks"));
    }
    for (_, gain) in &hints.dot_gain {
        match gain {
            DotGain::Samples(samples)
                if (2..=DOT_GAIN_SAMPLES_MAX).contains(&samples.len())
                    && samples.iter().all(unit) => {}
            _ => {
                return Err(invalid(
                    "a dot gain is written from 2 to 4096 samples between 0 and 1",
                ));
            }
        }
    }
    Ok(())
}

/// Dictionary from checked hints; the curves become objects of their own.
fn hints_dictionary(document: &mut Document<'_>, hints: &MixingHints) -> Dictionary<'static> {
    let mut dict = Dictionary::with_capacity(3);
    if !hints.solidities.is_empty() {
        let mut solidities = Dictionary::with_capacity(hints.solidities.len());
        for (ink, solidity) in &hints.solidities {
            solidities.set(ink.as_bytes(), number(*solidity));
        }
        dict.set("Solidities", solidities);
    }
    if !hints.printing_order.is_empty() {
        let order = hints.printing_order.iter();
        let order = order.map(|ink| Object::name(ink.as_bytes())).collect();
        dict.set("PrintingOrder", Object::Array(order));
    }
    if !hints.dot_gain.is_empty() {
        let mut gains = Dictionary::with_capacity(hints.dot_gain.len());
        for (ink, gain) in &hints.dot_gain {
            let DotGain::Samples(samples) = gain else {
                continue;
            };
            let mut function = Dictionary::with_capacity(6);
            let unit = Object::Array(vec![Object::Integer(0), Object::Integer(1)]);
            function.set("FunctionType", 0);
            function.set("Domain", unit.clone());
            function.set("Range", unit);
            function.set("Size", Object::Array(vec![samples.len().into()]));
            function.set("BitsPerSample", 16);
            let mut data = Vec::with_capacity(samples.len() * 2);
            for sample in samples {
                // Checked to lie between 0 and 1.
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let sample = (sample * 65_535.0).round() as u16;
                data.extend(sample.to_be_bytes());
            }
            let mut function = Stream::new(function, data);
            function.compress(6);
            gains.set(ink.as_bytes(), document.add_object(function));
        }
        dict.set("DotGain", gains);
    }
    dict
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
    /// How the inks behave (PDF 2.0).
    pub mixing_hints: Option<MixingHints>,
    /// Measured spectral data of spot colours, each a colorant and its
    /// CxF/X-4 file (ISO 17972-4), which is stored as given (PDF 2.0).
    pub spectral_data: Vec<(&'p str, &'p [u8])>,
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
/// target is a page, the profile is given by reference, or the intent has
/// mixing hints or spectral data;
/// [`OpsError::Invalid`] for an empty kind or identifier, a kind the
/// place already has, a profile together with a reference, bytes that
/// are not an ICC profile, a reference that names nothing, hints outside
/// their ranges, spectral data that is not XML, or a document without such
/// a page; [`OpsError::Limit`] above [`OUTPUT_INTENTS_MAX`] intents,
/// [`PROFILE_URLS_MAX`] addresses, [`COLORANTS_MAX`] colorants or
/// [`SPECTRAL_BYTES_MAX`] of spectral data.
pub fn add_output_intent(
    document: &mut Document<'_>,
    target: IntentTarget,
    intent: &NewOutputIntent<'_>,
) -> OpsResult<()> {
    if matches!(target, IntentTarget::Page(_))
        || intent.reference.is_some()
        || intent.mixing_hints.is_some()
        || !intent.spectral_data.is_empty()
    {
        require_pdf20(document)?;
    }
    if let Some(hints) = &intent.mixing_hints {
        check_hints(hints)?;
    }
    check_inks(intent.spectral_data.iter().map(|(ink, _)| *ink))?;
    for (_, data) in &intent.spectral_data {
        if data.len() > SPECTRAL_BYTES_MAX {
            return Err(OpsError::Limit("spectral data"));
        }
        if !data.trim_ascii_start().contains(&b'<') {
            return Err(invalid("spectral data is a CxF file, which is XML"));
        }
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
    if let Some(hints) = &intent.mixing_hints {
        let hints = hints_dictionary(document, hints);
        dict.set("MixingHints", hints);
    }
    if !intent.spectral_data.is_empty() {
        let mut spectral = Dictionary::with_capacity(intent.spectral_data.len());
        for (ink, data) in &intent.spectral_data {
            let mut stream = Stream::new(Dictionary::new(), data.to_vec());
            stream.compress(6);
            spectral.set(ink.as_bytes(), document.add_object(stream));
        }
        dict.set("SpectralData", spectral);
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
