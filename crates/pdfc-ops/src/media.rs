//! 3D models and rich media as data (ISO 32000-2 §13.6 and §13.7): the
//! 3D annotation with its model stream and named views, the `RichMedia`
//! annotation with its assets (video, sound or a 3D model), and the
//! `Projection` annotation that carries a comment on a 3D view.
//!
//! This module lists what a document holds, hands out the embedded data
//! and creates the annotations. It draws no model and plays no media: a
//! created annotation gets a plain poster as its appearance.

use pdfc_core::{Decoded, Dictionary, Document, Object, ObjectId, Stream};

use crate::attach::{AttachmentOptions, MAX_ATTACHMENT_BYTES, describe, new_file_specification};
use crate::error::{OpsError, OpsResult, invalid};
use crate::geom::number;
use crate::nametree::{build_name_tree, read_name_tree};
use crate::pdf20::{DeveloperExtension, add_extension, require_pdf20};
use crate::text::{decode_text, encode_text, text_object_for};

/// Most media annotations listed, and most views, assets or instances
/// read from one annotation.
pub const MEDIA_ITEMS_MAX: usize = 4_096;

/// The format of a 3D model stream (`/Subtype`).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ModelFormat {
    /// Universal 3D (ECMA-363).
    U3D,
    /// Product Representation Compact (ISO 14739-1).
    Prc,
    /// STEP AP 242, added to PDF 2.0 by ISO/TS 24064.
    Step,
    /// A format this crate does not know by name.
    Other(String),
}

impl ModelFormat {
    fn name(&self) -> &str {
        match self {
            Self::U3D => "U3D",
            Self::Prc => "PRC",
            Self::Step => "STEP",
            Self::Other(name) => name,
        }
    }

    fn from_name(name: &[u8]) -> Self {
        match name {
            b"U3D" => Self::U3D,
            b"PRC" => Self::Prc,
            b"STEP" => Self::Step,
            other => Self::Other(String::from_utf8_lossy(other).into_owned()),
        }
    }
}

/// When a reader starts showing the model or playing the media.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Activation {
    /// When the user asks for it.
    #[default]
    Explicit,
    /// When the page is opened.
    PageOpen,
    /// When the page becomes visible.
    PageVisible,
}

impl Activation {
    fn name(self) -> &'static str {
        match self {
            Self::Explicit => "XA",
            Self::PageOpen => "PO",
            Self::PageVisible => "PV",
        }
    }

    fn from_name(name: &[u8]) -> Option<Self> {
        match name {
            b"XA" => Some(Self::Explicit),
            b"PO" => Some(Self::PageOpen),
            b"PV" => Some(Self::PageVisible),
            _ => None,
        }
    }
}

/// What a rich media instance holds.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum MediaContent {
    /// A 3D model.
    Model,
    /// Sound.
    Sound,
    /// Video.
    Video,
    /// Something else, by its PDF name (`Flash` in old files).
    Other(String),
}

impl MediaContent {
    fn name(&self) -> &str {
        match self {
            Self::Model => "3D",
            Self::Sound => "Sound",
            Self::Video => "Video",
            Self::Other(name) => name,
        }
    }

    fn from_name(name: &[u8]) -> Self {
        match name {
            b"3D" => Self::Model,
            b"Sound" => Self::Sound,
            b"Video" => Self::Video,
            other => Self::Other(String::from_utf8_lossy(other).into_owned()),
        }
    }
}

/// A measurement stored with a 3D view.
#[derive(Clone, Debug, PartialEq)]
pub struct Measurement3D {
    /// The kind: `LD3` (linear), `PD3` (perpendicular), `AD3` (angular),
    /// `RD3` (radial) or `3DC` (a comment).
    pub kind: String,
    /// The measurement's name, if any.
    pub name: Option<String>,
    /// The measured value, for the kinds that have one.
    pub value: Option<f64>,
    /// The unit of the value, as text.
    pub unit: Option<String>,
    /// Text the author added.
    pub text: Option<String>,
}

/// A named view of a 3D model.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct View3D {
    /// The name shown to the user.
    pub name: String,
    /// The name scripts use, if any.
    pub internal_name: Option<String>,
    /// Measurements stored with the view.
    pub measurements: Vec<Measurement3D>,
}

