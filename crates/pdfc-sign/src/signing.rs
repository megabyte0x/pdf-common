//! Signing a PDF through a signer the caller supplies, adding a document
//! timestamp, and adding validation data (ISO 32000-2 §12.8, `PAdES`).
//!
//! Every function here appends one revision to the file and leaves the
//! bytes before it untouched, so earlier signatures keep verifying. The
//! crate holds no private keys: [`sign`] builds the bytes to be signed and
//! calls the caller's closure with them, which may sign in software, in a
//! hardware token or in a remote service.
//!
//! The steps of [`sign`] are public for callers whose signer is not a
//! closure away (a service that answers later): [`prepare`] appends the
//! revision with room for the signature, [`Prepared::digest`] hashes what
//! is to be signed, [`crate::encode`] builds the container, and
//! [`Prepared::finish`] puts it in.

use std::ops::Range;

use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};
use pdfc_crypto::hash::{HashAlgorithm, Hasher};

use crate::encode::{SignerIdentity, content_digest, signed_attributes, signed_data};
use crate::field::{FieldLock, Locked, signature_fields};
use crate::pdf::{security_store, signatures};
use crate::visible::{Spot, Visible, appearance, tag_widget, tooltip};
use crate::{PdfFile, SignError};

/// Bytes reserved for a signature container when the caller does not
/// say: enough for a signer with a chain of three RSA-4096 certificates
/// and a timestamp.
pub const RESERVED_DEFAULT: usize = 16_384;
/// Most bytes that can be reserved.
pub const RESERVED_MAX: usize = 1 << 20;
/// The value written in the byte range until the real offsets are known:
/// as wide as an offset can get.
const RANGE_PLACEHOLDER: i64 = 9_999_999_999;

/// What to put in the signature dictionary and its field.
#[derive(Debug, Clone)]
pub struct SigningOptions<'a> {
    /// The full name of the signature field. An empty signature field of
    /// that name is filled in, and what it asks of its signer is kept to
    /// (see [`crate::field`]); otherwise an invisible one is added to the
    /// first page.
    pub field_name: &'a str,
    /// The signer's name as the signature dictionary states it (`/Name`).
    pub signer_name: Option<&'a str>,
    /// Why the document is signed (`/Reason`).
    pub reason: Option<&'a str>,
    /// Where it is signed (`/Location`).
    pub location: Option<&'a str>,
    /// How to reach the signer (`/ContactInfo`).
    pub contact_info: Option<&'a str>,
    /// The signing time the signer claims (`/M`), seconds since 1970.
    pub time: Option<i64>,
    /// Makes this a certification signature with the given permission for
    /// later changes: 1 none, 2 form filling and signing, 3 also
    /// annotations. Only the first signature of a document can certify.
    pub certification: Option<u8>,
    /// Bytes reserved for the signature container.
    pub reserved: usize,
}

impl Default for SigningOptions<'_> {
    fn default() -> Self {
        Self {
            field_name: "Signature1",
            signer_name: None,
            reason: None,
            location: None,
            contact_info: None,
            time: None,
            certification: None,
            reserved: RESERVED_DEFAULT,
        }
    }
}

/// A file with a new revision that holds a signature dictionary whose
/// container is still to be filled in.
#[derive(Debug, Clone)]
pub struct Prepared {
    file: Vec<u8>,
    /// The signature string in the file, from its `<` to after its `>`.
    gap: Range<usize>,
}

impl Prepared {
    /// The byte range written in the signature dictionary: what the
    /// signature covers.
    #[must_use]
    pub fn byte_range(&self) -> [u64; 4] {
        [
            0,
            self.gap.start as u64,
            self.gap.end as u64,
            (self.file.len() - self.gap.end) as u64,
        ]
    }

    /// The hash of the bytes the signature covers.
    #[must_use]
    pub fn digest(&self, hash: HashAlgorithm) -> Vec<u8> {
        let mut hasher = Hasher::new(hash);
        hasher.update(&self.file[..self.gap.start]);
        hasher.update(&self.file[self.gap.end..]);
        hasher.finalize()
    }

