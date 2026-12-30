//! What PDF 2.0 lets every annotation say about how it is shown (ISO
//! 32000-2 §12.5.2): the blend mode it is painted with, the opacity of
//! its strokes and of its fills, and the language of its text; and for a
//! stamp, what the stamp is (§12.5.6.12).
//!
//! These are read and written as data. Nothing in this crate draws an
//! annotation with them; a viewer that honours PDF 2.0 does. Files
//! attached to an annotation are handled by [`crate::associated`] (its
//! target [`crate::associated::Target::Object`]).
//!
//! Stroke opacity (`/CA`) has been part of markup annotations since
//! PDF 1.4. The blend mode, the fill opacity and the language are new in
//! PDF 2.0, and so is the intent of a stamp; writing them to an older
//! document is refused.

use pdfc_core::{Dictionary, Document, Object, ObjectId};

use crate::error::{OpsError, OpsResult, invalid};
use crate::geom::number;
use crate::pdf20::require_pdf20;
use crate::text::{decode_text, text_object_for};

/// Most annotations read from one page.
pub const ANNOTATIONS_MAX: usize = 1 << 16;
/// Longest language tag written.
pub const LANGUAGE_BYTES_MAX: usize = 127;

/// A blend mode (ISO 32000-2 §11.3.5).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BlendMode {
    /// The source covers the backdrop. `Compatible`, which PDF 1.4 already
    /// retired, reads as this.
    #[default]
    Normal,
    /// Multiplies source and backdrop.
    Multiply,
    /// Multiplies the complements.
    Screen,
    /// Multiplies or screens, by the backdrop.
    Overlay,
    /// The darker of the two.
    Darken,
    /// The lighter of the two.
    Lighten,
    /// Brightens the backdrop to reflect the source.
    ColorDodge,
    /// Darkens the backdrop to reflect the source.
    ColorBurn,
    /// Multiplies or screens, by the source.
    HardLight,
    /// Darkens or lightens, by the source.
    SoftLight,
    /// The difference of the two.
    Difference,
    /// Like difference, with lower contrast.
    Exclusion,
    /// Hue of the source, saturation and luminosity of the backdrop.
    Hue,
    /// Saturation of the source.
    Saturation,
    /// Hue and saturation of the source.
    Color,
    /// Luminosity of the source.
    Luminosity,
}

const BLEND_MODES: [(&str, BlendMode); 16] = [
    ("Normal", BlendMode::Normal),
    ("Multiply", BlendMode::Multiply),
    ("Screen", BlendMode::Screen),
    ("Overlay", BlendMode::Overlay),
    ("Darken", BlendMode::Darken),
    ("Lighten", BlendMode::Lighten),
    ("ColorDodge", BlendMode::ColorDodge),
    ("ColorBurn", BlendMode::ColorBurn),
    ("HardLight", BlendMode::HardLight),
    ("SoftLight", BlendMode::SoftLight),
    ("Difference", BlendMode::Difference),
    ("Exclusion", BlendMode::Exclusion),
    ("Hue", BlendMode::Hue),
    ("Saturation", BlendMode::Saturation),
    ("Color", BlendMode::Color),
    ("Luminosity", BlendMode::Luminosity),
];

impl BlendMode {
    /// The mode's name in a PDF file.
    #[must_use]
    pub fn name(self) -> &'static str {
        BLEND_MODES
            .iter()
            .find(|(_, mode)| *mode == self)
            .map_or("Normal", |(name, _)| name)
    }

    /// The mode a name stands for. `None` for a name that is no blend
    /// mode.
    #[must_use]
    pub fn from_name(name: &[u8]) -> Option<Self> {
        if name == b"Compatible" {
            return Some(Self::Normal);
        }
        BLEND_MODES
            .iter()
            .find(|(known, _)| known.as_bytes() == name)
            .map(|&(_, mode)| mode)
    }
}