/// A 3D annotation.
#[derive(Clone, Debug, PartialEq)]
pub struct Model3D {
    /// The format of the model, when the model stream is there.
    pub format: Option<ModelFormat>,
    /// The size of the model stream as stored, in bytes.
    pub stored_bytes: usize,
    /// The named views.
    pub views: Vec<View3D>,
    /// When the model is shown.
    pub activation: Activation,
}

/// One file of a rich media annotation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaAsset {
    /// The asset's name.
    pub name: String,
    /// Its MIME type, if stated.
    pub mime_type: Option<String>,
    /// Its size in bytes, if stated.
    pub size: Option<u64>,
}

/// One thing a rich media configuration plays or shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaInstance {
    /// What it is.
    pub content: MediaContent,
    /// The name of the asset it uses, when that asset is among
    /// [`RichMedia::assets`].
    pub asset: Option<String>,
    /// For a glTF model (ISO/TS 32007): the scene to show.
    pub scene: Option<i64>,
}

/// A `RichMedia` annotation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RichMedia {
    /// The files it carries.
    pub assets: Vec<MediaAsset>,
    /// What it plays or shows, over all its configurations.
    pub instances: Vec<MediaInstance>,
    /// When it starts.
    pub activation: Activation,
}

/// What a media annotation is.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum MediaKind {
    /// A 3D annotation.
    Model3D(Model3D),
    /// A `RichMedia` annotation.
    RichMedia(RichMedia),
    /// A `Projection` annotation: a comment tied to a 3D view.
    Projection,
}

/// A 3D, rich media or projection annotation.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaAnnotation {
    /// The 0-based page it is on.
    pub page: usize,
    /// The annotation's object, when it is an indirect object.
    pub id: Option<ObjectId>,
    /// Its rectangle: left, bottom, right, top.
    pub rect: [f64; 4],
    /// Its text: the description of the content for people who cannot
    /// see it, or the comment of a projection annotation.
    pub description: Option<String>,
    /// What it is.
    pub kind: MediaKind,
}

// ----- reading ---------------------------------------------------------------------

fn text_of(document: &Document<'_>, dict: &Dictionary<'_>, key: &[u8]) -> Option<String> {
    dict.get(key)
        .map(|value| document.dereference(value))
        .and_then(Object::as_str)
        .ok()
        .map(decode_text)
}

fn sub<'s, 'a>(
    document: &'s Document<'a>,
    dict: &'s Dictionary<'a>,
    key: &[u8],
) -> Option<&'s Dictionary<'a>> {
    document.dereference(dict.get(key).ok()?).as_dict().ok()
}

fn list<'s, 'a>(
    document: &'s Document<'a>,
    dict: &'s Dictionary<'a>,
    key: &[u8],
) -> &'s [Object<'a>] {
    dict.get(key)
        .map(|value| document.dereference(value))
        .and_then(Object::as_array)
        .map_or(&[], Vec::as_slice)
}

/// The model stream of a 3D annotation: `/3DD` is the stream itself or a
/// reference dictionary that points at it.
fn model_stream<'s, 'a>(
    document: &'s Document<'a>,
    annotation: &'s Dictionary<'a>,
) -> Option<&'s Stream<'a>> {
    match document.dereference(annotation.get(b"3DD").ok()?) {
        Object::Stream(stream) => Some(stream),
        Object::Dictionary(reference) => document
            .dereference(reference.get(b"3DD").ok()?)
            .as_stream()
            .ok(),
        _ => None,
    }
}