    /// The file with `container` in the place reserved for it.
    ///
    /// # Errors
    /// [`SignError::TooLarge`] when the container is larger than the
    /// space reserved: prepare again with more in
    /// [`SigningOptions::reserved`].
    pub fn finish(mut self, container: &[u8]) -> Result<Vec<u8>, SignError> {
        let room = &mut self.file[self.gap.start + 1..self.gap.end - 1];
        if container.len() * 2 > room.len() {
            return Err(SignError::TooLarge(
                "signature container for the space reserved",
            ));
        }
        for (pair, byte) in room.as_chunks_mut::<2>().0.iter_mut().zip(container) {
            pair[0] = b"0123456789abcdef"[usize::from(byte >> 4)];
            pair[1] = b"0123456789abcdef"[usize::from(byte & 0x0f)];
        }
        Ok(self.file)
    }
}

fn structure<T>(result: pdfc_core::Result<T>) -> Result<T, SignError> {
    result.map_err(|_| SignError::Malformed("document structure"))
}

/// A dictionary reached from object `id` through direct dictionaries.
fn dict_mut<'d, 'a>(
    document: &'d mut Document<'a>,
    id: ObjectId,
    direct: &[&[u8]],
) -> Result<&'d mut Dictionary<'a>, SignError> {
    let mut dict = match structure(document.get_object_mut(id))? {
        Object::Dictionary(dict) => dict,
        Object::Stream(stream) => &mut stream.dict,
        _ => return Err(SignError::Malformed("document structure")),
    };
    for key in direct {
        dict = structure(structure(dict.get_mut(key))?.as_dict_mut())?;
    }
    Ok(dict)
}

/// Where a dictionary lives: an object and the keys of the direct
/// dictionaries from it.
type Place<'k> = (ObjectId, Vec<&'k [u8]>);

/// Moves `place` to the dictionary under `key`, creating an empty direct
/// one when there is none.
fn enter<'k>(
    document: &mut Document<'_>,
    place: &mut Place<'k>,
    key: &'k [u8],
) -> Result<(), SignError> {
    let dict = dict_mut(document, place.0, &place.1)?;
    match dict.get_optional(key) {
        Some(Object::Reference(next)) => *place = (*next, Vec::new()),
        Some(Object::Dictionary(_)) => place.1.push(key),
        None => {
            dict.set(key, Dictionary::new());
            place.1.push(key);
        }
        Some(_) => return Err(SignError::Malformed("document structure")),
    }
    Ok(())
}

/// Appends `item` to the array under `key` of the dictionary at `place`,
/// creating the array when there is none.
fn push_item<'a>(
    document: &mut Document<'a>,
    place: &Place<'_>,
    key: &[u8],
    item: Object<'a>,
) -> Result<(), SignError> {
    let dict = dict_mut(document, place.0, &place.1)?;
    match dict.get_optional(key) {
        Some(Object::Reference(array)) => {
            let array = *array;
            structure(structure(document.get_object_mut(array))?.as_array_mut())?.push(item);
        }
        Some(Object::Array(_)) => {
            structure(structure(dict.get_mut(key))?.as_array_mut())?.push(item);
        }
        None => dict.set(key, Object::Array(vec![item])),
        Some(_) => return Err(SignError::Malformed("document structure")),
    }
    Ok(())
}

fn text(value: &str) -> Object<'static> {
    Object::String(
        pdfc_encoding::pdf::encode_text_string(value),
        StringFormat::Literal,
    )
}

/// Year, month, day, hour, minute and second in UTC for seconds since
/// 1970.
pub(crate) fn civil_time(seconds: i64) -> [i64; 6] {
    let days = seconds.div_euclid(86_400);
    let second_of_day = seconds.rem_euclid(86_400);
    // Days to a civil date (the algorithm of Howard Hinnant).
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    [
        year,
        month,
        day,
        second_of_day / 3600,
        second_of_day % 3600 / 60,
        second_of_day % 60,
    ]
}

/// A PDF date in UTC for seconds since 1970.
fn pdf_date(seconds: i64) -> String {
    let [year, month, day, hour, minute, second] = civil_time(seconds);
    format!("D:{year:04}{month:02}{day:02}{hour:02}{minute:02}{second:02}Z")
}

/// The catalog's object number.
fn catalog_id(document: &Document<'_>) -> Result<ObjectId, SignError> {
    structure(structure(document.trailer.get(b"Root"))?.as_reference())
}

