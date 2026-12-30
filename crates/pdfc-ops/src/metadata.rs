//! Document metadata: the trailer's `/Info` dictionary (ISO 32000-2
//! §14.3.3) and the catalog's XMP metadata stream (§14.3.2).

use std::collections::BTreeMap;

use pdfc_core::{Decoded, Dictionary, Document, Object, ObjectId, Stream};

use crate::doc::catalog_id;
use crate::error::{OpsResult, invalid};
use crate::text::{decode_text, text_object_for};

/// Largest XMP packet that is decoded.
pub const MAX_XMP_BYTES: usize = 64 << 20;

/// The standard `/Info` keys.
pub const INFO_KEYS: [&str; 8] = [
    "Title",
    "Author",
    "Subject",
    "Keywords",
    "Creator",
    "Producer",
    "CreationDate",
    "ModDate",
];

/// Every text entry of `/Info`, decoded (non-string values are skipped).
#[must_use]
pub fn read_info(document: &Document<'_>) -> BTreeMap<String, String> {
    let Some(info) = document
        .trailer
        .get(b"Info")
        .ok()
        .map(|o| document.dereference(o))
        .and_then(|o| o.as_dict().ok())
    else {
        return BTreeMap::new();
    };
    info.iter()
        .filter_map(|(key, value)| {
            let text = document.dereference(value).as_str().ok()?;
            Some((String::from_utf8_lossy(key).into_owned(), decode_text(text)))
        })
        .collect()
}

/// Sets (`Some`) or removes (`None`) one `/Info` entry, creating the
/// dictionary when needed.
pub fn set_info(document: &mut Document<'_>, key: &str, value: Option<&str>) {
    let info_id = match document.trailer.get(b"Info") {
        Ok(Object::Reference(id)) if document.get_dictionary(*id).is_ok() => *id,
        Ok(Object::Dictionary(dict)) => {
            let dict = dict.clone();
            document.add_object(dict)
        }
        _ => document.add_object(Dictionary::new()),
    };
    document.trailer.set("Info", Object::Reference(info_id));
    let value = value.map(|text| text_object_for(document, text));
    if let Ok(info) = document.get_dictionary_mut(info_id) {
        match value {
            Some(text) => info.set(key, text),
            None => {
                info.remove(key.as_bytes());
            }
        }
    }
}

/// Removes `/Info` entirely.
pub fn clear_info(document: &mut Document<'_>) {
    document.trailer.remove(b"Info");
}

/// The decoded XMP packet, if the catalog has one.
#[must_use]
pub fn read_xmp(document: &Document<'_>) -> Option<Vec<u8>> {
    packet_of(document, document.catalog().ok()?)
}

/// The decoded XMP packet that describes the object `id` alone: a page, a
/// font, an image or any other dictionary or stream with `/Metadata`
/// (ISO 32000-2 §14.3.2).
#[must_use]
pub fn read_object_xmp(document: &Document<'_>, id: ObjectId) -> Option<Vec<u8>> {
    let dict = match document.objects.get(&id)? {
        Object::Dictionary(dict) => dict,
        Object::Stream(stream) => &stream.dict,
        _ => return None,
    };
    packet_of(document, dict)
}

fn packet_of(document: &Document<'_>, dict: &Dictionary<'_>) -> Option<Vec<u8>> {
    let stream = document
        .dereference(dict.get(b"Metadata").ok()?)
        .as_stream()
        .ok()?;
    let options = pdfc_core::DecodeOptions {
        max_output: MAX_XMP_BYTES,
    };
    match stream.decode(&options).ok()? {
        Decoded::Data(data) => Some(data),
        Decoded::Image { .. } => None,
    }
}

/// Stores `xmp` as the catalog's metadata stream (uncompressed, so that
/// file scanners can read it), replacing any previous one.
///
/// # Errors
/// [`crate::OpsError::Invalid`] without a catalog.
pub fn set_xmp(document: &mut Document<'_>, xmp: &[u8]) -> OpsResult<()> {
    let catalog = catalog_id(document)?;
    set_object_xmp(document, catalog, Some(xmp))
}