/// How an annotation is shown. `None` means "not stated": the reader
/// then uses its default (normal blending, full opacity, the language of
/// the document).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AnnotationLook {
    /// The blend mode the annotation is painted with (`/BM`, PDF 2.0).
    pub blend_mode: Option<BlendMode>,
    /// Opacity of strokes, 0 to 1 (`/CA`).
    pub stroke_opacity: Option<f64>,
    /// Opacity of everything that is not a stroke, 0 to 1 (`/ca`,
    /// PDF 2.0).
    pub fill_opacity: Option<f64>,
    /// The language of the annotation's text, as a language tag such as
    /// `en-GB` (`/Lang`, PDF 2.0).
    pub language: Option<String>,
}

/// What a stamp annotation is (`/IT`, PDF 2.0).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StampIntent {
    /// A rubber stamp, the default.
    Stamp,
    /// An image placed on the page.
    Image,
    /// A snapshot of part of a page.
    Snapshot,
}

impl StampIntent {
    const fn name(self) -> &'static str {
        match self {
            Self::Stamp => "Stamp",
            Self::Image => "StampImage",
            Self::Snapshot => "StampSnapshot",
        }
    }

    fn from_name(name: &[u8]) -> Option<Self> {
        match name {
            b"Stamp" => Some(Self::Stamp),
            b"StampImage" => Some(Self::Image),
            b"StampSnapshot" => Some(Self::Snapshot),
            _ => None,
        }
    }
}

/// One annotation of a page.
#[derive(Clone, Debug, PartialEq)]
pub struct Annotation {
    /// The annotation's object, when it is an object of its own.
    pub id: Option<ObjectId>,
    /// Its kind, for example `Link` or `Highlight`.
    pub subtype: String,
    /// How it is shown.
    pub look: AnnotationLook,
    /// For a stamp: what it is.
    pub stamp_intent: Option<StampIntent>,
    /// The number of files associated with it.
    pub associated_files: usize,
}

fn read_look_of(document: &Document<'_>, annotation: &Dictionary<'_>) -> AnnotationLook {
    let opacity = |key: &[u8]| {
        let value = annotation.get_optional(key)?;
        let value = document.dereference(value).as_f64().ok()?;
        value.is_finite().then(|| value.clamp(0.0, 1.0))
    };
    AnnotationLook {
        blend_mode: annotation
            .get_optional(b"BM")
            .map(|mode| document.dereference(mode))
            .and_then(|mode| mode.as_name().ok())
            .and_then(BlendMode::from_name),
        stroke_opacity: opacity(b"CA"),
        fill_opacity: opacity(b"ca"),
        language: annotation
            .get_optional(b"Lang")
            .map(|language| document.dereference(language))
            .and_then(|language| language.as_str().ok())
            .map(decode_text)
            .filter(|language| !language.is_empty()),
    }
}

fn describe(document: &Document<'_>, entry: &Object<'_>) -> Option<Annotation> {
    let annotation = document.dereference(entry).as_dict().ok()?;
    let name = |key: &[u8]| {
        let value = document.dereference(annotation.get_optional(key)?);
        value.as_name().ok()
    };
    let subtype = name(b"Subtype")?;
    let associated_files = annotation
        .get_optional(b"AF")
        .map(|files| document.dereference(files))
        .and_then(|files| files.as_array().ok())
        .map_or(0, Vec::len);
    Some(Annotation {
        id: entry.as_reference().ok(),
        subtype: String::from_utf8_lossy(subtype).into_owned(),
        look: read_look_of(document, annotation),
        stamp_intent: (subtype == b"Stamp")
            .then(|| name(b"IT").and_then(StampIntent::from_name))
            .flatten(),
        associated_files,
    })
}

/// The annotations of the page at `page` (0-based), in order. Entries
/// that are not annotation dictionaries are skipped.
///
/// # Errors
/// [`OpsError::Invalid`] when the document has no such page.
pub fn annotations_of(document: &Document<'_>, page: usize) -> OpsResult<Vec<Annotation>> {
    let pages = document.page_ids();
    let page = pages
        .get(page)
        .ok_or_else(|| invalid("the document has no such page"))?;
    let Some(entries) = document
        .get_dictionary(*page)
        .ok()
        .and_then(|page| page.get_optional(b"Annots"))
        .map(|annots| document.dereference(annots))
        .and_then(|annots| annots.as_array().ok())
    else {
        return Ok(Vec::new());
    };
    let entries = entries.iter().take(ANNOTATIONS_MAX);
    Ok(entries
        .filter_map(|entry| describe(document, entry))
        .collect())
}