/// Declares the ETSI extension that `PAdES` signatures, document
/// timestamps and the document security store belong to, in a file older
/// than PDF 2.0, which has them in the standard itself.
fn declare_extension(document: &mut Document<'_>, catalog: ObjectId) -> Result<(), SignError> {
    if document.is_pdf20() {
        return Ok(());
    }
    let mut place: Place<'_> = (catalog, Vec::new());
    enter(document, &mut place, b"Extensions")?;
    let extensions = dict_mut(document, place.0, &place.1)?;
    if !extensions.has(b"ESIC") {
        let mut level = Dictionary::with_capacity(2);
        level.set("BaseVersion", Object::name("1.7"));
        level.set("ExtensionLevel", 2);
        extensions.set("ESIC", level);
    }
    Ok(())
}

/// Lists the field and widget `field` in the form and on `page`.
pub(crate) fn place_widget(
    document: &mut Document<'_>,
    page: ObjectId,
    field: ObjectId,
) -> Result<(), SignError> {
    let mut form: Place<'_> = (catalog_id(document)?, Vec::new());
    enter(document, &mut form, b"AcroForm")?;
    push_item(document, &form, b"Fields", Object::Reference(field))?;
    let page: Place<'_> = (page, Vec::new());
    push_item(document, &page, b"Annots", Object::Reference(field))
}

/// The top-level field named `name`, when the form has one.
fn find_field(document: &Document<'_>, name: &str) -> Option<ObjectId> {
    let fields = document
        .catalog()
        .ok()?
        .get_optional(b"AcroForm")
        .map(|form| document.dereference(form))?
        .as_dict()
        .ok()?
        .get_optional(b"Fields")
        .map(|fields| document.dereference(fields))?
        .as_array()
        .ok()?;
    fields.iter().find_map(|field| {
        let id = field.as_reference().ok()?;
        let title = document.get_dictionary(id).ok()?.get_optional(b"T")?;
        let title = match document.dereference(title) {
            Object::String(bytes, _) => pdfc_encoding::pdf::decode_text_string(bytes).text,
            _ => return None,
        };
        (title == name).then_some(id)
    })
}

/// Appends a revision with a signature dictionary (or, with
/// `document_timestamp`, a document timestamp dictionary) and its field,
/// with [`SigningOptions::reserved`] bytes of room for the container.
///
/// # Errors
/// [`SignError::Malformed`] when the file does not load or its form
/// cannot take the field, when the field already holds a signature, or
/// when a certification is asked of a document that is already signed;
/// [`SignError::SeedValue`] when the field asks for something else;
/// [`SignError::Unsupported`] when no revision can be appended to the
/// file (see [`Document::save_incremental`]) or when it has an
/// integrity code; [`SignError::Password`] when it is encrypted and its
/// password is not the one given (see [`PdfFile`]); [`SignError::TooLarge`]
/// past [`RESERVED_MAX`].
pub fn prepare<'f>(
    original: impl Into<PdfFile<'f>>,
    options: &SigningOptions<'_>,
    document_timestamp: bool,
) -> Result<Prepared, SignError> {
    prepare_with(
        original.into(),
        options,
        document_timestamp,
        &Signing::default(),
    )
}

/// What else is known about a signature while its revision is prepared.
#[derive(Clone, Copy, Default)]
struct Signing<'s> {
    visible: Option<&'s Visible<'s>>,
    /// The signer and whether the signature gets a timestamp, when this
    /// crate makes the whole signature.
    signer: Option<(&'s SignerIdentity<'s>, bool)>,
}

/// As [`prepare`] for a signature that is shown on a page.
///
/// A new field is put at [`Visible::place`]. In a tagged document it gets
/// a tag after everything else in the reading order, unless the document is
/// signed already: other programs would take the changed tags for tampering
/// with the earlier signature. An accessible document that several people
/// sign needs its empty signature fields, with their tags, before the first
/// signature. A field that is already there keeps its rectangle; when it
/// has none, a place is needed.
///
/// # Errors
/// As for [`prepare`]; also [`SignError::Malformed`] for a place outside
/// the document or without an area and for a look that is no usable PDF
/// page, [`SignError::Unsupported`] for text the font does not have, and
/// [`SignError::TooLarge`] for text that does not fit its rectangle.
pub fn prepare_visible<'f>(
    original: impl Into<PdfFile<'f>>,
    options: &SigningOptions<'_>,
    visible: &Visible<'_>,
) -> Result<Prepared, SignError> {
    let signing = Signing {
        visible: Some(visible),
        ..Signing::default()
    };
    prepare_with(original.into(), options, false, &signing)
}