fn read_model(document: &Document<'_>, annotation: &Dictionary<'_>) -> Model3D {
    let stream = model_stream(document, annotation);
    let views = stream
        .map(|stream| list(document, &stream.dict, b"VA"))
        .unwrap_or_default()
        .iter()
        .take(MEDIA_ITEMS_MAX)
        .filter_map(|view| document.dereference(view).as_dict().ok())
        .map(|view| View3D {
            name: text_of(document, view, b"XN").unwrap_or_default(),
            internal_name: text_of(document, view, b"IN"),
            measurements: list(document, view, b"MA")
                .iter()
                .take(MEDIA_ITEMS_MAX)
                .filter_map(|measure| document.dereference(measure).as_dict().ok())
                .map(|measure| Measurement3D {
                    kind: measure
                        .get(b"Subtype")
                        .and_then(Object::as_name)
                        .map(|kind| String::from_utf8_lossy(kind).into_owned())
                        .unwrap_or_default(),
                    name: text_of(document, measure, b"TRL"),
                    value: measure.get(b"V").and_then(Object::as_f64).ok(),
                    unit: text_of(document, measure, b"U"),
                    text: text_of(document, measure, b"UT"),
                })
                .collect(),
        })
        .collect();
    Model3D {
        format: stream
            .and_then(|stream| stream.dict.get(b"Subtype").and_then(Object::as_name).ok())
            .map(ModelFormat::from_name),
        stored_bytes: stream.map_or(0, |stream| stream.content.len()),
        views,
        activation: sub(document, annotation, b"3DA")
            .and_then(|activation| activation.get(b"A").and_then(Object::as_name).ok())
            .and_then(Activation::from_name)
            .unwrap_or_default(),
    }
}

/// The assets of a rich media annotation: name and file specification.
fn assets<'a>(document: &Document<'a>, annotation: &Dictionary<'a>) -> Vec<(Vec<u8>, Object<'a>)> {
    sub(document, annotation, b"RichMediaContent")
        .and_then(|content| content.get(b"Assets").ok())
        .map(|tree| read_name_tree(document, tree))
        .unwrap_or_default()
}

fn read_rich_media(document: &Document<'_>, annotation: &Dictionary<'_>) -> RichMedia {
    let files = assets(document, annotation);
    let mut instances = Vec::new();
    if let Some(content) = sub(document, annotation, b"RichMediaContent") {
        for configuration in list(document, content, b"Configurations")
            .iter()
            .take(MEDIA_ITEMS_MAX)
            .filter_map(|configuration| document.dereference(configuration).as_dict().ok())
        {
            for instance in list(document, configuration, b"Instances")
                .iter()
                .take(MEDIA_ITEMS_MAX)
                .filter_map(|instance| document.dereference(instance).as_dict().ok())
            {
                let Ok(kind) = instance.get(b"Subtype").and_then(Object::as_name) else {
                    continue;
                };
                let asset = instance.get(b"Asset").ok().and_then(|asset| {
                    files
                        .iter()
                        .find(|(_, spec)| {
                            spec == asset
                                || (spec.as_reference().is_err()
                                    && document.dereference(spec) == document.dereference(asset))
                        })
                        .map(|(name, _)| decode_text(name))
                });
                instances.push(MediaInstance {
                    content: MediaContent::from_name(kind),
                    asset,
                    scene: instance.get(b"Scene").and_then(Object::as_i64).ok(),
                });
            }
        }
    }
    RichMedia {
        assets: files
            .iter()
            .take(MEDIA_ITEMS_MAX)
            .map(|(name, spec)| {
                let info = describe(document, decode_text(name), spec, None);
                MediaAsset {
                    name: decode_text(name),
                    mime_type: info.as_ref().and_then(|info| info.mime_type.clone()),
                    size: info.and_then(|info| info.size),
                }
            })
            .collect(),
        instances,
        activation: sub(document, annotation, b"RichMediaSettings")
            .and_then(|settings| sub(document, settings, b"Activation"))
            .and_then(|activation| activation.get(b"Condition").and_then(Object::as_name).ok())
            .and_then(Activation::from_name)
            .unwrap_or_default(),
    }
}

fn rectangle(document: &Document<'_>, annotation: &Dictionary<'_>) -> Option<[f64; 4]> {
    let [a, b, c, d] = list(document, annotation, b"Rect") else {
        return None;
    };
    let (a, b, c, d) = (
        a.as_f64().ok()?,
        b.as_f64().ok()?,
        c.as_f64().ok()?,
        d.as_f64().ok()?,
    );
    [a, b, c, d]
        .iter()
        .all(|v| v.is_finite())
        .then(|| [a.min(c), b.min(d), a.max(c), b.max(d)])
}