/// Stores `xmp` as the metadata of the object `id` alone, replacing any
/// previous one, or removes that with `None`.
///
/// # Errors
/// [`crate::OpsError::Invalid`] when `id` is not a dictionary or stream,
/// or is a metadata stream itself.
///
/// # Examples
/// ```
/// use pdfc_core::{Dictionary, Document, Object};
/// use pdfc_ops::metadata::{read_object_xmp, set_object_xmp};
/// let mut doc = Document::with_version("2.0");
/// let page = doc.add_object(Dictionary::from_iter([("Type", Object::name("Page"))]));
/// set_object_xmp(&mut doc, page, Some(b"<x:xmpmeta/>")).unwrap();
/// assert_eq!(read_object_xmp(&doc, page).unwrap(), b"<x:xmpmeta/>");
/// ```
pub fn set_object_xmp(
    document: &mut Document<'_>,
    id: ObjectId,
    xmp: Option<&[u8]>,
) -> OpsResult<()> {
    match document.objects.get(&id) {
        Some(Object::Dictionary(_)) => {}
        Some(Object::Stream(stream)) if !stream.dict.has_type(b"Metadata") => {}
        _ => return Err(invalid("only a dictionary or stream can have metadata")),
    }
    let packet = xmp.map(|xmp| {
        let mut dict = Dictionary::with_capacity(3);
        dict.set("Type", Object::name("Metadata"));
        dict.set("Subtype", Object::name("XML"));
        document.add_object(Stream::new(dict, xmp.to_vec()))
    });
    let dict = match document.objects.get_mut(&id) {
        Some(Object::Dictionary(dict)) => dict,
        Some(Object::Stream(stream)) => &mut stream.dict,
        _ => return Err(invalid("only a dictionary or stream can have metadata")),
    };
    match packet {
        Some(packet) => dict.set("Metadata", Object::Reference(packet)),
        None => {
            dict.remove(b"Metadata");
        }
    }
    Ok(())
}

/// Removes the catalog's XMP metadata.
///
/// # Errors
/// [`crate::OpsError::Invalid`] without a catalog.
pub fn remove_xmp(document: &mut Document<'_>) -> OpsResult<()> {
    let catalog = catalog_id(document)?;
    set_object_xmp(document, catalog, None)
}

pub(crate) fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}

/// Converts a PDF date (`D:YYYYMMDDHHmmSSOHH'mm`) to ISO 8601, keeping
/// as much precision as the input has. `None` when it does not parse.
#[must_use]
pub fn pdf_date_to_iso(date: &str) -> Option<String> {
    let body = date.strip_prefix("D:").unwrap_or(date);
    let digits: String = body.chars().take_while(char::is_ascii_digit).collect();
    if digits.len() < 4 {
        return None;
    }
    let field = |start: usize, default: &str| {
        digits
            .get(start..start + 2)
            .map_or_else(|| default.to_owned(), str::to_owned)
    };
    let mut iso = format!(
        "{}-{}-{}T{}:{}:{}",
        &digits[..4],
        field(4, "01"),
        field(6, "01"),
        field(8, "00"),
        field(10, "00"),
        field(12, "00")
    );
    let zone: String = body[digits.len()..]
        .chars()
        .filter(|c| *c != '\'')
        .collect();
    match zone.chars().next() {
        Some('Z') => iso.push('Z'),
        Some(sign @ ('+' | '-')) => {
            let two_digits = |range: std::ops::Range<usize>| {
                zone.get(range)
                    .filter(|t| t.bytes().all(|b| b.is_ascii_digit()))
            };
            if let Some(hours) = two_digits(1..3) {
                let minutes = two_digits(3..5).unwrap_or("00");
                iso.push(sign);
                iso.push_str(hours);
                iso.push(':');
                iso.push_str(minutes);
            }
        }
        _ => {}
    }
    Some(iso)
}