fn prepare_with(
    original: PdfFile<'_>,
    options: &SigningOptions<'_>,
    document_timestamp: bool,
    signing: &Signing<'_>,
) -> Result<Prepared, SignError> {
    let visible = signing.visible;
    if options.reserved == 0 || options.reserved > RESERVED_MAX {
        return Err(SignError::TooLarge("space reserved for the signature"));
    }
    let mut document = original.load()?;
    original.refuse_code(&document)?;
    let catalog = catalog_id(&document)?;
    let certification = options.certification.filter(|_| !document_timestamp);
    let signed_before = !signatures(&document).is_empty();
    if let Some(permission) = certification {
        if !(1..=3).contains(&permission) {
            return Err(SignError::Malformed(
                "certification permission outside 1 to 3",
            ));
        }
        if signed_before {
            return Err(SignError::Malformed(
                "certification of a document already signed",
            ));
        }
    }

    // The field, when it is there already, may restrict its signer and
    // lock other fields.
    let mut target = signature_fields(&document)
        .into_iter()
        .find(|field| field.name == options.field_name);
    let mut lock = None;
    if let Some(field) = &mut target
        && !document_timestamp
    {
        if let Some(seed) = &field.seed {
            let (identity, stamped) = signing.signer.unzip();
            seed.check(options, identity, stamped)?;
            if seed.lock_document.as_ref().and_then(|lock| lock.value) == Some(true) {
                let lock = field.lock.get_or_insert(FieldLock {
                    fields: Locked::All,
                    permission: None,
                });
                lock.permission = Some(1);
                let dictionary = lock.dictionary();
                dict_mut(&mut document, field.object, &[])?.set("Lock", dictionary);
            }
        }
        lock = field.lock.take();
    }

    let mut value = Dictionary::with_capacity(12);
    if document_timestamp {
        value.set("Type", Object::name("DocTimeStamp"));
        value.set("Filter", Object::name("Adobe.PPKLite"));
        value.set("SubFilter", Object::name("ETSI.RFC3161"));
        value.set("V", 0);
    } else {
        value.set("Type", Object::name("Sig"));
        value.set("Filter", Object::name("Adobe.PPKLite"));
        value.set("SubFilter", Object::name("ETSI.CAdES.detached"));
    }
    let placeholder = Object::Integer(RANGE_PLACEHOLDER);
    value.set(
        "ByteRange",
        Object::Array(vec![
            Object::Integer(0),
            placeholder.clone(),
            placeholder.clone(),
            placeholder,
        ]),
    );
    value.set(
        "Contents",
        Object::String(vec![0; options.reserved], StringFormat::Hexadecimal),
    );
    if !document_timestamp {
        if let Some(time) = options.time {
            value.set("M", Object::string_literal(pdf_date(time)));
        }
        for (key, entry) in [
            ("Name", options.signer_name),
            ("Reason", options.reason),
            ("Location", options.location),
            ("ContactInfo", options.contact_info),
        ] {
            if let Some(entry) = entry {
                value.set(key, text(entry));
            }
        }
    }
    let mut references = Vec::new();
    let mut transform = |method: &str, parameters: Dictionary<'static>| {
        let mut reference = Dictionary::with_capacity(4);
        reference.set("Type", Object::name("SigRef"));
        reference.set("TransformMethod", Object::name(method));
        reference.set("TransformParams", parameters);
        if method == "FieldMDP" {
            // Asked for with this method: what is compared.
            reference.set("Data", catalog);
        }
        references.push(Object::Dictionary(reference));
    };
    if let Some(permission) = certification {
        let mut parameters = Dictionary::with_capacity(3);
        parameters.set("Type", Object::name("TransformParams"));
        parameters.set("P", i64::from(permission));
        parameters.set("V", Object::name("1.2"));
        transform("DocMDP", parameters);
    }
    if let Some(lock) = &lock {
        transform("FieldMDP", lock.transform());
    }
    if !references.is_empty() {
        value.set("Reference", Object::Array(references));
    }
    let value = document.add_object(value);

    if target.is_some() || find_field(&document, options.field_name).is_some() {
        let field = target
            .filter(|field| !field.signed)
            .ok_or(SignError::Malformed(
                "field that is signed or not a signature field",
            ))?
            .object;
        dict_mut(&mut document, field, &[])?.set("V", value);
        if let Some(visible) = visible {
            show_in_field(&mut document, field, visible)?;
        }
    } else {
        let spot = match visible {
            Some(visible) => {
                let place = visible.place;
                let place = place.ok_or(SignError::Malformed("place for a new signature field"))?;
                Some(Spot::at(&document, place)?)
            }
            None => None,
        };
        let page = match &spot {
            Some((page, _)) => *page,
            None => document
                .page_ids()
                .first()
                .copied()
                .ok_or(SignError::Malformed("document without pages"))?,
        };
        let mut field = Dictionary::with_capacity(8);
        field.set("Type", Object::name("Annot"));
        field.set("Subtype", Object::name("Widget"));
        field.set("FT", Object::name("Sig"));
        field.set("T", text(options.field_name));
        field.set("V", value);
        if let (Some(visible), Some((_, spot))) = (visible, &spot) {
            field.set("Rect", spot.rect_object());
            let looks = appearance(&mut document, spot, visible.look)?;
            field.set("AP", looks);
            field.set("TU", tooltip(visible, options));
        } else {
            field.set("Rect", Object::Array(vec![Object::Integer(0); 4]));
        }
        // Print and locked: it cannot be moved, and an invisible widget
        // prints as nothing.
        field.set("F", 132);
        field.set("P", page);
        let field = document.add_object(field);
        place_widget(&mut document, page, field)?;
        // Programs that check an earlier signature take a change of the
        // tags for tampering, so a signed document keeps its tags.
        if spot.is_some() && !signed_before {
            tag_widget(&mut document, page, field);
        }
    }
    let mut form: Place<'_> = (catalog, Vec::new());
    enter(&mut document, &mut form, b"AcroForm")?;
    // Signatures exist, and the file is to be saved by appending only.
    dict_mut(&mut document, form.0, &form.1)?.set("SigFlags", 3);
    if certification.is_some() {
        let mut permissions: Place<'_> = (catalog, Vec::new());
        enter(&mut document, &mut permissions, b"Perms")?;
        dict_mut(&mut document, permissions.0, &permissions.1)?.set("DocMDP", value);
    }
    declare_extension(&mut document, catalog)?;

    let mut file = original.append(&document)?;
    let gap = place_byte_range(&mut file, original.bytes.len(), options.reserved)?;
    Ok(Prepared { file, gap })
}