/// Every 3D, rich media and projection annotation of the document, in
/// page order.
#[must_use]
pub fn list_media(document: &Document<'_>) -> Vec<MediaAnnotation> {
    let mut out = Vec::new();
    for (page, page_id) in document.page_ids().into_iter().enumerate() {
        let Ok(page_dict) = document.get_dictionary(page_id) else {
            continue;
        };
        for entry in list(document, page_dict, b"Annots") {
            if out.len() >= MEDIA_ITEMS_MAX {
                return out;
            }
            let Ok(annotation) = document.dereference(entry).as_dict() else {
                continue;
            };
            let kind = match annotation.get(b"Subtype").and_then(Object::as_name) {
                Ok(b"3D") => MediaKind::Model3D(read_model(document, annotation)),
                Ok(b"RichMedia") => MediaKind::RichMedia(read_rich_media(document, annotation)),
                Ok(b"Projection") => MediaKind::Projection,
                _ => continue,
            };
            out.push(MediaAnnotation {
                page,
                id: entry.as_reference().ok(),
                rect: rectangle(document, annotation).unwrap_or_default(),
                description: text_of(document, annotation, b"Contents"),
                kind,
            });
        }
    }
    out
}

fn decoded(stream: &Stream<'_>) -> OpsResult<Vec<u8>> {
    let options = pdfc_core::DecodeOptions {
        max_output: MAX_ATTACHMENT_BYTES,
    };
    match stream.decode(&options)? {
        Decoded::Data(data) => Ok(data),
        Decoded::Image { .. } => Err(OpsError::Unsupported("media stored with an image filter")),
    }
}

/// The model of the 3D annotation `annotation`, decoded.
///
/// # Errors
/// [`OpsError::Invalid`] when the object is not a 3D annotation with a
/// model stream or the stream cannot be decoded; [`OpsError::Limit`]
/// above [`MAX_ATTACHMENT_BYTES`].
pub fn model_data(document: &Document<'_>, annotation: ObjectId) -> OpsResult<Vec<u8>> {
    let dict = document
        .get_dictionary(annotation)
        .map_err(|_| invalid("the annotation is not a dictionary"))?;
    let stream =
        model_stream(document, dict).ok_or_else(|| invalid("the annotation has no 3D model"))?;
    decoded(stream)
}

/// The asset named `name` of the rich media annotation `annotation`,
/// decoded.
///
/// # Errors
/// [`OpsError::Invalid`] when the object is not a rich media annotation,
/// has no such asset, or the asset cannot be decoded; [`OpsError::Limit`]
/// above [`MAX_ATTACHMENT_BYTES`].
pub fn asset_data(document: &Document<'_>, annotation: ObjectId, name: &str) -> OpsResult<Vec<u8>> {
    let dict = document
        .get_dictionary(annotation)
        .map_err(|_| invalid("the annotation is not a dictionary"))?;
    let files = assets(document, dict);
    let spec = files
        .iter()
        .find(|(key, _)| decode_text(key) == name)
        .and_then(|(_, spec)| document.dereference(spec).as_dict().ok())
        .ok_or_else(|| invalid("the annotation has no such asset"))?;
    let stream = sub(document, spec, b"EF")
        .and_then(|ef| ef.get(b"UF").or_else(|_| ef.get(b"F")).ok())
        .and_then(|file| document.dereference(file).as_stream().ok())
        .ok_or_else(|| invalid("the asset has no embedded file"))?;
    decoded(stream)
}

// ----- writing ---------------------------------------------------------------------

fn checked_rect(rect: [f64; 4]) -> OpsResult<[f64; 4]> {
    let [left, bottom, right, top] = rect;
    if rect.iter().all(|v| v.is_finite()) && right > left && top > bottom {
        Ok(rect)
    } else {
        Err(invalid("the rectangle is empty or not a number"))
    }
}

fn page_id(document: &Document<'_>, page: usize) -> OpsResult<ObjectId> {
    document
        .page_ids()
        .get(page)
        .copied()
        .ok_or_else(|| invalid(format!("page {} is out of range", page + 1)))
}