fn push_element(body: &mut String, tag: &str, value: &str) {
    body.push_str("   <");
    body.push_str(tag);
    body.push('>');
    body.push_str(value);
    body.push_str("</");
    body.push_str(tag);
    body.push_str(">\n");
}

/// Builds an XMP packet (Dublin Core, PDF and XMP basic schemas) from the
/// `/Info` entries, for documents that should carry both.
#[must_use]
pub fn xmp_from_info(document: &Document<'_>) -> Vec<u8> {
    xmp_from_entries(&read_info(document))
}

/// As [`xmp_from_info`], from decoded `/Info` entries.
pub(crate) fn xmp_from_entries(info: &BTreeMap<String, String>) -> Vec<u8> {
    let get = |key: &str| info.get(key).map(|v| xml_escape(v));
    let mut body = String::new();
    if let Some(title) = get("Title") {
        body.push_str("   <dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">");
        body.push_str(&title);
        body.push_str("</rdf:li></rdf:Alt></dc:title>\n");
    }
    if let Some(author) = get("Author") {
        body.push_str("   <dc:creator><rdf:Seq><rdf:li>");
        body.push_str(&author);
        body.push_str("</rdf:li></rdf:Seq></dc:creator>\n");
    }
    if let Some(subject) = get("Subject") {
        body.push_str("   <dc:description><rdf:Alt><rdf:li xml:lang=\"x-default\">");
        body.push_str(&subject);
        body.push_str("</rdf:li></rdf:Alt></dc:description>\n");
    }
    let simple = [
        ("Keywords", "pdf:Keywords"),
        ("Producer", "pdf:Producer"),
        ("Creator", "xmp:CreatorTool"),
    ];
    for (key, tag) in simple {
        if let Some(value) = get(key) {
            push_element(&mut body, tag, &value);
        }
    }
    for (key, tag) in [
        ("CreationDate", "xmp:CreateDate"),
        ("ModDate", "xmp:ModifyDate"),
    ] {
        if let Some(date) = info.get(key).and_then(|d| pdf_date_to_iso(d)) {
            push_element(&mut body, tag, &date);
        }
    }
    format!(
        "<?xpacket begin=\"\u{FEFF}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n\
 <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n\
  <rdf:Description rdf:about=\"\"\n\
    xmlns:dc=\"http://purl.org/dc/elements/1.1/\"\n\
    xmlns:pdf=\"http://ns.adobe.com/pdf/1.3/\"\n\
    xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\">\n\
{body}  </rdf:Description>\n\
 </rdf:RDF>\n\
</x:xmpmeta>\n\
<?xpacket end=\"w\"?>"
    )
    .into_bytes()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_escaping() {
        assert_eq!(
            pdf_date_to_iso("D:20261212093000+05'30'").as_deref(),
            Some("2026-12-12T09:30:00+05:30")
        );
        assert_eq!(
            pdf_date_to_iso("D:2026").as_deref(),
            Some("2026-01-01T00:00:00")
        );
        assert_eq!(
            pdf_date_to_iso("D:20261212120000Z").as_deref(),
            Some("2026-12-12T12:00:00Z")
        );
        assert_eq!(pdf_date_to_iso("garbage"), None);
        assert_eq!(
            pdf_date_to_iso("D:2026+\u{e9}5").as_deref(),
            Some("2026-01-01T00:00:00")
        );
        assert_eq!(xml_escape("a<b>&\"'\u{1}"), "a&lt;b&gt;&amp;&quot;&apos;");
    }

    #[test]
    fn info_round_trip() {
        let mut doc = Document::with_version("1.7");
        set_info(&mut doc, "Title", Some("Ünïcode <title>"));
        set_info(&mut doc, "Author", Some("A"));
        set_info(&mut doc, "Author", None);
        let info = read_info(&doc);
        assert_eq!(
            info.get("Title").map(String::as_str),
            Some("Ünïcode <title>")
        );
        assert!(!info.contains_key("Author"));
        let xmp = String::from_utf8(xmp_from_info(&doc)).unwrap();
        assert!(xmp.contains("Ünïcode &lt;title&gt;"));
    }
}