fn annotation_mut<'d, 'a>(
    document: &'d mut Document<'a>,
    annotation: ObjectId,
) -> OpsResult<&'d mut Dictionary<'a>> {
    let dict = document
        .get_dictionary_mut(annotation)
        .map_err(|_| invalid("the annotation is not a dictionary"))?;
    if dict.get_optional(b"Subtype").is_none() {
        return Err(invalid("the object is not an annotation"));
    }
    Ok(dict)
}

/// How the annotation `annotation` is shown.
///
/// # Errors
/// [`OpsError::Invalid`] when the object is not an annotation.
pub fn read_look(document: &Document<'_>, annotation: ObjectId) -> OpsResult<AnnotationLook> {
    let dict = document
        .get_dictionary(annotation)
        .map_err(|_| invalid("the annotation is not a dictionary"))?;
    if dict.get_optional(b"Subtype").is_none() {
        return Err(invalid("the object is not an annotation"));
    }
    Ok(read_look_of(document, dict))
}

/// Stores how the annotation is shown. Each entry of `look` is set or,
/// when not stated, removed. The annotation's appearance stream is not
/// redrawn: these entries tell the reader how to composite it.
///
/// # Errors
/// [`OpsError::Unsupported`] when a blend mode, a fill opacity or a
/// language is given and the document is not PDF 2.0;
/// [`OpsError::Invalid`] when the object is not an annotation, an opacity
/// is outside 0 to 1, or the language is empty or not plain ASCII;
/// [`OpsError::Limit`] for a language longer than
/// [`LANGUAGE_BYTES_MAX`].
pub fn write_look(
    document: &mut Document<'_>,
    annotation: ObjectId,
    look: &AnnotationLook,
) -> OpsResult<()> {
    if look.blend_mode.is_some() || look.fill_opacity.is_some() || look.language.is_some() {
        require_pdf20(document)?;
    }
    for opacity in [look.stroke_opacity, look.fill_opacity]
        .into_iter()
        .flatten()
    {
        if !(0.0..=1.0).contains(&opacity) {
            return Err(invalid("an opacity lies between 0 and 1"));
        }
    }
    if let Some(language) = &look.language {
        if language.len() > LANGUAGE_BYTES_MAX {
            return Err(OpsError::Limit("language tag"));
        }
        let plain = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-';
        if language.is_empty() || !language.bytes().all(plain) {
            return Err(invalid("a language tag looks like en or en-GB"));
        }
    }
    let language = look
        .language
        .as_ref()
        .map(|language| text_object_for(document, language));
    let dict = annotation_mut(document, annotation)?;
    let mut put = |key: &str, value: Option<Object<'static>>| match value {
        Some(value) => dict.set(key, value),
        None => {
            dict.remove(key.as_bytes());
        }
    };
    put("BM", look.blend_mode.map(|mode| Object::name(mode.name())));
    put("CA", look.stroke_opacity.map(number));
    put("ca", look.fill_opacity.map(number));
    put("Lang", language);
    Ok(())
}

/// Says what a stamp annotation is, or with `None` removes the entry.
///
/// # Errors
/// [`OpsError::Unsupported`] when the document is not PDF 2.0;
/// [`OpsError::Invalid`] when the object is not a stamp annotation.
pub fn set_stamp_intent(
    document: &mut Document<'_>,
    annotation: ObjectId,
    intent: Option<StampIntent>,
) -> OpsResult<()> {
    require_pdf20(document)?;
    let dict = annotation_mut(document, annotation)?;
    let is_stamp = dict
        .get_optional(b"Subtype")
        .and_then(|subtype| subtype.as_name().ok())
        == Some(b"Stamp".as_slice());
    if !is_stamp {
        return Err(invalid("only a stamp annotation has a stamp intent"));
    }
    match intent {
        Some(intent) => dict.set("IT", Object::name(intent.name())),
        None => {
            dict.remove(b"IT");
        }
    }
    Ok(())
}