/// A plain poster: a light grey box with a darker edge.
fn poster(document: &mut Document<'_>, [left, bottom, right, top]: [f64; 4]) -> ObjectId {
    let (width, height) = (right - left, top - bottom);
    let mut dict = Dictionary::with_capacity(5);
    dict.set("Type", Object::name("XObject"));
    dict.set("Subtype", Object::name("Form"));
    dict.set(
        "BBox",
        Object::Array(vec![
            Object::Integer(0),
            Object::Integer(0),
            number(width),
            number(height),
        ]),
    );
    dict.set("Resources", Dictionary::new());
    let mut content = Vec::new();
    content.extend_from_slice(b"0.9 g 0.6 G 1 w 0.5 0.5 ");
    crate::geom::push_number(&mut content, width - 1.0);
    crate::geom::push_number(&mut content, height - 1.0);
    content.extend_from_slice(b"re B\n");
    document.add_object(Stream::new(dict, content))
}

/// Adds the annotation to the page and returns its object.
fn place(
    document: &mut Document<'_>,
    page: ObjectId,
    rect: [f64; 4],
    description: Option<&str>,
    mut annotation: Dictionary<'static>,
) -> OpsResult<ObjectId> {
    annotation.set("Type", Object::name("Annot"));
    annotation.set(
        "Rect",
        Object::Array(rect.iter().map(|&v| number(v)).collect()),
    );
    annotation.set("P", Object::Reference(page));
    // Print the poster with the page.
    annotation.set("F", 4);
    if let Some(description) = description {
        annotation.set("Contents", text_object_for(document, description));
    }
    let appearance = poster(document, rect);
    let mut ap = Dictionary::with_capacity(1);
    ap.set("N", Object::Reference(appearance));
    annotation.set("AP", ap);
    let id = document.add_object(annotation);
    let existing = document
        .get_dictionary(page)
        .ok()
        .and_then(|page| page.get(b"Annots").ok())
        .cloned();
    let mut annots: Vec<Object<'static>> = match existing.as_ref().map(|a| document.dereference(a))
    {
        Some(Object::Array(list)) => list.iter().map(|a| a.clone().into_owned()).collect(),
        _ => Vec::new(),
    };
    annots.push(Object::Reference(id));
    match existing {
        Some(Object::Reference(holder)) if document.get_object(holder).is_ok() => {
            document.objects.insert(holder, Object::Array(annots));
        }
        _ => {
            document
                .get_dictionary_mut(page)
                .map_err(|_| invalid("the page is not a dictionary"))?
                .set("Annots", Object::Array(annots));
        }
    }
    Ok(id)
}

/// Options for [`add_3d_annotation`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Model3DOptions {
    /// A description of the model for people who cannot see it.
    pub description: Option<String>,
    /// Names of views to offer. The views carry only their name: the
    /// reader shows each with the model's own default camera.
    pub views: Vec<String>,
    /// When the model is shown.
    pub activation: Activation,
}