/// Draws a signature in the field `field`, which is there already.
fn show_in_field(
    document: &mut Document<'_>,
    field: ObjectId,
    visible: &Visible<'_>,
) -> Result<(), SignError> {
    // A field and its one widget share a dictionary, or the widget is the
    // field's kid.
    let dict = structure(document.get_dictionary(field))?;
    let widget = match dict.get_deref(b"Kids", document).and_then(Object::as_array) {
        Ok(kids) => kids
            .first()
            .and_then(|kid| kid.as_reference().ok())
            .ok_or(SignError::Malformed("document structure"))?,
        Err(_) => field,
    };
    let own = Spot::of_widget(document, widget);
    let (spot, moved) = match (own, visible.place) {
        (Ok(spot), _) => (spot, false),
        (Err(_), Some(place)) => {
            let (page, spot) = Spot::at(document, place)?;
            let on = structure(document.get_dictionary(widget))?.get(b"P");
            if on.and_then(Object::as_reference).ok() != Some(page) {
                return Err(SignError::Malformed("signature field on another page"));
            }
            (spot, true)
        }
        (Err(error), None) => return Err(error),
    };
    let looks = appearance(document, &spot, visible.look)?;
    let widget = dict_mut(document, widget, &[])?;
    widget.set("AP", looks);
    if moved {
        widget.set("Rect", spot.rect_object());
    }
    // Shown and printed: neither invisible, hidden nor kept off screen.
    let flags = widget.get(b"F").and_then(Object::as_i64).unwrap_or(0);
    let shown = flags & !0b10_0011 | 0b100;
    if shown != flags {
        widget.set("F", shown);
    }
    if let Some(text) = visible.tooltip {
        widget.set("TU", self::text(text));
    }
    Ok(())
}

/// The offset of `needle` in `haystack` when it occurs exactly once.
fn find_once(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let mut found = haystack
        .windows(needle.len())
        .enumerate()
        .filter(|(_, window)| *window == needle)
        .map(|(at, _)| at);
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

/// Finds the reserved signature string in the revision appended after
/// `from` and writes the real byte range over its placeholder. Returns
/// where the string is.
fn place_byte_range(
    file: &mut [u8],
    from: usize,
    reserved: usize,
) -> Result<Range<usize>, SignError> {
    let internal = SignError::Malformed("signature dictionary as written");
    let appended = &file[from..];
    let mut contents = b"/Contents<".to_vec();
    contents.resize(contents.len() + reserved * 2, b'0');
    contents.push(b'>');
    let key = b"/Contents".len();
    let start = from + find_once(appended, &contents).ok_or(internal)? + key;
    let end = start + reserved * 2 + 2;

    let placeholder = format!("[0 {RANGE_PLACEHOLDER} {RANGE_PLACEHOLDER} {RANGE_PLACEHOLDER}]");
    let range_at = from + find_once(appended, placeholder.as_bytes()).ok_or(internal)?;
    let mut range = format!("[0 {start} {end} {}", file.len() - end).into_bytes();
    if range.len() >= placeholder.len() {
        return Err(internal);
    }
    range.resize(placeholder.len() - 1, b' ');
    range.push(b']');
    file[range_at..range_at + range.len()].copy_from_slice(&range);
    Ok(start..end)
}

/// The caller's signer: gets the bytes to sign and returns the signature.
pub type Signer<'c> = dyn FnMut(&[u8]) -> Result<Vec<u8>, SignError> + 'c;

/// The caller's way to a timestamp authority: gets a hash function and
/// the hash to be stamped, and returns the timestamp token.
pub type Timestamper<'c> = dyn FnMut(HashAlgorithm, &[u8]) -> Result<Vec<u8>, SignError> + 'c;

/// Signs a PDF: appends a revision with a `PAdES` signature
/// (`ETSI.CAdES.detached`) made by the caller's `signer`.
///
/// `signer` gets the bytes to sign (the signed attributes of the
/// container) and returns the signature of `identity`'s key over them, in
/// the scheme `identity` names: for RSA the signature bytes, for ECDSA
/// the DER `SEQUENCE` of `r` and `s`, for the Edwards curves the raw
/// signature. With `timestamper`, the signature is timestamped (level
/// B-T): the closure gets a hash function and the hash of the signature
/// and returns a timestamp token (see
/// [`crate::encode::timestamp_request`]).
///
/// # Errors
/// What [`prepare`], the closures and [`Prepared::finish`] return, and
/// [`SignError::Unsupported`] for a scheme this crate does not write.
pub fn sign<'f>(
    original: impl Into<PdfFile<'f>>,
    options: &SigningOptions<'_>,
    identity: &SignerIdentity<'_>,
    signer: &mut Signer<'_>,
    timestamper: Option<&mut Timestamper<'_>>,
) -> Result<Vec<u8>, SignError> {
    sign_with(
        original.into(),
        options,
        None,
        identity,
        signer,
        timestamper,
    )
}

/// As [`sign`], for a signature that is shown on a page.
///
/// # Errors
/// As for [`sign`] and [`prepare_visible`].
pub fn sign_visible<'f>(
    original: impl Into<PdfFile<'f>>,
    options: &SigningOptions<'_>,
    visible: &Visible<'_>,
    identity: &SignerIdentity<'_>,
    signer: &mut Signer<'_>,
    timestamper: Option<&mut Timestamper<'_>>,
) -> Result<Vec<u8>, SignError> {
    let visible = Some(visible);
    sign_with(
        original.into(),
        options,
        visible,
        identity,
        signer,
        timestamper,
    )
}