/// Adds a 3D annotation to `page` (0-based) that shows the model in
/// `data`, and returns the annotation.
///
/// A STEP model is a PDF 2.0 extension: the document must be PDF 2.0,
/// and the extension (ISO/TS 24064) is declared in it.
///
/// # Errors
/// [`OpsError::Invalid`] for an empty model, a page that does not exist,
/// an empty rectangle or a format name that is empty;
/// [`OpsError::Unsupported`] for a STEP model in a document that is not
/// PDF 2.0; [`OpsError::Limit`] above [`MAX_ATTACHMENT_BYTES`] or
/// [`MEDIA_ITEMS_MAX`] views.
pub fn add_3d_annotation(
    document: &mut Document<'_>,
    page: usize,
    rect: [f64; 4],
    data: &[u8],
    format: &ModelFormat,
    options: &Model3DOptions,
) -> OpsResult<ObjectId> {
    let rect = checked_rect(rect)?;
    let page = page_id(document, page)?;
    if data.is_empty() {
        return Err(invalid("the model is empty"));
    }
    if data.len() > MAX_ATTACHMENT_BYTES {
        return Err(OpsError::Limit("3D model size"));
    }
    if options.views.len() > MEDIA_ITEMS_MAX {
        return Err(OpsError::Limit("3D views"));
    }
    let name = format.name();
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(invalid("the model format is not a plain name"));
    }
    if *format == ModelFormat::Step {
        require_pdf20(document)?;
        add_extension(document, &DeveloperExtension::step())?;
    }
    let mut stream_dict = Dictionary::with_capacity(4);
    stream_dict.set("Type", Object::name("3D"));
    stream_dict.set("Subtype", Object::name(name.as_bytes()));
    if !options.views.is_empty() {
        // The model of PDF asks for each view as an object of its own.
        let mut views = Vec::with_capacity(options.views.len());
        for view in &options.views {
            let mut dict = Dictionary::with_capacity(2);
            dict.set("Type", Object::name("3DView"));
            dict.set("XN", text_object_for(document, view));
            views.push(Object::Reference(document.add_object(dict)));
        }
        stream_dict.set("VA", Object::Array(views));
        stream_dict.set("DV", 0);
    }
    let mut stream = Stream::new(stream_dict, data.to_vec());
    stream.compress(6);
    let model = document.add_object(stream);
    let mut annotation = Dictionary::with_capacity(10);
    annotation.set("Subtype", Object::name("3D"));
    annotation.set("3DD", Object::Reference(model));
    let mut activation = Dictionary::with_capacity(1);
    activation.set("A", Object::name(options.activation.name()));
    annotation.set("3DA", activation);
    place(
        document,
        page,
        rect,
        options.description.as_deref(),
        annotation,
    )
}

/// One file for [`add_rich_media_annotation`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AssetData<'d> {
    /// The asset's file name, unique within the annotation.
    pub name: &'d str,
    /// Its bytes.
    pub data: &'d [u8],
    /// Its MIME type, such as `video/mp4` or `model/gltf-binary`.
    pub mime_type: &'d str,
}

/// What [`add_rich_media_annotation`] creates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RichMediaSpec<'d> {
    /// The files to embed. The first is the one played or shown.
    pub assets: Vec<AssetData<'d>>,
    /// What the first asset is.
    pub content: MediaContent,
    /// For a glTF model: the scene to show.
    pub scene: Option<i64>,
    /// A description of the content for people who cannot see or hear it.
    pub description: Option<String>,
    /// When it starts.
    pub activation: Activation,
}