fn sign_with(
    original: PdfFile<'_>,
    options: &SigningOptions<'_>,
    visible: Option<&Visible<'_>>,
    identity: &SignerIdentity<'_>,
    signer: &mut Signer<'_>,
    timestamper: Option<&mut Timestamper<'_>>,
) -> Result<Vec<u8>, SignError> {
    // Refuse an unusable scheme before anything is appended or signed.
    crate::encode::signature_identifier(&identity.scheme)?;
    let signing = Signing {
        visible,
        signer: Some((identity, timestamper.is_some())),
    };
    let prepared = prepare_with(original, options, false, &signing)?;
    let digest = prepared.digest(content_digest(&identity.scheme));
    let attributes = signed_attributes(identity, &digest)?;
    let signature = signer(&attributes)?;
    let token = match timestamper {
        Some(stamp) => {
            let hash = HashAlgorithm::Sha256;
            Some(stamp(hash, &hash.digest(&signature))?)
        }
        None => None,
    };
    let container = signed_data(identity, &attributes, &signature, token.as_deref())?;
    prepared.finish(&container)
}

/// Adds a document timestamp: appends a revision whose timestamp covers
/// everything before it (`ETSI.RFC3161`, the step from `PAdES` B-LT to
/// B-LTA).
///
/// `authority` gets the hash function `hash` and the hash of the file as
/// the timestamp covers it, and returns the timestamp token.
/// Of `options`, the field name and the reserved space are used.
///
/// # Errors
/// What [`prepare`], `authority` and [`Prepared::finish`] return.
pub fn timestamp_document<'f>(
    original: impl Into<PdfFile<'f>>,
    options: &SigningOptions<'_>,
    hash: HashAlgorithm,
    authority: &mut Timestamper<'_>,
) -> Result<Vec<u8>, SignError> {
    crate::encode::digest_identifier(hash)?;
    let prepared = prepare(original, options, true)?;
    let token = authority(hash, &prepared.digest(hash))?;
    prepared.finish(&token)
}

/// Certificates, revocation lists and OCSP responses to keep with a
/// document, each encoded.
#[derive(Debug, Clone, Copy, Default)]
pub struct ValidationData<'a> {
    /// Certificates.
    pub certificates: &'a [&'a [u8]],
    /// Revocation lists.
    pub crls: &'a [&'a [u8]],
    /// OCSP responses.
    pub ocsp_responses: &'a [&'a [u8]],
}

/// Adds validation data to the document security store (`/DSS`), in a
/// revision of its own: what a verifier needs to check the signatures
/// later without fetching anything (`PAdES` B-LT). What the store already
/// holds is not added again; with nothing new the file comes back as it
/// is.
///
/// # Errors
/// [`SignError::Malformed`] when the file does not load;
/// [`SignError::Unsupported`] when no revision can be appended to it;
/// [`SignError::Password`] when the password does not open it.
pub fn add_validation_data<'f>(
    original: impl Into<PdfFile<'f>>,
    data: &ValidationData<'_>,
) -> Result<Vec<u8>, SignError> {
    let original = original.into();
    let mut document = original.load()?;
    let catalog = catalog_id(&document)?;
    let stored = security_store(&document);
    let mut added = false;
    for (key, items, known) in [
        (&b"Certs"[..], data.certificates, &stored.certificates),
        (b"CRLs", data.crls, &stored.crls),
        (b"OCSPs", data.ocsp_responses, &stored.ocsp_responses),
    ] {
        let mut seen: Vec<&[u8]> = known.iter().map(Vec::as_slice).collect();
        for item in items {
            if seen.contains(item) {
                continue;
            }
            seen.push(item);
            let stream = document.add_object(Stream::new(Dictionary::new(), item.to_vec()));
            let mut store: Place<'_> = (catalog, Vec::new());
            enter(&mut document, &mut store, b"DSS")?;
            push_item(&mut document, &store, key, Object::Reference(stream))?;
            added = true;
        }
    }
    if !added {
        return Ok(original.bytes.to_vec());
    }
    let mut store: Place<'_> = (catalog, Vec::new());
    enter(&mut document, &mut store, b"DSS")?;
    dict_mut(&mut document, store.0, &store.1)?.set("Type", Object::name("DSS"));
    declare_extension(&mut document, catalog)?;
    original.append(&document)
}

#[cfg(test)]
mod tests {
    use super::pdf_date;

    #[test]
    fn dates() {
        assert_eq!(pdf_date(0), "D:19700101000000Z");
        assert_eq!(pdf_date(1_798_545_600), "D:20261229120000Z");
        assert_eq!(pdf_date(951_782_399), "D:20000228235959Z");
        assert_eq!(pdf_date(951_782_400), "D:20000229000000Z");
        assert_eq!(pdf_date(-1), "D:19691231235959Z");
    }
}