/// Adds a `RichMedia` annotation to `page` (0-based) and returns it.
///
/// Rich media annotations are PDF 2.0. A glTF model (an asset of type
/// `model/gltf-binary` or `model/gltf+json`, or any use of a scene
/// number) is an extension to it, ISO/TS 32007, which is declared in the
/// document.
///
/// # Errors
/// [`OpsError::Unsupported`] when the document is not PDF 2.0;
/// [`OpsError::Invalid`] without assets, for an asset that is empty, has
/// no name, repeats a name or has a MIME type that is not of the form
/// `type/subtype`, for a negative scene, a page that does not exist or an
/// empty rectangle; [`OpsError::Limit`] above [`MAX_ATTACHMENT_BYTES`]
/// per asset or [`MEDIA_ITEMS_MAX`] assets.
pub fn add_rich_media_annotation(
    document: &mut Document<'_>,
    page: usize,
    rect: [f64; 4],
    spec: &RichMediaSpec<'_>,
) -> OpsResult<ObjectId> {
    require_pdf20(document)?;
    let rect = checked_rect(rect)?;
    let page = page_id(document, page)?;
    if spec.assets.is_empty() {
        return Err(invalid("rich media needs at least one asset"));
    }
    if spec.assets.len() > MEDIA_ITEMS_MAX {
        return Err(OpsError::Limit("rich media assets"));
    }
    if spec.scene.is_some_and(|scene| scene < 0) {
        return Err(invalid("a scene number is not negative"));
    }
    let content_name = spec.content.name();
    if content_name.is_empty() || !content_name.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(invalid("the content kind is not a plain name"));
    }
    let mut names: Vec<&str> = Vec::with_capacity(spec.assets.len());
    for asset in &spec.assets {
        let mime_ok = asset.mime_type.split_once('/').is_some_and(|(kind, sub)| {
            !kind.is_empty()
                && !sub.is_empty()
                && asset
                    .mime_type
                    .bytes()
                    .all(|b| b.is_ascii_graphic() && b != b'#')
        });
        if asset.name.is_empty() || asset.data.is_empty() || !mime_ok || names.contains(&asset.name)
        {
            return Err(invalid(
                "an asset is empty, unnamed, named twice or has a malformed MIME type",
            ));
        }
        if asset.data.len() > MAX_ATTACHMENT_BYTES {
            return Err(OpsError::Limit("rich media asset size"));
        }
        names.push(asset.name);
    }
    let gltf = spec.scene.is_some()
        || spec
            .assets
            .iter()
            .any(|asset| asset.mime_type.starts_with("model/gltf"));
    if gltf {
        add_extension(document, &DeveloperExtension::gltf())?;
    }

    let mut entries = Vec::with_capacity(spec.assets.len());
    let mut first = None;
    for asset in &spec.assets {
        let file = new_file_specification(
            document,
            asset.name,
            asset.data,
            &AttachmentOptions {
                description: None,
                mime_type: Some(asset.mime_type.to_owned()),
            },
        )?;
        first.get_or_insert(file);
        entries.push((encode_text(asset.name), Object::Reference(file)));
    }
    let first = first.ok_or_else(|| invalid("rich media needs at least one asset"))?;

    let mut instance = Dictionary::with_capacity(4);
    instance.set("Type", Object::name("RichMediaInstance"));
    instance.set("Subtype", Object::name(content_name.as_bytes()));
    instance.set("Asset", Object::Reference(first));
    if let Some(scene) = spec.scene {
        instance.set("Scene", scene);
    }
    let mut configuration = Dictionary::with_capacity(3);
    configuration.set("Type", Object::name("RichMediaConfiguration"));
    configuration.set("Subtype", Object::name(content_name.as_bytes()));
    // The model of PDF asks for each instance as an object of its own.
    let instance = document.add_object(instance);
    configuration.set(
        "Instances",
        Object::Array(vec![Object::Reference(instance)]),
    );
    let configuration = document.add_object(configuration);
    let mut content = Dictionary::with_capacity(3);
    content.set("Type", Object::name("RichMediaContent"));
    content.set("Assets", build_name_tree(entries));
    content.set(
        "Configurations",
        Object::Array(vec![Object::Reference(configuration)]),
    );

    let mut activation = Dictionary::with_capacity(3);
    activation.set("Type", Object::name("RichMediaActivation"));
    activation.set("Condition", Object::name(spec.activation.name()));
    activation.set("Configuration", Object::Reference(configuration));
    let mut deactivation = Dictionary::with_capacity(2);
    deactivation.set("Type", Object::name("RichMediaDeactivation"));
    deactivation.set("Condition", Object::name("XD"));
    let mut settings = Dictionary::with_capacity(3);
    settings.set("Type", Object::name("RichMediaSettings"));
    settings.set("Activation", activation);
    settings.set("Deactivation", deactivation);

    let mut annotation = Dictionary::with_capacity(10);
    annotation.set("Subtype", Object::name("RichMedia"));
    annotation.set("RichMediaContent", content);
    annotation.set("RichMediaSettings", settings);
    place(
        document,
        page,
        rect,
        spec.description.as_deref(),
        annotation,
    )
}

/// Adds a `Projection` annotation to `page` (0-based) with the comment
/// `comment`, and returns it. Tying it to a 3D view is left to the
/// caller, through the annotation's `/ExData`.
///
/// # Errors
/// [`OpsError::Unsupported`] when the document is not PDF 2.0;
/// [`OpsError::Invalid`] for a page that does not exist or an empty
/// rectangle.
pub fn add_projection_annotation(
    document: &mut Document<'_>,
    page: usize,
    rect: [f64; 4],
    comment: &str,
) -> OpsResult<ObjectId> {
    require_pdf20(document)?;
    let rect = checked_rect(rect)?;
    let page = page_id(document, page)?;
    let mut annotation = Dictionary::with_capacity(8);
    annotation.set("Subtype", Object::name("Projection"));
    place(document, page, rect, Some(comment), annotation)
}
